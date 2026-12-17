//! Piccole wrappature alle API native di Windows usate da RoboTransfer.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::RawHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegOpenKeyExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::GetProcessIoCounters;
use crate::i18n::Lang;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, IDYES, MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION,
    MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SW_SHOWNORMAL, SetWindowPos,
};

/// Aggiorna le etichette dei verbi di Esplora file nella lingua scelta
/// nell'applicazione (il setup le scrive nella lingua del programma di
/// installazione, che può essere diversa).
pub fn update_shell_menu_labels(lang: Lang) {
    let (copy, cut, paste) = match lang {
        Lang::It => (
            "Copia con RoboTransfer",
            "Taglia con RoboTransfer",
            "Incolla con RoboTransfer",
        ),
        Lang::En => (
            "Copy with RoboTransfer",
            "Cut with RoboTransfer",
            "Paste with RoboTransfer",
        ),
    };
    let paths = [
        (r"Software\Classes\*\shell\RoboTransfer.Copy", copy),
        (r"Software\Classes\Directory\shell\RoboTransfer.Copy", copy),
        (r"Software\Classes\*\shell\RoboTransfer.Cut", cut),
        (r"Software\Classes\Directory\shell\RoboTransfer.Cut", cut),
        (r"Software\Classes\Directory\Background\shell\RoboTransfer.Paste", paste),
        (r"Software\Classes\Directory\shell\RoboTransfer.Paste", paste),
        (r"Software\Classes\DesktopBackground\shell\RoboTransfer.Paste", paste),
        (r"Software\Classes\Drive\shell\RoboTransfer.Paste", paste),
    ];
    let value_name = wide_str("MUIVerb");
    for (subkey, label) in paths {
        let key = wide_str(subkey);
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if rc != 0 {
            continue;
        }
        let data = wide_str(label);
        unsafe {
            RegSetValueExW(
                hkey,
                value_name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            );
            RegCloseKey(hkey);
        }
    }
}

/// Corrisponde a `IO_COUNTERS` di Win32.
#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct IoCounters {
    pub read_operation_count: u64,
    pub write_operation_count: u64,
    pub other_operation_count: u64,
    pub read_transfer_count: u64,
    pub write_transfer_count: u64,
    pub other_transfer_count: u64,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process_handle: *mut core::ffi::c_void) -> i32;
    fn NtResumeProcess(process_handle: *mut core::ffi::c_void) -> i32;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: *mut core::ffi::c_void,
        attribute: u32,
        value: *const core::ffi::c_void,
        size: u32,
    ) -> i32;
}

const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_DONOTROUND: u32 = 1;
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

unsafe extern "system" fn strip_border_cb(hwnd: HWND, _lparam: LPARAM) -> i32 {
    unsafe {
        let none = DWMWA_COLOR_NONE;
        DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const u32 as *const _, 4);
        let corner = DWMWCP_DONOTROUND;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const u32 as *const _,
            4,
        );
        // Ricalcola il frame: senza questo la striscia di 1 px in alto
        // lasciata da winit per l'ombra di sistema resterebbe visibile.
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
    1
}

/// Rimuove il bordo di 1 px che Windows 11 (DWM) disegna attorno alle finestre
/// senza decorazioni create dal thread corrente. Su Windows 10 non ha effetto.
pub fn remove_window_border_current_thread() {
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), Some(strip_border_cb), 0);
    }
}

/// Sospende tutti i thread del processo (usato per mettere in pausa Robocopy).
/// Robocopy non ha una pausa nativa: la sospensione del processo congela le copie
/// in corso mantenendo aperti gli handle sui file.
pub fn suspend_process(handle: RawHandle) -> bool {
    unsafe { NtSuspendProcess(handle as *mut core::ffi::c_void) >= 0 }
}

/// Riprende un processo sospeso con [`suspend_process`].
pub fn resume_process(handle: RawHandle) -> bool {
    unsafe { NtResumeProcess(handle as *mut core::ffi::c_void) >= 0 }
}

/// Contatori di I/O del processo: `read_transfer_count` è la quantità di byte
/// letta dal processo, che per Robocopy coincide con i byte copiati.
pub fn io_counters(handle: RawHandle) -> Option<IoCounters> {
    let mut counters = IoCounters::default();
    let ok = unsafe {
        GetProcessIoCounters(
            handle as *mut core::ffi::c_void,
            &mut counters as *mut IoCounters as *mut _,
        )
    };
    (ok != 0).then_some(counters)
}

/// Restituisce (timestamp compatto per nomi file, timestamp leggibile) in ora locale.
pub fn local_timestamp() -> (String, String) {
    let mut st = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut st) };
    let compact = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );
    let human = format!(
        "{:02}/{:02}/{:04} {:02}:{:02}:{:02}",
        st.wDay, st.wMonth, st.wYear, st.wHour, st.wMinute, st.wSecond
    );
    (compact, human)
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Mostra un semplice message box nativo (usato per errori prima dell'avvio della UI).
pub fn message_box(title: &str, text: &str, is_error: bool) {
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let text_w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let icon = if is_error { MB_ICONERROR } else { MB_ICONINFORMATION };
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | icon | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

/// Apre un file o una cartella con l'applicazione predefinita di Windows.
pub fn shell_open(path: &Path) -> bool {
    let verb = wide(OsStr::new("open"));
    let file = wide(path.as_os_str());
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    result as isize > 32
}

/// Apre un indirizzo (es. una pagina web) con il browser predefinito.
pub fn open_url(url: &str) -> bool {
    let verb = wide_str("open");
    let target = wide_str(url);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    result as isize > 32
}

/// Message box con i pulsanti Sì e No; restituisce vero per Sì.
pub fn message_box_yes_no(title: &str, text: &str) -> bool {
    let title_w = wide_str(title);
    let text_w = wide_str(text);
    let result = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text_w.as_ptr(),
            title_w.as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    result == IDYES
}
