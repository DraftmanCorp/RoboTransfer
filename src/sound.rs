//! Suono di fine trasferimento.
//!
//! Usa i file `.wav` di Windows in `%WINDIR%\Media` tramite `PlaySoundW`
//! (winmm). Per la finestra di trasferimento il suono viene riprodotto in un
//! processo separato (`RoboTransfer.exe sound [file]`), così continua anche se
//! la finestra si chiude subito.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_ALIAS: u32 = 0x00010000;
const SND_FILENAME: u32 = 0x00020000;

#[link(name = "winmm")]
unsafe extern "system" {
    fn PlaySoundW(
        psz_sound: *const u16,
        hmod: *mut core::ffi::c_void,
        fdw_sound: u32,
    ) -> i32;
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Cartella dei suoni di Windows (`%WINDIR%\Media`).
pub fn media_dir() -> PathBuf {
    std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Media")
}

/// Nomi dei file `.wav` disponibili nei suoni di Windows, ordinati.
pub fn available_sounds() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(media_dir())
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            let is_wav = path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("wav"));
            if !is_wav {
                return None;
            }
            path.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
        })
        .collect();
    names.sort_by_key(|s| s.to_ascii_lowercase());
    names.dedup();
    names
}

/// Accetta solo un nome di file `.wav` senza cartelle (non percorsi arbitrari).
pub fn sanitize_choice(choice: Option<&str>) -> Option<String> {
    let name = choice?.trim();
    if name.is_empty()
        || name.contains(['/', '\\'])
        || !name.to_ascii_lowercase().ends_with(".wav")
    {
        return None;
    }
    Some(name.to_string())
}

/// Percorso del suono scelto, oppure del suono predefinito di Windows.
pub fn resolve_path(choice: Option<&str>) -> Option<PathBuf> {
    let dir = media_dir();
    if let Some(name) = sanitize_choice(choice) {
        let path = dir.join(&name);
        if path.is_file() {
            return Some(path);
        }
    }
    for name in [
        "Windows Notify System Generic.wav",
        "Windows Notify.wav",
        "Windows Notify Messaging.wav",
        "Windows Ding.wav",
        "chimes.wav",
        "notify.wav",
        "tada.wav",
    ] {
        let path = dir.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    available_sounds()
        .into_iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
}

fn play_path(path: &Path, async_play: bool) {
    let w = wide(path.as_os_str());
    let flags = SND_FILENAME
        | SND_NODEFAULT
        | if async_play { SND_ASYNC } else { 0 };
    unsafe {
        PlaySoundW(w.as_ptr(), std::ptr::null_mut(), flags);
    }
}

fn play_alias(async_play: bool) {
    let w = wide(OsStr::new("SystemAsterisk"));
    let flags = SND_ALIAS
        | SND_NODEFAULT
        | if async_play { SND_ASYNC } else { 0 };
    unsafe {
        PlaySoundW(w.as_ptr(), std::ptr::null_mut(), flags);
    }
}

/// Riproduce il suono e attende la fine (usato dal processo `sound`).
pub fn play_blocking(choice: Option<&str>) {
    match resolve_path(choice) {
        Some(path) => play_path(&path, false),
        None => play_alias(false),
    }
}

/// Riproduce il suono senza bloccare (usato per l'anteprima nelle impostazioni).
pub fn play_async(choice: Option<&str>) {
    match resolve_path(choice) {
        Some(path) => play_path(&path, true),
        None => play_alias(true),
    }
}

/// Avvia il suono in un processo separato, così continua anche se la finestra
/// di trasferimento si chiude subito dopo.
pub fn play_in_background(choice: Option<&str>) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("sound");
    if let Some(name) = sanitize_choice(choice) {
        cmd.arg(name);
    }
    let _ = cmd.spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_plain_wav_names() {
        assert_eq!(
            sanitize_choice(Some("chimes.wav")),
            Some("chimes.wav".to_string())
        );
        assert_eq!(sanitize_choice(Some("chimes.WAV")), Some("chimes.WAV".to_string()));
        assert_eq!(sanitize_choice(Some(r"..\evil.wav")), None);
        assert_eq!(sanitize_choice(Some(r"C:\x\a.wav")), None);
        assert_eq!(sanitize_choice(Some("notasound.mp3")), None);
        assert_eq!(sanitize_choice(Some("  ")), None);
        assert_eq!(sanitize_choice(None), None);
    }
}
