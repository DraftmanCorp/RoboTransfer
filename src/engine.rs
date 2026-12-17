//! Motore di trasferimento: analisi → eventuale richiesta sui conflitti →
//! copia con Robocopy multithread → verifica BLAKE3 → (per lo spostamento)
//! rimozione dell'origine. Completamente indipendente dall'interfaccia grafica.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::format::{fmt_bytes, fmt_duration, fmt_speed};
use crate::gate::{ConflictDecision, DecisionSlot, Gate};
use crate::logtail::{LogTail, parse_file_line, read_source_paths};
use crate::native;
use crate::plan::{
    self, ConflictPolicy, DestState, JobKind, OperationMode, Plan, PlanJob, build_plan_with_progress,
};
use crate::robocopy::{self, RobocopyFlags};
use crate::{tr, trf};
use crate::verify::{self, VerifyFailure, VerifyItem, VerifyProgress};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Scansione delle origini e costruzione del piano.
    Preparing,
    /// In attesa della scelta dell'utente sui file già esistenti.
    Conflict,
    /// Copia con Robocopy in corso.
    Copying,
    /// Verifica BLAKE3 in corso.
    Verifying,
    /// Rimozione dei file di origine (solo spostamento).
    RemovingSources,
    Done,
    Failed,
    Cancelled,
}

impl Phase {
    pub fn is_running(self) -> bool {
        matches!(
            self,
            Phase::Preparing | Phase::Conflict | Phase::Copying | Phase::Verifying | Phase::RemovingSources
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SpeedPoint {
    /// Secondi di attività dall'inizio della fase campionata.
    pub t: f64,
    /// Byte al secondo.
    pub bps: f64,
}

/// Stato osservabile dall'interfaccia (prottetto da mutex).
#[derive(Debug, Clone)]
pub struct State {
    pub phase: Phase,
    pub mode: OperationMode,
    pub checksum: bool,
    pub source_count: usize,
    pub dest_root: PathBuf,

    // Fase di analisi
    pub scan_files: usize,
    pub scan_bytes: u64,

    // Conteggi del piano
    pub total_files: usize,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub skipped_same: usize,
    pub skipped_conflict: usize,
    pub skipped_reparse: usize,
    pub conflicts: usize,
    /// La richiesta sui conflitti riguarda elementi già nella stessa cartella.
    pub self_conflict: bool,

    // Controllo
    pub paused: bool,

    // Grafico velocità e tempi
    pub speed_bps: f64,
    pub speed_peak_bps: f64,
    pub samples: Vec<SpeedPoint>,
    pub timeline_t: f64,
    pub elapsed: Duration,
    pub eta_secs: Option<f64>,
    pub current_file: String,

    // Fase di verifica
    pub verify_total_files: usize,
    pub verify_done_files: usize,
    pub verify_total_bytes: u64,
    pub verify_done_bytes: u64,
    pub verify_failures: Vec<VerifyFailure>,

    // Esito
    pub message: String,
    pub warning: Option<String>,
    pub run_dir: Option<PathBuf>,
    pub report_path: Option<PathBuf>,
    pub cleanup_removed: usize,
    pub moved_files: usize,
}

impl State {
    fn new(mode: OperationMode, checksum: bool, dest_root: PathBuf, source_count: usize) -> Self {
        Self {
            phase: Phase::Preparing,
            mode,
            checksum,
            source_count,
            dest_root,
            scan_files: 0,
            scan_bytes: 0,
            total_files: 0,
            total_bytes: 0,
            done_bytes: 0,
            skipped_same: 0,
            skipped_conflict: 0,
            skipped_reparse: 0,
            conflicts: 0,
            self_conflict: false,
            paused: false,
            speed_bps: 0.0,
            speed_peak_bps: 0.0,
            samples: Vec::new(),
            timeline_t: 0.0,
            elapsed: Duration::ZERO,
            eta_secs: None,
            current_file: String::new(),
            verify_total_files: 0,
            verify_done_files: 0,
            verify_total_bytes: 0,
            verify_done_bytes: 0,
            verify_failures: Vec::new(),
            message: String::new(),
            warning: None,
            run_dir: None,
            report_path: None,
            cleanup_removed: 0,
            moved_files: 0,
        }
    }

    /// Percentuale della fase di copia (0.0..=1.0).
    pub fn copy_fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            if self.phase == Phase::Copying || self.phase == Phase::Preparing || self.phase == Phase::Conflict {
                0.0
            } else {
                1.0
            }
        } else {
            (self.done_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }

    /// Percentuale della verifica (0.0..=1.0).
    pub fn verify_fraction(&self) -> f32 {
        if self.verify_total_bytes == 0 {
            if self.phase == Phase::Verifying { 0.0 } else { 1.0 }
        } else {
            (self.verify_done_bytes as f64 / self.verify_total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }
}

pub struct Shared {
    pub state: Mutex<State>,
    /// Scelta live della casella "Verifica checksum dopo la copia": viene letta
    /// dal motore al termine della copia, così l'utente può spuntarla/toglierla
    /// mentre la copia è in corso.
    pub checksum_enabled: AtomicBool,
}

impl Shared {
    fn update(&self, f: impl FnOnce(&mut State)) {
        if let Ok(mut st) = self.state.lock() {
            f(&mut st);
        }
    }
}

/// Opzioni di esecuzione di un trasferimento.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub mode: OperationMode,
    pub checksum: bool,
    /// `Ask` solo con interfaccia grafica; da riga di comando usare Overwrite o Skip.
    pub on_conflict: ConflictPolicy,
    pub threads: u32,
    pub retries: u32,
    pub wait_secs: u32,
    pub unbuffered: bool,
    /// 0 = automatico.
    pub verify_threads: u32,
    /// Cartella in cui creare i log delle operazioni.
    pub log_root: PathBuf,
}

impl RunOptions {
    pub fn from_settings(mode: OperationMode, settings: &crate::settings::Settings) -> Self {
        Self {
            mode,
            checksum: settings.checksum_for_gui(),
            on_conflict: ConflictPolicy::Ask,
            threads: settings.threads,
            retries: settings.retries,
            wait_secs: settings.retry_wait_secs,
            unbuffered: settings.unbuffered_io,
            verify_threads: settings.verify_threads,
            log_root: crate::settings::logs_dir(),
        }
    }
}

/// Handle verso un trasferimento in corso o concluso.
pub struct TransferHandle {
    pub shared: Arc<Shared>,
    pub gate: Arc<Gate>,
    decision: Arc<DecisionSlot>,
    join: Option<JoinHandle<()>>,
}

impl TransferHandle {
    pub fn spawn(sources: Vec<PathBuf>, dest_root: PathBuf, options: RunOptions) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new(
                options.mode,
                options.checksum,
                dest_root.clone(),
                sources.len(),
            )),
            checksum_enabled: AtomicBool::new(options.checksum),
        });
        let gate = Arc::new(Gate::new());
        let decision = Arc::new(DecisionSlot::new());
        let worker_shared = shared.clone();
        let worker_gate = gate.clone();
        let worker_decision = decision.clone();
        let join = std::thread::Builder::new()
            .name("robotransfer-engine".into())
            .spawn(move || {
                worker(worker_shared, worker_gate, worker_decision, sources, dest_root, options);
            })
            .ok();
        Self {
            shared,
            gate,
            decision,
            join,
        }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.shared.state.lock().unwrap()
    }

    /// Mette in pausa o riprende (solo durante copia o verifica).
    pub fn toggle_pause(&self) {
        let phase = self.state().phase;
        if !matches!(phase, Phase::Copying | Phase::Verifying) {
            return;
        }
        let paused = self.gate.toggle_paused();
        if let Ok(mut st) = self.shared.state.lock() {
            st.paused = paused;
        }
        self.gate.wake_all();
    }

    /// Cambia la scelta "verifica checksum dopo la copia" finché la copia non è conclusa.
    pub fn set_checksum(&self, enabled: bool) {
        let phase = self.state().phase;
        if !matches!(
            phase,
            Phase::Preparing | Phase::Conflict | Phase::Copying
        ) {
            return;
        }
        self.shared
            .checksum_enabled
            .store(enabled, AtomicOrdering::SeqCst);
        if let Ok(mut st) = self.shared.state.lock() {
            st.checksum = enabled;
        }
    }

    /// Annulla il trasferimento (o chiude la richiesta sui conflitti).
    pub fn cancel(&self) {
        self.decision.set(ConflictDecision::Cancel);
        self.gate.cancel();
        if let Ok(mut st) = self.shared.state.lock() {
            st.paused = false;
        }
        self.gate.wake_all();
    }

    /// Risponde alla richiesta sui conflitti.
    pub fn decide_conflict(&self, decision: ConflictDecision) {
        match decision {
            ConflictDecision::Cancel => self.cancel(),
            other => {
                self.decision.set(other);
                self.gate.wake_all();
            }
        }
    }

    /// Attende la conclusione del thread motore e restituisce lo stato finale.
    pub fn wait(mut self) -> State {
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        let st = self.shared.state.lock().unwrap().clone();
        st
    }
}

/// Codice di uscita per la modalità riga di comando.
pub fn exit_code_for(state: &State) -> i32 {
    match state.phase {
        Phase::Done => 0,
        Phase::Cancelled => 2,
        Phase::Failed if !state.verify_failures.is_empty() => 4,
        Phase::Failed => 1,
        _ => 3,
    }
}

// ---------------------------------------------------------------------------
// Campionamento velocità
// ---------------------------------------------------------------------------

struct SpeedTracker {
    samples: Vec<SpeedPoint>,
    phase_t: f64,
    last_sample_t: f64,
    last_sample_bytes: u64,
    peak: f64,
    speed: f64,
}

impl SpeedTracker {
    const SAMPLE_DT: f64 = 0.25;
    const MAX_SAMPLES: usize = 240;

    fn new() -> Self {
        Self {
            samples: Vec::new(),
            phase_t: 0.0,
            last_sample_t: 0.0,
            last_sample_bytes: 0,
            peak: 0.0,
            speed: 0.0,
        }
    }

    fn push_sample(&mut self, done: u64, total: u64, state: &mut State) {
        let dt = (self.phase_t - self.last_sample_t).max(1e-6);
        let delta = done.saturating_sub(self.last_sample_bytes);
        self.speed = delta as f64 / dt;
        self.peak = self.peak.max(self.speed);
        self.samples.push(SpeedPoint {
            t: self.phase_t,
            bps: self.speed,
        });
        if self.samples.len() > Self::MAX_SAMPLES {
            let excess = self.samples.len() - Self::MAX_SAMPLES;
            self.samples.drain(..excess);
        }
        self.last_sample_t = self.phase_t;
        self.last_sample_bytes = done;
        state.speed_bps = self.speed;
        state.speed_peak_bps = self.peak;
        state.samples = self.samples.clone();
        let tail = &self.samples[self.samples.len().saturating_sub(8)..];
        let avg = if tail.is_empty() {
            0.0
        } else {
            tail.iter().map(|p| p.bps).sum::<f64>() / tail.len() as f64
        };
        state.eta_secs = if avg > 1.0 && done < total {
            Some((total - done) as f64 / avg)
        } else if done >= total && total > 0 {
            Some(0.0)
        } else {
            None
        };
    }

    fn tick(&mut self, dt_active: f64, done: u64, total: u64, state: &mut State) {
        self.phase_t += dt_active;
        if self.phase_t - self.last_sample_t >= Self::SAMPLE_DT {
            self.push_sample(done, total, state);
        }
        state.timeline_t = self.phase_t;
    }

    fn finish(&mut self, done: u64, total: u64, state: &mut State) {
        if self.phase_t - self.last_sample_t > 0.05 {
            self.push_sample(done, total.max(done), state);
        }
        state.timeline_t = self.phase_t;
        state.eta_secs = None;
    }
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

fn write_report(path: &Path, lines: &[String]) -> bool {
    fs::write(path, format!("\u{feff}{}", lines.join("\r\n"))).is_ok()
}

fn display_current(src: &Path, job: &PlanJob) -> String {
    match &job.kind {
        JobKind::Tree => src
            .strip_prefix(&job.src_dir)
            .map(|r| r.display().to_string())
            .unwrap_or_else(|_| {
                src.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| src.display().to_string())
            }),
        JobKind::Files { .. } | JobKind::Rename { .. } => src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| src.display().to_string()),
    }
}

fn collect_started_keys(log_path: &Path) -> HashSet<String> {
    read_source_paths(log_path)
        .into_iter()
        .map(|p| plan::path_key(&p))
        .collect()
}

fn worker(
    shared: Arc<Shared>,
    gate: Arc<Gate>,
    decision: Arc<DecisionSlot>,
    sources: Vec<PathBuf>,
    dest_root: PathBuf,
    options: RunOptions,
) {
    crate::settings::cleanup_expired_logs();
    let (stamp, human) = native::local_timestamp();
    let run_dir = options
        .log_root
        .join(format!("run-{stamp}-{}", std::process::id()));
    let _ = fs::create_dir_all(&run_dir);
    let report_path = run_dir.join("report.txt");

    let mut report: Vec<String> = Vec::new();
    report.push(trf!(
        "RoboTransfer {} - Rapporto trasferimento",
        "RoboTransfer {} - Transfer report",
        env!("CARGO_PKG_VERSION")
    ));
    report.push(trf!("Data: {human}", "Date: {human}"));
    report.push(format!(
        "{}: {}",
        tr!("Operazione", "Operation"),
        options.mode.verb()
    ));
    report.push(format!(
        "{}: {}",
        tr!("Destinazione", "Destination"),
        dest_root.display()
    ));
    report.push(tr!("Origini:", "Sources:").into());
    for s in &sources {
        report.push(format!("  - {}", s.display()));
    }
    report.push(trf!(
        "Thread Robocopy: {} | Tentativi: {} | Attesa: {}s | I/O non bufferizzato: {}",
        "Robocopy threads: {} | Retries: {} | Wait: {}s | Unbuffered I/O: {}",
        options.threads.clamp(1, 128),
        options.retries,
        options.wait_secs,
        if options.unbuffered {
            tr!("si", "yes")
        } else {
            tr!("no", "no")
        }
    ));

    shared.update(|st| {
        st.run_dir = Some(run_dir.clone());
        st.report_path = Some(report_path.clone());
    });

    // Chiusura ordinata con scrittura del rapporto.
    #[allow(clippy::too_many_arguments)]
    fn conclude(
        shared: &Shared,
        gate: &Gate,
        report_path: &Path,
        report: &[String],
        phase: Phase,
        message: String,
        warning: Option<String>,
    ) {
        let written = write_report(report_path, report);
        shared.update(|st| {
            st.phase = phase;
            st.message = message;
            st.warning = warning;
            st.paused = false;
            st.eta_secs = None;
            st.current_file.clear();
            st.report_path = if written {
                Some(report_path.to_path_buf())
            } else {
                None
            };
        });
        // Nel caso in cui il trasferimento sia stato annullato, sblocca eventuali attese.
        if phase == Phase::Cancelled {
            gate.cancel();
        }
    }

    // La cartella di destinazione deve esistere (per la GUI esiste già; da CLI può essere creata).
    if !dest_root.is_dir() {
        if let Err(e) = fs::create_dir_all(&dest_root) {
            let msg = trf!(
                "Impossibile creare la cartella di destinazione:\n{}\n({})",
                "Cannot create the destination folder:\n{}\n({})",
                dest_root.display(),
                e
            );
            report.push(trf!("Esito: ERRORE - {msg}", "Result: ERROR - {msg}"));
            conclude(&shared, &gate, &report_path, &report, Phase::Failed, msg, None);
            return;
        }
    }

    // ------------------------------------------------------------------
    // 1. Analisi
    // ------------------------------------------------------------------
    let scan_shared = shared.clone();
    let plan_result = build_plan_with_progress(&sources, &dest_root, move |files, bytes| {
        scan_shared.update(|st| {
            st.scan_files = files;
            st.scan_bytes = bytes;
        });
    });

    let mut plan: Plan = match plan_result {
        Ok(p) => p,
        Err(e) => {
            report.push(trf!("Esito: ERRORE - {e}", "Result: ERROR - {e}"));
            conclude(&shared, &gate, &report_path, &report, Phase::Failed, e, None);
            return;
        }
    };

    if gate.is_cancelled() {
        report.push(
            tr!(
                "Esito: ANNULLATO - annullato durante l'analisi.",
                "Result: CANCELLED - cancelled during analysis."
            )
            .into(),
        );
        conclude(
            &shared,
            &gate,
            &report_path,
            &report,
            Phase::Cancelled,
            tr!("Operazione annullata.", "Operation cancelled.").into(),
            None,
        );
        return;
    }

    let conflicts = plan.conflicts();
    let self_conflicts = plan.self_conflicts();
    report.push(trf!(
        "File analizzati: {} | Cartelle di origine: {} | Da copiare: {} | Gia identici: {} | Conflitti: {} | Reparse point saltati: {}",
        "Files analyzed: {} | Source folders: {} | To copy: {} | Already identical: {} | Conflicts: {} | Reparse points skipped: {}",
        plan.entries.len(),
        plan.roots.iter().filter(|r| r.is_dir).count(),
        plan.entries.iter().filter(|e| e.dest_state != DestState::Same).count(),
        plan.entries.iter().filter(|e| e.dest_state == DestState::Same).count(),
        conflicts,
        plan.skipped_reparse
    ));
    if self_conflicts > 0 {
        report.push(trf!(
            "Elementi già nella stessa cartella: {self_conflicts}",
            "Items already in the same folder: {self_conflicts}"
        ));
    }

    // ------------------------------------------------------------------
    // 2. Conflitti
    // ------------------------------------------------------------------
    let mut policy = options.on_conflict;
    if conflicts > 0 && policy == ConflictPolicy::Ask {
        shared.update(|st| {
            st.phase = Phase::Conflict;
            st.conflicts = conflicts;
            st.self_conflict = false;
        });
        let choice = decision.wait(&gate);
        match choice {
            Some(ConflictDecision::Overwrite) => policy = ConflictPolicy::Overwrite,
            Some(ConflictDecision::Skip) => policy = ConflictPolicy::Skip,
            _ => {
                gate.cancel();
                report.push(
                    tr!(
                        "Esito: ANNULLATO - annullato durante la richiesta sui file esistenti.",
                        "Result: CANCELLED - cancelled while asking about existing files."
                    )
                    .into(),
                );
                conclude(
                    &shared,
                    &gate,
                    &report_path,
                    &report,
                    Phase::Cancelled,
                    tr!(
                        "Operazione annullata. Nessun file è stato modificato.",
                        "Operation cancelled. No files were modified."
                    )
                    .into(),
                    None,
                );
                return;
            }
        }
        decision.reset();
        shared.update(|st| {
            st.phase = Phase::Preparing;
            st.conflicts = 0;
            st.self_conflict = false;
        });
    }
    plan.apply_policy(policy);

    // Elementi già nella stessa cartella di origine: sovrascrivere (nessuna
    // modifica, il file è lo stesso), copiare con un nuovo nome o annullare.
    if self_conflicts > 0 && options.on_conflict == ConflictPolicy::Ask {
        shared.update(|st| {
            st.phase = Phase::Conflict;
            st.conflicts = self_conflicts;
            st.self_conflict = true;
        });
        let choice = decision.wait(&gate);
        match choice {
            Some(ConflictDecision::Rename) => {
                plan.apply_self_rename(tr!(" - Copia", " - Copy"));
                report.push(
                    tr!(
                        "Elementi nella stessa cartella: copiati con un nuovo nome.",
                        "Items in the same folder: copied with a new name."
                    )
                    .into(),
                );
            }
            Some(ConflictDecision::Overwrite) | Some(ConflictDecision::Skip) => {
                report.push(
                    tr!(
                        "Elementi già nella stessa cartella: lasciati come sono.",
                        "Items already in the same folder: left unchanged."
                    )
                    .into(),
                );
            }
            _ => {
                gate.cancel();
                report.push(
                    tr!(
                        "Esito: ANNULLATO - annullato durante la richiesta sui file esistenti.",
                        "Result: CANCELLED - cancelled while asking about existing files."
                    )
                    .into(),
                );
                conclude(
                    &shared,
                    &gate,
                    &report_path,
                    &report,
                    Phase::Cancelled,
                    tr!(
                        "Operazione annullata. Nessun file è stato modificato.",
                        "Operation cancelled. No files were modified."
                    )
                    .into(),
                    None,
                );
                return;
            }
        }
        decision.reset();
        shared.update(|st| {
            st.phase = Phase::Preparing;
            st.conflicts = 0;
            st.self_conflict = false;
        });
    }
    let policy_label = match policy {
        ConflictPolicy::Overwrite => tr!("sovrascrivi esistenti", "overwrite existing"),
        ConflictPolicy::Skip => tr!("salta esistenti", "skip existing"),
        ConflictPolicy::Ask => tr!("predefinita", "default"),
    };
    report.push(trf!("Politica conflitti: {policy_label}", "Conflict policy: {policy_label}"));

    let total_files = plan.included_files();
    let total_bytes = plan.bytes_to_copy();
    let skipped_same = plan.skipped_same();
    let skipped_conflict = plan.skipped_conflicts();

    // ------------------------------------------------------------------
    // 3. Copia con Robocopy
    // ------------------------------------------------------------------
    shared.update(|st| {
        st.phase = Phase::Copying;
        st.total_files = total_files;
        st.total_bytes = total_bytes;
        st.done_bytes = 0;
        st.skipped_same = skipped_same;
        st.skipped_conflict = skipped_conflict;
        st.skipped_reparse = plan.skipped_reparse;
        st.samples.clear();
        st.speed_bps = 0.0;
        st.speed_peak_bps = 0.0;
        st.eta_secs = None;
        st.paused = false;
        st.timeline_t = 0.0;
        st.current_file.clear();
    });

    let flags = RobocopyFlags {
        threads: options.threads.clamp(1, 128),
        retries: options.retries,
        wait_secs: options.wait_secs.max(1),
        unbuffered: options.unbuffered,
        skip_existing: policy == ConflictPolicy::Skip,
    };

    // Un job di soli file senza byte da copiare viene saltato; i job cartella
    // vengono sempre eseguiti (creano anche le cartelle vuote).
    let job_selection: Vec<usize> = plan
        .jobs
        .iter()
        .enumerate()
        .filter(|(_, j)| match &j.kind {
            JobKind::Tree => {
                // Cartella già nella stessa posizione e lasciata com'è: nulla da fare.
                let self_untouched = plan::path_key(&j.src_dir) == plan::path_key(&j.dst_dir)
                    && !j
                        .entries
                        .iter()
                        .any(|&i| plan.entries.get(i).is_some_and(|e| e.included));
                !self_untouched
            }
            JobKind::Files { .. } => plan.job_to_copy_bytes(j) > 0,
            JobKind::Rename { .. } => true,
        })
        .map(|(i, _)| i)
        .collect();

    let mut tracker = SpeedTracker::new();
    let elapsed_base = Duration::ZERO;
    let mut phase_active = 0.0f64;
    let mut total_active = Duration::ZERO;
    let mut base_done = 0u64;
    let mut cancelled = false;
    let mut job_failure: Option<String> = None;
    let mut cleanup_removed = 0usize;

    'jobs: for (job_no, &job_idx) in job_selection.iter().enumerate() {
        if gate.wait_if_paused() {
            cancelled = true;
            break;
        }
        let job = &plan.jobs[job_idx];
        let job_bytes = plan.job_to_copy_bytes(job);

        // File copiato con un nuovo nome nella stessa cartella: Robocopy non
        // può cambiare il nome, quindi la copia la fa direttamente il motore.
        if let JobKind::Rename { src, dst } = &job.kind {
            report.push(String::new());
            report.push(trf!(
                "--- Job {}/{}: {} ---",
                "--- Job {}/{}: {} ---",
                job_no + 1,
                job_selection.len(),
                job.label
            ));
            report.push(trf!(
                "Copia con nuovo nome: {} -> {}",
                "Copy with new name: {} -> {}",
                src.display(),
                dst.display()
            ));
            shared.update(|st| st.current_file = display_current(src, job));
            let mut copied = 0u64;
            match (fs::File::open(src), fs::File::create(dst)) {
                (Ok(mut input), Ok(mut output)) => {
                    let mut buf = vec![0u8; 1024 * 1024];
                    let mut last_update = Instant::now();
                    loop {
                        if gate.wait_if_paused() {
                            cancelled = true;
                            break;
                        }
                        match input.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if let Err(e) = output.write_all(&buf[..n]) {
                                    job_failure = Some(trf!(
                                        "Errore di scrittura su {}: {e}",
                                        "Write error on {}: {e}",
                                        dst.display()
                                    ));
                                    break;
                                }
                                copied += n as u64;
                                let done = base_done.saturating_add(copied).min(total_bytes);
                                let now = Instant::now();
                                let dt = now.duration_since(last_update);
                                last_update = now;
                                let dt_active = if gate.is_paused() {
                                    0.0
                                } else {
                                    phase_active += dt.as_secs_f64();
                                    dt.as_secs_f64()
                                };
                                let mut st = shared.state.lock().unwrap();
                                tracker.tick(dt_active, done, total_bytes, &mut st);
                                st.done_bytes = done;
                                st.elapsed = elapsed_base + Duration::from_secs_f64(phase_active);
                                st.paused = gate.is_paused();
                            }
                            Err(e) => {
                                job_failure = Some(trf!(
                                    "Errore di lettura da {}: {e}",
                                    "Read error from {}: {e}",
                                    src.display()
                                ));
                                break;
                            }
                        }
                    }
                    let complete = job_failure.is_none() && !cancelled;
                    if complete {
                        if let Ok(meta) = fs::metadata(src) {
                            if let Ok(mtime) = meta.modified() {
                                let _ = output.set_modified(mtime);
                            }
                        }
                        let _ = output.flush();
                    }
                    drop(output);
                    drop(input);
                    if complete {
                        report.push(trf!(
                            "File copiato con il nuovo nome: {} ({} byte).",
                            "File copied with the new name: {} ({} bytes).",
                            dst.display(),
                            copied
                        ));
                        base_done = base_done.saturating_add(job_bytes).min(total_bytes);
                        shared.update(|st| st.done_bytes = base_done);
                    } else {
                        let _ = fs::remove_file(dst);
                    }
                }
                (Err(e), _) => {
                    job_failure = Some(trf!(
                        "Impossibile aprire il file di origine: {} ({e})",
                        "Cannot open the source file: {} ({e})",
                        src.display()
                    ));
                }
                (_, Err(e)) => {
                    job_failure = Some(trf!(
                        "Impossibile creare il file copiato: {} ({e})",
                        "Cannot create the copied file: {} ({e})",
                        dst.display()
                    ));
                }
            }
            if cancelled || job_failure.is_some() {
                break 'jobs;
            }
            continue 'jobs;
        }

        let log_path = run_dir.join(format!("robocopy-{:02}.log", job_no + 1));
        let mut cmd = robocopy::build_command(job, &log_path, &flags);
        report.push(String::new());
        report.push(trf!(
            "--- Job {}/{}: {} ---",
            "--- Job {}/{}: {} ---",
            job_no + 1,
            job_selection.len(),
            job.label
        ));
        report.push(trf!(
            "Comando: {}",
            "Command: {}",
            robocopy::command_line_preview(job, &log_path, &flags)
        ));

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                job_failure = Some(trf!("Impossibile avviare Robocopy: {e}", "Cannot start Robocopy: {e}"));
                break;
            }
        };
        let handle = child.as_raw_handle();
        let mut tail = LogTail::new(&log_path);
        let mut suspended = false;
        let mut last_instant = Instant::now();
        let mut exit_status = None;
        let mut interrupted = false;

        loop {
            let now = Instant::now();
            let dt = now.duration_since(last_instant);
            last_instant = now;

            if gate.is_cancelled() {
                if suspended {
                    let _ = native::resume_process(handle);
                }
                let _ = child.kill();
                let _ = child.wait();
                interrupted = true;
                cancelled = true;
                break;
            }

            let want_pause = gate.is_paused();
            if want_pause != suspended {
                let ok = if want_pause {
                    native::suspend_process(handle)
                } else {
                    native::resume_process(handle)
                };
                if ok {
                    suspended = want_pause;
                }
            }

            for line in tail.poll() {
                if let Some((_size, src_path)) = parse_file_line(&line) {
                    let shown = display_current(&src_path, job);
                    shared.update(|st| st.current_file = shown);
                }
            }
            // Robocopy scrive ogni voce come "\r\n<testo>": l'ultima riga non ha ancora
            // un ritorno a capo finale ma è già completa (file appena avviato).
            if let Some(pending) = tail.pending_line() {
                if let Some((_size, src_path)) = parse_file_line(&pending) {
                    let shown = display_current(&src_path, job);
                    shared.update(|st| st.current_file = shown);
                }
            }

            let io_read = native::io_counters(handle)
                .map(|c| c.read_transfer_count)
                .unwrap_or(0);
            let done = base_done
                .saturating_add(io_read.min(job_bytes))
                .min(total_bytes);
            let dt_active = if want_pause {
                0.0
            } else {
                phase_active += dt.as_secs_f64();
                dt.as_secs_f64()
            };
            {
                let mut st = shared.state.lock().unwrap();
                tracker.tick(dt_active, done, total_bytes, &mut st);
                st.done_bytes = done;
                st.elapsed = elapsed_base + Duration::from_secs_f64(phase_active);
                st.paused = gate.is_paused();
            }

            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_status = Some(status);
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    job_failure = Some(trf!("Errore nel monitoraggio di Robocopy: {e}", "Error monitoring Robocopy: {e}"));
                    interrupted = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(70));
        }

        if interrupted {
            // Il processo è già terminato: leggiamo il log per sapere quali file
            // erano stati avviati e rimuovere solo le copie incomplete.
            let started = collect_started_keys(&log_path);
            let (removed, errs) = plan.remove_partial_copies(&started);
            cleanup_removed += removed;
            report.push(trf!(
                "Job interrotto. Pulizia copie parziali: {removed} rimosse, {} errori.",
                "Job interrupted. Partial copy cleanup: {removed} removed, {} errors.",
                errs.len()
            ));
            for e in errs {
                report.push(format!("  ! {e}"));
            }
            break 'jobs;
        }

        if let Some(status) = exit_status {
            let raw = status.code().unwrap_or(-1) as u32;
            report.push(trf!(
                "Codice di uscita Robocopy: {raw} ({})",
                "Robocopy exit code: {raw} ({})",
                robocopy::describe_exit(raw)
            ));
            if raw >= 8 {
                let started = collect_started_keys(&log_path);
                let (removed, errs) = plan.remove_partial_copies(&started);
                cleanup_removed += removed;
                report.push(trf!(
                    "Pulizia copie parziali: {removed} rimosse, {} errori.",
                    "Partial copy cleanup: {removed} removed, {} errors.",
                    errs.len()
                ));
                for e in errs {
                    report.push(format!("  ! {e}"));
                }
                job_failure = Some(trf!(
                    "Robocopy non è riuscito a copiare tutti i file (codice {raw}). I file già copiati sono stati mantenuti; le copie incomplete sono state rimosse.",
                    "Robocopy could not copy all files (code {raw}). Files already copied were kept; incomplete copies were removed."
                ));
                break 'jobs;
            }
        } else {
            job_failure = Some(tr!("Robocopy terminato in modo imprevisto.", "Robocopy ended unexpectedly.").into());
            break 'jobs;
        }

        base_done = base_done.saturating_add(job_bytes).min(total_bytes);
        shared.update(|st| st.done_bytes = base_done);
    }

    let copy_active_secs = phase_active;
    total_active += Duration::from_secs_f64(phase_active);

    if cancelled || job_failure.is_some() {
        let cleanup_note = if cleanup_removed == 1 {
            tr!(" 1 copia incompleta rimossa.", " 1 incomplete copy removed.").to_string()
        } else if cleanup_removed > 1 {
            trf!(
                " {cleanup_removed} copie incomplete rimosse.",
                " {cleanup_removed} incomplete copies removed."
            )
        } else {
            String::new()
        };
        if cancelled {
            let msg = trf!(
                "Operazione annullata. I file già copiati sono stati mantenuti; le copie incomplete sono state rimosse.{cleanup_note}",
                "Operation cancelled. Files already copied were kept; incomplete copies were removed.{cleanup_note}"
            );
            report.push(String::new());
            report.push(trf!("Esito: ANNULLATO - {msg}", "Result: CANCELLED - {msg}"));
            shared.update(|st| {
                st.cleanup_removed = cleanup_removed;
                st.elapsed = total_active;
            });
            conclude(&shared, &gate, &report_path, &report, Phase::Cancelled, msg, None);
            return;
        }
        let base = job_failure.unwrap_or_else(|| tr!("Errore durante la copia.", "Error during copy.").into());
        let msg = format!("{base}{cleanup_note}");
        report.push(String::new());
        report.push(trf!("Esito: ERRORE - {msg}", "Result: ERROR - {msg}"));
        shared.update(|st| {
            st.cleanup_removed = cleanup_removed;
            st.elapsed = total_active;
        });
        conclude(&shared, &gate, &report_path, &report, Phase::Failed, msg, None);
        return;
    }

    // Copia completata.
    {
        let mut st = shared.state.lock().unwrap();
        st.done_bytes = total_bytes;
        tracker.finish(total_bytes, total_bytes.max(total_bytes), &mut st);
        st.elapsed = total_active;
        st.current_file.clear();
    }
    report.push(trf!(
        "Copia completata: {total_files} file inclusi ({skipped_same} gia identici saltati, {skipped_conflict} conflitti saltati), {} da copiare in {} di attivita.",
        "Copy completed: {total_files} files included ({skipped_same} already identical skipped, {skipped_conflict} conflicts skipped), {} to copy in {} of activity.",
        fmt_bytes(total_bytes as f64),
        fmt_duration(copy_active_secs)
    ));

    if gate.is_cancelled() {
        let msg = tr!(
            "Operazione annullata dopo il completamento della copia. I file copiati restano in destinazione; l'origine non è stata modificata.",
            "Operation cancelled after the copy completed. The copied files remain in the destination; the source was not modified."
        )
        .to_string();
        report.push(trf!("Esito: ANNULLATO - {msg}", "Result: CANCELLED - {msg}"));
        conclude(&shared, &gate, &report_path, &report, Phase::Cancelled, msg, None);
        return;
    }

    // La scelta della casella checksum viene letta solo ora: l'utente può
    // spuntarla o toglierla per tutta la durata della copia.
    let checksum = shared.checksum_enabled.load(AtomicOrdering::SeqCst);
    shared.update(|st| st.checksum = checksum);

    // ------------------------------------------------------------------
    // 4. Verifica BLAKE3
    // ------------------------------------------------------------------
    report.push(trf!(
        "Verifica checksum BLAKE3 dopo la copia: {}",
        "Post-copy BLAKE3 checksum verification: {}",
        if checksum {
            tr!("si", "yes")
        } else {
            tr!("no", "no")
        }
    ));
    if checksum {
        let items: Vec<VerifyItem> = plan
            .entries
            .iter()
            .filter(|e| e.included)
            .map(|e| VerifyItem {
                src: e.src.clone(),
                dst: e.dst.clone(),
            })
            .collect();
        let verify_total_bytes = plan.verify_total_bytes();
        let verify_total_files = items.len();
        let progress = Arc::new(VerifyProgress::new(verify_total_bytes, verify_total_files));

        shared.update(|st| {
            st.phase = Phase::Verifying;
            st.verify_total_files = verify_total_files;
            st.verify_total_bytes = verify_total_bytes;
            st.verify_done_files = 0;
            st.verify_done_bytes = 0;
            st.samples.clear();
            st.speed_bps = 0.0;
            st.speed_peak_bps = 0.0;
            st.eta_secs = None;
            st.timeline_t = 0.0;
            st.paused = gate.is_paused();
        });
        report.push(String::new());
        report.push(trf!(
            "--- Verifica integrita BLAKE3: {verify_total_files} file, {} da leggere (origine + destinazione) ---",
            "--- BLAKE3 integrity verification: {verify_total_files} files, {} to read (source + destination) ---",
            fmt_bytes(verify_total_bytes as f64)
        ));

        let stop = Arc::new(AtomicBool::new(false));
        let monitor = {
            let shared = shared.clone();
            let gate = gate.clone();
            let progress = progress.clone();
            let stop = stop.clone();
            let elapsed_base_verify = total_active;
            std::thread::Builder::new()
                .name("robotransfer-verify-monitor".into())
                .spawn(move || -> f64 {
                    let mut tracker = SpeedTracker::new();
                    let mut last_instant = Instant::now();
                    let mut verify_active = 0.0f64;
                    loop {
                        let now = Instant::now();
                        let dt = now.duration_since(last_instant).as_secs_f64();
                        last_instant = now;
                        let paused = gate.is_paused();
                        let bytes = progress.bytes_clamped();
                        let files = progress.files_clamped();
                        let dt_active = if paused {
                            0.0
                        } else {
                            verify_active += dt;
                            dt
                        };
                        let stopping = stop.load(AtomicOrdering::Relaxed);
                        if let Ok(mut st) = shared.state.lock() {
                            tracker.tick(dt_active, bytes, verify_total_bytes, &mut st);
                            st.verify_done_bytes = bytes;
                            st.verify_done_files = files;
                            st.elapsed = elapsed_base_verify + Duration::from_secs_f64(verify_active);
                            st.paused = gate.is_paused();
                            if stopping {
                                tracker.finish(bytes, verify_total_bytes, &mut st);
                            }
                        }
                        if stopping {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(80));
                    }
                    verify_active
                })
                .ok()
        };

        let outcome = verify::verify(&items, &gate, &progress, options.verify_threads as usize);
        stop.store(true, AtomicOrdering::Relaxed);
        let verify_active = monitor
            .and_then(|m| m.join().ok())
            .unwrap_or(0.0);
        total_active += Duration::from_secs_f64(verify_active);

        let done_bytes_final = progress.bytes_clamped();
        let done_files_final = progress.files_clamped();
        report.push(trf!(
            "File verificati: {done_files_final}/{verify_total_files} | Byte letti: {} | Fallimenti: {}",
            "Files verified: {done_files_final}/{verify_total_files} | Bytes read: {} | Failures: {}",
            fmt_bytes(done_bytes_final as f64),
            outcome.failures.len()
        ));

        shared.update(|st| {
            st.verify_done_bytes = done_bytes_final;
            st.verify_done_files = done_files_final;
            st.elapsed = total_active;
        });

        if outcome.aborted || gate.is_cancelled() {
            let msg = tr!(
                "Operazione annullata durante la verifica. Le copie complete restano in destinazione; l'origine non è stata modificata.",
                "Operation cancelled during verification. Complete copies remain in the destination; the source was not modified."
            )
            .to_string();
            report.push(String::new());
            report.push(trf!("Esito: ANNULLATO - {msg}", "Result: CANCELLED - {msg}"));
            conclude(&shared, &gate, &report_path, &report, Phase::Cancelled, msg, None);
            return;
        }

        if !outcome.failures.is_empty() {
            for f in &outcome.failures {
                report.push(format!("  MISMATCH: {} - {}", f.path.display(), f.reason));
            }
            let mut msg = trf!(
                "Verifica checksum non riuscita: {} file non corrispondono o non sono leggibili.",
                "Checksum verification failed: {} files do not match or cannot be read.",
                outcome.failures.len()
            );
            if options.mode == OperationMode::Move {
                msg.push_str(tr!(
                    " L'origine non è stata modificata.",
                    " The source was not modified."
                ));
            }
            report.push(String::new());
            report.push(trf!("Esito: ERRORE - {msg}", "Result: ERROR - {msg}"));
            shared.update(|st| {
                st.verify_failures = outcome.failures.clone();
                st.elapsed = total_active;
            });
            conclude(&shared, &gate, &report_path, &report, Phase::Failed, msg, None);
            return;
        }

        shared.update(|st| {
            st.verify_done_bytes = verify_total_bytes;
            st.verify_done_files = verify_total_files;
            st.verify_failures.clear();
        });
        report.push(trf!(
            "Verifica BLAKE3 superata: tutti i {verify_total_files} file coincidono (origine = destinazione).",
            "BLAKE3 verification passed: all {verify_total_files} files match (source = destination)."
        ));
    }

    // ------------------------------------------------------------------
    // 5. Spostamento: rimozione dell'origine
    // ------------------------------------------------------------------
    let mut warning: Option<String> = None;
    if options.mode == OperationMode::Move {
        if gate.wait_if_paused() {
            let msg = tr!(
                "Operazione annullata prima della rimozione dell'origine. Le copie in destinazione sono complete; l'origine non è stata modificata.",
                "Operation cancelled before removing the source. The copies in the destination are complete; the source was not modified."
            )
            .to_string();
            report.push(String::new());
            report.push(trf!("Esito: ANNULLATO - {msg}", "Result: CANCELLED - {msg}"));
            conclude(&shared, &gate, &report_path, &report, Phase::Cancelled, msg, None);
            return;
        }

        shared.update(|st| {
            st.phase = Phase::RemovingSources;
            st.paused = false;
            st.eta_secs = None;
            st.current_file.clear();
            st.samples.clear();
            st.speed_bps = 0.0;
            st.speed_peak_bps = 0.0;
            st.timeline_t = 0.0;
        });
        let remove_start = Instant::now();
        let mut deleted_files = 0usize;
        let mut del_errors: Vec<String> = Vec::new();
        let mut interrupted = false;

        for e in plan.entries.iter().filter(|e| e.included) {
            if gate.is_cancelled() {
                interrupted = true;
                break;
            }
            match fs::remove_file(&e.src) {
                Ok(()) => deleted_files += 1,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => del_errors.push(format!("{}: {err}", e.src.display())),
            }
        }
        if !interrupted {
            // Le cartelle vengono rimosse solo se vuote (dal basso verso l'alto):
            // eventuali file saltati per conflitto restano al loro posto.
            'dirs: for root in &plan.roots {
                if !root.is_dir {
                    continue;
                }
                for dir in root.dirs.iter().rev() {
                    if gate.is_cancelled() {
                        interrupted = true;
                        break 'dirs;
                    }
                    match fs::remove_dir(dir) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(_) => { /* cartella non vuota (file saltati) o non rimovibile */ }
                    }
                }
            }
        }
        total_active += remove_start.elapsed();
        shared.update(|st| {
            st.moved_files = deleted_files;
            st.elapsed = total_active;
        });
        report.push(String::new());
        report.push(trf!(
            "Spostamento: {deleted_files} file di origine rimossi, {} errori.",
            "Move: {deleted_files} source files removed, {} errors.",
            del_errors.len()
        ));
        for e in &del_errors {
            report.push(format!("  ! {e}"));
        }

        if interrupted {
            let msg = trf!(
                "Copia completata, ma la rimozione dell'origine è stata interrotta ({deleted_files} file rimossi).",
                "Copy completed, but source removal was interrupted ({deleted_files} files removed)."
            );
            report.push(String::new());
            report.push(trf!("Esito: ANNULLATO - {msg}", "Result: CANCELLED - {msg}"));
            conclude(&shared, &gate, &report_path, &report, Phase::Cancelled, msg, None);
            return;
        }
        if !del_errors.is_empty() {
            warning = Some(trf!(
                "Spostamento completato, ma {} elementi di origine non sono stati rimossi (dettagli nel registro).",
                "Move completed, but {} source items were not removed (details in the log).",
                del_errors.len()
            ));
        }
    }

    // ------------------------------------------------------------------
    // 6. Completato
    // ------------------------------------------------------------------
    let bytes_text = fmt_bytes(total_bytes as f64);
    let msg = match (options.mode, checksum) {
        (OperationMode::Copy, true) => trf!(
            "Copia completata e verificata (BLAKE3): {total_files} file, {bytes_text}.",
            "Copy completed and verified (BLAKE3): {total_files} files, {bytes_text}."
        ),
        (OperationMode::Copy, false) => trf!(
            "Copia completata: {total_files} file, {bytes_text}.",
            "Copy completed: {total_files} files, {bytes_text}."
        ),
        (OperationMode::Move, true) => trf!(
            "Spostamento completato e verificato (BLAKE3): {total_files} file, {bytes_text}.",
            "Move completed and verified (BLAKE3): {total_files} files, {bytes_text}."
        ),
        (OperationMode::Move, false) => trf!(
            "Spostamento completato: {total_files} file, {bytes_text}.",
            "Move completed: {total_files} files, {bytes_text}."
        ),
    };
    report.push(String::new());
    report.push(tr!("Esito: COMPLETATO", "Result: COMPLETED").into());
    report.push(msg.clone());
    if copy_active_secs > 0.0 && total_bytes > 0 {
        report.push(trf!(
            "Velocita media di copia: {} | Tempo attivo totale: {}",
            "Average copy speed: {} | Total active time: {}",
            fmt_speed(total_bytes as f64 / copy_active_secs),
            fmt_duration(total_active.as_secs_f64())
        ));
    }
    if checksum {
        report.push(tr!(
            "Verifica integrita: BLAKE3 superata.",
            "Integrity verification: BLAKE3 passed."
        ).into());
    }
    if let Some(w) = &warning {
        report.push(trf!("Avviso: {w}", "Warning: {w}"));
    }
    shared.update(|st| {
        st.phase = Phase::Done;
        st.speed_bps = 0.0;
        st.elapsed = total_active;
        st.paused = false;
        st.eta_secs = None;
        st.current_file.clear();
        st.message = msg;
        st.warning = warning;
    });
    let written = write_report(&report_path, &report);
    shared.update(|st| {
        st.report_path = if written {
            Some(report_path.clone())
        } else {
            None
        };
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::OperationMode;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Cartella sandbox sotto %TEMP%: tutti i test lavorano solo qui dentro.
    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "robotransfer-sandbox-{tag}-{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
            ));
            fs::create_dir_all(&p).unwrap();
            Sandbox(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn options(&self, mode: OperationMode) -> RunOptions {
            RunOptions {
                mode,
                checksum: true,
                on_conflict: ConflictPolicy::Overwrite,
                threads: 4,
                retries: 1,
                wait_secs: 1,
                unbuffered: false,
                verify_threads: 2,
                log_root: self.0.join("_logs"),
            }
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_tree(src: &Path) {
        fs::create_dir_all(src.join("Folder/Sub")).unwrap();
        fs::create_dir_all(src.join("Folder/Vuota")).unwrap();
        fs::write(src.join("Folder/a.txt"), b"contenuto A").unwrap();
        fs::write(src.join("Folder/Sub/b.bin"), vec![42u8; 200_000]).unwrap();
        fs::write(src.join("Folder/Sub/accento \u{e8}.txt"), b"unicode").unwrap();
        fs::write(src.join("solto.txt"), b"file singolo").unwrap();
    }

    #[test]
    fn copy_with_checksum_in_sandbox() {
        let sb = Sandbox::new("copy");
        let src = sb.path().join("src");
        let dst = sb.path().join("dst");
        fs::create_dir_all(&dst).unwrap();
        make_tree(&src);

        let opts = sb.options(OperationMode::Copy);
        let handle = TransferHandle::spawn(
            vec![src.join("Folder"), src.join("solto.txt")],
            dst.clone(),
            opts,
        );
        let st = handle.wait();
        assert_eq!(st.phase, Phase::Done, "messaggio: {} / {:?}", st.message, st.warning);
        assert!(st.warning.is_none());
        assert_eq!(st.verify_failures.len(), 0);
        assert_eq!(st.verify_done_files, 4);
        assert_eq!(st.total_files, 4);
        assert_eq!(st.done_bytes, st.total_bytes);
        assert_eq!(fs::read(dst.join("Folder/a.txt")).unwrap(), b"contenuto A");
        assert_eq!(fs::read(dst.join("Folder/Sub/b.bin")).unwrap().len(), 200_000);
        assert!(dst.join("Folder/Vuota").is_dir());
        assert_eq!(fs::read(dst.join("solto.txt")).unwrap(), b"file singolo");
        assert!(st.report_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(st.samples.len() >= 1);

        // Seconda esecuzione: tutti i file sono già identici.
        let handle2 = TransferHandle::spawn(
            vec![src.join("Folder"), src.join("solto.txt")],
            dst.clone(),
            sb.options(OperationMode::Copy),
        );
        let st2 = handle2.wait();
        assert_eq!(st2.phase, Phase::Done);
        assert_eq!(st2.skipped_same, 4);
        assert_eq!(st2.total_bytes, 0);
        assert_eq!(st2.verify_done_files, 4);
    }

    #[test]
    fn conflict_policy_skip_and_overwrite_in_sandbox() {
        let sb = Sandbox::new("conflict");
        let src = sb.path().join("src");
        let dst = sb.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"nuovo contenuto a").unwrap();
        fs::write(src.join("b.txt"), b"nuovo contenuto b").unwrap();
        fs::write(dst.join("a.txt"), b"vecchio").unwrap();

        let mut opts = sb.options(OperationMode::Copy);
        opts.on_conflict = ConflictPolicy::Skip;
        let st = TransferHandle::spawn(vec![src.join("a.txt"), src.join("b.txt")], dst.clone(), opts).wait();
        assert_eq!(st.phase, Phase::Done);
        assert_eq!(st.skipped_conflict, 1);
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"vecchio");
        assert_eq!(fs::read(dst.join("b.txt")).unwrap(), b"nuovo contenuto b");
        // La verifica riguarda solo i file inclusi (b.txt), non il conflitto saltato.
        assert_eq!(st.verify_done_files, 1);

        let st2 = TransferHandle::spawn(
            vec![src.join("a.txt"), src.join("b.txt")],
            dst.clone(),
            sb.options(OperationMode::Copy),
        )
        .wait();
        assert_eq!(st2.phase, Phase::Done);
        assert_eq!(st2.verify_failures.len(), 0);
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"nuovo contenuto a");
    }

    #[test]
    fn move_with_checksum_and_skip_keeps_skipped_sources_in_sandbox() {
        let sb = Sandbox::new("move");
        let src = sb.path().join("src");
        let dst = sb.path().join("dst");
        fs::create_dir_all(src.join("Folder/Sub")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("Folder/muovi.txt"), b"da spostare").unwrap();
        fs::write(src.join("Folder/Sub/altro.txt"), b"altro file").unwrap();
        fs::write(src.join("conflitto.txt"), b"contenuto nuovo").unwrap();
        fs::write(dst.join("conflitto.txt"), b"contenuto vecchio").unwrap();

        let mut opts = sb.options(OperationMode::Move);
        opts.on_conflict = ConflictPolicy::Skip;
        let st = TransferHandle::spawn(
            vec![src.join("Folder"), src.join("conflitto.txt")],
            dst.clone(),
            opts,
        )
        .wait();
        assert_eq!(st.phase, Phase::Done, "{}", st.message);
        assert_eq!(st.skipped_conflict, 1);
        // I file spostati sono in destinazione e rimossi dall'origine.
        assert_eq!(fs::read(dst.join("Folder/muovi.txt")).unwrap(), b"da spostare");
        assert_eq!(fs::read(dst.join("Folder/Sub/altro.txt")).unwrap(), b"altro file");
        assert!(!src.join("Folder").exists());
        // Il file in conflitto è rimasto nella sorgente e la destinazione non è stata toccata.
        assert_eq!(fs::read(src.join("conflitto.txt")).unwrap(), b"contenuto nuovo");
        assert_eq!(fs::read(dst.join("conflitto.txt")).unwrap(), b"contenuto vecchio");
    }

    #[test]
    fn overwrite_conflict_requires_decision_in_gui_mode() {
        let sb = Sandbox::new("ask");
        let src = sb.path().join("src");
        let dst = sb.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"nuovo").unwrap();
        fs::write(dst.join("a.txt"), b"vecchio").unwrap();

        let mut opts = sb.options(OperationMode::Copy);
        opts.on_conflict = ConflictPolicy::Ask;
        let handle = TransferHandle::spawn(vec![src.join("a.txt")], dst.clone(), opts);
        // Attende che il motore arrivi alla richiesta sui conflitti.
        let start = Instant::now();
        loop {
            let phase = handle.state().phase;
            if phase == Phase::Conflict {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "fase inattesa: {phase:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        handle.decide_conflict(ConflictDecision::Overwrite);
        let st = handle.wait();
        assert_eq!(st.phase, Phase::Done, "{}", st.message);
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"nuovo");
    }

    #[test]
    fn cancel_during_conflict_changes_nothing() {
        let sb = Sandbox::new("askcancel");
        let src = sb.path().join("src");
        let dst = sb.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"nuovo").unwrap();
        fs::write(dst.join("a.txt"), b"vecchio").unwrap();

        let mut opts = sb.options(OperationMode::Copy);
        opts.on_conflict = ConflictPolicy::Ask;
        let handle = TransferHandle::spawn(vec![src.join("a.txt")], dst.clone(), opts);
        let start = Instant::now();
        loop {
            if handle.state().phase == Phase::Conflict {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
        handle.decide_conflict(ConflictDecision::Cancel);
        let st = handle.wait();
        assert_eq!(st.phase, Phase::Cancelled);
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"vecchio");
    }

    #[test]
    fn plan_error_is_reported_as_failure() {
        let sb = Sandbox::new("error");
        let dst = sb.path().join("dst");
        fs::create_dir_all(&dst).unwrap();
        let st = TransferHandle::spawn(
            vec![sb.path().join("inesistente.txt")],
            dst,
            sb.options(OperationMode::Copy),
        )
        .wait();
        assert_eq!(st.phase, Phase::Failed);
        assert!(st.message.contains("non trovata"));
        assert_eq!(exit_code_for(&st), 1);
    }

    fn wait_self_conflict(handle: &TransferHandle) {
        let start = Instant::now();
        loop {
            let st = handle.state();
            if st.phase == Phase::Conflict {
                assert!(st.self_conflict, "atteso conflitto stessa cartella");
                return;
            }
            drop(st);
            assert!(start.elapsed() < Duration::from_secs(10), "fase inattesa");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn same_folder_copy_asks_and_renames_or_cancels() {
        let sb = Sandbox::new("samefolder");
        let dir = sb.path().join("dir");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), b"contenuto").unwrap();

        // Copia con nuovo nome: nasce «a - Copia.txt» e l'originale resta.
        let mut opts = sb.options(OperationMode::Copy);
        opts.on_conflict = ConflictPolicy::Ask;
        let handle = TransferHandle::spawn(vec![dir.join("a.txt")], dir.clone(), opts);
        wait_self_conflict(&handle);
        handle.decide_conflict(ConflictDecision::Rename);
        let st = handle.wait();
        assert_eq!(st.phase, Phase::Done, "{}", st.message);
        assert_eq!(st.verify_failures.len(), 0);
        assert_eq!(st.total_files, 1);
        assert_eq!(st.verify_done_files, 1);
        assert_eq!(fs::read(dir.join("a.txt")).unwrap(), b"contenuto");
        assert_eq!(fs::read(dir.join("a - Copia.txt")).unwrap(), b"contenuto");

        // Annulla: nessun nuovo file.
        let mut opts = sb.options(OperationMode::Copy);
        opts.on_conflict = ConflictPolicy::Ask;
        let handle = TransferHandle::spawn(vec![dir.join("a.txt")], dir.clone(), opts);
        wait_self_conflict(&handle);
        handle.decide_conflict(ConflictDecision::Cancel);
        let st = handle.wait();
        assert_eq!(st.phase, Phase::Cancelled);
        assert!(!dir.join("a - Copia (2).txt").exists());

        // Sovrascrivi: il file è lo stesso, non cambia nulla.
        let mut opts = sb.options(OperationMode::Copy);
        opts.on_conflict = ConflictPolicy::Ask;
        let handle = TransferHandle::spawn(vec![dir.join("a.txt")], dir.clone(), opts);
        wait_self_conflict(&handle);
        handle.decide_conflict(ConflictDecision::Overwrite);
        let st = handle.wait();
        assert_eq!(st.phase, Phase::Done, "{}", st.message);
        assert_eq!(st.total_files, 0);
        assert_eq!(fs::read(dir.join("a.txt")).unwrap(), b"contenuto");
        assert!(!dir.join("a - Copia (2).txt").exists());
    }
}
