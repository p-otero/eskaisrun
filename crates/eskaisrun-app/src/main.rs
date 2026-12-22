#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(target_os = "windows"))]
compile_error!("EskaisRun runs on Windows only");

mod icons;
mod launcher;
mod runtime;
mod text;
mod view;

use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicIsize, Ordering},
    },
    time::Instant,
};

use eskaisrun_platform::windows::{
    capture::{HDR_ARGUMENT, copy_hdr_screens},
    image_text::{TEXT_ARGUMENT, read_image_texts},
    release_free_heap_memory,
    single_instance::{InstanceServer, SingleInstance},
    startup::STARTUP_ARGUMENT,
    style_launcher_window,
};
use eskaisrun_providers::clipboard::StoredCommandHotkey;
use launcher::{Launcher, LauncherStartup};
use rune::{
    App, AppHandle, AppSpec, CloseResponse, CpuFirst, WindowOptions,
    raw_window_handle::RawWindowHandle,
};
use runtime::{
    CaptureStarter, EventSink, PlatformRuntime, PlatformStartup, UiRuntime, UpdateChecker,
    start_applications_worker, start_clipboard_worker, start_files_worker,
};

/// How an automated run asks for a launcher that does not disturb the computer it runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Normal,
    /// The launcher registers another shortcut than the one the user has.
    TestShortcut,
    NoShortcut,
}

impl RunMode {
    fn requested() -> Self {
        let mode = std::env::var("ESKAISRUN_HOTKEY_MODE").unwrap_or_default();
        match mode.to_ascii_lowercase().as_str() {
            "disabled" => Self::NoShortcut,
            "test" => Self::TestShortcut,
            _ => Self::Normal,
        }
    }

    fn launcher_hotkey(self, stored: &StoredCommandHotkey) -> Option<StoredCommandHotkey> {
        match self {
            Self::Normal => Some(stored.clone()),
            Self::TestShortcut => Some(StoredCommandHotkey {
                canonical: "alt+F12".to_owned(),
                display: "Alt+F12".to_owned(),
            }),
            Self::NoShortcut => None,
        }
    }
}

/// Whether this process was started by the per-user startup registration.
fn launched_at_startup(arguments: impl Iterator<Item = String>) -> bool {
    arguments.into_iter().any(|argument| argument == STARTUP_ARGUMENT)
}

enum InstanceClaim {
    Primary(InstanceServer),
    Secondary,
    Unavailable,
}

fn claim_instance(native_hwnd: &Arc<AtomicIsize>, ui_events: &EventSink) -> InstanceClaim {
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

/// Build the launcher with its workers, tray, clipboard listener and shortcuts.
fn start_launcher(
    window: &AppHandle<Launcher>,
    ui_events: &EventSink,
    native_hwnd: &Arc<AtomicIsize>,
) -> Result<Launcher, String> {
    let mode = RunMode::requested();
    let (mut stored, clipboard) = start_clipboard_worker(ui_events.clone())
        .map_err(|error| format!("failed to initialize Clipboard History: {error}"))?;
    let applications = start_applications_worker(ui_events.clone())
        .map_err(|error| format!("failed to initialize the application index: {error}"))?;
    let files = start_files_worker(ui_events.clone())
        .map_err(|error| format!("failed to initialize file search: {error}"))?;
    let captures = CaptureStarter::new(clipboard.clone(), ui_events.clone(), view::INTERFACE_FONT);
    let platform = PlatformRuntime::start(PlatformStartup {
        worker: clipboard.clone(),
        applications: applications.worker.clone(),
        captures: captures.clone(),
        ui_events: ui_events.clone(),
        native_hwnd: Arc::clone(native_hwnd),
        launcher_hotkey: mode.launcher_hotkey(&stored.settings.launcher_hotkey),
        command_states: &stored.command_states,
        application_hotkeys: &applications.hotkeys,
    })
    .map_err(|error| format!("failed to initialize Windows runtime: {error}"))?;

    // An answer from the internet would change what automated runs see.
    stored.settings.check_updates &= mode == RunMode::Normal;

    let search_window = window.clone();
    let mut launcher = Launcher::new(LauncherStartup {
        stored,
        initial_applications: applications.entries,
        runtime: UiRuntime {
            worker: clipboard,
            applications: applications.worker,
            files,
            updates: UpdateChecker::new(ui_events.clone()),
            captures,
        },
        native_hwnd: Arc::clone(native_hwnd),
        clock: text::Clock::system,
        search_notify: Arc::new(move || {
            search_window.update_if(|launcher, _| launcher.on_matches());
        }),
    });
    launcher.window = Some(window.clone());
    launcher.platform = Some(platform);
    Ok(launcher)
}

#[expect(clippy::unreachable, reason = "`App::init` always replaces the initial state")]
fn app_spec() -> AppSpec<Launcher> {
    AppSpec {
        fonts: view::FONTS,
        families: view::FAMILIES,
        ..AppSpec::new(
            "EskaisRun",
            view::WINDOW_SIZE,
            || unreachable!("App::init is set"),
            view::view,
        )
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some(HDR_ARGUMENT) {
        if let Err(error) = copy_hdr_screens(std::io::stdin().lock(), std::io::stdout().lock()) {
            eprintln!("[capture] {error}");
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some(TEXT_ARGUMENT) {
        // The launcher has already been told about any error.
        let _ = read_image_texts(std::io::stdin().lock(), std::io::stdout().lock());
        return;
    }
    let mut started = Some(Instant::now());
    let start_hidden = launched_at_startup(std::env::args().skip(1));
    let native_hwnd = Arc::new(AtomicIsize::new(0));

    let window_slot: Arc<OnceLock<AppHandle<Launcher>>> = Arc::default();
    let event_window = Arc::clone(&window_slot);
    let ui_events = EventSink::new(move |event| {
        if let Some(window) = event_window.get() {
            window.update(move |launcher, tx| launcher.apply_event(event, tx));
        }
    });
    let instance = match claim_instance(&native_hwnd, &ui_events) {
        InstanceClaim::Primary(server) => Some(server),
        InstanceClaim::Secondary => return,
        InstanceClaim::Unavailable => None,
    };

    let options = WindowOptions::default()
        .borderless(true)
        .resizable(false)
        .windows(|windows| windows.skip_taskbar(true).undecorated_shadow(true));
    let app = App::new(app_spec())
        // Without a GPU device the whole process stays far below what one costs in memory.
        // This needs an opaque window: transparent ones always open on the GPU.
        .cpu_first(CpuFirst::Only)
        .window_options(options)
        .keep_running()
        // Hiding the launcher closes its window. This makes that free the window's memory too.
        .release_gpu_when_closed();
    // A hidden window would open on the GPU, so a hidden start creates none until it is needed.
    let app = if start_hidden { app.windowless() } else { app };
    let window = app.handle();
    let _ = window_slot.set(window.clone());
    let mut launcher = match start_launcher(&window, &ui_events, &native_hwnd) {
        Ok(launcher) => launcher,
        Err(error) => {
            eprintln!("[startup] {error}");
            return;
        }
    };

    if !start_hidden {
        launcher.check_for_update_when_due();
    }

    app.init(move || launcher)
        .on_window(move |window| {
            let handle = window.with_raw_handle(|handle| handle.as_raw());
            if let Ok(RawWindowHandle::Win32(handle)) = handle {
                native_hwnd.store(handle.hwnd.get(), Ordering::Release);
                style_launcher_window(handle.hwnd.get());
            }
        })
        .on_ready(move |window| {
            window.center();
            // Runs again each time the window is created.
            if let Some(started) = started.take() {
                eprintln!(
                    "[perf] startup_to_first_render_ms={:.3}",
                    started.elapsed().as_secs_f64() * 1_000.0
                );
            }
        })
        .on_close(|launcher, _| {
            // Runs in the next turn, once the window is gone.
            if let Some(window) = &launcher.window {
                window.update(|_, _| release_free_heap_memory());
            }
        })
        .on_key_capture(Launcher::on_key)
        .on_close_request(|launcher, _| {
            launcher.hide();
            CloseResponse::Defer
        })
        .run();
    drop(instance);
}

#[cfg(test)]
mod tests {
    use super::launched_at_startup;

    #[test]
    fn manual_launch_shows_root_search() {
        assert!(!launched_at_startup(["eskaisrun.exe".to_owned()].into_iter()));
    }

    #[test]
    fn startup_launch_is_marked_hidden() {
        assert!(launched_at_startup(
            ["eskaisrun.exe".to_owned(), "--startup".to_owned()].into_iter()
        ));
    }
}
