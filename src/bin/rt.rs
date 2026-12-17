//! `rt.exe` — piccolo wrapper da console per `RoboTransfer.exe`.
//!
//! `RoboTransfer.exe` è compilato come applicazione Windows (senza finestra
//! console) per non far lampeggiare un terminale quando viene avviato da
//! Esplora file. Per l'uso da riga di comando Questo wrapper lo avvia
//! attendendone la fine, inoltra gli argomenti, mostra l'output e restituisce
//! lo stesso codice di uscita:
//!
//! ```text
//! rt.exe copy --dest D:\Backup C:\Foto
//! rt.exe debug-clipboard
//! ```

use std::process::Command;

use robotransfer::settings::Settings;
use robotransfer::{i18n, trf};

fn main() {
    i18n::set_lang(Settings::load().resolved_language());

    let exe = match std::env::current_exe() {
        Ok(p) => p.with_file_name("RoboTransfer.exe"),
        Err(e) => {
            eprintln!(
                "{}",
                trf!(
                    "rt: impossibile determinare il percorso dell'eseguibile: {e}",
                    "rt: cannot determine the executable path: {e}"
                )
            );
            std::process::exit(1);
        }
    };
    if !exe.is_file() {
        let path = exe.display();
        eprintln!(
            "{}",
            trf!(
                "rt: RoboTransfer.exe non trovato accanto a questo programma ({path}).",
                "rt: RoboTransfer.exe not found next to this program ({path})."
            )
        );
        std::process::exit(1);
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match Command::new(&exe).args(&args).status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => {
            let path = exe.display();
            eprintln!(
                "{}",
                trf!(
                    "rt: impossibile avviare {path}: {e}",
                    "rt: cannot start {path}: {e}"
                )
            );
            std::process::exit(1);
        }
    }
}
