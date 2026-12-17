//! Avvio automatico di RoboTransfer all'accesso a Windows.
//!
//! Usa la chiave dell'utente corrente
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` con il valore
//! `RoboTransfer` = `"<percorso di RoboTransfer.exe>" tray`. Non richiede
//! privilegi di amministratore e non tocca altre voci.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::WIN32_ERROR;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "RoboTransfer";
const ERROR_SUCCESS: WIN32_ERROR = 0;
const ERROR_FILE_NOT_FOUND: WIN32_ERROR = 2;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Riga di comando registrata per l'avvio automatico.
pub fn command_line(exe: &Path) -> String {
    format!("\"{}\" tray", exe.display())
}

/// `true` se la voce di avvio automatico esiste per l'utente corrente.
pub fn is_enabled() -> bool {
    query_value().is_some()
}

/// Valore attualmente registrato (se presente).
pub fn registered_command() -> Option<String> {
    query_value()
}

fn query_value() -> Option<String> {
    let subkey = wide(RUN_KEY);
    let name = wide(VALUE_NAME);
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let mut bytes: u32 = 0;
    let mut kind: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    let mut value = None;
    if rc == ERROR_SUCCESS && kind == REG_SZ && bytes >= 2 {
        let mut buf = vec![0u8; bytes as usize];
        let mut len = bytes;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if rc == ERROR_SUCCESS {
            let units: Vec<u16> = buf[..len as usize]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|u| *u != 0)
                .collect();
            value = Some(String::from_utf16_lossy(&units));
        }
    }
    unsafe { RegCloseKey(hkey) };
    value
}

/// Attiva o disattiva l'avvio automatico in background (icona nell'area di notifica).
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| crate::trf!("Impossibile determinare il percorso di RoboTransfer: {e}", "Cannot determine the RoboTransfer path: {e}"))?;
        let command = command_line(&exe);
        let subkey = wide(RUN_KEY);
        let name = wide(VALUE_NAME);
        let data = wide_os(OsStr::new(&command));
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey)
        };
        if rc != ERROR_SUCCESS {
            return Err(crate::trf!(
                "Impossibile aprire la chiave di avvio automatico (codice {rc}).",
                "Cannot open the startup registry key (code {rc})."
            ));
        }
        let rc = unsafe {
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc != ERROR_SUCCESS {
            return Err(crate::trf!(
                "Impossibile registrare l'avvio automatico (codice {rc}).",
                "Cannot register automatic startup (code {rc})."
            ));
        }
        Ok(())
    } else {
        let subkey = wide(RUN_KEY);
        let name = wide(VALUE_NAME);
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey)
        };
        if rc != ERROR_SUCCESS {
            // Chiave assente: non c'è nulla da rimuovere.
            return Ok(());
        }
        let rc = unsafe { RegDeleteValueW(hkey, name.as_ptr()) };
        unsafe { RegCloseKey(hkey) };
        if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(crate::trf!(
                "Impossibile rimuovere l'avvio automatico (codice {rc}).",
                "Cannot remove automatic startup (code {rc})."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_command_is_quoted_with_tray_argument() {
        assert_eq!(
            command_line(Path::new(r"C:\Program Files\RoboTransfer\RoboTransfer.exe")),
            r#""C:\Program Files\RoboTransfer\RoboTransfer.exe" tray"#
        );
        assert_eq!(
            command_line(Path::new(r"C:\App\RoboTransfer.exe")),
            r#""C:\App\RoboTransfer.exe" tray"#
        );
    }
}
