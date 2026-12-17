//! RoboTransfer — eseguibile principale.
//!
//! Comandi:
//!   (nessun argomento)                       avvia l'icona nella tray e apre le impostazioni
//!   paste <cartella>                         apre la finestra di incolla (usa gli appunti)
//!   copy --dest <cartella> [opzioni] <origini...>   trasferimento da riga di comando
//!   shell-copy <elementi...> / shell-cut     verbi di Esplora file (scrivono gli appunti)
//!   tray                                     icona nell'area di notifica (background)
//!   settings                                 apre la finestra Impostazioni
//!   settings-window                          processo della finestra Impostazioni
//!   debug-clipboard                          mostra il contenuto file degli appunti
//!   sound [file.wav]                         riproduce il suono di fine trasferimento

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::PathBuf;

use robotransfer::engine::{RunOptions, TransferHandle, exit_code_for};
use robotransfer::format::{fmt_bytes, fmt_duration};
use robotransfer::i18n;
use robotransfer::plan::{ConflictPolicy, OperationMode};
use robotransfer::settings::{Settings, logs_dir};
use robotransfer::{tr, trf};
use robotransfer::{clipboard, native, settings_ui, sound, tray, ui};

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let command = args
        .first()
        .map(|a| a.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let rest = if args.is_empty() { &args[..] } else { &args[1..] };

    // Lingua dell'interfaccia: impostazione esplicita oppure lingua di Windows.
    let boot_settings = Settings::load();
    i18n::set_lang(boot_settings.resolved_language());
    native::update_shell_menu_labels(boot_settings.resolved_language());

    if !args.is_empty() {
        let code = match command.as_str() {
            "shell-copy" => cmd_shell_clipboard(rest, clipboard::ClipEffect::Copy),
            "shell-cut" => cmd_shell_clipboard(rest, clipboard::ClipEffect::Move),
            "paste" => cmd_paste(rest),
            "copy" => cmd_copy(rest),
            "tray" => cmd_tray(),
            "settings" => cmd_settings(),
            "settings-window" => cmd_settings_window(),
            "debug-clipboard" => cmd_debug_clipboard(),
            "sound" => cmd_sound(rest),
            "version" | "--version" | "-v" => {
                println!("RoboTransfer {}", env!("CARGO_PKG_VERSION"));
                0
            }
            "help" | "--help" | "-h" => {
                print_usage();
                0
            }
            other => {
                eprintln!(
                    "{}",
                    trf!("Comando sconosciuto: {other}", "Unknown command: {other}")
                );
                print_usage();
                2
            }
        };
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }

    // Avvio senza argomenti (es. doppio clic sull'eseguibile o collegamento nel menu Start):
    // assicura l'icona nella tray e apre la finestra delle impostazioni.
    let _ = cmd_settings();
}

fn print_usage() {
    let version = env!("CARGO_PKG_VERSION");
    match i18n::lang() {
        i18n::Lang::It => println!(
            "RoboTransfer {version}\n\n\
             Uso:\n  \
             RoboTransfer.exe\n      \
             Avvia l'icona nell'area di notifica e apre le impostazioni.\n  \
             RoboTransfer.exe paste <cartella_destinazione>\n      \
             Apre la finestra di trasferimento usando i file presenti negli appunti (Ctrl+C / Ctrl+X).\n  \
             RoboTransfer.exe copy --dest <cartella> [opzioni] <origine1> [origine2 ...]\n      \
             Copia o sposta da riga di comando (senza finestra).\n      \
             Opzioni: --move | --copy, --no-checksum | --checksum, --on-conflict overwrite|skip,\n               \
             --threads N, --unbuffered | --buffered\n  \
             RoboTransfer.exe shell-copy <elementi...> | shell-cut <elementi...>\n      \
             Scrivono i file negli appunti (usati dai verbi di Esplora file).\n  \
             RoboTransfer.exe tray | settings | settings-window\n      \
             Icona nell'area di notifica, apertura impostazioni, processo della finestra impostazioni.\n  \
             RoboTransfer.exe debug-clipboard\n      \
             Mostra i file attualmente negli appunti.\n  \
             RoboTransfer.exe sound [file.wav]\n      \
             Riproduce il suono di fine trasferimento.\n"
        ),
        i18n::Lang::En => println!(
            "RoboTransfer {version}\n\n\
             Usage:\n  \
             RoboTransfer.exe\n      \
             Starts the notification area icon and opens settings.\n  \
             RoboTransfer.exe paste <destination_folder>\n      \
             Opens the transfer window with the files in the clipboard (Ctrl+C / Ctrl+X).\n  \
             RoboTransfer.exe copy --dest <folder> [options] <source1> [source2 ...]\n      \
             Copies or moves from the command line (no window).\n      \
             Options: --move | --copy, --no-checksum | --checksum, --on-conflict overwrite|skip,\n               \
             --threads N, --unbuffered | --buffered\n  \
             RoboTransfer.exe shell-copy <items...> | shell-cut <items...>\n      \
             Writes the files to the clipboard (used by File Explorer verbs).\n  \
             RoboTransfer.exe tray | settings | settings-window\n      \
             Notification area icon, open settings, settings window process.\n  \
             RoboTransfer.exe debug-clipboard\n      \
             Shows the files currently in the clipboard.\n  \
             RoboTransfer.exe sound [file.wav]\n      \
             Plays the transfer completion sound.\n"
        ),
    }
}

fn cmd_tray() -> i32 {
    match tray::run_tray() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cmd_settings() -> i32 {
    if !tray::ensure_tray_running() {
        // Se il processo tray non parte, apri comunque la finestra delle impostazioni.
        let _ = tray::request_settings();
        tray::spawn_settings_window();
        return 0;
    }
    if !tray::request_settings() {
        tray::spawn_settings_window();
    }
    0
}

fn cmd_settings_window() -> i32 {
    match settings_ui::run_settings_window() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Processo separato che riproduce il suono di fine trasferimento e termina.
fn cmd_sound(args: &[OsString]) -> i32 {
    let choice = args.first().and_then(|a| a.to_str());
    sound::play_blocking(choice);
    0
}

fn cmd_shell_clipboard(paths: &[OsString], effect: clipboard::ClipEffect) -> i32 {
    let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    if paths.is_empty() {
        return 0;
    }
    match clipboard::shell_set_clipboard(&paths, effect) {
        Ok(()) => 0,
        Err(e) => {
            native::message_box("RoboTransfer", &e, true);
            1
        }
    }
}

fn cmd_paste(args: &[OsString]) -> i32 {
    let Some(dest) = args.first().map(PathBuf::from) else {
        native::message_box(
            "RoboTransfer",
            tr!(
                "Cartella di destinazione mancante.\nUsa: RoboTransfer.exe paste <cartella>",
                "Missing destination folder.\nUse: RoboTransfer.exe paste <folder>"
            ),
            true,
        );
        return 2;
    };
    match ui::run_paste(dest) {
        Ok(()) => 0,
        Err(e) => {
            native::message_box("RoboTransfer", &e, true);
            1
        }
    }
}

fn cmd_debug_clipboard() -> i32 {
    match clipboard::read_files() {
        Ok(files) => {
            println!(
                "{}: {}",
                tr!("Effetto", "Effect"),
                match files.effect {
                    clipboard::ClipEffect::Copy => tr!("copia", "copy"),
                    clipboard::ClipEffect::Move => tr!("spostamento (taglia)", "move (cut)"),
                }
            );
            for p in files.paths {
                println!("{}", p.display());
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cmd_copy(args: &[OsString]) -> i32 {
    let mut dest: Option<PathBuf> = None;
    let mut mode = OperationMode::Copy;
    let mut checksum: Option<bool> = None;
    let mut policy = ConflictPolicy::Overwrite;
    let mut threads: Option<u32> = None;
    let mut unbuffered: Option<bool> = None;
    let mut sources: Vec<PathBuf> = Vec::new();

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        let s = arg.to_string_lossy().to_string();
        let mut next_value = |name: &str| -> Option<String> {
            i += 1;
            match args.get(i) {
                Some(v) => Some(v.to_string_lossy().to_string()),
                None => {
                    eprintln!(
                        "{}",
                        trf!("Valore mancante per {name}", "Missing value for {name}")
                    );
                    None
                }
            }
        };
        match s.as_str() {
            "--dest" | "-d" => match next_value("--dest") {
                Some(v) => dest = Some(PathBuf::from(v)),
                None => return 2,
            },
            "--move" => mode = OperationMode::Move,
            "--copy" => mode = OperationMode::Copy,
            "--mode" => match next_value("--mode").as_deref() {
                Some("move" | "sposta" | "spostamento") => mode = OperationMode::Move,
                Some("copy" | "copia") => mode = OperationMode::Copy,
                Some(other) => {
                    eprintln!(
                        "{}",
                        trf!(
                            "Modalità non valida: {other} (usa copy o move)",
                            "Invalid mode: {other} (use copy or move)"
                        )
                    );
                    return 2;
                }
                None => return 2,
            },
            "--checksum" => checksum = Some(true),
            "--no-checksum" => checksum = Some(false),
            "--on-conflict" => match next_value("--on-conflict").as_deref() {
                Some("overwrite" | "sovrascrivi") => policy = ConflictPolicy::Overwrite,
                Some("skip" | "salta") => policy = ConflictPolicy::Skip,
                Some(other) => {
                    eprintln!(
                        "{}",
                        trf!(
                            "Politica conflitti non valida: {other} (usa overwrite o skip)",
                            "Invalid conflict policy: {other} (use overwrite or skip)"
                        )
                    );
                    return 2;
                }
                None => return 2,
            },
            "--threads" => match next_value("--threads").and_then(|v| v.parse::<u32>().ok()) {
                Some(n) => threads = Some(n.clamp(1, 128)),
                None => {
                    eprintln!(
                        "{}",
                        tr!("Numero di thread non valido", "Invalid number of threads")
                    );
                    return 2;
                }
            },
            "--unbuffered" => unbuffered = Some(true),
            "--buffered" => unbuffered = Some(false),
            _ if s.starts_with("--dest=") => {
                dest = Some(PathBuf::from(&s["--dest=".len()..]));
            }
            _ if s.starts_with('-') && s.len() > 1 => {
                eprintln!("{}", trf!("Opzione sconosciuta: {s}", "Unknown option: {s}"));
                return 2;
            }
            _ => sources.push(PathBuf::from(arg)),
        }
        i += 1;
    }

    let Some(dest) = dest else {
        eprintln!(
            "{}",
            tr!(
                "Cartella di destinazione mancante: usa --dest <cartella>",
                "Missing destination folder: use --dest <folder>"
            )
        );
        return 2;
    };
    if sources.is_empty() {
        eprintln!(
            "{}",
            tr!(
                "Nessun elemento di origine specificato.",
                "No source items specified."
            )
        );
        return 2;
    }

    let settings = Settings::load();
    let options = RunOptions {
        mode,
        checksum: checksum.unwrap_or(settings.checksum_default()),
        on_conflict: policy,
        threads: threads.unwrap_or(settings.threads),
        retries: settings.retries,
        wait_secs: settings.retry_wait_secs,
        unbuffered: unbuffered.unwrap_or(settings.unbuffered_io),
        verify_threads: settings.verify_threads,
        log_root: logs_dir(),
    };

    let state = TransferHandle::spawn(sources, dest, options).wait();
    println!("RoboTransfer: {}", state.message);
    if let Some(w) = &state.warning {
        println!("{}", trf!("Avviso: {w}", "Warning: {w}"));
    }
    if state.phase == robotransfer::engine::Phase::Done
        || !state.verify_failures.is_empty()
        || state.phase == robotransfer::engine::Phase::Cancelled
    {
        println!(
            "{}",
            trf!(
                "File: {} | Dati copiati: {} | Tempo attivo: {}",
                "Files: {} | Data copied: {} | Active time: {}",
                state.total_files,
                fmt_bytes(state.done_bytes as f64),
                fmt_duration(state.elapsed.as_secs_f64())
            )
        );
    }
    for f in &state.verify_failures {
        println!(
            "  {}: {} ({})",
            tr!("CHECKSUM DIVERSO", "CHECKSUM MISMATCH"),
            f.path.display(),
            f.reason
        );
    }
    if let Some(report) = &state.report_path {
        println!("{}: {}", tr!("Registro", "Log"), report.display());
    }
    exit_code_for(&state)
}
