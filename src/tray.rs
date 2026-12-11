//! Ícone na área de notificação (o gpui não tem): clique abre a janela, botão direito abre um menu pequeno.
//! Fechar a janela só a esconde, então o doca continua vigiando o Docker e pode avisar sobre quedas.

use std::sync::{
    OnceLock,
    atomic::{AtomicIsize, AtomicU32, Ordering::Relaxed},
};

use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

/// O que o usuário escolheu no menu da bandeja (abrir a janela é tratado aqui mesmo).
pub enum Event {
    Quit,
    QuitAndStopDocker,
}

const WM_TRAY: u32 = WM_APP + 1;
/// Pedido de outra cópia do doca (aberta depois) para esta mostrar a janela.
const WM_SHOW: u32 = WM_APP + 2;
const ID_OPEN: usize = 1;
const ID_QUIT: usize = 2;
const ID_QUIT_STOP: usize = 3;

static EVENTS: OnceLock<UnboundedSender<Event>> = OnceLock::new();
/// Janela principal do doca e a janela invisível que recebe as mensagens da bandeja (valores de HWND).
static MAIN: AtomicIsize = AtomicIsize::new(0);
static TRAY: AtomicIsize = AtomicIsize::new(0);
/// O Explorer envia isto quando reinicia; o ícone precisa ser adicionado de novo.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// Garante uma única cópia do doca. Devolve true se já existe outra rodando (possivelmente escondida na
/// bandeja): nesse caso pede a ela que mostre a janela e quem chamou deve encerrar.
pub fn already_running() -> bool {
    unsafe {
        // O handle fica aberto até o processo acabar: é ele que "segura" o nome do mutex.
        let _ = CreateMutexW(None, false, w!("Local\\doca.single-instance"));
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        // Deixa a cópia existente trazer a janela para frente (o Windows só permite isso a quem recebeu o foco).
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let mut previous = None;
        while let Ok(other) = FindWindowExW(Some(HWND_MESSAGE), previous, w!("doca_tray"), None) {
            let _ = PostMessageW(Some(other), WM_SHOW, WPARAM(0), LPARAM(0));
            previous = Some(other);
        }
        true
    }
}

/// Inicia o ícone da bandeja numa thread própria. As escolhas do menu chegam pelo canal `events`.
pub fn start(events: UnboundedSender<Event>) {
    let _ = EVENTS.set(events);
    std::thread::spawn(run);
}

/// Guarda a janela principal (HWND) para podermos mostrá-la e escondê-la.
pub fn set_main_window(hwnd: isize) {
    MAIN.store(hwnd, Relaxed);
}

/// Mostra a janela principal e a traz para frente.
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

/// Esconde a janela principal; o doca continua rodando na bandeja.
pub fn hide_main_window() {
    let hwnd = HWND(MAIN.load(Relaxed) as _);
    if !hwnd.0.is_null() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Tira o ícone da bandeja (senão o Windows mantém um fantasma até o mouse passar por cima).
pub fn remove() {
    let hwnd = HWND(TRAY.load(Relaxed) as _);
    if !hwnd.0.is_null() {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
        }
    }
}

/// Identificação do nosso ícone para o Windows (janela invisível + id 1).
fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

/// Envia um evento ao app (ignorado se o app já fechou).
fn send(event: Event) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.send(event);
    }
}

/// Thread da bandeja: cria uma janela invisível só para receber mensagens, adiciona o ícone
/// e roda o laço de mensagens do Windows.
fn run() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let hinstance = HINSTANCE(module.0);
        let class = w!("doca_tray");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinstance, lpszClassName: class, ..Default::default() });
        // Janela só de mensagens: invisível, existe apenas para receber os retornos da bandeja.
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

/// Adiciona o ícone à bandeja (é chamado de novo se o Explorer reiniciar).
unsafe fn add_icon(hwnd: HWND, hinstance: HINSTANCE) {
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    // O recurso 1 é o ícone do doca, embutido pelo build.rs.
    data.hIcon = unsafe { LoadIconW(Some(hinstance), PCWSTR(1 as _)) }.unwrap_or_default();
    for (slot, c) in data.szTip.iter_mut().zip("doca".encode_utf16()) {
        *slot = c;
    }
    let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
}

/// Recebe as mensagens da janela invisível: clique no ícone, pedido de fechar e reinício do Explorer.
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
        WM_SHOW => {
            show_main_window();
            LRESULT(0)
        }
        // Um "por favor, feche" educado enviado à janela da bandeja (pelo shell ou por um script de teste).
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

/// Mostra o menu do botão direito e executa a opção escolhida.
unsafe fn menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, w!("Abrir doca"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, w!("Sair"));
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT_STOP, w!("Sair e parar o Docker"));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Necessário, senão o menu não fecha quando o usuário clica fora.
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
