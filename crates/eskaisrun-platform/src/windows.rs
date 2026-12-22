#![expect(unsafe_code, reason = "this module is the only door to the Win32 API")]

pub mod apps;
pub mod clipboard;
mod com;
pub mod files;
pub mod single_instance;
pub mod startup;
pub mod tray;

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    Graphics::Dwm::{
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DwmSetWindowAttribute,
    },
    System::{
        Memory::{HeapOptimizeResources, HeapSetInformation},
        SystemInformation::{GetLocalTime, GetSystemTimeAsFileTime},
        Time::SystemTimeToFileTime,
    },
    UI::WindowsAndMessaging::GetForegroundWindow,
};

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
    registrations: BTreeMap<String, RegisteredHotkey>,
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

        Ok(Self { manager, registrations: BTreeMap::new(), handlers })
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

#[must_use]
pub fn foreground_window() -> Option<isize> {
    // SAFETY: it takes no arguments and may return null, which is handled.
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_null()).then(|| address(hwnd))
}

/// Give the borderless launcher window rounded corners. Ignored before Windows 11.
pub fn style_launcher_window(hwnd: isize) {
    let size = u32::try_from(size_of::<i32>()).unwrap_or(4);
    for (attribute, value) in
        [(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND), (DWMWA_USE_IMMERSIVE_DARK_MODE, 1)]
    {
        // SAFETY: `value` outlives the call and `size` is its size. A stale window only fails.
        unsafe {
            let _ = DwmSetWindowAttribute(
                pointer(hwnd),
                attribute.cast_unsigned(),
                (&raw const value).cast(),
                size,
            );
        }
    }
}

/// Return memory the process heaps have freed but still hold to Windows.
pub fn release_free_heap_memory() {
    // HEAP_OPTIMIZE_RESOURCES_INFORMATION: version 1, no flags.
    let request: [u32; 2] = [1, 0];
    // Best effort: without it the memory only stays reserved for this process.
    // SAFETY: `request` has the layout this option expects and outlives the call.
    unsafe {
        HeapSetInformation(
            std::ptr::null_mut(),
            HeapOptimizeResources,
            (&raw const request).cast(),
            size_of_val(&request),
        );
    }
}

/// Milliseconds to add to UTC to get local time, daylight saving included.
#[must_use]
pub fn local_offset_millis() -> i64 {
    const TICKS_PER_MILLI: i64 = 10_000;
    const MILLIS_PER_MINUTE: i64 = 60_000;
    let ticks =
        |time: FILETIME| (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime);

    let mut local = SYSTEMTIME::default();
    let mut local_file = FILETIME::default();
    let mut utc_file = FILETIME::default();
    // SAFETY: every pointer comes from a live local of the type the call expects.
    unsafe {
        GetLocalTime(&raw mut local);
        GetSystemTimeAsFileTime(&raw mut utc_file);
        if SystemTimeToFileTime(&raw const local, &raw mut local_file) == 0 {
            return 0;
        }
    }
    let millis = (ticks(local_file) - ticks(utc_file)) / TICKS_PER_MILLI;
    // The two clocks are read one after the other; offsets are whole minutes.
    (millis + millis.signum() * MILLIS_PER_MINUTE / 2) / MILLIS_PER_MINUTE * MILLIS_PER_MINUTE
}

fn last_os_error(operation: &str) -> String {
    format!("{operation} failed: {}", std::io::Error::last_os_error())
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A window handle or pointer as a number, to store it or send it to another thread.
fn address<T>(pointer: *const T) -> isize {
    pointer.expose_provenance().cast_signed()
}

/// The inverse of [`address`].
const fn pointer<T>(address: isize) -> *mut T {
    std::ptr::with_exposed_provenance_mut(address.cast_unsigned())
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
    fn local_offset_is_a_real_time_zone() {
        let offset = local_offset_millis();
        assert_eq!(offset % 60_000, 0);
        assert!(offset.abs() <= 14 * 3_600_000);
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
