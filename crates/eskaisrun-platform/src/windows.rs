#![allow(unsafe_code)]

pub mod apps;
pub mod single_instance;
pub mod startup;
pub mod tray;

use std::{
    collections::HashMap,
    mem::size_of,
    ptr::{null, null_mut},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use windows_sys::{
    Win32::{
        Foundation::{GlobalFree, HWND, LPARAM},
        System::{
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
                IsClipboardFormatAvailable, OpenClipboard, RemoveClipboardFormatListener,
                SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        },
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL,
                VK_V,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, GetForegroundWindow, GetMessageW, HWND_MESSAGE,
                IsWindowVisible, MSG, PostMessageW, SW_HIDE, SW_RESTORE, SetForegroundWindow,
                ShowWindow, WM_CLIPBOARDUPDATE,
            },
        },
    },
    w,
};

const LISTENER_SHUTDOWN: LPARAM = 1;
const CF_UNICODETEXT: u32 = 13;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LauncherHotkeyBinding {
    AltSpace,
    AltF12,
}

impl LauncherHotkeyBinding {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::AltSpace => "Alt+Space",
            Self::AltF12 => "Alt+F12",
        }
    }

    #[must_use]
    pub const fn canonical(self) -> &'static str {
        match self {
            Self::AltSpace => "alt+Space",
            Self::AltF12 => "alt+F12",
        }
    }
}

type HotkeyHandler = Arc<dyn Fn() + Send + Sync + 'static>;

struct RegisteredHotkey {
    hotkey: HotKey,
    handler: HotkeyHandler,
}

/// One process-global event handler routes both launcher and command hotkeys.
pub struct HotkeyRegistry {
    manager: GlobalHotKeyManager,
    registrations: HashMap<String, RegisteredHotkey>,
    handlers: Arc<Mutex<HashMap<u32, HotkeyHandler>>>,
}

impl HotkeyRegistry {
    /// # Errors
    ///
    /// Returns an error when the native global hotkey manager cannot start.
    pub fn new() -> Result<Self, String> {
        let manager = GlobalHotKeyManager::new().map_err(|error| error.to_string())?;
        let handlers = Arc::new(Mutex::new(HashMap::<u32, HotkeyHandler>::new()));
        let dispatch_handlers = Arc::clone(&handlers);

        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state() != HotKeyState::Pressed {
                return;
            }

            let handler = dispatch_handlers
                .lock()
                .ok()
                .and_then(|handlers| handlers.get(&event.id()).cloned());
            if let Some(handler) = handler {
                handler();
            }
        }));

        Ok(Self { manager, registrations: HashMap::new(), handlers })
    }

    /// Register or replace a named hotkey using global-hotkey canonical syntax.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid shortcuts or native registration conflicts.
    pub fn register<F>(&mut self, slot: &str, canonical: &str, handler: F) -> Result<(), String>
    where
        F: Fn() + Send + Sync + 'static,
    {
        let hotkey = canonical.parse::<HotKey>().map_err(|error| error.to_string())?;
        let handler: HotkeyHandler = Arc::new(handler);
        let mut old = self.remove_registration(slot);

        if let Some(previous) = old.as_ref()
            && let Err(error) = self.manager.unregister(previous.hotkey)
        {
            if let Some(previous) = old.take() {
                self.insert_registration(slot.to_owned(), previous);
            }
            return Err(error.to_string());
        }

        if let Err(error) = self.manager.register(hotkey) {
            if let Some(previous) = old {
                match self.manager.register(previous.hotkey) {
                    Ok(()) => self.insert_registration(slot.to_owned(), previous),
                    Err(rollback_error) => {
                        return Err(format!(
                            "{error}; restoring previous shortcut also failed: {rollback_error}"
                        ));
                    }
                }
            }
            return Err(error.to_string());
        }

        self.insert_registration(slot.to_owned(), RegisteredHotkey { hotkey, handler });
        Ok(())
    }

    /// # Errors
    ///
    /// Returns an error when Windows refuses to unregister an existing hotkey.
    pub fn clear(&mut self, slot: &str) -> Result<(), String> {
        let Some(registration) = self.remove_registration(slot) else {
            return Ok(());
        };

        if let Err(error) = self.manager.unregister(registration.hotkey) {
            self.insert_registration(slot.to_owned(), registration);
            return Err(error.to_string());
        }
        Ok(())
    }

    fn remove_registration(&mut self, slot: &str) -> Option<RegisteredHotkey> {
        let registration = self.registrations.remove(slot)?;
        if let Ok(mut handlers) = self.handlers.lock() {
            handlers.remove(&registration.hotkey.id());
        }
        Some(registration)
    }

    fn insert_registration(&mut self, slot: String, registration: RegisteredHotkey) {
        if let Ok(mut handlers) = self.handlers.lock() {
            handlers.insert(registration.hotkey.id(), Arc::clone(&registration.handler));
        }
        self.registrations.insert(slot, registration);
    }
}

impl Drop for HotkeyRegistry {
    fn drop(&mut self) {
        for registration in self.registrations.values() {
            let _ = self.manager.unregister(registration.hotkey);
        }
        GlobalHotKeyEvent::set_event_handler::<fn(GlobalHotKeyEvent)>(None);
    }
}

/// Event-driven Win32 clipboard listener backed by a message-only window.
pub struct ClipboardListener {
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl ClipboardListener {
    /// # Errors
    ///
    /// Returns an error when the listener window or Win32 clipboard listener
    /// cannot be created.
    pub fn start<F>(handler: F) -> Result<Self, String>
    where
        F: Fn(String) + Send + 'static,
    {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize, String>>(1);

        let thread = thread::Builder::new()
            .name("eskaisrun-clipboard-listener".to_owned())
            .spawn(move || unsafe {
                let hwnd = CreateWindowExW(
                    0,
                    w!("STATIC"),
                    w!("EskaisRunClipboardListener"),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    null_mut(),
                    null(),
                );

                if hwnd.is_null() {
                    let _ = ready_tx.send(Err(last_os_error("CreateWindowExW")));
                    return;
                }

                if AddClipboardFormatListener(hwnd) == 0 {
                    let error = last_os_error("AddClipboardFormatListener");
                    let _ = DestroyWindow(hwnd);
                    let _ = ready_tx.send(Err(error));
                    return;
                }

                let _ = ready_tx.send(Ok(hwnd as isize));

                let mut message = MSG::default();
                loop {
                    let result =
                        GetMessageW(&raw mut message, hwnd, WM_CLIPBOARDUPDATE, WM_CLIPBOARDUPDATE);
                    if result <= 0 || message.lParam == LISTENER_SHUTDOWN {
                        break;
                    }

                    match read_clipboard_text() {
                        Ok(Some(text)) => handler(text),
                        Ok(None) => {}
                        Err(error) => eprintln!("[clipboard] {error}"),
                    }
                }

                let _ = RemoveClipboardFormatListener(hwnd);
                let _ = DestroyWindow(hwnd);
            })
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

impl Drop for ClipboardListener {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(self.hwnd as HWND, WM_CLIPBOARDUPDATE, 0, LISTENER_SHUTDOWN);
        }

        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// # Errors
///
/// Returns an error when Windows cannot read Unicode clipboard data.
pub fn read_clipboard_text() -> Result<Option<String>, String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return Ok(None);
        }

        let _clipboard = ClipboardOpenGuard::open()?;
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            return Err(last_os_error("GetClipboardData"));
        }

        let pointer = GlobalLock(handle);
        if pointer.is_null() {
            return Err(last_os_error("GlobalLock"));
        }

        let byte_len = GlobalSize(handle);
        if byte_len < size_of::<u16>() {
            let _ = GlobalUnlock(handle);
            return Ok(Some(String::new()));
        }

        let utf16 = pointer.cast::<u16>();
        let unit_count = byte_len / size_of::<u16>();
        let units = std::slice::from_raw_parts(utf16, unit_count);
        let length = units.iter().position(|unit| *unit == 0).unwrap_or(unit_count);
        let text = String::from_utf16_lossy(&units[..length]);
        let _ = GlobalUnlock(handle);
        Ok(Some(text))
    }
}

/// # Errors
///
/// Returns an error when Windows cannot replace Unicode clipboard data.
pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    let data: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = data.len().saturating_mul(size_of::<u16>());

    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if memory.is_null() {
            return Err(last_os_error("GlobalAlloc"));
        }

        let pointer = GlobalLock(memory);
        if pointer.is_null() {
            let _ = GlobalFree(memory);
            return Err(last_os_error("GlobalLock"));
        }

        std::ptr::copy_nonoverlapping(data.as_ptr(), pointer.cast::<u16>(), data.len());
        let _ = GlobalUnlock(memory);

        let _clipboard = match ClipboardOpenGuard::open() {
            Ok(clipboard) => clipboard,
            Err(error) => {
                let _ = GlobalFree(memory);
                return Err(error);
            }
        };

        if EmptyClipboard() == 0 {
            let error = last_os_error("EmptyClipboard");
            let _ = GlobalFree(memory);
            return Err(error);
        }

        if SetClipboardData(CF_UNICODETEXT, memory).is_null() {
            let error = last_os_error("SetClipboardData");
            let _ = GlobalFree(memory);
            return Err(error);
        }
    }

    Ok(())
}

struct ClipboardOpenGuard;

impl ClipboardOpenGuard {
    fn open() -> Result<Self, String> {
        unsafe {
            if OpenClipboard(null_mut()) == 0 {
                Err(last_os_error("OpenClipboard"))
            } else {
                Ok(Self)
            }
        }
    }
}

impl Drop for ClipboardOpenGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

#[must_use]
pub fn foreground_window() -> Option<isize> {
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_null()).then_some(hwnd as isize)
}

pub fn hide_window(hwnd: isize) {
    unsafe {
        ShowWindow(hwnd as HWND, SW_HIDE);
    }
}

pub fn show_window(hwnd: isize) {
    let hwnd = hwnd as HWND;
    unsafe {
        ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
    }
}

#[must_use]
pub fn toggle_window(hwnd: isize) -> bool {
    let hwnd = hwnd as HWND;
    unsafe {
        if IsWindowVisible(hwnd) != 0 {
            ShowWindow(hwnd, SW_HIDE);
            false
        } else {
            ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
            true
        }
    }
}

/// # Errors
///
/// Returns an error when Windows cannot synthesize the full paste key sequence.
pub fn restore_foreground_and_paste(hwnd: isize) -> Result<(), String> {
    unsafe {
        ShowWindow(hwnd as HWND, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd as HWND);
    }
    thread::sleep(Duration::from_millis(20));
    send_ctrl_v()
}

fn send_ctrl_v() -> Result<(), String> {
    let inputs = [
        keyboard_input(VK_CONTROL, 0),
        keyboard_input(VK_V, 0),
        keyboard_input(VK_V, KEYEVENTF_KEYUP),
        keyboard_input(VK_CONTROL, KEYEVENTF_KEYUP),
    ];

    let sent = unsafe {
        SendInput(
            u32::try_from(inputs.len()).unwrap_or(u32::MAX),
            inputs.as_ptr(),
            i32::try_from(size_of::<INPUT>()).unwrap_or(i32::MAX),
        )
    };

    if usize::try_from(sent) == Ok(inputs.len()) { Ok(()) } else { Err(last_os_error("SendInput")) }
}

fn keyboard_input(key: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: key, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn last_os_error(operation: &str) -> String {
    format!("{operation} failed: {}", std::io::Error::last_os_error())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_hotkeys_have_stable_canonical_forms() {
        assert_eq!(LauncherHotkeyBinding::AltSpace.canonical(), "alt+Space");
        assert_eq!(LauncherHotkeyBinding::AltF12.canonical(), "alt+F12");
    }

    #[test]
    fn configurable_shortcut_parser_accepts_spanish_n_key_physical_position() {
        assert!("control+Semicolon".parse::<HotKey>().is_ok());
    }

    #[test]
    fn clipboard_listener_can_start_and_stop_without_polling() -> Result<(), String> {
        let listener = ClipboardListener::start(|_| {})?;
        drop(listener);
        Ok(())
    }

    #[test]
    fn duplicate_global_hotkey_reports_registration_conflict() -> Result<(), String> {
        let mut registry = HotkeyRegistry::new()?;
        registry.register("first-test-slot", "control+alt+shift+F24", || {})?;

        let conflict = registry.register("second-test-slot", "control+alt+shift+F24", || {});
        assert!(conflict.is_err());

        registry.clear("first-test-slot")?;
        Ok(())
    }
}
