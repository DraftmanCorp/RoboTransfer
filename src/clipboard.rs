//! Integrazione con gli appunti di Windows (CF_HDROP) e con i verbi di Esplora file.
//!
//! - `read_files` legge i file copiati/tagliati in Esplora file (Ctrl+C / Ctrl+X).
//! - `write_files` scrive CF_HDROP + "Preferred DropEffect", compatibile con Esplora file.
//! - `shell_set_clipboard` coordina più invocazioni del verbo di menu (Esplora file
//!   invoca i verbi statici una volta per ogni elemento selezionato) e scrive gli appunti
//!   una sola volta con tutti gli elementi.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, GlobalFree, ERROR_ALREADY_EXISTS, HANDLE, HGLOBAL,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::DragQueryFileW;

use crate::{tr, trf};

const CF_HDROP: u32 = 15;
const DROPEFFECT_MOVE: u32 = 2;

/// Effetto associato ai file negli appunti: copia o spostamento (taglio).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipEffect {
    Copy,
    Move,
}

/// File presenti negli appunti e relativo effetto (copia/spostamento).
#[derive(Debug, Clone)]
pub struct ClipFiles {
    pub paths: Vec<PathBuf>,
    pub effect: ClipEffect,
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

fn open_clipboard() -> Result<ClipboardGuard, String> {
    for _ in 0..60 {
        if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
            return Ok(ClipboardGuard);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    Err(tr!(
        "Appunti occupati da un'altra applicazione. Riprova tra qualche istante.",
        "The clipboard is in use by another application. Try again in a moment."
    )
    .into())
}

fn drop_effect_format() -> u32 {
    let name = wide(OsStr::new("Preferred DropEffect"));
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// Legge i file (CF_HDROP) e l'effetto preferito dagli appunti.
pub fn read_files() -> Result<ClipFiles, String> {
    let _guard = open_clipboard()?;

    if unsafe { IsClipboardFormatAvailable(CF_HDROP) } == 0 {
        return Err(tr!(
            "Gli appunti non contengono file o cartelle.\n\nSeleziona gli elementi in Esplora file, premi Ctrl+C (copia) o Ctrl+X (taglia), apri la cartella di destinazione e scegli «Incolla con RoboTransfer».",
            "The clipboard does not contain files or folders.\n\nSelect the items in File Explorer, press Ctrl+C (copy) or Ctrl+X (cut), open the destination folder and choose \"Paste with RoboTransfer\"."
        )
        .into());
    }

    let hdrop = unsafe { GetClipboardData(CF_HDROP) };
    if hdrop.is_null() {
        return Err(tr!("Impossibile leggere i file dagli appunti.", "Cannot read the files from the clipboard.").into());
    }

    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, ptr::null_mut(), 0) };
    let mut paths = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, i, ptr::null_mut(), 0) };
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = unsafe { DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1) };
        if copied > 0 {
            paths.push(PathBuf::from(OsString::from_wide(&buf[..copied as usize])));
        }
    }
    if paths.is_empty() {
        return Err(tr!("Gli appunti non contengono file o cartelle.", "The clipboard does not contain files or folders.").into());
    }

    let mut effect = ClipEffect::Copy;
    let fmt = drop_effect_format();
    if fmt != 0 {
        let h = unsafe { GetClipboardData(fmt) };
        if !h.is_null() {
            let p = unsafe { GlobalLock(h as HGLOBAL) };
            if !p.is_null() {
                let value = unsafe { ptr::read_unaligned(p as *const u32) };
                unsafe { GlobalUnlock(h as HGLOBAL) };
                if value == DROPEFFECT_MOVE {
                    effect = ClipEffect::Move;
                }
            }
        }
    }

    Ok(ClipFiles { paths, effect })
}

fn alloc_global(bytes: &[u8]) -> Result<HGLOBAL, String> {
    let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
    if h.is_null() {
        return Err(tr!("Memoria insufficiente per gli appunti.", "Not enough memory for the clipboard.").into());
    }
    let p = unsafe { GlobalLock(h) };
    if p.is_null() {
        unsafe { GlobalFree(h) };
        return Err(tr!("Impossibile accedere alla memoria degli appunti.", "Cannot access the clipboard memory.").into());
    }
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
        GlobalUnlock(h);
    }
    Ok(h)
}

#[repr(C)]
struct DropFilesHeader {
    p_filesize: u32,
    pt_x: i32,
    pt_y: i32,
    f_nc: i32,
    f_wide: i32,
}

/// Scrive CF_HDROP + "Preferred DropEffect" negli appunti, come farebbe Esplora file.
pub fn write_files(paths: &[PathBuf], effect: ClipEffect) -> Result<(), String> {
    if paths.is_empty() {
        return Err(tr!("Nessun file da copiare negli appunti.", "No files to copy to the clipboard.").into());
    }
    let mut wide_list: Vec<u16> = Vec::new();
    for p in paths {
        wide_list.extend(p.as_os_str().encode_wide());
        wide_list.push(0);
    }
    wide_list.push(0); // doppio NUL finale

    let header = DropFilesHeader {
        p_filesize: std::mem::size_of::<DropFilesHeader>() as u32,
        pt_x: 0,
        pt_y: 0,
        f_nc: 0,
        f_wide: 1,
    };
    let header_bytes = unsafe {
        std::slice::from_raw_parts(
            &header as *const DropFilesHeader as *const u8,
            std::mem::size_of::<DropFilesHeader>(),
        )
    };
    let list_bytes = unsafe {
        std::slice::from_raw_parts(wide_list.as_ptr() as *const u8, wide_list.len() * 2)
    };
    let mut payload = Vec::with_capacity(header_bytes.len() + list_bytes.len());
    payload.extend_from_slice(header_bytes);
    payload.extend_from_slice(list_bytes);

    let _guard = open_clipboard()?;
    unsafe {
        EmptyClipboard();
    }

    let hdrop = alloc_global(&payload)?;
    if unsafe { SetClipboardData(CF_HDROP, hdrop) }.is_null() {
        unsafe { GlobalFree(hdrop) };
        return Err(tr!("Impossibile scrivere i file negli appunti.", "Cannot write the files to the clipboard.").into());
    }

    let fmt = drop_effect_format();
    if fmt != 0 {
        let effect_bytes = (if effect == ClipEffect::Move {
            DROPEFFECT_MOVE
        } else {
            1u32
        })
        .to_le_bytes();
        match alloc_global(&effect_bytes) {
            Ok(h) => {
                if unsafe { SetClipboardData(fmt, h) }.is_null() {
                    unsafe { GlobalFree(h) };
                }
            }
            Err(_) => {}
        }
    }
    Ok(())
}

/// Svuota gli appunti se contengono esattamente questi elementi con effetto "taglia".
///
/// Dopo uno spostamento completato Esplora file azzera gli appunti (come per Ctrl+X):
/// così un secondo incolla non tenta di spostare file ormai rimossi. Restituisce
/// `true` se gli appunti sono stati svuotati.
pub fn clear_if_cut(paths: &[PathBuf]) -> bool {
    let Ok(files) = read_files() else {
        return false;
    };
    if files.effect != ClipEffect::Move || !same_path_set(&files.paths, paths) {
        return false;
    }
    // Il guard tiene aperto il clipboard finché non abbiamo finito.
    let Ok(_guard) = open_clipboard() else {
        return false;
    };
    unsafe {
        EmptyClipboard();
    }
    true
}

/// Vero se i due elenchi contengono gli stessi percorsi (senza distinzione tra
/// maiuscole/minuscole e con o senza barra finale, come fa Windows).
fn same_path_set(a: &[PathBuf], b: &[PathBuf]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let norm = |p: &Path| {
        p.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    let mut a: Vec<String> = a.iter().map(|p| norm(p)).collect();
    let mut b: Vec<String> = b.iter().map(|p| norm(p)).collect();
    a.sort();
    b.sort();
    a == b
}

// ---------------------------------------------------------------------------
// Broker per i verbi "Copia con RoboTransfer" / "Taglia con RoboTransfer"
// ---------------------------------------------------------------------------

static ITEM_COUNTER: AtomicU64 = AtomicU64::new(0);

fn pending_dir() -> PathBuf {
    crate::settings::data_dir().join("pending")
}

fn encode_paths(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(paths.len() as u32).to_le_bytes());
    for p in paths {
        let w: Vec<u16> = p.as_os_str().encode_wide().collect();
        out.extend_from_slice(&(w.len() as u32).to_le_bytes());
        for unit in w {
            out.extend_from_slice(&unit.to_le_bytes());
        }
    }
    out
}

fn decode_paths(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let mut pos = 0usize;
    let read_u32 = |pos: &mut usize| -> Option<u32> {
        let end = pos.checked_add(4)?;
        let v = u32::from_le_bytes(bytes.get(*pos..end)?.try_into().ok()?);
        *pos = end;
        Some(v)
    };
    let count = read_u32(&mut pos)? as usize;
    if count > 1_000_000 {
        return None;
    }
    let mut paths = Vec::with_capacity(count);
    for _ in 0..count {
        let len = read_u32(&mut pos)? as usize;
        let bytes_len = len.checked_mul(2)?;
        let end = pos.checked_add(bytes_len)?;
        let slice = bytes.get(pos..end)?;
        let units: Vec<u16> = slice
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        pos = end;
        paths.push(PathBuf::from(OsString::from_wide(&units)));
    }
    Some(paths)
}

fn list_item_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(OsStr::to_str) == Some("item"))
        .collect();
    files.sort();
    files
}

fn write_item_file(dir: &Path, paths: &[PathBuf]) -> Result<(), String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = ITEM_COUNTER.fetch_add(1, Ordering::SeqCst);
    let stem = format!("{nanos:020}-{:06}-{counter}", std::process::id());
    let tmp = dir.join(format!("{stem}.tmp"));
    let item = dir.join(format!("{stem}.item"));
    std::fs::write(&tmp, encode_paths(paths))
        .map_err(|e| trf!("Impossibile preparare gli appunti: {e}", "Cannot prepare the clipboard: {e}"))?;
    std::fs::rename(&tmp, &item)
        .map_err(|e| trf!("Impossibile preparare gli appunti: {e}", "Cannot prepare the clipboard: {e}"))?;
    Ok(())
}

fn cleanup_stale_items(dir: &Path, max_age: Duration) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in rd.filter_map(|e| e.ok()) {
        let path = entry.path();
        let is_ours = matches!(
            path.extension().and_then(OsStr::to_str),
            Some("item") | Some("tmp")
        );
        if !is_ours {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if now
                    .duration_since(modified)
                    .map(|age| age > max_age)
                    .unwrap_or(false)
                {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// Inserisce i file negli appunti coordinando più processi lanciati da Esplora file.
///
/// Esplora file invoca i verbi statici una volta per ogni elemento selezionato:
/// ogni processo deposita la propria parte in `%LOCALAPPDATA%\RoboTransfer\pending`,
/// il primo processo (che ottiene un mutex denominato) attende che l'ondata di
/// invocazioni finisca e scrive gli appunti una sola volta con tutti gli elementi.
pub fn shell_set_clipboard(paths: &[PathBuf], effect: ClipEffect) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let dir = pending_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| trf!("Impossibile creare {dir:?}: {e}", "Cannot create {dir:?}: {e}"))?;

    write_item_file(&dir, paths)?;

    let mutex_name = wide(OsStr::new("Local\\RoboTransfer.ClipboardBroker"));
    let mutex: HANDLE = unsafe { CreateMutexW(ptr::null(), 0, mutex_name.as_ptr()) };
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if mutex.is_null() || already_running {
        if !mutex.is_null() {
            unsafe { CloseHandle(mutex) };
        }
        // Un altro processo fa da coordinatore: il nostro contributo è già su disco.
        return Ok(());
    }

    let result = (|| -> Result<(), String> {
        cleanup_stale_items(&dir, Duration::from_secs(600));
        let start = Instant::now();
        let mut last_count = usize::MAX;
        let mut last_change = Instant::now();
        let deadline = Duration::from_millis(2500);

        loop {
            let files = list_item_files(&dir);
            if files.len() != last_count {
                last_count = files.len();
                last_change = Instant::now();
            }
            let stable = last_count > 0
                && last_change.elapsed() >= Duration::from_millis(200)
                && start.elapsed() >= Duration::from_millis(240);
            if stable || start.elapsed() >= deadline {
                let mut collected: Vec<PathBuf> = Vec::new();
                for f in &files {
                    if let Ok(bytes) = std::fs::read(f) {
                        if let Some(list) = decode_paths(&bytes) {
                            collected.extend(list);
                        }
                    }
                    let _ = std::fs::remove_file(f);
                }
                if !collected.is_empty() {
                    dedupe_paths(&mut collected);
                    write_files(&collected, effect)?;
                }
                // Se nel frattempo sono arrivati altri elementi, ricomincia il ciclo.
                if list_item_files(&dir).is_empty() || start.elapsed() >= deadline {
                    return Ok(());
                }
                last_count = usize::MAX;
                last_change = Instant::now();
                continue;
            }
            std::thread::sleep(Duration::from_millis(12));
        }
    })();

    unsafe { CloseHandle(mutex) };
    result
}

fn dedupe_paths(paths: &mut Vec<PathBuf>) {
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| {
        let key = p
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase();
        seen.insert(key)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_roundtrip() {
        let paths = vec![
            PathBuf::from(r"C:\cartella con spazi\file è.txt"),
            PathBuf::from(r"D:\altro.bin"),
        ];
        let bytes = encode_paths(&paths);
        let back = decode_paths(&bytes).unwrap();
        assert_eq!(paths, back);
    }

    #[test]
    fn same_path_set_ignores_case_trailing_slash_and_order() {
        let a = vec![PathBuf::from(r"C:\Cartella\"), PathBuf::from(r"d:\File.TXT")];
        let b = vec![PathBuf::from(r"d:\file.txt"), PathBuf::from(r"c:\cartella")];
        assert!(same_path_set(&a, &b));
        assert!(!same_path_set(&a, &b[..1]));
        let c = vec![PathBuf::from(r"d:\file.txt"), PathBuf::from(r"c:\altra")];
        assert!(!same_path_set(&a, &c));
        assert!(same_path_set(&[], &[]));
    }

    #[test]
    #[ignore = "tocca gli appunti reali del PC: eseguire solo manualmente"]
    fn clipboard_write_and_read_copy_and_cut() {
        let paths = vec![
            PathBuf::from(r"C:\Windows\win.ini"),
            PathBuf::from(r"C:\Windows\system.ini"),
        ];
        write_files(&paths, ClipEffect::Copy).unwrap();
        let got = read_files().unwrap();
        assert_eq!(got.paths, paths);
        assert_eq!(got.effect, ClipEffect::Copy);

        write_files(&paths[..1], ClipEffect::Move).unwrap();
        let got = read_files().unwrap();
        assert_eq!(got.paths, paths[..1]);
        assert_eq!(got.effect, ClipEffect::Move);
    }
}
