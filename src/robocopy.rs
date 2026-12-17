//! Costruzione della riga di comando di Robocopy e interpretazione dell'esito.

use std::ffi::OsStr;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::plan::{JobKind, PlanJob};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct RobocopyFlags {
    pub threads: u32,
    pub retries: u32,
    pub wait_secs: u32,
    pub unbuffered: bool,
    pub skip_existing: bool,
}

impl RobocopyFlags {
    /// Elenco delle opzioni (senza `/UNILOG`, aggiunto a parte per la gestione dei quoting).
    pub fn option_args(&self) -> Vec<String> {
        let mut args = vec![
            format!("/MT:{}", self.threads.clamp(1, 128)),
            "/COPY:DAT".to_string(),
            "/DCOPY:T".to_string(),
            format!("/R:{}", self.retries),
            format!("/W:{}", self.wait_secs),
            "/XJ".to_string(),
            "/NP".to_string(),
            "/NJH".to_string(),
            "/NJS".to_string(),
            "/BYTES".to_string(),
            "/FP".to_string(),
        ];
        if self.unbuffered {
            args.push("/J".to_string());
        }
        if self.skip_existing {
            // Salta i file già presenti in destinazione (diversi per data/dimensione).
            args.push("/XC".to_string());
            args.push("/XN".to_string());
            args.push("/XO".to_string());
        }
        args
    }
}

/// Crea il comando Robocopy per un job. Lo stdout/stderr sono soppressi:
/// il log Unicode su file (`/UNILOG`) viene seguito incrementalmente.
pub fn build_command(job: &PlanJob, log_path: &Path, flags: &RobocopyFlags) -> Command {
    let mut cmd = Command::new("robocopy.exe");
    cmd.arg(&job.src_dir).arg(&job.dst_dir);
    match &job.kind {
        JobKind::Tree => {
            cmd.arg("/E");
        }
        JobKind::Files { names } => {
            for name in names {
                cmd.arg(name);
            }
        }
        // I file rinominati sono copiati direttamente dal motore, non da Robocopy.
        JobKind::Rename { .. } => {}
    }
    for arg in flags.option_args() {
        cmd.arg(arg);
    }
    // raw_arg per scrivere /UNILOG:"percorso con spazi" con le virgolette solo sul percorso.
    cmd.raw_arg(format!("/UNILOG:\"{}\"", log_path.display()));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Anteprima leggibile del comando (per il rapporto testuale).
pub fn command_line_preview(job: &PlanJob, log_path: &Path, flags: &RobocopyFlags) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push("robocopy.exe".into());
    parts.push(quote(&job.src_dir));
    parts.push(quote(&job.dst_dir));
    match &job.kind {
        JobKind::Tree => parts.push("/E".into()),
        JobKind::Files { names } => {
            for n in names {
                parts.push(quote(Path::new(n)));
            }
        }
        JobKind::Rename { .. } => {}
    }
    parts.extend(flags.option_args());
    parts.push(format!("/UNILOG:\"{}\"", log_path.display()));
    parts.join(" ")
}

fn quote(p: &Path) -> String {
    let s = p.as_os_str().to_string_lossy();
    if s.contains(' ') || s.contains('\t') {
        format!("\"{s}\"")
    } else {
        s.to_string()
    }
}

/// Robocopy considera riuscita l'operazione con codici 0..7
/// (bit 0 = file copiati, bit 1 = extra presenti, bit 2 = mismatch).
pub fn is_success(code: Option<i32>) -> bool {
    matches!(code, Some(c) if (c as u32) < 8)
}

pub fn describe_exit(code: u32) -> String {
    use crate::{tr, trf};
    if code < 8 {
        let mut parts: Vec<&str> = Vec::new();
        if code == 0 {
            parts.push(tr!("nessun file da copiare", "no files to copy"));
        } else {
            if code & 1 != 0 {
                parts.push(tr!("file copiati", "files copied"));
            }
            if code & 2 != 0 {
                parts.push(tr!(
                    "file/cartelle extra in destinazione",
                    "extra files/folders in destination"
                ));
            }
            if code & 4 != 0 {
                parts.push(tr!("file non corrispondenti", "mismatched files"));
            }
        }
        trf!("successo: {}", "success: {}", parts.join(", "))
    } else if code & 8 != 0 {
        let mut s = String::from(tr!(
            "alcuni file non sono stati copiati",
            "some files were not copied"
        ));
        if code & 16 != 0 {
            s.push_str(tr!("; errore grave", "; serious error"));
        }
        s
    } else if code & 16 != 0 {
        tr!(
            "errore grave (uso errato o accesso negato)",
            "serious error (misuse or access denied)"
        )
        .into()
    } else {
        trf!("errore sconosciuto (codice {code})", "unknown error (code {code})")
    }
}

#[allow(dead_code)]
pub fn os_str_display(s: &OsStr) -> String {
    s.to_string_lossy().to_string()
}
