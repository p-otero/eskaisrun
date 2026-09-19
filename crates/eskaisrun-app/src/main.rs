mod launcher;

use std::{
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
    },
    time::Instant,
};

use gpui_kit::component::{Root, Theme, ThemeMode};
use gpui_kit::{
    AppContext, Global, Styled, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, px, size, transparent_black,
};
use launcher::LauncherView;

#[cfg(target_os = "windows")]
use eskaisrun_platform::windows::{LauncherHotkey, LauncherHotkeyBinding};

#[cfg(target_os = "windows")]
struct HotkeyGlobal {
    _registration: LauncherHotkey,
}

#[cfg(target_os = "windows")]
impl Global for HotkeyGlobal {}

#[cfg(target_os = "windows")]
fn requested_hotkey_binding() -> Option<LauncherHotkeyBinding> {
    let mode = std::env::var("ESKAISRUN_HOTKEY_MODE").unwrap_or_default();
    match mode.to_ascii_lowercase().as_str() {
        "disabled" => None,
        "test" => Some(LauncherHotkeyBinding::AltF12),
        _ => Some(LauncherHotkeyBinding::AltSpace),
    }
}

fn main() {
    let startup_started = Instant::now();
    let native_hwnd = Arc::new(AtomicIsize::new(0));
    let app = gpui_kit::application();

    app.run(move |cx| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);

        #[cfg(target_os = "windows")]
        {
            Theme::global_mut(cx).font_family = "Segoe UI Variable Text".into();
            Theme::sync_base(cx);
        }

        launcher::init(cx);

        #[cfg(target_os = "windows")]
        {
            if let Some(binding) = requested_hotkey_binding() {
                let hwnd_for_hotkey = Arc::clone(&native_hwnd);
                match LauncherHotkey::register(binding, move || {
                    let hwnd = hwnd_for_hotkey.load(Ordering::Acquire);
                    if hwnd == 0 {
                        return;
                    }

                    let activation_started = Instant::now();
                    let visible = eskaisrun_platform::windows::toggle_window(hwnd);
                    if visible {
                        eprintln!(
                            "[perf] hotkey_to_native_show_ms={:.3}",
                            activation_started.elapsed().as_secs_f64() * 1_000.0
                        );
                    }
                }) {
                    Ok(registration) => {
                        eprintln!("[hotkey] registered {}", binding.label());
                        cx.set_global(HotkeyGlobal { _registration: registration });
                    }
                    Err(error) => {
                        eprintln!("[hotkey] failed to register {}: {error}", binding.label());
                    }
                }
            } else {
                eprintln!("[hotkey] registration disabled for harness mode");
            }
        }

        let window_options = WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::centered(size(px(720.), px(460.)), cx)),
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Blurred,
            ..Default::default()
        };
        let hwnd_for_window = Arc::clone(&native_hwnd);

        cx.spawn(async move |cx| {
            let result = cx.open_window(window_options, move |window, cx| {
                window.activate_window();
                window.set_window_title("EskaisRun");
                let view = cx.new(|cx| {
                    LauncherView::new(window, cx, hwnd_for_window.as_ref(), startup_started)
                });
                cx.new(|cx| Root::new(view, window, cx).bordered(false).bg(transparent_black()))
            });

            if let Err(error) = result {
                eprintln!("[startup] failed to open EskaisRun window: {error}");
            }
        })
        .detach();
    });
}
