//! Operating-system integration boundary.

/// Marker used while platform adapters are introduced incrementally.
pub const WINDOWS_FIRST: bool = cfg!(target_os = "windows");

#[cfg(target_os = "windows")]
pub mod windows {
    #![allow(unsafe_code)]

    use global_hotkey::{
        GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
        hotkey::{Code, HotKey, Modifiers},
    };
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            IsWindowVisible, SW_HIDE, SW_RESTORE, SetForegroundWindow, ShowWindow,
        },
    };

    /// Hotkey binding used to toggle the launcher.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum LauncherHotkeyBinding {
        /// Product default used by interactive users.
        AltSpace,
        /// Reserved binding used by automated Windows validation.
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

        fn hotkey(self) -> HotKey {
            match self {
                Self::AltSpace => HotKey::new(Some(Modifiers::ALT), Code::Space),
                Self::AltF12 => HotKey::new(Some(Modifiers::ALT), Code::F12),
            }
        }
    }

    /// Keeps the registered launcher hotkey alive for the lifetime of the app.
    pub struct LauncherHotkey {
        manager: GlobalHotKeyManager,
        hotkey: HotKey,
    }

    impl LauncherHotkey {
        /// Register `binding` and invoke `handler` for each key press.
        ///
        /// # Errors
        ///
        /// Returns an error when the platform hotkey manager cannot be created or when
        /// the requested binding cannot be registered, for example because another
        /// application already owns that shortcut.
        pub fn register<F>(binding: LauncherHotkeyBinding, handler: F) -> Result<Self, String>
        where
            F: Fn() + Send + Sync + 'static,
        {
            let manager = GlobalHotKeyManager::new().map_err(|error| error.to_string())?;
            let hotkey = binding.hotkey();
            let hotkey_id = hotkey.id();

            manager.register(hotkey).map_err(|error| error.to_string())?;
            GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
                if event.id() == hotkey_id && event.state() == HotKeyState::Pressed {
                    handler();
                }
            }));

            Ok(Self { manager, hotkey })
        }
    }

    impl Drop for LauncherHotkey {
        fn drop(&mut self) {
            let _ = self.manager.unregister(self.hotkey);
        }
    }

    /// Hide the native launcher window without destroying the GPUI window.
    pub fn hide_window(hwnd: isize) {
        let hwnd = hwnd as HWND;
        // SAFETY: `hwnd` originates from GPUI's live Win32 raw window handle.
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
    }

    /// Toggle a live GPUI Win32 window and return whether it is visible afterwards.
    #[must_use]
    pub fn toggle_window(hwnd: isize) -> bool {
        let hwnd = hwnd as HWND;
        // SAFETY: `hwnd` originates from GPUI's live Win32 raw window handle.
        unsafe {
            if IsWindowVisible(hwnd) != 0 {
                ShowWindow(hwnd, SW_HIDE);
                false
            } else {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
                true
            }
        }
    }
}
