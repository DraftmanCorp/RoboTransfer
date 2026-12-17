//! Verifica di integrità post-copia con BLAKE3: confronta il checksum di ogni file
//! di origine con quello della copia in destinazione. Supporta pausa e annullamento.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use rayon::prelude::*;

use crate::gate::Gate;
use crate::{tr, trf};

#[derive(Debug, Clone)]
pub struct VerifyFailure {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct VerifyItem {
    pub src: PathBuf,
    pub dst: PathBuf,
}

/// Contatori condivisi letti dal monitor per aggiornare l'interfaccia.
pub struct VerifyProgress {
    pub bytes_done: AtomicU64,
    pub files_done: AtomicUsize,
    pub total_bytes: u64,
    pub total_files: usize,
}

impl VerifyProgress {
    pub fn new(total_bytes: u64, total_files: usize) -> Self {
        Self {
            bytes_done: AtomicU64::new(0),
            files_done: AtomicUsize::new(0),
            total_bytes,
            total_files,
        }
    }

    pub fn bytes_clamped(&self) -> u64 {
        self.bytes_done.load(Ordering::Relaxed).min(self.total_bytes)
    }

    pub fn files_clamped(&self) -> usize {
        self.files_done.load(Ordering::Relaxed).min(self.total_files)
    }
}

#[derive(Debug)]
pub struct VerifyOutcome {
    pub failures: Vec<VerifyFailure>,
    pub aborted: bool,
    pub files_checked: usize,
}

enum HashError {
    Aborted,
    Io(String),
}

const CHUNK: usize = 1024 * 1024;

fn hash_file(path: &Path, progress: &AtomicU64, gate: &Gate) -> Result<blake3::Hash, HashError> {
    let mut file = File::open(path)
        .map_err(|e| HashError::Io(trf!("impossibile aprire: {e}", "cannot open: {e}")))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        if gate.wait_if_paused() {
            return Err(HashError::Aborted);
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(HashError::Io(trf!("errore di lettura: {e}", "read error: {e}"))),
        };
        hasher.update(&buf[..n]);
        progress.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(hasher.finalize())
}

fn verify_item(
    item: &VerifyItem,
    progress: &VerifyProgress,
    gate: &Gate,
    failures: &Mutex<Vec<VerifyFailure>>,
) {
    if gate.is_cancelled() || gate.wait_if_paused() {
        return;
    }
    let src_hash = match hash_file(&item.src, &progress.bytes_done, gate) {
        Ok(h) => h,
        Err(HashError::Aborted) => return,
        Err(HashError::Io(e)) => {
            failures.lock().unwrap().push(VerifyFailure {
                path: item.dst.clone(),
                reason: trf!("origine non leggibile ({e})", "source not readable ({e})"),
            });
            progress.files_done.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    if gate.is_cancelled() || gate.wait_if_paused() {
        return;
    }
    let dst_hash = match hash_file(&item.dst, &progress.bytes_done, gate) {
        Ok(h) => h,
        Err(HashError::Aborted) => return,
        Err(HashError::Io(e)) => {
            failures.lock().unwrap().push(VerifyFailure {
                path: item.dst.clone(),
                reason: trf!("copia in destinazione non leggibile ({e})", "destination copy not readable ({e})"),
            });
            progress.files_done.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    if src_hash != dst_hash {
        failures.lock().unwrap().push(VerifyFailure {
            path: item.dst.clone(),
            reason: tr!("checksum BLAKE3 diverso tra origine e destinazione", "BLAKE3 checksum differs between source and destination").into(),
        });
    }
    progress.files_done.fetch_add(1, Ordering::Relaxed);
}

/// Verifica tutti gli elementi. `threads == 0` sceglie automaticamente.
pub fn verify(items: &[VerifyItem], gate: &Gate, progress: &VerifyProgress, threads: usize) -> VerifyOutcome {
    let failures: Mutex<Vec<VerifyFailure>> = Mutex::new(Vec::new());
    let threads = if threads == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
    } else {
        threads.min(64).max(1)
    };

    let run = || {
        items.par_iter().for_each(|item| {
            verify_item(item, progress, gate, &failures);
        });
    };
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(run),
        Err(_) => run(),
    }

    let mut failures = failures.into_inner().unwrap();
    failures.sort_by(|a, b| a.path.cmp(&b.path));
    VerifyOutcome {
        failures,
        aborted: gate.is_cancelled(),
        files_checked: progress.files_done.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "robotransfer-test-verify-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn detects_matching_mismatching_and_missing_files() {
        let dir = temp_dir("mismatch");
        let src = dir.join("src");
        let dst = dir.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("ok.bin"), b"contenuto identico").unwrap();
        fs::write(dst.join("ok.bin"), b"contenuto identico").unwrap();
        fs::write(src.join("diverso.bin"), b"contenuto originale").unwrap();
        fs::write(dst.join("diverso.bin"), b"contenuto modificato").unwrap();
        fs::write(src.join("mancante.bin"), b"non copiato").unwrap();

        let items = vec![
            VerifyItem { src: src.join("ok.bin"), dst: dst.join("ok.bin") },
            VerifyItem { src: src.join("diverso.bin"), dst: dst.join("diverso.bin") },
            VerifyItem { src: src.join("mancante.bin"), dst: dst.join("mancante.bin") },
        ];
        let gate = Gate::new();
        let progress = VerifyProgress::new(1000, items.len());
        let outcome = verify(&items, &gate, &progress, 2);
        assert!(!outcome.aborted);
        assert_eq!(outcome.failures.len(), 2);
        assert_eq!(outcome.files_checked, 3);
        assert!(outcome.failures.iter().any(|f| f.path.ends_with("diverso.bin") && f.reason.contains("diverso")));
        assert!(outcome.failures.iter().any(|f| f.path.ends_with("mancante.bin") && f.reason.contains("non leggibile")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_gate_aborts_verification() {
        let dir = temp_dir("cancel");
        fs::write(dir.join("a.bin"), vec![7u8; 4096]).unwrap();
        let items = vec![VerifyItem { src: dir.join("a.bin"), dst: dir.join("a.bin") }];
        let gate = Gate::new();
        gate.cancel();
        let progress = VerifyProgress::new(8192, items.len());
        let outcome = verify(&items, &gate, &progress, 1);
        assert!(outcome.aborted);
        assert!(outcome.failures.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
