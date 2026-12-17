//! Icona nell'area di notifica (system tray) e apertura della finestra Impostazioni.
//!
//! Il processo `RoboTransfer.exe tray` resta in background con una finestra
//! nascosta e, se l'impostazione `show_tray_icon` è attiva, l'icona nella tray:
//! - clic singolo (sinistro): apre le impostazioni;
//! - clic destro: menu con «Impostazioni…» ed «Esci».
//!
//! Con l'icona nascosta il processo resta comunque attivo: avviare di nuovo
//! `RoboTransfer.exe` apre la finestra Impostazioni per riattivare l'icona.
//! Una sola istanza del processo tray è attiva: le finestre di trasferimento e
//! il comando `settings` la riusano tramite `WM_APP_OPEN_SETTINGS`.

use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, GetSystemMetrics, IDI_APPLICATION,
    IMAGE_ICON, LR_DEFAULTCOLOR, LoadIconW, LoadImageW, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON,
    SM_CYSMICON, SW_RESTORE, SW_SHOWNORMAL, SetForegroundWindow, SetTimer, ShowWindow,
    TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
};

use crate::{tr, trf};

const TRAY_CLASS: &str = "RoboTransferTrayWnd";
const TRAY_TITLE: &str = "RoboTransferTray";
const WM_TRAY: u32 = WM_APP + 1;
/// Messaggio inviato al processo tray per aprire le impostazioni.
pub const WM_APP_OPEN_SETTINGS: u32 = WM_APP + 2;
/// Messaggio inviato al processo tray quando cambia la lingua dell'interfaccia.
pub const WM_APP_RELOAD_LANG: u32 = WM_APP + 3;
/// Messaggio inviato al processo tray quando cambiano le impostazioni (icona tray).
pub const WM_APP_RELOAD_TRAY: u32 = WM_APP + 4;

const MENU_SETTINGS: usize = 1;
const MENU_EXIT: usize = 2;
/// ID del timer che rivaluta il controllo aggiornamenti ogni ora.
const TRAY_TIMER_ID: usize = 1;
const TRAY_TIMER_MS: u32 = 60 * 60 * 1000;
/// Evento di clic sulla notifica (balloon) dell'icona nella tray.
const NIN_BALLOONUSERCLICK: u32 = 1029;

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// Vero se l'icona è attualmente presente nell'area di notifica.
static ICON_VISIBLE: AtomicBool = AtomicBool::new(false);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Titolo della finestra Impostazioni (usato anche per trovare la finestra già aperta).
pub fn settings_window_title() -> &'static str {
    tr!("RoboTransfer - Impostazioni", "RoboTransfer - Settings")
}

/// Handle della finestra nascosta del processo tray, se in esecuzione.
pub fn tray_hwnd() -> HWND {
    let class = wide(TRAY_CLASS);
    let title = wide(TRAY_TITLE);
    unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) }
}

/// Avvia il processo tray in background se non è già attivo.
pub fn ensure_tray_running() -> bool {
    if !tray_hwnd().is_null() {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if Command::new(exe).arg("tray").spawn().is_err() {
        return false;
    }
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(25));
        if !tray_hwnd().is_null() {
            return true;
        }
    }
    false
}

/// Chiede al processo tray di aprire la finestra Impostazioni.
pub fn request_settings() -> bool {
    let hwnd = tray_hwnd();
    if hwnd.is_null() {
        return false;
    }
    unsafe { PostMessageW(hwnd, WM_APP_OPEN_SETTINGS, 0, 0) != 0 }
}

/// Comunica al processo tray che la lingua configurata è cambiata.
pub fn notify_language_changed() {
    let hwnd = tray_hwnd();
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_APP_RELOAD_LANG, 0, 0);
        }
    }
}

/// Comunica al processo tray che mostra o nasconde l'icona in base alle impostazioni.
pub fn notify_settings_changed() {
    let hwnd = tray_hwnd();
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_APP_RELOAD_TRAY, 0, 0);
        }
    }
}

/// Mostra o nasconde l'icona nella tray senza terminare il processo.
fn set_tray_icon(hwnd: HWND, visible: bool) {
    if visible {
        if !ICON_VISIBLE.load(Ordering::Relaxed) && add_tray_icon(hwnd) {
            ICON_VISIBLE.store(true, Ordering::Relaxed);
        }
    } else if ICON_VISIBLE.swap(false, Ordering::Relaxed) {
        remove_tray_icon(hwnd);
    }
}

/// Porta in primo piano la finestra Impostazioni se è già aperta.
pub fn focus_existing_settings() -> bool {
    let title = wide(settings_window_title());
    let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if hwnd.is_null() {
        return false;
    }
    unsafe {
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
    }
    true
}

/// Avvia una nuova finestra Impostazioni (in un processo separato, così il tray resta leggero).
pub fn spawn_settings_window() {
    if focus_existing_settings() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg("settings-window").spawn();
    }
}

fn load_tray_icon() -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null()) as HINSTANCE;
        let cx = GetSystemMetrics(SM_CXSMICON);
        let cy = GetSystemMetrics(SM_CYSMICON);
        // L'icona incorporata da build.rs ha ID 1.
        let icon = LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR);
        if !icon.is_null() {
            return icon as windows_sys::Win32::UI::WindowsAndMessaging::HICON;
        }
        LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
    }
}

fn add_tray_icon(hwnd: HWND) -> bool {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = load_tray_icon();
    let tip = wide("RoboTransfer");
    for (dst, src) in nid.szTip.iter_mut().zip(tip.iter()) {
        *dst = *src;
    }
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 }
}

fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// Mostra una notifica (balloon) tramite l'icona nella tray.
fn show_update_notification(hwnd: HWND, latest: &str) -> bool {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    let title = wide(tr!("Aggiornamento disponibile", "Update available"));
    for (dst, src) in nid.szInfoTitle.iter_mut().zip(title.iter()) {
        *dst = *src;
    }
    let body = wide(&trf!(
        "RoboTransfer {latest} è disponibile. Fai clic per aprire la pagina Releases.",
        "RoboTransfer {latest} is available. Click to open the Releases page."
    ));
    for (dst, src) in nid.szInfo.iter_mut().zip(body.iter()) {
        *dst = *src;
    }
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) != 0 }
}

/// Avvisa che una nuova versione è disponibile: notifica dalla tray se
/// l'icona è visibile, altrimenti un message box con la domanda se aprire
/// la pagina Releases.
fn notify_update_available(latest: &str) {
    let settings = crate::settings::Settings::load();
    let hwnd = tray_hwnd();
    let shown = !hwnd.is_null()
        && settings.show_tray_icon
        && show_update_notification(hwnd, latest);
    if shown {
        return;
    }
    let text = trf!(
        "RoboTransfer {latest} è disponibile.\n\nVuoi aprire la pagina Releases su GitHub?",
        "RoboTransfer {latest} is available.\n\nDo you want to open the Releases page on GitHub?"
    );
    if crate::native::message_box_yes_no("RoboTransfer", &text) {
        crate::native::open_url(crate::update::RELEASES_URL);
    }
}

/// Controllo aggiornamenti automatico: parte in un thread separato per non
/// bloccare il ciclo dei messaggi della tray.
fn trigger_auto_update_check() {
    let settings = crate::settings::Settings::load();
    if !crate::update::auto_check_due(&settings) {
        return;
    }
    std::thread::spawn(|| {
        let Ok(latest) = crate::update::fetch_latest_version() else {
            return;
        };
        crate::settings::Settings::record_update_check(crate::update::now_secs());
        if !crate::update::is_newer(&latest, crate::update::current_version()) {
            return;
        }
        notify_update_available(&latest);
    });
}

fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let settings_label = wide(tr!("Impostazioni…", "Settings…"));
        let exit_label = wide(tr!("Esci", "Exit"));
        AppendMenuW(menu, MF_STRING, MENU_SETTINGS, settings_label.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, MENU_EXIT, exit_label.as_ptr());
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        // Necessario perché il menu si chiuda correttamente facendo clic altrove.
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        let cmd = cmd as usize;
        if cmd == MENU_SETTINGS {
            spawn_settings_window();
        } else if cmd == MENU_EXIT {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY => {
            // Senza NIM_SETVERSION il messaggio arriva in lParam; gestiamo anche
            // il formato alternativo per sicurezza.
            let event = (lparam as u32) & 0xffff;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK || event == 1024 || event == 1025 {
                spawn_settings_window();
            } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_tray_menu(hwnd);
            } else if event == NIN_BALLOONUSERCLICK {
                crate::native::open_url(crate::update::RELEASES_URL);
            }
            0
        }
        WM_TIMER => {
            if wparam == TRAY_TIMER_ID {
                trigger_auto_update_check();
            }
            0
        }
        WM_APP_OPEN_SETTINGS => {
            spawn_settings_window();
            0
        }
        WM_APP_RELOAD_LANG => {
            let settings = crate::settings::Settings::load();
            crate::i18n::set_lang(settings.resolved_language());
            crate::native::update_shell_menu_labels(settings.resolved_language());
            0
        }
        WM_APP_RELOAD_TRAY => {
            let settings = crate::settings::Settings::load();
            set_tray_icon(hwnd, settings.show_tray_icon);
            0
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            if ICON_VISIBLE.swap(false, Ordering::Relaxed) {
                remove_tray_icon(hwnd);
            }
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => {
            let taskbar_created = TASKBAR_CREATED.load(Ordering::Relaxed);
            if taskbar_created != 0 && msg == taskbar_created {
                // Esplora file è ripartito: rimostra l'icona solo se l'opzione è attiva.
                ICON_VISIBLE.store(false, Ordering::Relaxed);
                if crate::settings::Settings::load().show_tray_icon && add_tray_icon(hwnd) {
                    ICON_VISIBLE.store(true, Ordering::Relaxed);
                }
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// Ciclo di messaggi del processo tray. Termina con «Esci» dal menu dell'icona
/// oppure alla chiusura del processo (es. Task Manager).
pub fn run_tray() -> Result<(), String> {
    if !tray_hwnd().is_null() {
        return Ok(());
    }
    crate::settings::cleanup_expired_logs();
    let taskbar_msg = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    TASKBAR_CREATED.store(taskbar_msg, Ordering::Relaxed);

    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) as HINSTANCE };
    let class_name = wide(TRAY_CLASS);
    let window_title = wide(TRAY_TITLE);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(tray_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: load_tray_icon(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: load_tray_icon(),
    };
    unsafe {
        RegisterClassExW(&wc);
    }
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_title.as_ptr(),
            0x00cf_0000, // WS_OVERLAPPEDWINDOW (finestra nascosta, mai mostrata)
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(tr!(
            "Impossibile creare la finestra dell'icona di notifica.",
            "Cannot create the notification area window."
        )
        .into());
    }

    // A volte al login Esplora file non è ancora pronto: riprova per qualche secondo.
    // Se l'icona è disattivata nelle impostazioni, il processo resta attivo senza icona.
    if crate::settings::Settings::load().show_tray_icon {
        for _ in 0..40 {
            if add_tray_icon(hwnd) {
                ICON_VISIBLE.store(true, Ordering::Relaxed);
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    // Controllo aggiornamenti: subito se dovuto, poi rivalutato ogni ora.
    trigger_auto_update_check();
    unsafe {
        SetTimer(hwnd, TRAY_TIMER_ID, TRAY_TIMER_MS, None);
    }

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if ret <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

/// Piccola utility per i test manuali: terminare il tray inviandogli WM_CLOSE.
pub fn close_tray() {
    let hwnd = tray_hwnd();
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

#[allow(dead_code)]
fn _os_str_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

// Evita l'avviso su SW_SHOWNORMAL non usato in alcune configurazioni.
const _: i32 = SW_SHOWNORMAL;
