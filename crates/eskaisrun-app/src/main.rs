mod launcher;
mod runtime;

use std::{
    sync::{Arc, atomic::AtomicIsize},
    time::Instant,
};

use async_channel::bounded;
use gpui_kit::component::{Root, Theme, ThemeMode};
use gpui_kit::{
    AppContext, Styled, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions,
    px, size, transparent_black,
};
use launcher::{LauncherStartup, LauncherView};
use runtime::{PlatformRuntime, UiRuntime, start_applications_worker, start_clipboard_worker};

#[cfg(target_os = "windows")]
use eskaisrun_platform::windows::LauncherHotkeyBinding;

gpui_kit_assets::icon_assets!(
    AppAssets,
    [
        AppWindow,
        Clipboard,
        ClipboardList,
        ClipboardPaste,
        Command,
        Copy,
        Pin,
        PinOff,
        Search,
        Settings,
    ]
);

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
    let app = gpui_kit::application().with_assets(AppAssets);

    app.run(move |cx| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);

        #[cfg(target_os = "windows")]
        {
            Theme::global_mut(cx).font_family = "Segoe UI Variable Text".into();
            Theme::sync_base(cx);
        }

        launcher::init(cx);

        let (ui_events_tx, ui_events_rx) = bounded(128);
        let clipboard_startup = match start_clipboard_worker(ui_events_tx.clone()) {
            Ok(startup) => startup,
            Err(error) => {
                eprintln!("[startup] failed to initialize Clipboard History: {error}");
                return;
            }
        };
        let application_startup = match start_applications_worker(ui_events_tx.clone()) {
            Ok(startup) => startup,
            Err(error) => {
                eprintln!("[startup] failed to initialize the application index: {error}");
                return;
            }
        };

        #[cfg(target_os = "windows")]
        {
            match PlatformRuntime::start(
                clipboard_startup.worker.clone(),
                application_startup.worker.clone(),
                ui_events_tx,
                Arc::clone(&native_hwnd),
                requested_hotkey_binding(),
                &clipboard_startup.command_states,
                &application_startup.hotkeys,
            ) {
                Ok(runtime) => cx.set_global(runtime),
                Err(error) => {
                    eprintln!("[startup] failed to initialize Windows runtime: {error}");
                    return;
                }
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
        let initial_clipboard = clipboard_startup.entries;
        let command_states = clipboard_startup.command_states;
        let initial_applications = application_startup.entries;
        let clipboard_worker = clipboard_startup.worker;
        let applications_worker = application_startup.worker;

        cx.spawn(async move |cx| {
            let result = cx.open_window(window_options, move |window, cx| {
                window.activate_window();
                window.set_window_title("EskaisRun");

                let view = cx.new(|cx| {
                    LauncherView::new(
                        window,
                        cx,
                        hwnd_for_window.as_ref(),
                        startup_started,
                        LauncherStartup {
                            initial_clipboard,
                            initial_applications,
                            command_states,
                            runtime: UiRuntime {
                                events: ui_events_rx,
                                worker: clipboard_worker,
                                applications: applications_worker,
                            },
                        },
                    )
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
