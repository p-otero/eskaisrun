#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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
use eskaisrun_platform::windows::{
    LauncherHotkeyBinding, single_instance::SingleInstance, startup::STARTUP_ARGUMENT,
};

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

/// Whether this process was started by the per-user startup registration.
#[cfg(target_os = "windows")]
fn launched_at_startup(arguments: impl Iterator<Item = String>) -> bool {
    arguments.into_iter().any(|argument| argument == STARTUP_ARGUMENT)
}

#[cfg(not(target_os = "windows"))]
fn launched_at_startup(_: impl Iterator<Item = String>) -> bool {
    false
}

#[cfg(target_os = "windows")]
enum InstanceClaim {
    Primary(eskaisrun_platform::windows::single_instance::InstanceServer),
    Secondary,
    Unavailable,
}

#[cfg(target_os = "windows")]
fn claim_instance(
    native_hwnd: &Arc<AtomicIsize>,
    ui_events: &async_channel::Sender<runtime::AppEvent>,
) -> InstanceClaim {
    let hwnd = Arc::clone(native_hwnd);
    let events = ui_events.clone();
    match SingleInstance::claim(move || runtime::activate_root(&hwnd, &events)) {
        Ok(SingleInstance::Primary(server)) => InstanceClaim::Primary(server),
        Ok(SingleInstance::Secondary) => InstanceClaim::Secondary,
        Err(error) => {
            eprintln!("[startup] single-instance guard unavailable: {error}");
            InstanceClaim::Unavailable
        }
    }
}

fn build_window_options(start_hidden: bool, cx: &mut gpui_kit::App) -> WindowOptions {
    WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::centered(size(px(720.), px(460.)), cx)),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Blurred,
        show: !start_hidden,
        focus: !start_hidden,
        ..Default::default()
    }
}

fn build_application() -> gpui_kit::Application {
    let app = gpui_kit::application().with_assets(AppAssets);
    #[cfg(target_os = "windows")]
    {
        app.with_quit_mode(gpui_kit::QuitMode::Explicit)
    }
    #[cfg(not(target_os = "windows"))]
    {
        app
    }
}

#[cfg(target_os = "windows")]
fn install_close_to_hide(
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
    native_hwnd: Arc<AtomicIsize>,
) {
    window.on_window_should_close(cx, move |_, _| handle_launcher_close(&native_hwnd));
}

#[cfg(target_os = "windows")]
fn handle_launcher_close(native_hwnd: &AtomicIsize) -> bool {
    let hwnd = native_hwnd.load(std::sync::atomic::Ordering::Acquire);
    if hwnd != 0 {
        eskaisrun_platform::windows::hide_window(hwnd);
    }
    false
}

fn main() {
    let startup_started = Instant::now();
    let native_hwnd = Arc::new(AtomicIsize::new(0));
    let start_hidden = launched_at_startup(std::env::args().skip(1));
    let (ui_events_tx, ui_events_rx) = bounded(128);

    #[cfg(target_os = "windows")]
    let instance = match claim_instance(&native_hwnd, &ui_events_tx) {
        InstanceClaim::Primary(server) => Some(server),
        InstanceClaim::Secondary => return,
        InstanceClaim::Unavailable => None,
    };

    let app = build_application();

    app.run(move |cx| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);

        #[cfg(target_os = "windows")]
        {
            Theme::global_mut(cx).font_family = "Segoe UI Variable Text".into();
            Theme::sync_base(cx);
        }

        launcher::init(cx);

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
                ui_events_tx.clone(),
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

        let window_options = build_window_options(start_hidden, cx);

        let hwnd_for_window = Arc::clone(&native_hwnd);
        let initial_clipboard = clipboard_startup.entries;
        let command_states = clipboard_startup.command_states;
        let initial_applications = application_startup.entries;
        let clipboard_worker = clipboard_startup.worker;
        let applications_worker = application_startup.worker;
        let events = ui_events_rx;

        cx.spawn(async move |cx| {
            let result = cx.open_window(window_options, move |window, cx| {
                if !start_hidden {
                    window.activate_window();
                }
                window.set_window_title("EskaisRun");
                #[cfg(target_os = "windows")]
                install_close_to_hide(window, cx, Arc::clone(&hwnd_for_window));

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
                                events,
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

    #[cfg(target_os = "windows")]
    drop(instance);
}

#[cfg(test)]
mod tests {
    use super::launched_at_startup;

    #[cfg(target_os = "windows")]
    use super::handle_launcher_close;

    #[cfg(target_os = "windows")]
    use std::sync::atomic::AtomicIsize;

    #[test]
    fn manual_launch_shows_root_search() {
        assert!(!launched_at_startup(["eskaisrun.exe".to_owned()].into_iter()));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn startup_launch_is_marked_hidden() {
        assert!(launched_at_startup(
            ["eskaisrun.exe".to_owned(), "--startup".to_owned()].into_iter()
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn launcher_close_is_intercepted() {
        assert!(!handle_launcher_close(&AtomicIsize::new(0)));
    }
}
