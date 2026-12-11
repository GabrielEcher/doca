//! Notification-area icon (gpui has none): click opens the window, right-click opens a small menu.
//! Closing the window only hides it, so doca keeps watching Docker and can notify about crashes.

use std::sync::{
    OnceLock,
    atomic::{AtomicIsize, AtomicU32, Ordering::Relaxed},
};

use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

/// What the user chose in the tray menu (opening the window is handled right here).
pub enum Event {
    Quit,
    QuitAndStopDocker,
}

const WM_TRAY: u32 = WM_APP + 1;
const ID_OPEN: usize = 1;
const ID_QUIT: usize = 2;
const ID_QUIT_STOP: usize = 3;

static EVENTS: OnceLock<UnboundedSender<Event>> = OnceLock::new();
/// doca's main window and the hidden window that receives the tray messages (HWND values).
static MAIN: AtomicIsize = AtomicIsize::new(0);
static TRAY: AtomicIsize = AtomicIsize::new(0);
/// Explorer broadcasts this when it restarts; the icon must be added again.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

pub fn start(events: UnboundedSender<Event>) {
    let _ = EVENTS.set(events);
    std::thread::spawn(run);
}

pub fn set_main_window(hwnd: isize) {
    MAIN.store(hwnd, Relaxed);
}

pub fn show_main_window() {
    let hwnd = HWND(MAIN.load(Relaxed) as _);
    if !hwnd.0.is_null() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub fn hide_main_window() {
    let hwnd = HWND(MAIN.load(Relaxed) as _);
    if !hwnd.0.is_null() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Takes the icon out of the tray (otherwise Windows keeps a ghost until the mouse passes over it).
pub fn remove() {
    let hwnd = HWND(TRAY.load(Relaxed) as _);
    if !hwnd.0.is_null() {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
        }
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

fn send(event: Event) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.send(event);
    }
}

fn run() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let hinstance = HINSTANCE(module.0);
        let class = w!("doca_tray");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinstance, lpszClassName: class, ..Default::default() });
        // Message-only window: invisible, exists just to receive the tray callbacks.
        let Ok(hwnd) =
            CreateWindowExW(Default::default(), class, w!("doca tray"), Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinstance), None)
        else {
            return;
        };
        TRAY.store(hwnd.0 as isize, Relaxed);
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Relaxed);
        add_icon(hwnd, hinstance);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe fn add_icon(hwnd: HWND, hinstance: HINSTANCE) {
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    // Resource 1 is doca's icon, embedded by build.rs.
    data.hIcon = unsafe { LoadIconW(Some(hinstance), PCWSTR(1 as _)) }.unwrap_or_default();
    for (slot, c) in data.szTip.iter_mut().zip("doca".encode_utf16()) {
        *slot = c;
    }
    let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match lparam.0 as u32 {
                WM_LBUTTONUP => show_main_window(),
                WM_RBUTTONUP => unsafe { menu(hwnd) },
                _ => {}
            }
            LRESULT(0)
        }
        // A polite "please exit" aimed at the tray window (the shell, or a test script).
        WM_CLOSE => {
            send(Event::Quit);
            LRESULT(0)
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Relaxed) => {
            if let Ok(module) = unsafe { GetModuleHandleW(None) } {
                unsafe { add_icon(hwnd, HINSTANCE(module.0)) };
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, w!("Abrir doca"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, w!("Sair"));
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT_STOP, w!("Sair e parar o Docker"));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Required, or the menu doesn't close when the user clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match chosen.0 as usize {
            ID_OPEN => show_main_window(),
            ID_QUIT => send(Event::Quit),
            ID_QUIT_STOP => send(Event::QuitAndStopDocker),
            _ => {}
        }
    }
}
