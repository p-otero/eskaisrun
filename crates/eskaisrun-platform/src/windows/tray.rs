//! Windows notification-area (system tray) integration.
//!
//! The tray owns a hidden top-level window that receives `Shell_NotifyIcon`
//! callbacks and hosts the context menu. Its thread runs a normal Win32 message
//! loop, so Open, Start with Windows and Quit stay event-driven.

use std::{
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

use super::{
    address, last_os_error, pointer,
    startup::{is_startup_enabled, set_startup_enabled},
    wide,
};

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
        // SAFETY: posting to a window that is already gone only fails.
        unsafe {
            let _ = PostMessageW(pointer(self.hwnd), WM_CLOSE, 0, 0);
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
    // SAFETY: null asks for this executable, which is always loaded.
    let hinstance = unsafe { GetModuleHandleW(null()) };
    let class_name = wide(TRAY_CLASS_NAME);
    let class = WNDCLASSW {
        lpfnWndProc: Some(tray_window_proc),
        hInstance: hinstance,
        lpszClassName: class_name.as_ptr(),
        ..WNDCLASSW::default()
    };

    // SAFETY: `class` and the name it points to are live locals.
    if unsafe { RegisterClassW(&raw const class) } == 0 {
        let _ = ready.send(Err(last_os_error("RegisterClassW")));
        return;
    }

    let state = Box::into_raw(Box::new(TrayState {
        on_open: Box::new(on_open),
        on_quit: Box::new(on_quit),
    }));

    let title = wide("EskaisRun");
    // SAFETY: both strings are null-terminated, and `state` stays allocated until
    // the window is destroyed.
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
        // SAFETY: there is no window, so `state` has no other user.
        unsafe {
            drop(Box::from_raw(state));
            let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
        }
        let _ = ready.send(Err(last_os_error("CreateWindowExW")));
        return;
    }

    // SAFETY: the identifier names a resource; a missing one returns null.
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

    // SAFETY: `data` is live and `cbSize` is its size.
    if unsafe { Shell_NotifyIconW(NIM_ADD, &raw const data) } == 0 {
        // SAFETY: the window goes first, so nothing can reach `state` once it is freed.
        unsafe {
            let _ = DestroyWindow(hwnd);
            let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
            drop(Box::from_raw(state));
        }
        let _ = ready.send(Err("Shell_NotifyIconW(NIM_ADD) failed".to_owned()));
        return;
    }

    let _ = ready.send(Ok(address(hwnd)));

    let mut message = MSG::default();
    // SAFETY: `message` is a live local.
    while unsafe { GetMessageW(&raw mut message, null_mut(), 0, 0) } > 0 {
        // SAFETY: `message` was filled in by `GetMessageW`.
        unsafe {
            let _ = TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
    }

    // SAFETY: the loop has ended and the window goes first, so nothing can reach
    // `state` once it is freed.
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
        let create = pointer::<CREATESTRUCTW>(lparam);
        // SAFETY: Windows passes a valid `CREATESTRUCTW` with this message.
        let state = unsafe { (*create).lpCreateParams };
        // SAFETY: `hwnd` is the window being created and the slot is free for us.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, address(state));
        }
        // SAFETY: the arguments are the ones Windows gave us.
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }

    // SAFETY: it only reads the slot written on `WM_NCCREATE`, zero before that.
    let state = pointer::<TrayState>(unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) });
    match message {
        WM_CLOSE => {
            // SAFETY: `hwnd` is this window and this is the thread that owns it.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            // SAFETY: it only posts to this thread's queue.
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        TRAY_CALLBACK_MESSAGE => {
            // SAFETY: the slot is null or the `TrayState` that `run_tray` keeps until the
            // window is destroyed, and nobody mutates it.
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
        // SAFETY: the arguments are the ones Windows gave us.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn show_context_menu(hwnd: HWND, state: &TrayState) {
    // SAFETY: it takes no arguments and null is handled.
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }

    let startup_enabled = is_startup_enabled().unwrap_or(false);
    let startup_flags = if startup_enabled { MF_STRING | MF_CHECKED } else { MF_STRING };
    // SAFETY: `menu` is live and the labels are null-terminated literals.
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("Open EskaisRun"));
        let _ = AppendMenuW(menu, startup_flags, MENU_START_WITH_WINDOWS, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));
    }

    let mut cursor = POINT::default();
    // SAFETY: `cursor` is a live local and `hwnd` belongs to this thread.
    unsafe {
        let _ = GetCursorPos(&raw mut cursor);
        let _ = SetForegroundWindow(hwnd);
    }
    // SAFETY: `menu` and `hwnd` are live and belong to this thread.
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
    // SAFETY: `menu` was created above and is not used again.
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
    // The last unit stays zero, so a long tip is cut and still terminated.
    let room = buffer.len() - 1;
    for (slot, unit) in buffer.iter_mut().zip(tip.encode_utf16().take(room)) {
        *slot = unit;
    }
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
