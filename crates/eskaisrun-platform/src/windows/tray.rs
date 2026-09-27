//! Windows notification-area (system tray) integration.
//!
//! The tray owns a hidden top-level window that receives `Shell_NotifyIcon`
//! callbacks and hosts the context menu. Its thread runs a normal Win32 message
//! loop, so Open, Start with Windows and Quit stay event-driven.

use std::{
    mem::size_of,
    ptr::{null, null_mut},
    sync::mpsc,
    thread::{self, JoinHandle},
};

use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CREATESTRUCTW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
                DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos,
                GetMessageW, GetWindowLongPtrW, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, LoadImageW,
                MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
                RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, TPM_BOTTOMALIGN,
                TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, UnregisterClassW,
                WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
                WM_NCCREATE, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
            },
        },
    },
    w,
};

use super::startup::{is_startup_enabled, set_startup_enabled};

const TRAY_CLASS_NAME: &str = "EskaisRunTrayWindow";
const TRAY_ICON_ID: u32 = 1;
const TRAY_CALLBACK_MESSAGE: u32 = WM_APP + 1;
const TRAY_ICON_RESOURCE_ID: *const u16 = std::ptr::without_provenance(1);

const MENU_OPEN: usize = 1;
const MENU_START_WITH_WINDOWS: usize = 2;
const MENU_QUIT: usize = 3;

struct TrayState {
    on_open: Box<dyn Fn() + Send + 'static>,
    on_quit: Box<dyn Fn() + Send + 'static>,
}

/// A running notification-area icon.
pub struct Tray {
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl Tray {
    /// Create the tray icon and start its message loop.
    ///
    /// # Errors
    ///
    /// Returns an error when the tray window or the notification icon cannot be
    /// created.
    pub fn start<F, G>(on_open: F, on_quit: G) -> Result<Self, String>
    where
        F: Fn() + Send + 'static,
        G: Fn() + Send + 'static,
    {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize, String>>(1);
        let thread = thread::Builder::new()
            .name("eskaisrun-tray".to_owned())
            .spawn(move || run_tray(on_open, on_quit, &ready_tx))
            .map_err(|error| error.to_string())?;

        match ready_rx.recv() {
            Ok(Ok(hwnd)) => Ok(Self { hwnd, thread: Some(thread) }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(error) => {
                let _ = thread.join();
                Err(error.to_string())
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_tray<F, G>(on_open: F, on_quit: G, ready: &mpsc::SyncSender<Result<isize, String>>)
where
    F: Fn() + Send + 'static,
    G: Fn() + Send + 'static,
{
    let hinstance = unsafe { GetModuleHandleW(null()) };
    let class_name = wide(TRAY_CLASS_NAME);
    let class = WNDCLASSW {
        lpfnWndProc: Some(tray_window_proc),
        hInstance: hinstance,
        lpszClassName: class_name.as_ptr(),
        ..WNDCLASSW::default()
    };

    if unsafe { RegisterClassW(&raw const class) } == 0 {
        let _ = ready.send(Err(last_os_error("RegisterClassW")));
        return;
    }

    let state = Box::into_raw(Box::new(TrayState {
        on_open: Box::new(on_open),
        on_quit: Box::new(on_quit),
    }));

    let title = wide("EskaisRun");
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            state.cast(),
        )
    };

    if hwnd.is_null() {
        unsafe {
            drop(Box::from_raw(state));
            let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
        }
        let _ = ready.send(Err(last_os_error("CreateWindowExW")));
        return;
    }

    let icon = unsafe {
        LoadImageW(hinstance, TRAY_ICON_RESOURCE_ID, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED)
    };

    let mut data = NOTIFYICONDATAW {
        cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(u32::MAX),
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY_CALLBACK_MESSAGE,
        hIcon: icon,
        ..NOTIFYICONDATAW::default()
    };
    copy_tip(&mut data.szTip, "EskaisRun");

    if unsafe { Shell_NotifyIconW(NIM_ADD, &raw const data) } == 0 {
        unsafe {
            drop(Box::from_raw(state));
            let _ = DestroyWindow(hwnd);
            let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
        }
        let _ = ready.send(Err("Shell_NotifyIconW(NIM_ADD) failed".to_owned()));
        return;
    }

    let _ = ready.send(Ok(hwnd as isize));

    let mut message = MSG::default();
    while unsafe { GetMessageW(&raw mut message, null_mut(), 0, 0) } > 0 {
        unsafe {
            let _ = TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
    }

    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &raw const data);
        let _ = DestroyWindow(hwnd);
        let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
        drop(Box::from_raw(state));
    }
}

unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = lparam as *const CREATESTRUCTW;
        let state = unsafe { (*create).lpCreateParams };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        }
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }

    let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const TrayState;
    match message {
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        TRAY_CALLBACK_MESSAGE => {
            if let Some(state) = unsafe { state.as_ref() } {
                let event = u32::try_from(lparam).unwrap_or(0) & 0xFFFF;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => (state.on_open)(),
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_context_menu(hwnd, state),
                    _ => {}
                }
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn show_context_menu(hwnd: HWND, state: &TrayState) {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }

    let startup_enabled = is_startup_enabled().unwrap_or(false);
    let startup_flags = if startup_enabled { MF_STRING | MF_CHECKED } else { MF_STRING };
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("Open EskaisRun"));
        let _ = AppendMenuW(menu, startup_flags, MENU_START_WITH_WINDOWS, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));
    }

    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&raw mut cursor);
        let _ = SetForegroundWindow(hwnd);
    }
    let command = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            cursor.x,
            cursor.y,
            0,
            hwnd,
            null(),
        )
    };
    unsafe {
        let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
        let _ = DestroyMenu(menu);
    }

    let command = usize::try_from(command).unwrap_or(0);
    run_menu_command(command, state);
}

fn run_menu_command(command: usize, state: &TrayState) {
    match command {
        MENU_OPEN => (state.on_open)(),
        MENU_START_WITH_WINDOWS => {
            let enabled = is_startup_enabled().unwrap_or(false);
            let _ = set_startup_enabled(!enabled);
        }
        MENU_QUIT => (state.on_quit)(),
        _ => {}
    }
}

fn copy_tip(buffer: &mut [u16; 128], tip: &str) {
    let encoded: Vec<u16> = tip.encode_utf16().chain(std::iter::once(0)).collect();
    let length = encoded.len().min(buffer.len());
    buffer[..length].copy_from_slice(&encoded[..length]);
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_os_error(operation: &str) -> String {
    format!("{operation} failed: {}", std::io::Error::last_os_error())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn state(open: Arc<AtomicUsize>, quit: Arc<AtomicUsize>) -> TrayState {
        TrayState {
            on_open: Box::new(move || {
                open.fetch_add(1, Ordering::SeqCst);
            }),
            on_quit: Box::new(move || {
                quit.fetch_add(1, Ordering::SeqCst);
            }),
        }
    }

    #[test]
    fn menu_open_invokes_the_open_command() {
        let open = Arc::new(AtomicUsize::new(0));
        let quit = Arc::new(AtomicUsize::new(0));
        let state = state(Arc::clone(&open), Arc::clone(&quit));

        run_menu_command(MENU_OPEN, &state);

        assert_eq!(open.load(Ordering::SeqCst), 1);
        assert_eq!(quit.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn menu_quit_invokes_the_quit_command() {
        let open = Arc::new(AtomicUsize::new(0));
        let quit = Arc::new(AtomicUsize::new(0));
        let state = state(Arc::clone(&open), Arc::clone(&quit));

        run_menu_command(MENU_QUIT, &state);

        assert_eq!(quit.load(Ordering::SeqCst), 1);
        assert_eq!(open.load(Ordering::SeqCst), 0);
    }
}
