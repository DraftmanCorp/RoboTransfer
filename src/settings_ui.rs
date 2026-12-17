//! Finestra Impostazioni di RoboTransfer.
//!
//! Viene aperta dal clic sull'icona nell'area di notifica, dal menu dell'icona
//! o avviando `RoboTransfer.exe` senza argomenti. Le modifiche vengono salvate
//! subito in `%LOCALAPPDATA%\RoboTransfer\settings.json`.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{
    self, Align, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Key, Layout, Margin,
    RichText, Sense, Stroke, StrokeKind, TextStyle, Ui, ViewportCommand, pos2, vec2,
};

use crate::autostart;
use crate::i18n::{self, Lang};
use crate::settings::{self, ChecksumMode, LanguageSetting, Settings, format_hex_color};
use crate::tray;
use crate::update;
use crate::{tr, trf};
use crate::ui::{self, FontSet};

/// Colori predefiniti proposti nelle impostazioni.
const PRESETS: [(&str, (u8, u8, u8)); 8] = [
    ("#4CC2FF", (0x4c, 0xc2, 0xff)),
    ("#0078D4", (0x00, 0x78, 0xd4)),
    ("#2FB47C", (0x2f, 0xb4, 0x7c)),
    ("#8B5CF6", (0x8b, 0x5c, 0xf6)),
    ("#F97316", (0xf9, 0x73, 0x16)),
    ("#EC4899", (0xec, 0x48, 0x99)),
    ("#EAB308", (0xea, 0xb3, 0x08)),
    ("#EF4444", (0xef, 0x44, 0x44)),
];

fn default_accent(dark: bool) -> (u8, u8, u8) {
    if dark {
        (0x4c, 0xc2, 0xff)
    } else {
        (0x00, 0x5f, 0xb8)
    }
}

fn contrast_text(rgb: (u8, u8, u8)) -> Color32 {
    let (r, g, b) = rgb;
    let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    if luma > 150.0 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

/// Avvia la finestra delle impostazioni (processo `settings-window`).
pub fn run_settings_window() -> Result<(), String> {
    let settings = Settings::load();
    i18n::set_lang(settings.resolved_language());

    let viewport = egui::ViewportBuilder::default()
        .with_title(tray::settings_window_title())
        .with_inner_size(vec2(560.0, 820.0))
        .with_min_inner_size(vec2(560.0, 420.0))
        .with_resizable(true)
        .with_icon(Arc::new(ui::app_icon()));
    let native_options = eframe::NativeOptions {
        viewport,
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    let creator = Box::new(
        move |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
            let fonts = ui::install_fonts(&cc.egui_ctx);
            apply_style(&cc.egui_ctx, &fonts);
            Ok(Box::new(SettingsApp::new(fonts, settings)))
        },
    );
    eframe::run_native("RoboTransferSettings", native_options, creator).map_err(|e| {
        trf!(
            "Impossibile avviare la finestra delle impostazioni:\n{e}",
            "Cannot start the settings window:\n{e}"
        )
    })
}

fn apply_style(ctx: &Context, fonts: &FontSet) {
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(20.0, fonts.semibold.clone()),
        );
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(13.5, fonts.regular.clone()));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::new(13.5, fonts.regular.clone()));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::new(11.5, fonts.regular.clone()));
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(14.0, 6.0);
    });
}

/// Esito dell'ultimo controllo aggiornamenti nella finestra Impostazioni.
enum UpdateCheckState {
    Idle,
    Checking,
    UpToDate(String),
    Available(String),
    Error(String),
}

struct SettingsApp {
    settings: Settings,
    fonts: FontSet,
    autostart_enabled: bool,
    status: Option<(String, bool)>,
    sounds: Vec<String>,
    update_state: UpdateCheckState,
    update_rx: Option<Receiver<Result<String, String>>>,
}

impl SettingsApp {
    fn new(fonts: FontSet, settings: Settings) -> Self {
        Self {
            settings,
            fonts,
            autostart_enabled: autostart::is_enabled(),
            status: None,
            sounds: crate::sound::available_sounds(),
            update_state: UpdateCheckState::Idle,
            update_rx: None,
        }
    }

    fn font(&self, size: f32, semibold: bool) -> FontId {
        if semibold {
            ui::semibold(size, &self.fonts)
        } else {
            ui::regular(size, &self.fonts)
        }
    }

    fn save(&mut self) {
        match self.settings.save() {
            Ok(()) => self.status = None,
            Err(e) => self.status = Some((e, true)),
        }
    }

    fn section_title(&self, ui: &mut Ui, text: &str) {
        ui.add_space(2.0);
        ui.label(
            RichText::new(text)
                .font(self.font(13.0, true))
                .strong(),
        );
    }

    fn hint(&self, ui: &mut Ui, text: &str) {
        ui.label(
            RichText::new(text)
                .font(self.font(11.5, false))
                .color(ui.visuals().weak_text_color()),
        );
    }

    fn draw_appearance(&mut self, ui: &mut Ui) {
        self.section_title(ui, tr!("Aspetto", "Appearance"));
        Frame::group(ui.style())
            .corner_radius(10)
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.label(tr!(
                    "Colore di barra di avanzamento e grafico",
                    "Progress bar and graph color"
                ));
                ui.add_space(2.0);

                let dark = ui.visuals().dark_mode;
                let current = self.settings.accent_rgb();
                let selected_rgb = current.unwrap_or_else(|| default_accent(dark));

                ui.horizontal_wrapped(|ui| {
                    for (hex, rgb) in PRESETS {
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                        let color = Color32::from_rgb(rgb.0, rgb.1, rgb.2);
                        let selected = current == Some(rgb);
                        let painter = ui.painter();
                        let inner = rect.shrink(3.0);
                        painter.rect_filled(inner, CornerRadius::same(7), color);
                        if selected {
                            let ring = ui.visuals().strong_text_color();
                            painter.rect_stroke(
                                rect.shrink(1.0),
                                CornerRadius::same(9),
                                Stroke::new(2.0, ring),
                                StrokeKind::Inside,
                            );
                            let c = inner.center();
                            let tick = contrast_text(rgb);
                            painter.line(
                                vec![
                                    pos2(c.x - 5.0, c.y + 0.2),
                                    pos2(c.x - 1.4, c.y + 3.8),
                                    pos2(c.x + 5.4, c.y - 3.6),
                                ],
                                Stroke::new(2.0, tick),
                            );
                        } else if resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            let ring = ui.visuals().weak_text_color();
                            painter.rect_stroke(
                                rect.shrink(1.0),
                                CornerRadius::same(9),
                                Stroke::new(1.0, ring),
                                StrokeKind::Inside,
                            );
                        }
                        if resp.clicked() {
                            self.settings.accent_color = Some(hex.to_string());
                            self.save();
                        }
                        let _ = resp.on_hover_text(hex);
                    }
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let mut rgb = [selected_rgb.0, selected_rgb.1, selected_rgb.2];
                    if ui
                        .color_edit_button_srgb(&mut rgb)
                        .on_hover_text(tr!(
                            "Scegli un colore personalizzato",
                            "Choose a custom color"
                        ))
                        .changed()
                    {
                        self.settings.accent_color = Some(format_hex_color(rgb[0], rgb[1], rgb[2]));
                        self.save();
                    }
                    ui.label(tr!("Colore personalizzato", "Custom color"));
                    if current.is_some() {
                        ui.add_space(8.0);
                        if ui.button(tr!("Predefinito", "Default")).clicked() {
                            self.settings.accent_color = None;
                            self.save();
                        }
                    }
                });

                ui.add_space(6.0);
                color_preview(ui, selected_rgb, dark);
            });
    }

    fn draw_transfer(&mut self, ui: &mut Ui) {
        self.section_title(ui, tr!("Trasferimento", "Transfer"));
        Frame::group(ui.style())
            .corner_radius(10)
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(tr!(
                        "Verifica checksum dopo la copia",
                        "Verify checksum after copying"
                    ))
                    .font(self.font(13.0, true)),
                );
                ui.add_space(2.0);
                let mut changed = false;
                changed |= ui
                    .radio_value(
                        &mut self.settings.checksum_mode,
                        ChecksumMode::AlwaysOn,
                        tr!("Sempre attiva", "Always on"),
                    )
                    .changed();
                changed |= ui
                    .radio_value(
                        &mut self.settings.checksum_mode,
                        ChecksumMode::AlwaysOff,
                        tr!("Sempre disattivata", "Always off"),
                    )
                    .changed();
                changed |= ui
                    .radio_value(
                        &mut self.settings.checksum_mode,
                        ChecksumMode::RememberLast,
                        tr!("Ricorda l'ultima scelta", "Remember the last choice"),
                    )
                    .changed();
                if changed {
                    self.save();
                }
                let last = self.settings.last_checksum_choice.unwrap_or(true);
                self.hint(
                    ui,
                    &trf!(
                        "Ultima scelta fatta: {}.",
                        "Last choice made: {}.",
                        if last {
                            tr!("attiva", "on")
                        } else {
                            tr!("disattivata", "off")
                        }
                    ),
                );

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                let mut auto_close = self.settings.auto_close_on_finish;
                if ui
                    .checkbox(
                        &mut auto_close,
                        tr!(
                            "Chiudi automaticamente la finestra al termine del trasferimento",
                            "Automatically close the transfer window when finished"
                        ),
                    )
                    .changed()
                {
                    self.settings.auto_close_on_finish = auto_close;
                    self.save();
                }
                self.hint(
                    ui,
                    tr!(
                        "Come il dialogo di Windows: a fine copia la finestra si chiude da sola. Se disattivato, resta aperta finché non la chiudi.",
                        "Like the Windows dialog: when done, the window closes by itself. If disabled, it stays open until you close it."
                    ),
                );

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                let mut sound_enabled = self.settings.sound_enabled;
                if ui
                    .checkbox(
                        &mut sound_enabled,
                        tr!(
                            "Riproduci un suono al termine del trasferimento",
                            "Play a sound when the transfer finishes"
                        ),
                    )
                    .changed()
                {
                    self.settings.sound_enabled = sound_enabled;
                    self.save();
                    if sound_enabled {
                        crate::sound::play_async(self.settings.sound_file.as_deref());
                    }
                }

                let current_choice = self.settings.sound_file.clone();
                ui.add_enabled_ui(self.settings.sound_enabled, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(tr!("Suono", "Sound"));
                        let default_label = tr!("Predefinito di Windows", "Windows default");
                        let selected = current_choice
                            .clone()
                            .unwrap_or_else(|| default_label.to_string());
                        let mut new_choice = current_choice.clone();
                        egui::ComboBox::from_id_salt("rt-sound")
                            .selected_text(selected)
                            .width(250.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut new_choice, None, default_label);
                                for name in &self.sounds {
                                    let label = name
                                        .strip_suffix(".wav")
                                        .or_else(|| name.strip_suffix(".WAV"))
                                        .unwrap_or(name);
                                    ui.selectable_value(
                                        &mut new_choice,
                                        Some(name.clone()),
                                        label,
                                    );
                                }
                            });
                        if ui.button(tr!("Prova", "Test")).clicked() {
                            crate::sound::play_async(current_choice.as_deref());
                        }
                        if new_choice != current_choice {
                            self.settings.sound_file = new_choice.clone();
                            self.save();
                            crate::sound::play_async(new_choice.as_deref());
                        }
                    });
                });
                self.hint(
                    ui,
                    tr!(
                        "Il suono viene riprodotto quando copia, spostamento e verifica sono conclusi. I suoni sono quelli di Windows (cartella Media).",
                        "The sound plays when copy, move and verification are finished. Sounds come from Windows (Media folder)."
                    ),
                );

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                if ui
                    .checkbox(
                        &mut self.settings.speed_average,
                        tr!(
                            "Mostra nel grafico la media mobile della velocità (10 secondi)",
                            "Show the moving average speed in the graph (10 seconds)"
                        ),
                    )
                    .changed()
                {
                    self.save();
                }
                self.hint(
                    ui,
                    tr!(
                        "La linea chiara unisce i picchi della velocità istantanea e mostra la velocità media reale del trasferimento.",
                        "The light line smooths the peaks of the instantaneous speed and shows the real average transfer speed."
                    ),
                );

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                if ui
                    .checkbox(
                        &mut self.settings.disk_info,
                        tr!(
                            "Mostra nel popup i dischi coinvolti e la qualità del trasferimento",
                            "Show the disks involved and the transfer quality in the popup"
                        ),
                    )
                    .changed()
                {
                    self.save();
                }
                self.hint(
                    ui,
                    tr!(
                        "Aggiunge una riga con i due dischi e un'etichetta: Ottimo, Migliorabile o Limitato. Clic sull'etichetta per leggere il motivo della valutazione.",
                        "Adds a row with both disks and a label: Excellent, Fair or Limited. Click the label to read the reason for the rating."
                    ),
                );
            });
    }

    fn draw_system(&mut self, ui: &mut Ui, ctx: &Context) {
        self.section_title(ui, tr!("Sistema", "System"));
        Frame::group(ui.style())
            .corner_radius(10)
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                if ui
                    .checkbox(
                        &mut self.settings.show_tray_icon,
                        tr!(
                            "Mostra l'icona nell'area di notifica (tray)",
                            "Show the notification area (tray) icon"
                        ),
                    )
                    .changed()
                {
                    self.save();
                    tray::notify_settings_changed();
                }
                self.hint(
                    ui,
                    tr!(
                        "Se l'icona è nascosta RoboTransfer resta comunque in esecuzione in background. Per riaprire queste impostazioni, avvia di nuovo RoboTransfer.exe (menu Start o collegamento). Per chiuderlo subito usa il Task Manager, oppure «Esci» dal menu dell'icona.",
                        "If the icon is hidden, RoboTransfer keeps running in the background. To open these settings again, run RoboTransfer.exe again (Start menu or shortcut). To close it now, use Task Manager, or «Exit» from the icon menu."
                    ),
                );

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                let mut auto = self.autostart_enabled;
                if ui
                    .checkbox(
                        &mut auto,
                        tr!(
                            "Avvia RoboTransfer all'avvio di Windows (in background)",
                            "Start RoboTransfer when Windows starts (in background)"
                        ),
                    )
                    .changed()
                {
                    match autostart::set_enabled(auto) {
                        Ok(()) => {
                            self.autostart_enabled = autostart::is_enabled();
                            self.status = None;
                        }
                        Err(e) => {
                            self.autostart_enabled = autostart::is_enabled();
                            self.status = Some((e, true));
                        }
                    }
                }
                self.hint(
                    ui,
                    tr!(
                        "RoboTransfer parte in background. Se l'icona è visibile: clic per le impostazioni, clic destro per il menu.",
                        "RoboTransfer starts in the background. If the icon is visible: click for settings, right-click for the menu."
                    ),
                );

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(tr!("Lingua", "Language"));
                    let label = match self.settings.language {
                        LanguageSetting::Auto => match Lang::detect_system() {
                            Lang::It => tr!("Automatica (italiano)", "Automatic (Italian)"),
                            Lang::En => tr!("Automatica (inglese)", "Automatic (English)"),
                        },
                        LanguageSetting::It => "Italiano",
                        LanguageSetting::En => "English",
                    };
                    let mut new_lang = self.settings.language;
                    egui::ComboBox::from_id_salt("rt-language")
                        .selected_text(label)
                        .width(230.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut new_lang,
                                LanguageSetting::Auto,
                                tr!(
                                    "Automatica (lingua di Windows)",
                                    "Automatic (Windows language)"
                                ),
                            );
                            ui.selectable_value(&mut new_lang, LanguageSetting::It, "Italiano");
                            ui.selectable_value(&mut new_lang, LanguageSetting::En, "English");
                        });
                    if new_lang != self.settings.language {
                        self.settings.language = new_lang;
                        i18n::set_lang(self.settings.resolved_language());
                        self.save();
                        crate::native::update_shell_menu_labels(self.settings.resolved_language());
                        tray::notify_language_changed();
                        ctx.send_viewport_cmd(ViewportCommand::Title(
                            tray::settings_window_title().to_string(),
                        ));
                        ctx.request_repaint();
                    }
                });
                self.hint(
                    ui,
                    tr!(
                        "La lingua predefinita segue quella di Windows (italiano o inglese). Viene applicata anche alle voci Copia, Taglia e Incolla con RoboTransfer nel menu contestuale di Esplora file.",
                        "The default language follows Windows (Italian or English). It also applies to the Copy, Cut and Paste with RoboTransfer entries in the File Explorer context menu."
                    ),
                );
            });
    }

    fn start_update_check(&mut self, ctx: &Context) {
        if matches!(self.update_state, UpdateCheckState::Checking) {
            return;
        }
        self.update_state = UpdateCheckState::Checking;
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = update::fetch_latest_version();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn poll_update_check(&mut self, ctx: &Context) {
        let Some(rx) = self.update_rx.as_ref() else {
            return;
        };
        let received = rx.try_recv();
        match received {
            Ok(Ok(latest)) => {
                self.update_rx = None;
                let now = update::now_secs();
                self.settings.last_update_check = now;
                Settings::record_update_check(now);
                self.update_state = if update::is_newer(&latest, update::current_version()) {
                    UpdateCheckState::Available(latest)
                } else {
                    UpdateCheckState::UpToDate(latest)
                };
            }
            Ok(Err(e)) => {
                self.update_rx = None;
                self.update_state = UpdateCheckState::Error(e);
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => {
                self.update_rx = None;
                self.update_state = UpdateCheckState::Error(
                    tr!("Controllo non riuscito.", "Update check failed.").to_string(),
                );
            }
        }
    }

    fn draw_info(&mut self, ui: &mut Ui, ctx: &Context) {
        self.section_title(ui, tr!("Info su RoboTransfer", "About RoboTransfer"));
        Frame::group(ui.style())
            .corner_radius(10)
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr!("Versione installata:", "Installed version:"));
                    ui.label(
                        RichText::new(update::current_version()).font(self.font(13.5, true)),
                    );
                });
                ui.add_space(6.0);

                if ui
                    .checkbox(
                        &mut self.settings.check_updates,
                        tr!(
                            "Controlla aggiornamenti ogni giorno",
                            "Check for updates every day"
                        ),
                    )
                    .changed()
                {
                    self.save();
                }
                self.hint(
                    ui,
                    tr!(
                        "Una volta al giorno RoboTransfer controlla su GitHub se c'è una nuova versione e, se l'icona è visibile, mostra una notifica.",
                        "Once a day RoboTransfer checks GitHub for a new version and, if the icon is visible, shows a notification."
                    ),
                );
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    let checking = matches!(self.update_state, UpdateCheckState::Checking);
                    ui.add_enabled_ui(!checking, |ui| {
                        if ui.button(tr!("Cerca adesso", "Check now")).clicked() {
                            self.start_update_check(ctx);
                        }
                    });
                    if checking {
                        ui.label(tr!("Controllo in corso…", "Checking…"));
                    }
                });

                match &self.update_state {
                    UpdateCheckState::Idle | UpdateCheckState::Checking => {}
                    UpdateCheckState::UpToDate(latest) => {
                        ui.label(
                            RichText::new(trf!(
                                "RoboTransfer è aggiornato (versione {latest}).",
                                "RoboTransfer is up to date (version {latest})."
                            ))
                            .font(self.font(12.5, false)),
                        );
                    }
                    UpdateCheckState::Available(latest) => {
                        ui.label(
                            RichText::new(trf!(
                                "Nuova versione disponibile: {latest}",
                                "New version available: {latest}"
                            ))
                            .font(self.font(13.0, true)),
                        );
                        if ui
                            .button(tr!("Apri la pagina Releases", "Open the Releases page"))
                            .clicked()
                        {
                            crate::native::open_url(update::RELEASES_URL);
                        }
                    }
                    UpdateCheckState::Error(message) => {
                        ui.label(
                            RichText::new(message)
                                .font(self.font(12.5, false))
                                .color(ui.visuals().error_fg_color),
                        );
                    }
                }
            });
    }

    fn draw_advanced(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new(tr!("Avanzate", "Advanced"))
            .default_open(false)
            .show(ui, |ui| {
                Frame::group(ui.style())
                    .corner_radius(10)
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        let mut changed = false;
                        ui.horizontal(|ui| {
                            ui.label(tr!("Thread Robocopy", "Robocopy threads"));
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.settings.threads, 1..=128)
                                        .clamping(egui::SliderClamping::Always),
                                )
                                .changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label(tr!(
                                "Thread verifica checksum (0 = automatico)",
                                "Checksum verification threads (0 = automatic)"
                            ));
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut self.settings.verify_threads)
                                        .range(0..=64)
                                        .speed(0.2),
                                )
                                .changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label(tr!("Tentativi Robocopy", "Robocopy retries"));
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut self.settings.retries)
                                        .range(0..=20)
                                        .speed(0.1),
                                )
                                .changed();
                            ui.add_space(12.0);
                            ui.label(tr!("Attesa (s)", "Wait (s)"));
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut self.settings.retry_wait_secs)
                                        .range(1..=60)
                                        .speed(0.2),
                                )
                                .changed();
                        });
                        changed |= ui
                            .checkbox(
                                &mut self.settings.unbuffered_io,
                                tr!(
                                    "I/O non bufferizzato (consigliato per file molto grandi)",
                                    "Unbuffered I/O (recommended for very large files)"
                                ),
                            )
                            .changed();
                        if changed {
                            self.settings = self.settings.clone().sanitized();
                            self.save();
                        }
                    });
            });
    }
}

impl eframe::App for SettingsApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_update_check(&ctx);
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("RoboTransfer")
                                .font(self.font(23.0, true)),
                        );
                        ui.label(
                            RichText::new(tr!("Impostazioni", "Settings"))
                                .font(self.font(13.0, false))
                                .color(ui.visuals().weak_text_color()),
                        );
                    });
                });
                ui.add_space(6.0);
                ui.separator();

                self.draw_appearance(ui);
                ui.add_space(8.0);
                self.draw_transfer(ui);
                ui.add_space(8.0);
                self.draw_system(ui, &ctx);
                ui.add_space(8.0);
                self.draw_advanced(ui);
                ui.add_space(8.0);
                self.draw_info(ui, &ctx);

                if let Some((message, is_error)) = &self.status {
                    ui.add_space(6.0);
                    let color = if *is_error {
                        ui.visuals().error_fg_color
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.label(RichText::new(message).font(self.font(12.0, false)).color(color));
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(tr!("Apri cartella dati", "Open data folder"))
                        .clicked()
                    {
                        crate::native::shell_open(&settings::data_dir());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let accent = self
                            .settings
                            .accent_rgb()
                            .unwrap_or_else(|| default_accent(ui.visuals().dark_mode));
                        let fill = Color32::from_rgb(accent.0, accent.1, accent.2);
                        let text_color = contrast_text(accent);
                        let button = egui::Button::new(
                            RichText::new(tr!("Chiudi", "Close"))
                                .font(self.font(13.5, true))
                                .color(text_color),
                        )
                        .fill(fill);
                        if ui.add(button).clicked() {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                    });
                });
                ui.add_space(4.0);
            });
        });
    }
}

fn color_preview(ui: &mut Ui, rgb: (u8, u8, u8), dark: bool) {
    let accent = Color32::from_rgb(rgb.0, rgb.1, rgb.2);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 55.0), Sense::hover());
    let painter = ui.painter();
    let visuals = ui.visuals();
    let card = if dark {
        Color32::from_rgb(38, 38, 38)
    } else {
        Color32::from_rgb(236, 236, 236)
    };
    let track = if dark {
        Color32::from_rgb(66, 66, 66)
    } else {
        Color32::from_rgb(212, 212, 212)
    };
    painter.rect_filled(rect, CornerRadius::same(8), card);

    // Barra di avanzamento
    let bar = egui::Rect::from_min_size(pos2(rect.left() + 14.0, rect.top() + 12.0), vec2(rect.width() - 28.0, 5.0));
    painter.rect_filled(bar, CornerRadius::same(3), track);
    let fill = egui::Rect::from_min_size(bar.min, vec2(bar.width() * 0.62, bar.height()));
    painter.rect_filled(fill, CornerRadius::same(3), accent);

    // Mini grafico con griglia leggerissima e area colorata
    let graph = egui::Rect::from_min_max(
        pos2(rect.left() + 14.0, rect.top() + 26.0),
        pos2(rect.right() - 14.0, rect.bottom() - 9.0),
    );
    let grid = if dark {
        Color32::from_white_alpha(14)
    } else {
        Color32::from_black_alpha(12)
    };
    for frac in [0.25f32, 0.5, 0.75] {
        let y = graph.bottom() - graph.height() * frac;
        painter.line_segment(
            [pos2(graph.left(), y), pos2(graph.right(), y)],
            Stroke::new(1.0, grid),
        );
    }
    let grid_v = if dark {
        Color32::from_white_alpha(9)
    } else {
        Color32::from_black_alpha(7)
    };
    let step = 14.0f32;
    let mut x = graph.left() + step;
    while x < graph.right() - 0.5 {
        painter.line_segment(
            [pos2(x, graph.top()), pos2(x, graph.bottom())],
            Stroke::new(1.0, grid_v),
        );
        x += step;
    }
    let heights = [0.22f32, 0.48, 0.36, 0.68, 0.58, 0.86, 0.5, 0.62];
    let mut pts = Vec::new();
    for (i, h) in heights.iter().enumerate() {
        let x = graph.left() + graph.width() * (i as f32 / (heights.len() - 1) as f32);
        let y = graph.bottom() - graph.height() * h;
        pts.push(pos2(x, y));
    }
    let top_color = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 70);
    let bottom_color = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 0);
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(a, top_color);
        mesh.colored_vertex(b, top_color);
        mesh.colored_vertex(pos2(b.x, graph.bottom()), bottom_color);
        mesh.colored_vertex(pos2(a.x, graph.bottom()), bottom_color);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(mesh));
    }
    painter.line(pts, Stroke::new(1.5, accent));
    let _ = visuals;
}
