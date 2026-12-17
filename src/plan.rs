//! Analisi preliminare di un trasferimento: mappa origine → destinazione,
//! rileva file già identici e conflitti, e prepara i job per Robocopy.
//!
//! La scansione rispecchia il comportamento di Robocopy con `/E /XJ`:
//! le cartelle vengono percorse ricorsivamente, i junction point e i link a
//! cartelle vengono saltati, i file (compresi i segnaposto cloud di OneDrive)
//! vengono inclusi.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::{tr, trf};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationMode {
    Copy,
    Move,
}

impl OperationMode {
    pub fn verb(self) -> &'static str {
        match self {
            OperationMode::Copy => tr!("Copia", "Copy"),
            OperationMode::Move => tr!("Spostamento", "Move"),
        }
    }
}

/// Politica in caso di file già presenti in destinazione con contenuto diverso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    /// Chiede all'utente (solo interfaccia grafica).
    Ask,
    /// Sovrascrive i file esistenti diversi (comportamento predefinito di Robocopy).
    Overwrite,
    /// Salta i file già esistenti in destinazione.
    Skip,
}

/// Stato del file di destinazione rispetto alla sorgente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestState {
    /// Non esiste in destinazione.
    Absent,
    /// Esiste con stessa dimensione e timestamp (Robocopy lo salterà).
    Same,
    /// Esiste ma è diverso (verrà sovrascritto o saltato in base alla politica).
    Conflict,
    /// La destinazione coincide con l'origine: l'elemento è già nella stessa cartella.
    SamePath,
}

#[derive(Debug, Clone)]
pub struct PlanEntry {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub root_index: usize,
    pub size: u64,
    pub mtime: Option<SystemTime>,
    pub dest_state: DestState,
    /// `false` se il file è stato escluso (conflitto con politica "Salta").
    pub included: bool,
}

#[derive(Debug, Clone)]
pub enum JobKind {
    /// Copia ricorsiva di una cartella (`/E`).
    Tree,
    /// Copia di un elenco di file dalla stessa cartella padre.
    Files { names: Vec<String> },
    /// Copia di un singolo file con un nome diverso in destinazione (es. « - Copia»).
    Rename { src: PathBuf, dst: PathBuf },
}

#[derive(Debug, Clone)]
pub struct PlanJob {
    pub kind: JobKind,
    /// Primo argomento di Robocopy (cartella di origine).
    pub src_dir: PathBuf,
    /// Secondo argomento di Robocopy (cartella di destinazione).
    pub dst_dir: PathBuf,
    pub root_index: usize,
    /// Indici in [`Plan::entries`] che appartengono a questo job.
    pub entries: Vec<usize>,
    /// Etichetta leggibile (nome cartella o cartella padre dei file).
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct SourceRoot {
    pub src: PathBuf,
    pub is_dir: bool,
    /// Cartella di destinazione dell'elemento (per le cartelle: dest\<nome>).
    pub target: PathBuf,
    /// Cartelle di origine (solo per le cartelle), ordine padre → figli.
    pub dirs: Vec<PathBuf>,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub dest_root: PathBuf,
    pub entries: Vec<PlanEntry>,
    pub jobs: Vec<PlanJob>,
    pub roots: Vec<SourceRoot>,
    pub skipped_reparse: usize,
}

// ---------------------------------------------------------------------------
// Utility percorsi
// ---------------------------------------------------------------------------

/// Converte in percorso assoluto senza modificare la forma originale.
pub fn abs_path(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    }
}

fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

/// Chiave normalizzata per confronti case-insensitive tra percorsi Windows.
pub fn path_key(p: &Path) -> String {
    let s = strip_verbatim(p).as_os_str().to_string_lossy().to_lowercase();
    let mut s = s.replace('/', "\\");
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// `true` se `path` coincide con `dir` o è contenuto al suo interno.
pub fn is_same_or_inside(path: &Path, dir: &Path) -> bool {
    let p = path_key(path);
    let d = path_key(dir);
    if p == d {
        return true;
    }
    if d.ends_with('\\') {
        p.starts_with(&d)
    } else {
        p.starts_with(&format!("{d}\\"))
    }
}

/// Rimuove separatori finali superflui (mantiene quelli della radice, es. `C:\`).
pub fn trim_trailing_sep(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    let trimmed = s.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() || trimmed.ends_with(':') || (trimmed.len() == 2 && trimmed.starts_with(r"\\")) {
        PathBuf::from(s.as_ref())
    } else {
        PathBuf::from(trimmed)
    }
}

fn mtime_close(a: Option<SystemTime>, b: Option<SystemTime>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a
            .duration_since(b)
            .or_else(|_| b.duration_since(a))
            .map(|d| d <= Duration::from_secs(2))
            .unwrap_or(false),
        _ => false,
    }
}

/// Confronta un file di destinazione con la sorgente.
/// Restituisce `Err` se in destinazione esiste una cartella con lo stesso nome.
fn dest_state(dst: &Path, size: u64, mtime: Option<SystemTime>) -> Result<DestState, String> {
    match fs::metadata(dst) {
        Err(_) => Ok(DestState::Absent),
        Ok(m) if m.is_dir() => Err(trf!(
            "Alla destinazione esiste già una cartella con lo stesso nome del file da copiare:\n{}",
            "A folder with the same name as the file to copy already exists at the destination:\n{}",
            dst.display()
        )),
        Ok(m) => {
            if m.len() == size && mtime_close(m.modified().ok(), mtime) {
                Ok(DestState::Same)
            } else {
                Ok(DestState::Conflict)
            }
        }
    }
}

fn top_level_name(src: &Path) -> Result<String, String> {
    src.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| trf!("Impossibile copiare la radice di un'unità: {}", "Cannot copy a drive root: {}", src.display()))
}

// ---------------------------------------------------------------------------
// Costruzione del piano
// ---------------------------------------------------------------------------

pub fn build_plan(sources: &[PathBuf], dest_root: &Path) -> Result<Plan, String> {
    build_plan_with_progress(sources, dest_root, |_, _| {})
}

pub fn build_plan_with_progress<F: FnMut(usize, u64)>(
    sources: &[PathBuf],
    dest_root: &Path,
    mut on_progress: F,
) -> Result<Plan, String> {
    if sources.is_empty() {
        return Err(tr!("Nessun elemento da copiare.", "No items to copy.").into());
    }
    let dest_root_abs = trim_trailing_sep(&abs_path(dest_root));
    if !dest_root_abs.is_dir() {
        return Err(trf!(
            "La cartella di destinazione non esiste o non è una cartella:\n{}",
            "The destination folder does not exist or is not a folder:\n{}",
            dest_root_abs.display()
        ));
    }

    let mut entries: Vec<PlanEntry> = Vec::new();
    let mut jobs: Vec<PlanJob> = Vec::new();
    let mut roots: Vec<SourceRoot> = Vec::new();
    let mut skipped_reparse = 0usize;
    let mut seen_sources: HashSet<String> = HashSet::new();
    let mut seen_targets: HashMap<String, PathBuf> = HashMap::new();
    let mut scanned_bytes = 0u64;
    // (root_index, entry_index, cartella padre) per i file di primo livello.
    let mut loose_files: Vec<(usize, usize, PathBuf)> = Vec::new();

    for raw in sources {
        let src = trim_trailing_sep(&abs_path(raw));
        let src_key = path_key(&src);
        if !seen_sources.insert(src_key.clone()) {
            continue;
        }

        let meta = fs::metadata(&src).map_err(|e| {
            trf!(
                "Origine non trovata o non accessibile:\n{}\n({})",
                "Source not found or not accessible:\n{}\n({})",
                src.display(),
                e
            )
        })?;
        let name = top_level_name(&src)?;
        let target_name_key = name.to_lowercase();
        if let Some(previous) = seen_targets.insert(target_name_key, src.clone()) {
            return Err(trf!(
                "Due elementi di origine hanno lo stesso nome nella destinazione («{name}»):\n{}\n{}\nRinomina uno dei due elementi oppure spostali separatamente.",
                "Two source items have the same name in the destination (\"{name}\"):\n{}\n{}\nRename one of the two items or move them separately.",
                previous.display(),
                src.display()
            ));
        }

        let target = dest_root_abs.join(&name);
        let root_is_self = meta.is_dir() && path_key(&target) == src_key;
        if meta.is_dir() {
            // La cartella copiata nella propria cartella padre ha target == origine:
            // è ammessa e viene gestita come elemento già presente (rinomina « - Copia»).
            if is_same_or_inside(&dest_root_abs, &src)
                || (!root_is_self && is_same_or_inside(&target, &src))
            {
                return Err(trf!(
                    "Destinazione non valida: la destinazione scelta coincide con l'elemento da copiare o è al suo interno.\nOrigine: {}\nDestinazione: {}",
                    "Invalid destination: the chosen destination is the item to copy or is inside it.\nSource: {}\nDestination: {}",
                    src.display(),
                    dest_root_abs.display()
                ));
            }
        } else if meta.is_file() {
            // File incollato nella stessa cartella: gestito come DestState::SamePath.
        } else {
            return Err(trf!(
                "Tipo di elemento non supportato:\n{}",
                "Unsupported item type:\n{}",
                src.display()
            ));
        }

        let root_index = roots.len();
        if meta.is_file() {
            let size = meta.len();
            let mtime = meta.modified().ok();
            let state = if path_key(&target) == src_key {
                DestState::SamePath
            } else {
                dest_state(&target, size, mtime)?
            };
            let entry_index = entries.len();
            entries.push(PlanEntry {
                src: src.clone(),
                dst: target.clone(),
                root_index,
                size,
                mtime,
                dest_state: state,
                included: true,
            });
            roots.push(SourceRoot {
                src: src.clone(),
                is_dir: false,
                target: dest_root_abs.clone(),
                dirs: Vec::new(),
                name: name.clone(),
            });
            loose_files.push((root_index, entry_index, src.parent().map(Path::to_path_buf).unwrap_or_else(|| src.clone())));
            scanned_bytes += size;
            on_progress(entries.len(), scanned_bytes);
            continue;
        }

        // Cartella: scansione ricorsiva.
        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut root_entries: Vec<usize> = Vec::new();
        let mut stack: Vec<(PathBuf, PathBuf)> = vec![(src.clone(), PathBuf::new())];

        while let Some((dir, rel)) = stack.pop() {
            dirs.push(dir.clone());
            let rd = fs::read_dir(&dir).map_err(|e| {
                trf!(
                    "Impossibile leggere la cartella:\n{}\n({})",
                    "Cannot read folder:\n{}\n({})",
                    dir.display(),
                    e
                )
            })?;
            for dent in rd {
                let Ok(dent) = dent else { continue };
                let child_name = dent.file_name();
                let child_src = dent.path();
                let Ok(ft) = dent.file_type() else { continue };
                let child_rel = if rel.as_os_str().is_empty() {
                    PathBuf::from(&child_name)
                } else {
                    rel.join(&child_name)
                };

                if ft.is_symlink() {
                    // Link simbolico: se punta a una cartella viene saltato (come /XJ),
                    // se punta a un file viene copiato come file.
                    match fs::metadata(&child_src) {
                        Ok(m) if m.is_file() => {
                            let size = m.len();
                            let mtime = m.modified().ok();
                            let dst = target.join(&child_rel);
                            let state = if root_is_self {
                                DestState::SamePath
                            } else {
                                dest_state(&dst, size, mtime)?
                            };
                            root_entries.push(entries.len());
                            entries.push(PlanEntry {
                                src: child_src,
                                dst,
                                root_index,
                                size,
                                mtime,
                                dest_state: state,
                                included: true,
                            });
                            scanned_bytes += size;
                            on_progress(entries.len(), scanned_bytes);
                        }
                        _ => skipped_reparse += 1,
                    }
                } else if ft.is_dir() {
                    let attrs = fs::symlink_metadata(&child_src)
                        .map(|m| m.file_attributes())
                        .unwrap_or(0);
                    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        // Junction point o link a cartella: escluso come /XJ.
                        skipped_reparse += 1;
                    } else {
                        stack.push((child_src, child_rel));
                    }
                } else if ft.is_file() {
                    let Ok(m) = dent.metadata() else { continue };
                    let size = m.len();
                    let mtime = m.modified().ok();
                    let dst = target.join(&child_rel);
                    let state = if root_is_self {
                        DestState::SamePath
                    } else {
                        dest_state(&dst, size, mtime)?
                    };
                    root_entries.push(entries.len());
                    entries.push(PlanEntry {
                        src: child_src,
                        dst,
                        root_index,
                        size,
                        mtime,
                        dest_state: state,
                        included: true,
                    });
                    scanned_bytes += size;
                    on_progress(entries.len(), scanned_bytes);
                }
            }
        }

        roots.push(SourceRoot {
            src: src.clone(),
            is_dir: true,
            target: target.clone(),
            dirs,
            name: name.clone(),
        });
        jobs.push(PlanJob {
            kind: JobKind::Tree,
            src_dir: src.clone(),
            dst_dir: target,
            root_index,
            entries: root_entries,
            label: name,
        });
    }

    // Raggruppa i file di primo livello per cartella padre e crea i relativi job.
    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, (PathBuf, Vec<(usize, usize)>)> = HashMap::new();
    for (root_index, entry_index, parent) in loose_files {
        let key = path_key(&parent);
        let entry = groups.entry(key.clone()).or_insert_with(|| {
            group_order.push(key.clone());
            (parent.clone(), Vec::new())
        });
        entry.1.push((root_index, entry_index));
    }
    let ordered: Vec<(PathBuf, Vec<(usize, usize)>)> = group_order
        .into_iter()
        .filter_map(|key| groups.remove(&key))
        .collect();
    jobs.extend(build_files_jobs(&dest_root_abs, &entries, ordered));

    Ok(Plan {
        dest_root: dest_root_abs,
        entries,
        jobs,
        roots,
        skipped_reparse,
    })
}

/// Crea i job Robocopy per i file sciolti, raggruppati per cartella padre e a blocchi.
fn build_files_jobs(
    dest_root: &Path,
    entries: &[PlanEntry],
    ordered: Vec<(PathBuf, Vec<(usize, usize)>)>,
) -> Vec<PlanJob> {
    const MAX_JOB_CHARS: usize = 6000;
    const MAX_JOB_FILES: usize = 400;
    let mut jobs = Vec::new();
    for (parent, list) in ordered {
        let mut chunk_names: Vec<String> = Vec::new();
        let mut chunk_entries: Vec<usize> = Vec::new();
        let mut chunk_chars = 0usize;
        let mut chunk_root = list.first().map(|x| x.0).unwrap_or(0);

        let flush = |jobs: &mut Vec<PlanJob>,
                         names: &mut Vec<String>,
                         ents: &mut Vec<usize>,
                         chars: &mut usize,
                         root: usize| {
            if names.is_empty() {
                return;
            }
            jobs.push(PlanJob {
                kind: JobKind::Files {
                    names: std::mem::take(names),
                },
                src_dir: parent.clone(),
                dst_dir: dest_root.to_path_buf(),
                root_index: root,
                entries: std::mem::take(ents),
                label: parent
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| parent.display().to_string()),
            });
            *chars = 0;
        };

        for (root_index, entry_index) in list {
            let file_name = entries[entry_index]
                .src
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let cost = file_name.encode_utf16().count() + 3;
            if !chunk_names.is_empty()
                && (chunk_chars + cost > MAX_JOB_CHARS || chunk_names.len() >= MAX_JOB_FILES)
            {
                flush(
                    &mut jobs,
                    &mut chunk_names,
                    &mut chunk_entries,
                    &mut chunk_chars,
                    chunk_root,
                );
            }
            if chunk_names.is_empty() {
                chunk_root = root_index;
            }
            chunk_chars += cost;
            chunk_names.push(file_name);
            chunk_entries.push(entry_index);
        }
        flush(
            &mut jobs,
            &mut chunk_names,
            &mut chunk_entries,
            &mut chunk_chars,
            chunk_root,
        );
    }
    jobs
}

/// Nome libero nella stessa cartella aggiungendo `suffix` (es. « - Copia») prima
/// dell'estensione; se esiste già, aggiunge « (2)», « (3)», … come Esplora file.
fn unique_sibling(path: &Path, suffix: &str, is_dir: bool) -> PathBuf {
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let file_name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    let (stem, ext) = if is_dir {
        (file_name, None)
    } else {
        (
            path.file_stem()
                .map(|s| s.to_os_string())
                .unwrap_or_else(|| file_name.clone()),
            path.extension().map(|e| e.to_os_string()),
        )
    };
    let mut counter = 0u32;
    loop {
        let mut name = stem.clone();
        name.push(suffix);
        if counter > 0 {
            name.push(format!(" ({counter})"));
        }
        if let Some(ext) = &ext {
            name.push(".");
            name.push(ext);
        }
        let candidate = parent.join(&name);
        if !candidate.exists() {
            return candidate;
        }
        counter = if counter == 0 { 2 } else { counter + 1 };
    }
}

// ---------------------------------------------------------------------------
// Statistiche e politiche
// ---------------------------------------------------------------------------

impl Plan {
    /// Numero di file che esistono in destinazione con contenuto/timestamp diversi.
    pub fn conflicts(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.dest_state == DestState::Conflict)
            .count()
    }

    /// Numero di elementi già nella stessa cartella di origine (stesso percorso).
    pub fn self_conflicts(&self) -> usize {
        let n = self
            .entries
            .iter()
            .filter(|e| e.dest_state == DestState::SamePath)
            .count();
        if n > 0 {
            return n;
        }
        // Cartelle vuote copiate nella propria cartella padre: nessun file, ma
        // l'elemento esiste già e va comunque chiesto all'utente.
        self.roots
            .iter()
            .filter(|r| r.is_dir && path_key(&r.target) == path_key(&r.src))
            .count()
    }

    /// Applica la politica scelta: con "Salta" i conflitti vengono esclusi dal piano.
    /// Gli elementi già nella stessa cartella restano esclusi finché non si sceglie
    /// di copiarli con un nuovo nome (`apply_self_rename`).
    pub fn apply_policy(&mut self, policy: ConflictPolicy) {
        for e in &mut self.entries {
            e.included = match e.dest_state {
                DestState::SamePath => false,
                DestState::Conflict => policy != ConflictPolicy::Skip,
                DestState::Absent | DestState::Same => true,
            };
        }
    }

    /// Copia gli elementi già nella stessa cartella con un nuovo nome (« - Copia»).
    pub fn apply_self_rename(&mut self, suffix: &str) {
        let self_dirs: Vec<(usize, PathBuf)> = self
            .roots
            .iter()
            .enumerate()
            .filter(|(_, r)| r.is_dir && path_key(&r.target) == path_key(&r.src))
            .map(|(i, r)| (i, r.target.clone()))
            .collect();
        for (idx, old_target) in self_dirs {
            let new_target = unique_sibling(&old_target, suffix, true);
            let old_src = self.roots[idx].src.clone();
            self.roots[idx].target = new_target.clone();
            for e in &mut self.entries {
                if e.root_index == idx && e.dest_state == DestState::SamePath {
                    let rel = e
                        .dst
                        .strip_prefix(&old_target)
                        .or_else(|_| e.dst.strip_prefix(&old_src))
                        .map(Path::to_path_buf)
                        .unwrap_or_default();
                    e.dst = new_target.join(rel);
                    e.dest_state = DestState::Absent;
                    e.included = true;
                }
            }
            for job in &mut self.jobs {
                if job.root_index == idx {
                    if let JobKind::Tree = job.kind {
                        job.dst_dir = new_target.clone();
                    }
                }
            }
        }
        // File sciolti già nella stessa cartella.
        for e in &mut self.entries {
            if e.dest_state == DestState::SamePath {
                e.dst = unique_sibling(&e.dst, suffix, false);
                e.dest_state = DestState::Absent;
                e.included = true;
            }
        }
        self.rebuild_file_jobs();
    }

    /// Ricrea i job dei file sciolti (i file rinominati usano `JobKind::Rename`).
    fn rebuild_file_jobs(&mut self) {
        self.jobs.retain(|j| matches!(j.kind, JobKind::Tree));
        let mut group_order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, (PathBuf, Vec<(usize, usize)>)> = HashMap::new();
        let mut rename_jobs: Vec<PlanJob> = Vec::new();
        for (root_index, root) in self.roots.iter().enumerate() {
            if root.is_dir {
                continue;
            }
            let Some(entry_index) = self
                .entries
                .iter()
                .position(|e| e.root_index == root_index && e.src == root.src)
            else {
                continue;
            };
            let e = &self.entries[entry_index];
            if e.src.file_name() != e.dst.file_name() {
                let label = e
                    .src
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                rename_jobs.push(PlanJob {
                    kind: JobKind::Rename {
                        src: e.src.clone(),
                        dst: e.dst.clone(),
                    },
                    src_dir: e.src.parent().map(Path::to_path_buf).unwrap_or_default(),
                    dst_dir: e
                        .dst
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| self.dest_root.clone()),
                    root_index,
                    entries: vec![entry_index],
                    label,
                });
            } else {
                let parent = e
                    .src
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| e.src.clone());
                let key = path_key(&parent);
                let g = groups.entry(key.clone()).or_insert_with(|| {
                    group_order.push(key.clone());
                    (parent.clone(), Vec::new())
                });
                g.1.push((root_index, entry_index));
            }
        }
        let ordered: Vec<(PathBuf, Vec<(usize, usize)>)> = group_order
            .into_iter()
            .filter_map(|key| groups.remove(&key))
            .collect();
        self.jobs
            .extend(build_files_jobs(&self.dest_root, &self.entries, ordered));
        self.jobs.extend(rename_jobs);
    }

    pub fn included_entries(&self) -> impl Iterator<Item = (usize, &PlanEntry)> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.included)
    }

    /// File inclusi nel trasferimento (da copiare, già identici o da verificare).
    pub fn included_files(&self) -> usize {
        self.entries.iter().filter(|e| e.included).count()
    }

    /// File saltati perché già identici in destinazione.
    pub fn skipped_same(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.included && e.dest_state == DestState::Same)
            .count()
    }

    /// Conflitti esclusi dalla politica "Salta".
    pub fn skipped_conflicts(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| !e.included && e.dest_state == DestState::Conflict)
            .count()
    }

    /// Byte da copiare effettivamente (esclusi i file già identici e quelli saltati).
    pub fn bytes_to_copy(&self) -> u64 {
        self.entries
            .iter()
            .filter(|e| e.included && e.dest_state != DestState::Same)
            .map(|e| e.size)
            .sum()
    }

    /// Byte totali da leggere nella verifica (origine + destinazione).
    pub fn verify_total_bytes(&self) -> u64 {
        self.entries
            .iter()
            .filter(|e| e.included)
            .map(|e| e.size)
            .sum::<u64>()
            .saturating_mul(2)
    }

    /// Byte che questo job copierà (esclusi i file già identici e i conflitti saltati).
    pub fn job_to_copy_bytes(&self, job: &PlanJob) -> u64 {
        job.entries
            .iter()
            .filter_map(|&i| self.entries.get(i))
            .filter(|e| e.included && e.dest_state != DestState::Same)
            .map(|e| e.size)
            .sum()
    }

    /// Rimuove i file parziali creati da Robocopy per i file che risultano avviati
    /// nel log (`started_src_keys`). I file completati (stessa dimensione e timestamp
    /// della sorgente) vengono mantenuti. Restituisce (rimossi, errori).
    pub fn remove_partial_copies(&self, started_src_keys: &HashSet<String>) -> (usize, Vec<String>) {
        let mut removed = 0usize;
        let mut errors = Vec::new();
        for e in &self.entries {
            if !e.included || !started_src_keys.contains(&path_key(&e.src)) {
                continue;
            }
            let Ok(meta) = fs::metadata(&e.dst) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let complete = meta.len() == e.size && mtime_close(meta.modified().ok(), e.mtime);
            if complete {
                continue;
            }
            match fs::remove_file(&e.dst) {
                Ok(()) => removed += 1,
                Err(err) => errors.push(format!("{}: {err}", e.dst.display())),
            }
        }
        (removed, errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "robotransfer-test-plan-{tag}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn path_helpers() {
        assert_eq!(path_key(Path::new(r"C:\Foo\Bar\")), r"c:\foo\bar");
        assert_eq!(path_key(Path::new(r"\\?\C:\Foo")), r"c:\foo");
        assert_eq!(path_key(Path::new(r"\\?\UNC\srv\share\x")), r"\\srv\share\x");
        assert!(is_same_or_inside(Path::new(r"C:\a\b\c"), Path::new(r"C:\a\b")));
        assert!(is_same_or_inside(Path::new(r"C:\a\b"), Path::new(r"C:\A\B")));
        assert!(!is_same_or_inside(Path::new(r"C:\a\bc"), Path::new(r"C:\a\b")));
        assert!(is_same_or_inside(Path::new(r"D:\x"), Path::new(r"D:\")));
    }

    #[test]
    fn builds_folder_and_file_plan() {
        let tmp = TempDir::new("basic");
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(src.join("Folder/Sub/Empty")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("Folder/a.txt"), b"hello").unwrap();
        fs::write(src.join("Folder/Sub/b.txt"), b"world!!").unwrap();
        fs::write(src.join("loose.txt"), b"loose").unwrap();

        let plan = build_plan(
            &[src.join("Folder"), src.join("loose.txt")],
            &dst,
        )
        .unwrap();
        assert_eq!(plan.entries.len(), 3);
        assert_eq!(plan.roots.len(), 2);
        let folder_entry = plan.entries.iter().find(|e| e.src.ends_with("a.txt")).unwrap();
        assert_eq!(folder_entry.dst, dst.join("Folder/a.txt"));
        assert_eq!(folder_entry.dest_state, DestState::Absent);
        let loose = plan.entries.iter().find(|e| e.src.ends_with("loose.txt")).unwrap();
        assert_eq!(loose.dst, dst.join("loose.txt"));
        assert_eq!(plan.bytes_to_copy(), 5 + 7 + 5);
        assert_eq!(plan.jobs.len(), 2);
        assert!(matches!(plan.jobs[0].kind, JobKind::Tree));
        assert!(matches!(&plan.jobs[1].kind, JobKind::Files { names } if names == &vec!["loose.txt".to_string()]));
        // la cartella vuota viene visitata
        assert!(plan.roots[0].dirs.iter().any(|d| d.ends_with("Empty")));
    }

    #[test]
    fn detects_same_and_conflicts_and_skip_policy() {
        let tmp = TempDir::new("conflicts");
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("same.txt"), b"same").unwrap();
        fs::write(src.join("conflict.txt"), b"new content").unwrap();
        fs::write(src.join("fresh.txt"), b"fresh").unwrap();
        // stesso file in destinazione (stesso timestamp)
        fs::copy(src.join("same.txt"), dst.join("same.txt")).unwrap();
        fs::write(dst.join("conflict.txt"), b"old").unwrap();

        let mut plan = build_plan(&[src.join("same.txt"), src.join("conflict.txt"), src.join("fresh.txt")], &dst).unwrap();
        let find = |p: &Plan, n: &str| p.entries.iter().find(|e| e.src.ends_with(n)).unwrap().dest_state;
        assert_eq!(find(&plan, "same.txt"), DestState::Same);
        assert_eq!(find(&plan, "conflict.txt"), DestState::Conflict);
        assert_eq!(find(&plan, "fresh.txt"), DestState::Absent);
        assert_eq!(plan.conflicts(), 1);
        assert_eq!(plan.skipped_same(), 1);
        assert_eq!(plan.bytes_to_copy(), ("new content".len() + "fresh".len()) as u64);

        plan.apply_policy(ConflictPolicy::Skip);
        assert_eq!(plan.skipped_conflicts(), 1);
        assert_eq!(plan.included_files(), 2);
        assert_eq!(plan.bytes_to_copy(), "fresh".len() as u64);

        plan.apply_policy(ConflictPolicy::Overwrite);
        assert_eq!(plan.skipped_conflicts(), 0);
        assert_eq!(plan.included_files(), 3);
    }

    #[test]
    fn rejects_destination_inside_source() {
        let tmp = TempDir::new("inside");
        let src = tmp.path().join("Folder");
        fs::create_dir_all(src.join("inner")).unwrap();
        fs::create_dir_all(src.join("dest")).unwrap();
        // copia della cartella dentro se stessa (dest_root = sorgente)
        assert!(build_plan(&[src.clone()], &src).is_err());
        // copia nella propria sottocartella
        assert!(build_plan(&[src.clone()], &src.join("dest")).is_err());
        // copia nella cartella padre: la cartella è già lì, non è un errore
        let same_dir = build_plan(&[src.clone()], tmp.path()).unwrap();
        assert_eq!(same_dir.self_conflicts(), 1);
        // file sulla stessa cartella: elemento già presente
        fs::write(src.join("inner/x.txt"), b"x").unwrap();
        let same_file = build_plan(&[src.join("inner/x.txt")], &src.join("inner")).unwrap();
        assert_eq!(same_file.entries[0].dest_state, DestState::SamePath);
    }

    #[test]
    fn same_folder_copy_renames_with_suffix() {
        let tmp = TempDir::new("samecopy");
        let dir = tmp.path().join("dir");
        let folder = tmp.path().join("Folder");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(folder.join("Sub")).unwrap();
        fs::write(dir.join("a.txt"), b"uno").unwrap();
        fs::write(folder.join("Sub/b.txt"), b"due").unwrap();

        let mut plan = build_plan(&[dir.join("a.txt")], &dir).unwrap();
        assert_eq!(plan.entries[0].dest_state, DestState::SamePath);
        plan.apply_policy(ConflictPolicy::Ask);
        assert!(!plan.entries[0].included);
        plan.apply_self_rename(" - Copia");
        assert!(plan.entries[0].included);
        assert_eq!(plan.entries[0].dst, dir.join("a - Copia.txt"));
        assert!(plan.jobs.iter().any(|j| matches!(&j.kind, JobKind::Rename { dst, .. } if dst == &dir.join("a - Copia.txt"))));

        // Se «a - Copia.txt» esiste già si usa «a - Copia (2).txt».
        fs::write(dir.join("a - Copia.txt"), b"esiste").unwrap();
        let mut plan2 = build_plan(&[dir.join("a.txt")], &dir).unwrap();
        plan2.apply_policy(ConflictPolicy::Ask);
        plan2.apply_self_rename(" - Copia");
        assert_eq!(plan2.entries[0].dst, dir.join("a - Copia (2).txt"));

        // Cartella copiata nella stessa cartella padre: rinomina la cartella.
        let mut plan3 = build_plan(&[folder.clone()], tmp.path()).unwrap();
        assert_eq!(plan3.entries[0].dest_state, DestState::SamePath);
        plan3.apply_policy(ConflictPolicy::Ask);
        plan3.apply_self_rename(" - Copia");
        assert_eq!(plan3.entries[0].dst, tmp.path().join("Folder - Copia/Sub/b.txt"));
        let tree = plan3.jobs.iter().find(|j| matches!(j.kind, JobKind::Tree)).unwrap();
        assert_eq!(tree.dst_dir, tmp.path().join("Folder - Copia"));
    }

    #[test]
    fn rejects_duplicate_destination_names() {
        let tmp = TempDir::new("dup");
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(a.join("stesso.txt"), b"1").unwrap();
        fs::write(b.join("stesso.txt"), b"2").unwrap();
        let err = build_plan(&[a.join("stesso.txt"), b.join("stesso.txt")], &dst).unwrap_err();
        assert!(err.contains("stesso nome"));
    }

    #[test]
    fn rejects_missing_source_and_file_destination() {
        let tmp = TempDir::new("missing");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&dst).unwrap();
        assert!(build_plan(&[tmp.path().join("nope.txt")], &dst).is_err());
        let not_dir = tmp.path().join("file.txt");
        fs::write(&not_dir, b"x").unwrap();
        assert!(build_plan(&[not_dir.clone()], &tmp.path().join("missing-dir")).is_err());
    }

    #[test]
    fn file_in_destination_with_folder_name_is_rejected() {
        let tmp = TempDir::new("folderclash");
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(dst.join("item.txt")).unwrap();
        fs::write(src.join("item.txt"), b"x").unwrap();
        let err = build_plan(&[src.join("item.txt")], &dst).unwrap_err();
        assert!(err.contains("cartella"));
    }
}
