//! Системная интеграция Windows: глобальные медиа-клавиши, значок в трее
//! и всплывающее уведомление «свёрнуто в трей».
//!
//! Всё живёт в отдельном потоке со скрытым окном и своим циклом сообщений:
//! события оттуда уходят в приложение через канал, а egui будится
//! `request_repaint`, чтобы управление работало и при скрытом окне.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
    VK_MEDIA_PREV_TRACK,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, GetSystemMetrics, LoadIconW, LoadImageW,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, TrackPopupMenu,
    TranslateMessage, HICON, IDI_APPLICATION, IMAGE_ICON, MF_SEPARATOR, MF_STRING, MSG,
    SM_CXSMICON, SM_CYSMICON, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};

/// События для приложения: медиа-клавиши, клики по значку в трее, меню.
pub enum ShellEvent {
    /// Показать главное окно (клик по значку или пункт меню).
    Show,
    /// Открыть мини-плеер.
    Mini,
    /// Играть / пауза.
    PlayPause,
    /// Следующий трек.
    Next,
    /// Предыдущий трек.
    Prev,
    /// Полный выход из приложения.
    Exit,
}

static EVENTS: OnceLock<Sender<ShellEvent>> = OnceLock::new();
static REPAINT: OnceLock<egui::Context> = OnceLock::new();
static TRAY_HWND: OnceLock<isize> = OnceLock::new();
static TRAY_ICON: OnceLock<isize> = OnceLock::new();

static TRAY_CLASS: OnceLock<Vec<u16>> = OnceLock::new();

const WM_TRAY: u32 = WM_APP + 1;
const WM_BALLOON: u32 = WM_APP + 2;
const TRAY_ID: u32 = 1;
const HOTKEY_PLAY: i32 = 1;
const HOTKEY_NEXT: i32 = 2;
const HOTKEY_PREV: i32 = 3;

/// Запустить фоновый поток с треем и медиа-клавишами.
/// Возвращает приёмник событий для `App`.
pub fn start(ctx: &egui::Context) -> Receiver<ShellEvent> {
    let (tx, rx) = channel();
    let _ = EVENTS.set(tx);
    let _ = REPAINT.set(ctx.clone());
    std::thread::spawn(run);
    rx
}

/// Показать шарик «spotylite свёрнут в трей» возле значка.
pub fn balloon() {
    if let Some(hwnd) = TRAY_HWND.get() {
        unsafe {
            PostMessageW(*hwnd as HWND, WM_BALLOON, 0, 0);
        }
    }
}

/// Спрятать главное окно в трей или вернуть его.
///
/// Не `ShowWindow(SW_HIDE)`, а DWM-«плащ»: окно пропадает с экрана, из панели
/// задач и Alt+Tab, но остаётся для winit видимым — поэтому цикл отрисовки
/// продолжает работать, и медиа-клавиши с меню трея срабатывают сразу, даже
/// когда окно спрятано.
pub fn set_main_cloaked(hidden: bool) -> bool {
    unsafe {
        let cls = wide("Window Class");
        let title = wide("spotylite");
        let hwnd = FindWindowW(cls.as_ptr(), title.as_ptr());
        if hwnd.is_null() {
            return false;
        }
        let value: u32 = hidden as u32;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK as u32,
            &value as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        ) >= 0
    }
}

/// Убрать значок и остановить поток трея (при выходе из приложения).
pub fn shutdown() {
    if let Some(hwnd) = TRAY_HWND.get() {
        unsafe {
            PostMessageW(*hwnd as HWND, WM_CLOSE, 0, 0);
        }
    }
}

fn send(ev: ShellEvent) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.send(ev);
    }
    if let Some(ctx) = REPAINT.get() {
        ctx.request_repaint();
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Копирует строку в нуль-терминированный буфер фиксированной длины.
fn copy_wide(dst: &mut [u16], s: &str) {
    dst.fill(0);
    if dst.is_empty() {
        return;
    }
    let n = dst.len() - 1;
    for (slot, ch) in dst.iter_mut().take(n).zip(s.encode_utf16()) {
        *slot = ch;
    }
}

fn run() {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        if hinst.is_null() {
            eprintln!("[shell] не удалось получить HINSTANCE");
            return;
        }

        let class = TRAY_CLASS.get_or_init(|| wide("SpotyliteTrayWindow"));
        let title = wide("spotylite");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            eprintln!("[shell] RegisterClassW не удался");
            return;
        }
        // Скрытое обычное окно (без WS_VISIBLE): только для сообщений трея и горячих клавиш.
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            eprintln!("[shell] CreateWindowExW не удался");
            return;
        }
        let _ = TRAY_HWND.set(hwnd as isize);

        // Иконка из ресурса exe (#1), иначе — системная заглушка.
        let cx = GetSystemMetrics(SM_CXSMICON).max(16);
        let cy = GetSystemMetrics(SM_CYSMICON).max(16);
        let mut icon = LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, cx, cy, 0) as HICON;
        if icon.is_null() {
            icon = LoadIconW(hinst, 1 as *const u16);
        }
        let mut icon_owned = !icon.is_null();
        if icon.is_null() {
            icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            icon_owned = false;
        }
        if !icon.is_null() {
            let _ = TRAY_ICON.set(icon as isize);
        }

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = icon;
        copy_wide(&mut nid.szTip, "spotylite — нажми, чтобы открыть");
        if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
            eprintln!("[shell] Shell_NotifyIconW: не удалось добавить значок");
        }

        // Глобальные медиа-клавиши (работают, даже когда окно свёрнуто).
        let hotkeys = [
            ("плей/пауза", HOTKEY_PLAY, VK_MEDIA_PLAY_PAUSE),
            ("следующий", HOTKEY_NEXT, VK_MEDIA_NEXT_TRACK),
            ("предыдущий", HOTKEY_PREV, VK_MEDIA_PREV_TRACK),
        ];
        let mut registered = 0;
        for (name, id, vk) in hotkeys {
            if RegisterHotKey(hwnd, id, MOD_NOREPEAT, vk as u32) != 0 {
                registered += 1;
            } else {
                let err = std::io::Error::last_os_error();
                eprintln!("[shell] медиа-клавиша «{name}» не зарегистрирована: {err}");
            }
        }
        if registered == 0 {
            eprintln!(
                "[shell] медиа-клавиши заняты другой программой (например, Spotify) — \
                 закрой её или отключи в ней глобальные клавиши"
            );
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if icon_owned {
            DestroyIcon(icon);
        }
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            match wparam as i32 {
                HOTKEY_PLAY => send(ShellEvent::PlayPause),
                HOTKEY_NEXT => send(ShellEvent::Next),
                HOTKEY_PREV => send(ShellEvent::Prev),
                _ => {}
            }
            0
        }
        WM_TRAY => {
            match lparam as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => send(ShellEvent::Show),
                WM_RBUTTONUP => tray_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_BALLOON => {
            show_balloon(hwnd);
            0
        }
        WM_CLOSE => {
            remove_tray(hwnd);
            PostQuitMessage(0);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn tray_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let add = |id: usize, text: &str| {
        let w = wide(text);
        AppendMenuW(menu, MF_STRING, id, w.as_ptr());
    };
    add(1, "Открыть spotylite");
    add(2, "Мини-плеер");
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add(3, "Играть / пауза");
    add(4, "Следующий трек");
    add(5, "Предыдущий трек");
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add(6, "Выход");

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    // Без этого меню может не закрыться по клику мимо.
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    match cmd as usize {
        1 => send(ShellEvent::Show),
        2 => send(ShellEvent::Mini),
        3 => send(ShellEvent::PlayPause),
        4 => send(ShellEvent::Next),
        5 => send(ShellEvent::Prev),
        6 => send(ShellEvent::Exit),
        _ => {}
    }
}

unsafe fn show_balloon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_INFO;
    copy_wide(
        &mut nid.szInfo,
        "spotylite свёрнут в трей. Клик по значку — открыть, правый клик — управление.",
    );
    copy_wide(&mut nid.szInfoTitle, "spotylite");
    nid.dwInfoFlags = NIIF_INFO;
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    Shell_NotifyIconW(NIM_DELETE, &nid);
    UnregisterHotKey(hwnd, HOTKEY_PLAY);
    UnregisterHotKey(hwnd, HOTKEY_NEXT);
    UnregisterHotKey(hwnd, HOTKEY_PREV);
}
