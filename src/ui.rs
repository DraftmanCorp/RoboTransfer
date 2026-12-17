//! Finestra di trasferimento compatta (stile Windows 11) disegnata con egui.
//!
//! La finestra è senza decorazioni e trasparente: la "scheda" arrotondata di
//! 460×190 px logici è circondata da 8 px trasparenti usati per l'ombra.
//! Tutti i controlli (pulsanti, casella checksum, grafico velocità, finestra
//! di conferma per i conflitti) sono disegnati a mano per avere l'aspetto di
//! un dialogo nativo.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, Context, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily,
    FontId, Key, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, ViewportCommand, pos2, vec2,
};
use eframe::epaint::Mesh;

use crate::clipboard::{self, ClipEffect};
use crate::disks::{self, DiskMonitor, DiskSnapshot, Quality};
use crate::engine::{Phase, RunOptions, Shared, State, TransferHandle};
use crate::format::{fmt_bytes, fmt_duration, fmt_int, fmt_speed};
use crate::gate::ConflictDecision;
use crate::i18n::{self, Lang};
use crate::native;
use crate::plan::OperationMode;
use crate::settings::Settings;
use crate::{tr, trf};

/// Dimensioni della scheda (px logici), vicine al dialogo di copia di Windows 11.
pub const CARD_W: f32 = 460.0;
pub const CARD_H: f32 = 223.0;
/// Altezza in più della scheda quando è visibile la riga dei dischi.
const DISK_ROW_EXTRA: f32 = 22.0;
/// Margine trasparente attorno alla scheda per l'ombra.
pub const SHADOW: f32 = 8.0;
const WINDOW_W: f32 = CARD_W + SHADOW * 2.0;

// ---------------------------------------------------------------------------
// Avvio
// ---------------------------------------------------------------------------

/// Comando `paste <destinazione>`: legge i file dagli appunti e apre la finestra.
pub fn run_paste(dest: PathBuf) -> Result<(), String> {
    let files = clipboard::read_files()?;
    let mode = match files.effect {
        ClipEffect::Copy => OperationMode::Copy,
        ClipEffect::Move => OperationMode::Move,
    };
    run_gui(files.paths, dest, mode)
}

/// Apre la finestra di trasferimento per gli elementi indicati.
pub fn run_gui(sources: Vec<PathBuf>, dest: PathBuf, mode: OperationMode) -> Result<(), String> {
    if !dest.is_dir() {
        return Err(trf!(
            "La cartella di destinazione non esiste o non è una cartella:\n{}",
            "The destination folder does not exist or is not a folder:\n{}",
            dest.display()
        ));
    }
    let initial_card_h = if Settings::load().disk_info {
        CARD_H + DISK_ROW_EXTRA
    } else {
        CARD_H
    };
    let viewport = egui::ViewportBuilder::default()
        .with_title("RoboTransfer")
        .with_inner_size(vec2(WINDOW_W, initial_card_h + SHADOW * 2.0))
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_taskbar(true)
        .with_icon(Arc::new(app_icon()));
    let native_options = eframe::NativeOptions {
        viewport,
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    let creator = Box::new(
        move |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
            Ok(Box::new(TransferApp::new(cc, sources, dest, mode)))
        },
    );
    eframe::run_native("RoboTransfer", native_options, creator).map_err(|e| {
        trf!(
            "Impossibile avviare la finestra di RoboTransfer:\n{e}",
            "Cannot start the RoboTransfer window:\n{e}"
        )
    })
}

struct TransferApp {
    handle: TransferHandle,
    shared: Arc<Shared>,
    fonts: FontSet,
    /// Origini e modalità, per svuotare gli appunti al termine di uno spostamento.
    sources: Vec<PathBuf>,
    mode: OperationMode,
    clipboard_cleared: bool,
    /// L'utente ha chiesto di chiudere mentre il trasferimento era in corso:
    /// appena il motore si ferma la finestra si chiude.
    close_when_finished: bool,
    /// Chiudere automaticamente la finestra al termine (impostazione).
    auto_close: bool,
    /// Suono di fine trasferimento (impostazione).
    sound_enabled: bool,
    sound_choice: Option<String>,
    sound_played: bool,
    /// Mostra nel grafico la linea della media mobile della velocità (impostazione).
    show_average: bool,
    /// Mostra i dischi e la qualità del trasferimento (impostazione).
    show_disks: bool,
    /// Monitor dell'occupazione dei dischi di origine e destinazione.
    disks: Option<DiskMonitor>,
    /// Il pannello con il motivo della valutazione è espanso.
    disk_details_open: bool,
    /// Altezza attualmente applicata alla finestra.
    applied_window_h: f32,
    /// Colore personalizzato di barra e grafico (impostazione).
    accent: Option<(u8, u8, u8)>,
    /// Il bordo DWM di 1 px è già stato rimosso.
    border_removed: bool,
}

impl TransferApp {
    fn new(cc: &eframe::CreationContext<'_>, sources: Vec<PathBuf>, dest: PathBuf, mode: OperationMode) -> Self {
        let fonts = install_fonts(&cc.egui_ctx);
        // winit, per le finestre senza decorazioni, riserva una striscia di 1 px
        // in alto per l'ombra di sistema: la togliamo perché l'ombra è già
        // disegnata da noi e non deve lasciare linee attorno alla scheda.
        if let Some(window) = cc.winit_window() {
            use winit::platform::windows::WindowExtWindows as _;
            window.set_undecorated_shadow(false);
        }
        let settings = Settings::load();
        let options = RunOptions::from_settings(mode, &settings);
        let disks = if settings.disk_info {
            Some(DiskMonitor::spawn(
                sources.first().map(|p| p.as_path()),
                &dest,
            ))
        } else {
            None
        };
        let handle = TransferHandle::spawn(sources.clone(), dest, options);
        let shared = handle.shared.clone();
        Self {
            handle,
            shared,
            fonts,
            sources,
            mode,
            clipboard_cleared: false,
            close_when_finished: false,
            auto_close: settings.auto_close_on_finish,
            sound_enabled: settings.sound_enabled,
            sound_choice: settings.sound_file.clone(),
            sound_played: false,
            show_average: settings.speed_average,
            show_disks: settings.disk_info,
            disks,
            disk_details_open: false,
            applied_window_h: if settings.disk_info {
                CARD_H + DISK_ROW_EXTRA + SHADOW * 2.0
            } else {
                CARD_H + SHADOW * 2.0
            },
            accent: settings.accent_rgb(),
            border_removed: false,
        }
    }

    fn request_close(&mut self, ctx: &Context, running: bool) {
        if running {
            self.close_when_finished = true;
            self.handle.cancel();
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

impl eframe::App for TransferApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.border_removed {
            // Windows 11 disegna un bordo DWM di 1 px attorno alla finestra
            // trasparente: lo si elimina appena la finestra esiste.
            native::remove_window_border_current_thread();
            self.border_removed = true;
        }
        let running = self
            .shared
            .state
            .lock()
            .map(|s| s.phase.is_running())
            .unwrap_or(false);

        // Chiusura richiesta dal sistema (Alt+F4, X di sistema, ecc.).
        if ctx.input(|i| i.viewport().close_requested()) && running {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.close_when_finished = true;
            self.handle.cancel();
        }

        self.draw(ui, running);

        let final_phase = self
            .shared
            .state
            .lock()
            .map(|s| s.phase)
            .unwrap_or(Phase::Failed);
        let finished = !final_phase.is_running();
        if finished {
            if !self.sound_played {
                self.sound_played = true;
                if final_phase == Phase::Done && self.sound_enabled {
                    // In un processo separato: il suono continua anche se la
                    // finestra si chiude subito.
                    crate::sound::play_in_background(self.sound_choice.as_deref());
                }
            }
            if self.close_when_finished || (self.auto_close && final_phase != Phase::Failed) {
                // Chiusura immediata appena l'ultima operazione è conclusa.
                // In caso di errore la finestra resta aperta per leggere il messaggio.
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        } else {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}

#[derive(Default)]
struct Actions {
    close: bool,
    pause: bool,
    cancel: bool,
    checksum: Option<bool>,
    conflict: Option<ConflictDecision>,
    open: Option<PathBuf>,
}

// ---------------------------------------------------------------------------
// Font
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct FontSet {
    pub(crate) regular: FontFamily,
    pub(crate) semibold: FontFamily,
}

pub(crate) fn install_fonts(ctx: &Context) -> FontSet {
    let dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    let regular = std::fs::read(dir.join("segoeui.ttf")).ok();
    let semibold = std::fs::read(dir.join("seguisb.ttf"))
        .ok()
        .or_else(|| std::fs::read(dir.join("segoeuib.ttf")).ok());

    let mut defs = FontDefinitions::default();
    let fallback = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let reg_name = "rt-regular".to_string();
    let sb_name = "rt-semibold".to_string();

    let mut reg_chain: Vec<String> = Vec::new();
    let mut sb_chain: Vec<String> = Vec::new();
    if let Some(bytes) = semibold {
        defs.font_data
            .insert(sb_name.clone(), Arc::new(FontData::from_owned(bytes)));
        sb_chain.push(sb_name);
    }
    if let Some(bytes) = regular {
        defs.font_data
            .insert(reg_name.clone(), Arc::new(FontData::from_owned(bytes)));
        reg_chain.push(reg_name.clone());
        sb_chain.push(reg_name);
    }
    reg_chain.extend(fallback.iter().cloned());
    sb_chain.extend(fallback.iter().cloned());
    if reg_chain.is_empty() {
        reg_chain.extend(fallback.iter().cloned());
    }
    if sb_chain.is_empty() {
        sb_chain.extend(fallback);
    }

    let regular_family = FontFamily::Name("rt-regular".into());
    let semibold_family = FontFamily::Name("rt-semibold".into());
    defs.families.insert(regular_family.clone(), reg_chain);
    defs.families.insert(semibold_family.clone(), sb_chain);
    ctx.set_fonts(defs);

    FontSet {
        regular: regular_family,
        semibold: semibold_family,
    }
}

pub(crate) fn regular(size: f32, fonts: &FontSet) -> FontId {
    FontId::new(size, fonts.regular.clone())
}

pub(crate) fn semibold(size: f32, fonts: &FontSet) -> FontId {
    FontId::new(size, fonts.semibold.clone())
}

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

struct Palette {
    dark: bool,
    card: Color32,
    text: Color32,
    text_secondary: Color32,
    text_disabled: Color32,
    track: Color32,
    accent: Color32,
    accent_hover: Color32,
    accent_pressed: Color32,
    on_accent: Color32,
    btn_bg: Color32,
    btn_hover: Color32,
    btn_pressed: Color32,
    btn_border: Color32,
    close_hover: Color32,
    close_pressed: Color32,
    success: Color32,
    error: Color32,
    warning: Color32,
    checkbox_border: Color32,
    overlay: Color32,
    modal: Color32,
    modal_border: Color32,
    /// Alpha di picco del grafico velocità.
    graph_alpha: u8,
    /// Alpha di base dell'ombra.
    shadow_alpha: u8,
}

fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8 };
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

impl Palette {
    fn new(dark: bool, custom_accent: Option<(u8, u8, u8)>) -> Self {
        let mut pal = if dark {
            Self {
                dark: true,
                card: Color32::from_rgb(32, 32, 32),
                text: Color32::from_rgb(255, 255, 255),
                text_secondary: Color32::from_rgb(200, 200, 200),
                text_disabled: Color32::from_rgb(118, 118, 118),
                track: Color32::from_rgb(61, 61, 61),
                accent: Color32::from_rgb(76, 194, 255),
                accent_hover: Color32::from_rgb(106, 206, 255),
                accent_pressed: Color32::from_rgb(60, 178, 238),
                on_accent: Color32::from_rgb(0, 0, 0),
                btn_bg: Color32::from_rgb(45, 45, 45),
                btn_hover: Color32::from_rgb(58, 58, 58),
                btn_pressed: Color32::from_rgb(38, 38, 38),
                btn_border: Color32::from_rgb(70, 70, 70),
                close_hover: Color32::from_white_alpha(18),
                close_pressed: Color32::from_white_alpha(30),
                success: Color32::from_rgb(108, 203, 95),
                error: Color32::from_rgb(255, 153, 164),
                warning: Color32::from_rgb(255, 200, 60),
                checkbox_border: Color32::from_rgb(160, 160, 160),
                overlay: Color32::from_black_alpha(110),
                modal: Color32::from_rgb(44, 44, 44),
                modal_border: Color32::from_rgb(66, 66, 66),
                graph_alpha: 70,
                shadow_alpha: 96,
            }
        } else {
            Self {
                dark: false,
                card: Color32::from_rgb(243, 243, 243),
                text: Color32::from_rgb(27, 27, 27),
                text_secondary: Color32::from_rgb(93, 93, 93),
                text_disabled: Color32::from_rgb(160, 160, 160),
                track: Color32::from_rgb(218, 218, 218),
                accent: Color32::from_rgb(0, 95, 184),
                accent_hover: Color32::from_rgb(26, 113, 198),
                accent_pressed: Color32::from_rgb(0, 80, 156),
                on_accent: Color32::from_rgb(255, 255, 255),
                btn_bg: Color32::from_rgb(253, 253, 253),
                btn_hover: Color32::from_rgb(246, 246, 246),
                btn_pressed: Color32::from_rgb(236, 236, 236),
                btn_border: Color32::from_rgb(206, 206, 206),
                close_hover: Color32::from_black_alpha(14),
                close_pressed: Color32::from_black_alpha(26),
                success: Color32::from_rgb(15, 123, 15),
                error: Color32::from_rgb(196, 43, 28),
                warning: Color32::from_rgb(157, 93, 0),
                checkbox_border: Color32::from_rgb(138, 138, 138),
                overlay: Color32::from_black_alpha(64),
                modal: Color32::from_rgb(250, 250, 250),
                modal_border: Color32::from_rgb(214, 214, 214),
                graph_alpha: 46,
                shadow_alpha: 34,
            }
        };
        if let Some((r, g, b)) = custom_accent {
            let base = Color32::from_rgb(r, g, b);
            pal.accent = base;
            pal.accent_hover = mix_color(base, Color32::WHITE, 0.16);
            pal.accent_pressed = mix_color(base, Color32::BLACK, 0.16);
            let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
            pal.on_accent = if luma > 150.0 { Color32::BLACK } else { Color32::WHITE };
        }
        pal
    }

    fn with_alpha(&self, c: Color32, alpha: u8) -> Color32 {
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
    }
}

// ---------------------------------------------------------------------------
// Testi e misure
// ---------------------------------------------------------------------------

fn measure(painter: &Painter, text: &str, font: FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_string(), font, Color32::WHITE)
        .size()
        .x
}

/// Accorcia `text` al centro con "…" finché non entra in `max_width` pixel.
fn fit_middle(painter: &Painter, text: &str, font: FontId, max_width: f32) -> String {
    if text.is_empty() {
        return String::new();
    }
    if measure(painter, text, font.clone()) <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    if n <= 2 || measure(painter, "…", font.clone()) > max_width {
        return "…".to_string();
    }
    let mut lo = 1usize;
    let mut hi = n - 1;
    let mut best = "…".to_string();
    while lo <= hi {
        let mid = (lo + hi) / 2;
        // Più caratteri in coda che in testa: per i percorsi è più utile la fine.
        let front = (mid * 2) / 5;
        let back = mid.saturating_sub(1 + front);
        let mut s = String::with_capacity(mid + 4);
        s.extend(&chars[..front]);
        s.push('…');
        s.extend(&chars[n - back..]);
        if measure(painter, &s, font.clone()) <= max_width {
            best = s;
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    best
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn window_title(st: &State) -> String {
    let dest_name = st
        .dest_root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| st.dest_root.display().to_string());
    let n = st.source_count;
    let count = fmt_int(n as u64);
    match (i18n::lang(), st.mode) {
        (Lang::It, mode) => {
            let noun = if n == 1 { "elemento" } else { "elementi" };
            format!("{} di {} {} in {}", mode.verb(), count, noun, dest_name)
        }
        (Lang::En, OperationMode::Copy) => {
            if n == 1 {
                format!("Copying 1 item to {dest_name}")
            } else {
                format!("Copying {count} items to {dest_name}")
            }
        }
        (Lang::En, OperationMode::Move) => {
            if n == 1 {
                format!("Moving 1 item to {dest_name}")
            } else {
                format!("Moving {count} items to {dest_name}")
            }
        }
    }
}

fn self_conflict_body(n: usize) -> (String, String) {
    if n == 1 {
        (
            tr!(
                "Il file è già in questa cartella.",
                "The file is already in this folder."
            )
            .to_string(),
            tr!(
                "Sovrascrivere, copiare con « - Copia» nel nome o annullare?",
                "Overwrite, copy with \" - Copy\" added to the name, or cancel?"
            )
            .to_string(),
        )
    } else {
        (
            trf!(
                "{} file sono già in questa cartella.",
                "{} files are already in this folder.",
                fmt_int(n as u64)
            ),
            tr!(
                "Sovrascriverli, copiarli con « - Copia» nel nome o annullare?",
                "Overwrite them, copy them with \" - Copy\" added to the name, or cancel?"
            )
            .to_string(),
        )
    }
}

fn conflict_body(n: usize) -> (String, String) {
    if n == 1 {
        (
            tr!(
                "1 file è già presente nella destinazione con contenuto diverso.",
                "1 file already exists in the destination with different content."
            )
            .to_string(),
            tr!(
                "Vuoi sovrascriverlo o saltarlo?",
                "Do you want to overwrite or skip it?"
            )
            .to_string(),
        )
    } else {
        (
            trf!(
                "{} file sono già presenti nella destinazione con contenuto diverso.",
                "{} files already exist in the destination with different content.",
                fmt_int(n as u64)
            ),
            tr!(
                "Vuoi sovrascriverli o saltarli?",
                "Do you want to overwrite or skip them?"
            )
            .to_string(),
        )
    }
}

fn speed_text(st: &State) -> String {
    if st.samples.is_empty() {
        return String::new();
    }
    let mut s = fmt_speed(st.speed_bps);
    if let Some(eta) = st.eta_secs {
        if eta.is_finite() && eta >= 1.0 && st.speed_bps > 1.0 {
            s.push_str(&trf!(
                " · {} rimanenti",
                " · {} remaining",
                fmt_duration(eta)
            ));
        }
    }
    s
}

fn progress_info(st: &State, pal: &Palette) -> (f32, Color32) {
    match st.phase {
        Phase::Preparing | Phase::Conflict => (0.0, pal.accent),
        Phase::Copying => (st.copy_fraction(), pal.accent),
        Phase::Verifying => (st.verify_fraction(), pal.accent),
        Phase::RemovingSources => (1.0, pal.accent),
        Phase::Done => (1.0, pal.success),
        Phase::Cancelled => (st.copy_fraction(), pal.text_disabled),
        Phase::Failed => {
            let verify_failed = !st.verify_failures.is_empty()
                || (st.verify_total_files > 0
                    && st.verify_total_bytes > 0
                    && st.verify_done_bytes > 0
                    && st.verify_done_bytes >= st.verify_total_bytes);
            if verify_failed {
                (st.verify_fraction(), pal.error)
            } else {
                (st.copy_fraction(), pal.error)
            }
        }
    }
}

fn status_line(st: &State, pal: &Palette) -> (String, Color32, String) {
    match st.phase {
        Phase::Preparing => {
            let text = if st.scan_files > 0 {
                trf!(
                    "Analisi dei file… {} file ({})",
                    "Scanning files… {} files ({})",
                    fmt_int(st.scan_files as u64),
                    fmt_bytes(st.scan_bytes as f64)
                )
            } else {
                tr!("Analisi dei file…", "Scanning files…").to_string()
            };
            (text, pal.text, String::new())
        }
        Phase::Conflict => {
            let text = if st.self_conflict {
                tr!(
                    "Elemento già nella stessa cartella",
                    "Item already in the same folder"
                )
            } else {
                tr!(
                    "File già presenti nella destinazione",
                    "Files already in the destination"
                )
            };
            (text.into(), pal.text, String::new())
        }
        Phase::Copying => {
            let pct = (st.copy_fraction() * 100.0).floor().clamp(0.0, 100.0) as u32;
            let base = if st.total_bytes > 0 {
                trf!(
                    "{}% · {} di {}",
                    "{}% · {} of {}",
                    pct,
                    fmt_bytes(st.done_bytes as f64),
                    fmt_bytes(st.total_bytes as f64)
                )
            } else if st.total_files == 0 {
                tr!("Nessun elemento da copiare", "Nothing to copy").to_string()
            } else {
                trf!(
                    "Copia di {} file…",
                    "Copying {} files…",
                    fmt_int(st.total_files as u64)
                )
            };
            let (left, color) = if st.paused {
                (trf!("In pausa · {base}", "Paused · {base}"), pal.warning)
            } else {
                (base, pal.text)
            };
            let right = if st.total_bytes > 0 { speed_text(st) } else { String::new() };
            (left, color, right)
        }
        Phase::Verifying => {
            let pct = (st.verify_fraction() * 100.0).floor().clamp(0.0, 100.0) as u32;
            let base = trf!(
                "Verifica BLAKE3 · {}% · {} di {} file",
                "BLAKE3 verification · {}% · {} of {} files",
                pct,
                fmt_int(st.verify_done_files as u64),
                fmt_int(st.verify_total_files as u64)
            );
            let (left, color) = if st.paused {
                (trf!("In pausa · {base}", "Paused · {base}"), pal.warning)
            } else {
                // Il testo della verifica usa il colore scelto nelle impostazioni.
                (base, pal.accent)
            };
            let right = if st.verify_total_bytes > 0 { speed_text(st) } else { String::new() };
            (left, color, right)
        }
        Phase::RemovingSources => (
            tr!("Rimozione dei file di origine…", "Removing source files…").into(),
            pal.text,
            String::new(),
        ),
        Phase::Done => {
            if st.warning.is_some() {
                (
                    tr!("Completato con avvisi", "Completed with warnings").into(),
                    pal.warning,
                    String::new(),
                )
            } else {
                (tr!("Completato", "Completed").into(), pal.success, String::new())
            }
        }
        Phase::Failed => (tr!("Non riuscito", "Failed").into(), pal.error, String::new()),
        Phase::Cancelled => (
            tr!("Annullato", "Cancelled").into(),
            pal.text_secondary,
            String::new(),
        ),
    }
}

fn file_line(st: &State, pal: &Palette) -> (String, Color32) {
    match st.phase {
        Phase::Preparing | Phase::Conflict => (String::new(), pal.text_secondary),
        Phase::Copying => {
            if st.current_file.is_empty() {
                (
                    tr!("Preparazione della copia…", "Preparing copy…").into(),
                    pal.text_secondary,
                )
            } else {
                (
                    format!("{} {}", tr!("Da", "From"), one_line(&st.current_file)),
                    pal.text_secondary,
                )
            }
        }
        Phase::Verifying => (
            tr!(
                "Confronto i checksum dei file copiati con l'origine…",
                "Comparing checksums of copied files with the source…"
            )
            .into(),
            pal.accent,
        ),
        Phase::RemovingSources => (
            tr!(
                "Eliminazione dei file di origine già verificati…",
                "Deleting verified source files…"
            )
            .into(),
            pal.text_secondary,
        ),
        Phase::Done => {
            if let Some(w) = &st.warning {
                (one_line(w), pal.warning)
            } else {
                (one_line(&st.message), pal.text_secondary)
            }
        }
        Phase::Failed => (one_line(&st.message), pal.error),
        Phase::Cancelled => (one_line(&st.message), pal.text_secondary),
    }
}

// ---------------------------------------------------------------------------
// Disegno
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnKind {
    Standard,
    Primary,
}

#[allow(clippy::too_many_arguments)]
fn button(
    ui: &Ui,
    painter: &Painter,
    id: &str,
    rect: Rect,
    label: &str,
    kind: BtnKind,
    enabled: bool,
    pal: &Palette,
    fonts: &FontSet,
) -> bool {
    let wid = ui.scope_id().with(("rt-btn", id));
    let resp = if enabled {
        ui.interact(rect, wid, Sense::click())
    } else {
        ui.interact(rect, wid, Sense::hover())
    };
    let hovered = enabled && resp.hovered();
    let pressed = hovered && resp.is_pointer_button_down_on();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (fill, border, text_color) = match kind {
        BtnKind::Primary => {
            let fill = if !enabled {
                pal.btn_bg
            } else if pressed {
                pal.accent_pressed
            } else if hovered {
                pal.accent_hover
            } else {
                pal.accent
            };
            let border = if enabled { fill } else { pal.btn_border };
            let text_color = if enabled { pal.on_accent } else { pal.text_disabled };
            (fill, border, text_color)
        }
        BtnKind::Standard => {
            let fill = if !enabled {
                pal.btn_bg
            } else if pressed {
                pal.btn_pressed
            } else if hovered {
                pal.btn_hover
            } else {
                pal.btn_bg
            };
            let text_color = if enabled { pal.text } else { pal.text_disabled };
            (fill, pal.btn_border, text_color)
        }
    };

    painter.rect_filled(rect, CornerRadius::same(4), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    // Il testo è centrato otticamente (leggermente in alto rispetto al centro geometrico).
    painter.text(
        pos2(rect.center().x, rect.center().y - 0.5),
        Align2::CENTER_CENTER,
        label,
        regular(12.0, fonts),
        text_color,
    );
    enabled && resp.clicked()
}

fn next_btn_rect(painter: &Painter, fonts: &FontSet, x_right: &mut f32, y: f32, h: f32, label: &str) -> Rect {
    let w = (measure(painter, label, regular(12.0, fonts)) + 28.0).max(76.0);
    let rect = Rect::from_min_size(pos2(*x_right - w, y), vec2(w, h));
    *x_right = rect.left() - 8.0;
    rect
}

fn draw_graph(painter: &Painter, rect: Rect, st: &State, pal: &Palette, show_average: bool) {
    // Griglia molto leggera sullo sfondo del grafico (sotto l'area colorata):
    // righe orizzontali a quarti e linee verticali sottili.
    let h_alpha = if pal.dark { 16 } else { 12 };
    let v_alpha = if pal.dark { 9 } else { 7 };
    let h_color = pal.with_alpha(pal.text, h_alpha);
    let v_color = pal.with_alpha(pal.text, v_alpha);
    for frac in [0.25f32, 0.5, 0.75] {
        let y = rect.bottom() - rect.height() * frac;
        painter.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.0, h_color),
        );
    }
    let step = 14.0f32;
    let mut x = rect.left() + step;
    while x < rect.right() - 0.5 {
        painter.line_segment(
            [pos2(x, rect.top()), pos2(x, rect.bottom())],
            Stroke::new(1.0, v_color),
        );
        x += step;
    }
    // linea di base
    painter.line_segment(
        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
        Stroke::new(1.0, pal.track),
    );
    if st.samples.is_empty() || st.timeline_t <= 0.0 || rect.width() < 10.0 || rect.height() < 4.0 {
        return;
    }
    let timeline = st.timeline_t as f32;
    let span = timeline.clamp(1.0, 60.0);
    let start = (timeline - span).max(0.0);
    let visible: Vec<(f32, f64)> = st
        .samples
        .iter()
        .filter(|s| s.t as f32 >= start - 0.02)
        .map(|s| (s.t as f32, s.bps.max(0.0)))
        .collect();
    if visible.is_empty() {
        return;
    }
    let max_bps = visible.iter().map(|(_, b)| *b).fold(0.0f64, f64::max).max(1.0);
    let top = max_bps * 1.12;
    let map = |t: f32, bps: f64| -> Pos2 {
        let x = rect.left() + ((t - start) / span).clamp(0.0, 1.0) * rect.width();
        let y = rect.bottom() - ((bps / top) as f32).clamp(0.0, 1.0) * rect.height();
        pos2(x, y)
    };

    let mut pts: Vec<Pos2> = Vec::with_capacity(visible.len() + 2);
    let first = visible[0];
    let first_pos = map(first.0, first.1);
    if first_pos.x > rect.left() + 0.5 {
        pts.push(pos2(rect.left(), rect.bottom()));
    }
    for (t, bps) in &visible {
        pts.push(map(*t, *bps));
    }
    if pts.len() >= 2 {
        // Riempimento con gradiente: accent in cima → trasparente alla base.
        let top_color = pal.with_alpha(pal.accent, pal.graph_alpha);
        let bottom_color = pal.with_alpha(pal.accent, 0);
        let mut mesh = Mesh::default();
        for w in pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            if (b.x - a.x).abs() < 0.01 {
                continue;
            }
            let base = mesh.vertices.len() as u32;
            mesh.colored_vertex(a, top_color);
            mesh.colored_vertex(b, top_color);
            mesh.colored_vertex(pos2(b.x, rect.bottom()), bottom_color);
            mesh.colored_vertex(pos2(a.x, rect.bottom()), bottom_color);
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
        if !mesh.is_empty() {
            painter.add(Shape::mesh(mesh));
        }
        let last = *pts.last().unwrap();
        painter.line(pts.clone(), Stroke::new(1.5, pal.accent));
        painter.circle_filled(last, 2.0, pal.accent);
    } else {
        painter.circle_filled(pts[0], 2.0, pal.accent);
    }

    // Linea della media mobile (finestra di 10 secondi): smorza i picchi
    // della velocità istantanea e mostra la velocità media reale.
    if show_average && visible.len() >= 2 {
        const AVG_WINDOW_SECS: f32 = 10.0;
        let mut avg_pts: Vec<Pos2> = Vec::with_capacity(visible.len());
        for (i, (t, _)) in visible.iter().enumerate() {
            let oldest = *t - AVG_WINDOW_SECS;
            let from = visible.partition_point(|(tt, _)| *tt < oldest);
            let window = &visible[from.min(i)..=i];
            let avg = window.iter().map(|(_, b)| *b).sum::<f64>() / window.len() as f64;
            avg_pts.push(map(*t, avg));
        }
        if avg_pts.len() >= 2 {
            painter.line(
                avg_pts,
                Stroke::new(1.5, pal.with_alpha(pal.text_secondary, 220)),
            );
        }
    }
}

impl TransferApp {
    fn draw(&mut self, ui: &mut Ui, running: bool) {
        let st = match self.shared.state.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };
        // Spostamento completato: se negli appunti c'è ancora il "taglia" di questi
        // elementi, svuotalo come fa Esplora file.
        if self.mode == OperationMode::Move
            && st.phase == Phase::Done
            && !self.clipboard_cleared
        {
            self.clipboard_cleared = true;
            clipboard::clear_if_cut(&self.sources);
        }
        let fonts = self.fonts.clone();
        let pal = Palette::new(ui.visuals().dark_mode, self.accent);
        let mut action = Actions::default();
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            action.close = true;
        }

        egui::CentralPanel::no_frame().show(ui, |ui| {
            let full = ui.max_rect();
            let painter = ui.painter().clone();
            let pad = 16.0;
            let l = full.left() + SHADOW;
            let t = full.top() + SHADOW;
            let inner_l = l + pad;
            let inner_r = l + CARD_W - pad;
            let inner_w = inner_r - inner_l;

            // --- Dischi coinvolti e qualità del trasferimento -------------
            let show_disks = self.show_disks && self.disks.is_some();
            let mut snap = DiskSnapshot::default();
            let mut report: Option<disks::QualityReport> = None;
            let mut detail_galley: Option<Arc<egui::Galley>> = None;
            let mut detail_h = 0.0f32;
            if show_disks {
                if let Some(mon) = &self.disks {
                    snap = mon.snapshot();
                }
                if st.phase == Phase::Copying && snap.has_labels() {
                    let pairs: Vec<(f64, f64)> =
                        st.samples.iter().map(|p| (p.t, p.bps)).collect();
                    if let Some(avg) = disks::recent_average_bps(&pairs, 10.0) {
                        let rep = disks::evaluate(&snap, avg, st.checksum);
                        if self.disk_details_open {
                            let font = regular(11.0, &fonts);
                            let g = painter.layout(
                                rep.detail.clone(),
                                font,
                                pal.text_secondary,
                                inner_w - 16.0,
                            );
                            detail_h = g.size().y + 12.0;
                            detail_galley = Some(g);
                        }
                        report = Some(rep);
                    }
                }
            }
            let extra = if detail_h > 0.0 { detail_h + 6.0 } else { 0.0 };
            let card_h = if show_disks {
                CARD_H + DISK_ROW_EXTRA + extra
            } else {
                CARD_H
            };
            let window_h = card_h + SHADOW * 2.0;
            if (window_h - self.applied_window_h).abs() > 0.5 {
                self.applied_window_h = window_h;
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::InnerSize(vec2(WINDOW_W, window_h)));
            }
            let card = Rect::from_min_size(pos2(l, t), vec2(CARD_W, card_h));
            let (r, b) = (card.right(), card.bottom());

            // --- Ombra e scheda -------------------------------------------
            let layers = 6i32;
            for i in (1..=layers).rev() {
                let spread = i as f32;
                let frac = spread / (layers as f32 + 1.0);
                let alpha = (pal.shadow_alpha as f32 * (1.0 - frac).powf(1.6)).round() as u8;
                if alpha == 0 {
                    continue;
                }
                let sr = Rect::from_min_max(
                    pos2(l - spread, t - spread + 2.0),
                    pos2(r + spread, b + spread + 2.0),
                );
                painter.rect_filled(sr, CornerRadius::same(8 + i as u8), Color32::from_black_alpha(alpha));
            }
            // Nessun bordo attorno alla scheda: solo l'ombra la stacca dallo sfondo.
            painter.rect_filled(card, CornerRadius::same(8), pal.card);

            // --- Titolo e sottotitolo -------------------------------------
            let title = window_title(&st);
            let dest_text = st.dest_root.display().to_string();
            let title_avail = inner_w - 46.0;
            let title_shown = fit_middle(&painter, &title, semibold(13.5, &fonts), title_avail);
            painter.text(
                pos2(inner_l, t + 21.0),
                Align2::LEFT_CENTER,
                title_shown,
                semibold(13.5, &fonts),
                pal.text,
            );
            let sub_font = regular(11.0, &fonts);
            let dest_label = format!("{} {}", tr!("A", "To"), dest_text);
            let sub_shown = fit_middle(&painter, &dest_label, sub_font.clone(), inner_w);
            painter.text(
                pos2(inner_l, t + 39.5),
                Align2::LEFT_CENTER,
                sub_shown,
                sub_font,
                pal.text_secondary,
            );

            // --- Barra del titolo trascinabile e pulsante di chiusura -----
            let close_rect = Rect::from_min_size(pos2(r - 42.0, t + 5.0), vec2(30.0, 26.0));
            let drag_rect = Rect::from_min_max(pos2(l, t), pos2(close_rect.left(), t + 34.0));
            let drag_resp = ui
                .interact(drag_rect, ui.scope_id().with("rt-title-drag"), Sense::click_and_drag())
                .on_hover_text(format!("{title}\n{dest_text}"));
            if drag_resp.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }

            let close_resp = ui.interact(close_rect, ui.scope_id().with("rt-close"), Sense::click());
            let close_hover = close_resp.hovered();
            let close_down = close_resp.is_pointer_button_down_on();
            if close_hover {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if close_down || close_hover {
                painter.rect_filled(
                    close_rect,
                    CornerRadius::same(4),
                    if close_down { pal.close_pressed } else { pal.close_hover },
                );
            }
            let cc = close_rect.center();
            let cs = 4.5;
            let close_col = if close_hover { pal.text } else { pal.text_secondary };
            let close_stroke = Stroke::new(1.25, close_col);
            painter.line_segment([pos2(cc.x - cs, cc.y - cs), pos2(cc.x + cs, cc.y + cs)], close_stroke);
            painter.line_segment([pos2(cc.x - cs, cc.y + cs), pos2(cc.x + cs, cc.y - cs)], close_stroke);
            if close_resp.clicked() {
                action.close = true;
            }

            // Durante la finestra sui conflitti i controlli sottostanti sono bloccati.
            let interactive = st.phase != Phase::Conflict;

            // --- Barra di avanzamento -------------------------------------
            let bar_rect = Rect::from_min_size(pos2(inner_l, t + 56.5), vec2(inner_w, 5.0));
            painter.rect_filled(bar_rect, CornerRadius::same(3), pal.track);
            let (frac, bar_color) = progress_info(&st, &pal);
            let frac = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.0 };
            if frac > 0.0 {
                let w = (bar_rect.width() * frac).max(5.0).min(bar_rect.width());
                let fr = Rect::from_min_size(bar_rect.min, vec2(w, bar_rect.height()));
                painter.rect_filled(fr, CornerRadius::same(3), bar_color);
            }

            // --- Riga di stato + velocità ---------------------------------
            let (mut left_text, left_color, mut right_text) = status_line(&st, &pal);
            let status_font = regular(12.5, &fonts);
            let right_font = semibold(12.5, &fonts);
            let mut left_w = measure(&painter, &left_text, status_font.clone());
            let mut right_w = measure(&painter, &right_text, right_font.clone());
            if left_w + right_w + 14.0 > inner_w && !right_text.is_empty() {
                // Prova a togliere l'ETA, poi ad accorciare il testo di sinistra.
                if let Some(pos) = right_text.find(" · ") {
                    right_text.truncate(pos);
                    right_w = measure(&painter, &right_text, right_font.clone());
                }
                if left_w + right_w + 14.0 > inner_w {
                    let avail = (inner_w - right_w - 14.0).max(40.0);
                    left_text = fit_middle(&painter, &left_text, status_font.clone(), avail);
                    left_w = measure(&painter, &left_text, status_font.clone());
                }
            }
            let _ = left_w;
            painter.text(
                pos2(inner_l, t + 79.0),
                Align2::LEFT_CENTER,
                left_text,
                status_font,
                left_color,
            );
            if !right_text.is_empty() {
                painter.text(
                    pos2(inner_r, t + 79.0),
                    Align2::RIGHT_CENTER,
                    right_text,
                    right_font,
                    pal.text_secondary,
                );
            }

            // --- Grafico velocità -----------------------------------------
            let graph_rect = Rect::from_min_size(pos2(inner_l, t + 94.0), vec2(inner_w, 59.0));
            draw_graph(&painter, graph_rect, &st, &pal, self.show_average);

            // --- File corrente / messaggio finale --------------------------
            let (file_text, file_color) = file_line(&st, &pal);
            if !file_text.is_empty() {
                let ffont = regular(11.5, &fonts);
                let shown = fit_middle(&painter, &file_text, ffont.clone(), inner_w);
                painter.text(
                    pos2(inner_l, t + 167.5),
                    Align2::LEFT_CENTER,
                    shown,
                    ffont,
                    file_color,
                );
                let significant = !matches!(st.phase, Phase::Copying);
                if significant {
                    let full_tip = match (&st.warning, st.phase) {
                        (Some(w), Phase::Done) => format!("{}\n\n{w}", st.message),
                        _ => file_text.clone(),
                    };
                    let tip_rect = Rect::from_min_size(pos2(inner_l, t + 157.0), vec2(inner_w, 21.0));
                    ui.interact(tip_rect, ui.scope_id().with("rt-file-tip"), Sense::hover())
                        .on_hover_text(full_tip);
                }
            }

            // --- Riga dischi e qualità del trasferimento -------------------
            if show_disks {
                let row_center = t + 188.5;
                let row_font = regular(10.5, &fonts);
                let src_txt = if snap.source_label.is_empty() {
                    "—"
                } else {
                    snap.source_label.as_str()
                };
                let dst_txt = if snap.dest_label.is_empty() {
                    "—"
                } else {
                    snap.dest_label.as_str()
                };
                let left_full = format!(
                    "{} {}  ·  {} {}",
                    tr!("Da", "From"),
                    src_txt,
                    tr!("A", "To"),
                    dst_txt
                );
                let mut right_reserved = 0.0f32;
                if let Some(rep) = &report {
                    let label_font = semibold(11.0, &fonts);
                    let text = rep.quality.label();
                    let tw = measure(&painter, text, label_font.clone());
                    let total = tw + 15.0;
                    right_reserved = total + 10.0;
                    let label_rect = Rect::from_min_max(
                        pos2(inner_r - total - 4.0, row_center - 10.0),
                        pos2(inner_r + 2.0, row_center + 10.0),
                    );
                    let color = match rep.quality {
                        Quality::Excellent => pal.success,
                        Quality::Fair => pal.warning,
                        Quality::Limited => pal.error,
                    };
                    let resp = ui.interact(
                        label_rect,
                        ui.scope_id().with("rt-quality"),
                        Sense::click(),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let resp = resp.on_hover_text(tr!(
                        "Clic per mostrare o nascondere il motivo della valutazione",
                        "Click to show or hide the reason for the rating"
                    ));
                    if resp.clicked() {
                        self.disk_details_open = !self.disk_details_open;
                        ui.ctx().request_repaint();
                    }
                    painter.text(
                        pos2(inner_r - 11.0, row_center - 0.5),
                        Align2::RIGHT_CENTER,
                        text,
                        label_font,
                        color,
                    );
                    let cx = inner_r - 5.0;
                    let tri = if self.disk_details_open {
                        vec![
                            pos2(cx - 3.2, row_center + 1.6),
                            pos2(cx + 3.2, row_center + 1.6),
                            pos2(cx, row_center - 2.0),
                        ]
                    } else {
                        vec![
                            pos2(cx - 3.2, row_center - 1.6),
                            pos2(cx + 3.2, row_center - 1.6),
                            pos2(cx, row_center + 2.0),
                        ]
                    };
                    painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
                }
                let left_max = (inner_w - right_reserved).max(40.0);
                let left_shown = fit_middle(&painter, &left_full, row_font.clone(), left_max);
                painter.text(
                    pos2(inner_l, row_center),
                    Align2::LEFT_CENTER,
                    left_shown,
                    row_font,
                    pal.text_secondary,
                );
                let row_tip = format!(
                    "{}: {}\n{}: {}",
                    tr!("Disco di origine", "Source disk"),
                    src_txt,
                    tr!("Disco di destinazione", "Destination disk"),
                    dst_txt
                );
                let row_rect =
                    Rect::from_min_size(pos2(inner_l, row_center - 10.0), vec2(left_max, 20.0));
                ui.interact(row_rect, ui.scope_id().with("rt-disk-row"), Sense::hover())
                    .on_hover_text(row_tip);
            }

            // --- Pannello con il motivo della valutazione -----------------
            if let Some(galley) = detail_galley {
                let dpan = Rect::from_min_size(pos2(inner_l, t + 199.0), vec2(inner_w, detail_h));
                painter.rect_filled(
                    dpan,
                    CornerRadius::same(4),
                    pal.with_alpha(pal.track, if pal.dark { 120 } else { 150 }),
                );
                painter.galley(
                    pos2(dpan.left() + 8.0, dpan.top() + 6.0),
                    galley,
                    pal.text_secondary,
                );
            }

            // --- Riga inferiore: casella checksum e pulsanti ---------------
            let y0 = if show_disks {
                t + 204.0 + extra
            } else {
                t + 183.0
            };
            let bh = 26.0;

            let cb_enabled = interactive && matches!(st.phase, Phase::Preparing | Phase::Copying);
            let cb_label = tr!(
                "Verifica checksum dopo la copia",
                "Verify checksum after copying"
            );
            let cb_font = regular(11.5, &fonts);
            let cb_label_w = measure(&painter, cb_label, cb_font.clone());
            let cb_box = Rect::from_min_size(pos2(inner_l, y0 + (bh - 16.0) * 0.5), vec2(16.0, 16.0));
            let cb_label_x = cb_box.right() + 8.0;
            let cb_hit = Rect::from_min_max(cb_box.min, pos2(cb_label_x + cb_label_w + 4.0, cb_box.max.y));
            let cb_resp = ui.interact(
                cb_hit,
                ui.scope_id().with("rt-checksum"),
                if cb_enabled { Sense::click() } else { Sense::hover() },
            );
            if cb_enabled {
                if cb_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if cb_resp.clicked() {
                    action.checksum = Some(!st.checksum);
                }
                let _ = cb_resp.on_hover_text(tr!(
                    "Confronta il checksum BLAKE3 di ogni file dopo la copia.\nNello spostamento l'origine viene eliminata solo se la verifica riesce.",
                    "Compares the BLAKE3 checksum of every file after copying.\nWhen moving, the source is deleted only if verification succeeds."
                ));
            }
            if st.checksum {
                let fill = if cb_enabled { pal.accent } else { pal.text_secondary };
                painter.rect_filled(cb_box, CornerRadius::same(3), fill);
                let check_col = if cb_enabled {
                    pal.on_accent
                } else {
                    pal.card
                };
                let bx = cb_box.left();
                let by = cb_box.top();
                painter.line(
                    vec![pos2(bx + 3.4, by + 8.3), pos2(bx + 6.7, by + 11.6), pos2(bx + 12.7, by + 4.7)],
                    Stroke::new(1.8, check_col),
                );
            } else {
                painter.rect_stroke(
                    cb_box,
                    CornerRadius::same(3),
                    Stroke::new(1.2, if cb_enabled { pal.checkbox_border } else { pal.track }),
                    StrokeKind::Inside,
                );
            }
            let cb_text_col = if cb_enabled { pal.text } else { pal.text_secondary };
            painter.text(
                pos2(cb_label_x, y0 + bh * 0.5 - 0.5),
                Align2::LEFT_CENTER,
                cb_label,
                cb_font,
                cb_text_col,
            );

            let mut x_right = inner_r;
            let open_folder = tr!("Apri cartella", "Open folder");
            let close_label = tr!("Chiudi", "Close");
            let open_log = tr!("Apri registro", "Open log");
            let cancel_label = tr!("Annulla", "Cancel");
            match st.phase {
                Phase::Done => {
                    let pr = next_btn_rect(&painter, &fonts, &mut x_right, y0, bh, open_folder);
                    if button(ui, &painter, "done-open", pr, open_folder, BtnKind::Primary, interactive, &pal, &fonts) {
                        action.open = Some(st.dest_root.clone());
                    }
                    let sr = next_btn_rect(&painter, &fonts, &mut x_right, y0, bh, close_label);
                    if button(ui, &painter, "done-close", sr, close_label, BtnKind::Standard, interactive, &pal, &fonts) {
                        action.close = true;
                    }
                }
                Phase::Failed | Phase::Cancelled => {
                    let pr = next_btn_rect(&painter, &fonts, &mut x_right, y0, bh, open_log);
                    let target = st
                        .report_path
                        .clone()
                        .filter(|p| p.is_file())
                        .or_else(|| st.run_dir.clone().filter(|d| d.is_dir()));
                    let can_open = interactive && target.is_some();
                    if button(ui, &painter, "end-open", pr, open_log, BtnKind::Primary, can_open, &pal, &fonts) {
                        action.open = target;
                    }
                    let sr = next_btn_rect(&painter, &fonts, &mut x_right, y0, bh, close_label);
                    if button(ui, &painter, "end-close", sr, close_label, BtnKind::Standard, interactive, &pal, &fonts) {
                        action.close = true;
                    }
                }
                _ => {
                    let pause_label = if st.paused {
                        tr!("Riprendi", "Resume")
                    } else {
                        tr!("Pausa", "Pause")
                    };
                    let pr = next_btn_rect(&painter, &fonts, &mut x_right, y0, bh, pause_label);
                    let pause_enabled =
                        interactive && matches!(st.phase, Phase::Copying | Phase::Verifying);
                    if button(ui, &painter, "run-pause", pr, pause_label, BtnKind::Standard, pause_enabled, &pal, &fonts) {
                        action.pause = true;
                    }
                    let cr = next_btn_rect(&painter, &fonts, &mut x_right, y0, bh, cancel_label);
                    if button(ui, &painter, "run-cancel", cr, cancel_label, BtnKind::Standard, interactive, &pal, &fonts) {
                        action.cancel = true;
                    }
                }
            }

            // --- Finestra di conferma per i file già presenti --------------
            if st.phase == Phase::Conflict {
                let top = t + 50.0;
                let overlay = Rect::from_min_max(pos2(l + 1.0, top), pos2(r - 1.0, b - 1.0));
                painter.rect_filled(
                    overlay,
                    CornerRadius { nw: 0, ne: 0, sw: 7, se: 7 },
                    pal.overlay,
                );
                let modal = Rect::from_min_max(pos2(inner_l, top + 10.0), pos2(inner_r, b - 10.0));
                painter.rect_filled(modal, CornerRadius::same(8), pal.modal);
                painter.rect_stroke(
                    modal,
                    CornerRadius::same(8),
                    Stroke::new(1.0, pal.modal_border),
                    StrokeKind::Inside,
                );
                painter.text(
                    pos2(modal.left() + 16.0, modal.top() + 17.0),
                    Align2::LEFT_CENTER,
                    if st.self_conflict && st.conflicts == 1 {
                        tr!(
                            "Il file esiste già nella destinazione",
                            "The file already exists in the destination"
                        )
                    } else {
                        tr!(
                            "File già presenti nella destinazione",
                            "Files already in the destination"
                        )
                    },
                    semibold(13.0, &fonts),
                    pal.text,
                );
                let (line1, line2) = if st.self_conflict {
                    self_conflict_body(st.conflicts)
                } else {
                    conflict_body(st.conflicts)
                };
                let body_font = regular(11.5, &fonts);
                let maxw = modal.width() - 32.0;
                painter.text(
                    pos2(modal.left() + 16.0, modal.top() + 39.0),
                    Align2::LEFT_CENTER,
                    fit_middle(&painter, &line1, body_font.clone(), maxw),
                    body_font.clone(),
                    pal.text_secondary,
                );
                painter.text(
                    pos2(modal.left() + 16.0, modal.top() + 54.0),
                    Align2::LEFT_CENTER,
                    fit_middle(&painter, &line2, body_font.clone(), maxw),
                    body_font,
                    pal.text_secondary,
                );
                let m_bh = 26.0;
                let m_y = modal.bottom() - 10.0 - m_bh;
                let mut mx = modal.right() - 14.0;
                let overwrite_label = tr!("Sovrascrivi", "Overwrite");
                let ca_label = tr!("Annulla", "Cancel");
                if st.self_conflict {
                    let rename_label = tr!("Copia con nuovo nome", "Copy with new name");
                    let ov = next_btn_rect(&painter, &fonts, &mut mx, m_y, m_bh, overwrite_label);
                    let rn = next_btn_rect(&painter, &fonts, &mut mx, m_y, m_bh, rename_label);
                    let ca = next_btn_rect(&painter, &fonts, &mut mx, m_y, m_bh, ca_label);
                    if button(ui, &painter, "cf-overwrite", ov, overwrite_label, BtnKind::Primary, true, &pal, &fonts) {
                        action.conflict = Some(ConflictDecision::Overwrite);
                    }
                    if button(ui, &painter, "cf-rename", rn, rename_label, BtnKind::Standard, true, &pal, &fonts) {
                        action.conflict = Some(ConflictDecision::Rename);
                    }
                    if button(ui, &painter, "cf-cancel", ca, ca_label, BtnKind::Standard, true, &pal, &fonts) {
                        action.conflict = Some(ConflictDecision::Cancel);
                    }
                } else {
                    let skip_label = tr!("Salta esistenti", "Skip existing");
                    let ov = next_btn_rect(&painter, &fonts, &mut mx, m_y, m_bh, overwrite_label);
                    let sk = next_btn_rect(&painter, &fonts, &mut mx, m_y, m_bh, skip_label);
                    let ca = next_btn_rect(&painter, &fonts, &mut mx, m_y, m_bh, ca_label);
                    if button(ui, &painter, "cf-overwrite", ov, overwrite_label, BtnKind::Primary, true, &pal, &fonts) {
                        action.conflict = Some(ConflictDecision::Overwrite);
                    }
                    if button(ui, &painter, "cf-skip", sk, skip_label, BtnKind::Standard, true, &pal, &fonts) {
                        action.conflict = Some(ConflictDecision::Skip);
                    }
                    if button(ui, &painter, "cf-cancel", ca, ca_label, BtnKind::Standard, true, &pal, &fonts) {
                        action.conflict = Some(ConflictDecision::Cancel);
                    }
                }
            }
        });

        // --- Applica le azioni richieste dall'utente ------------------------
        if let Some(v) = action.checksum {
            self.handle.set_checksum(v);
            // Ricorda l'ultima scelta fatta (usata dalla modalità «Ricorda l'ultima scelta»).
            Settings::remember_checksum_choice(v);
        }
        if action.pause {
            self.handle.toggle_pause();
        }
        if let Some(d) = action.conflict {
            self.handle.decide_conflict(d);
        }
        if action.cancel {
            self.handle.cancel();
        }
        if let Some(path) = &action.open {
            native::shell_open(path);
        }
        if action.close {
            self.request_close(ui.ctx(), running);
        }
    }
}

// ---------------------------------------------------------------------------
// Icona dell'applicazione (generata a runtime)
// ---------------------------------------------------------------------------

/// Icona 64×64 per la finestra (stesso disegno del file `.ico` incorporato).
pub(crate) fn app_icon() -> egui::IconData {
    const N: usize = 64;
    egui::IconData {
        rgba: crate::icon::icon_rgba(N),
        width: N as u32,
        height: N as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_conflict_texts_are_italian() {
        assert_eq!(
            conflict_body(1),
            (
                "1 file è già presente nella destinazione con contenuto diverso.".to_string(),
                "Vuoi sovrascriverlo o saltarlo?".to_string()
            )
        );
        let (l1, l2) = conflict_body(1234);
        assert!(l1.starts_with("1.234 file sono già presenti"));
        assert_eq!(l2, "Vuoi sovrascriverli o saltarli?");
        let (s1, s2) = self_conflict_body(1);
        assert_eq!(s1, "Il file è già in questa cartella.");
        assert!(s2.contains("- Copia"));
    }

    #[test]
    fn icon_has_expected_dimensions() {
        let icon = app_icon();
        assert_eq!(icon.width, 64);
        assert_eq!(icon.height, 64);
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        // angolo trasparente, centro opaco
        assert_eq!(icon.rgba[3], 0);
        let center = (32 * 64 + 32) * 4;
        assert_eq!(icon.rgba[center + 3], 255);
    }
}
