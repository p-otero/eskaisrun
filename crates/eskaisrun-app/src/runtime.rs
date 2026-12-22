//! Everything behind the interface: worker threads, global shortcuts and launching.

mod applications;
mod capture;
mod clipboard;
mod files;
mod image_text;
mod platform;
mod settings;
mod snippets;
mod updates;

#[cfg(test)]
use std::sync::mpsc;
use std::sync::{
    Arc,
    atomic::{AtomicIsize, Ordering},
};

#[cfg(test)]
use eskaisrun_core::CaptureKind;
use eskaisrun_core::{CommandId, LauncherViewId};
use eskaisrun_platform::windows::{
    apps::{
        ApplicationTarget, launch_application, launch_application_as_administrator,
        reveal_application_in_explorer,
    },
    files::open_file as open_with_default_application,
    foreground_window,
    web::open_url,
};
use eskaisrun_providers::{
    applications::{ApplicationEntry, LaunchTarget},
    clipboard::{ClipboardEntry, CommandState, Snippet},
    files::FileEntry,
};
use rune::Pixels;

#[cfg(test)]
pub(crate) use applications::ApplicationCommand;
pub(crate) use applications::{ApplicationsWorker, start_applications_worker};
pub(crate) use capture::CaptureStarter;
#[cfg(test)]
pub(crate) use clipboard::WorkerCommand;
pub(crate) use clipboard::{ClipboardWorker, StoredState, start_clipboard_worker};
#[cfg(test)]
pub(crate) use files::FileCommand;
pub(crate) use files::{FilesWorker, start_files_worker};
pub(crate) use image_text::ImageTextCommand;
pub(crate) use platform::{ItemLaunch, LoadedApplicationHotkey, PlatformRuntime, PlatformStartup};
pub(crate) use settings::SettingCommand;
pub(crate) use snippets::SnippetCommand;
pub(crate) use updates::{UpdateChecker, open_download_page};

/// Longest text shown in the preview pane; the rest is still pasted and copied.
pub(crate) const PREVIEW_TEXT_CHARS: usize = 20_000;

#[derive(Clone)]
pub(crate) enum AppEvent {
    ClipboardSnapshot(Vec<ClipboardEntry>),
    ApplicationSnapshot(Vec<ApplicationEntry>),
    ApplicationIcon {
        item_id: String,
        image: Pixels,
    },
    IconsResolved {
        item_ids: Vec<String>,
    },
    CommandState {
        command: CommandId,
        state: CommandState,
    },
    ClipboardPreview {
        id: i64,
        preview: ClipPreview,
    },
    Files {
        query: String,
        result: Result<Vec<FileEntry>, String>,
    },
    Snippets(Vec<Snippet>),
    IgnoredApps(Vec<String>),
    /// The latest published version.
    UpdateChecked(Result<String, String>),
    ToggleRoot {
        previous_foreground: Option<isize>,
    },
    ActivateRoot {
        previous_foreground: Option<isize>,
    },
    ActivateView {
        view: LauncherViewId,
        previous_foreground: Option<isize>,
    },
    Hide,
    Quit,
    Status(String),
}

/// Content of the preview pane for one clipboard entry.
#[derive(Clone)]
pub(crate) enum ClipPreview {
    Text(String),
    Image(Pixels),
    Failed(String),
}

impl std::fmt::Debug for AppEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClipboardSnapshot(entries) => {
                f.debug_tuple("ClipboardSnapshot").field(&entries.len()).finish()
            }
            Self::ApplicationSnapshot(entries) => {
                f.debug_tuple("ApplicationSnapshot").field(&entries.len()).finish()
            }
            Self::ApplicationIcon { item_id, .. } => {
                f.debug_struct("ApplicationIcon").field("item_id", item_id).finish_non_exhaustive()
            }
            Self::IconsResolved { item_ids } => {
                f.debug_tuple("IconsResolved").field(&item_ids.len()).finish()
            }
            Self::CommandState { command, state } => f
                .debug_struct("CommandState")
                .field("command", command)
                .field("state", state)
                .finish(),
            Self::ClipboardPreview { id, .. } => {
                f.debug_struct("ClipboardPreview").field("id", id).finish_non_exhaustive()
            }
            Self::Files { result, .. } => {
                f.debug_tuple("Files").field(&result.as_ref().map(Vec::len)).finish()
            }
            Self::Snippets(snippets) => f.debug_tuple("Snippets").field(&snippets.len()).finish(),
            Self::IgnoredApps(apps) => f.debug_tuple("IgnoredApps").field(&apps.len()).finish(),
            Self::UpdateChecked(result) => f.debug_tuple("UpdateChecked").field(result).finish(),
            Self::ToggleRoot { previous_foreground } => f
                .debug_struct("ToggleRoot")
                .field("previous_foreground", previous_foreground)
                .finish(),
            Self::ActivateRoot { previous_foreground } => f
                .debug_struct("ActivateRoot")
                .field("previous_foreground", previous_foreground)
                .finish(),
            Self::ActivateView { view, previous_foreground } => f
                .debug_struct("ActivateView")
                .field("view", view)
                .field("previous_foreground", previous_foreground)
                .finish(),
            Self::Hide => f.write_str("Hide"),
            Self::Quit => f.write_str("Quit"),
            Self::Status(status) => f.debug_tuple("Status").field(status).finish(),
        }
    }
}

/// Delivers events to the launcher from any thread, in order and without blocking.
#[derive(Clone)]
pub(crate) struct EventSink(Arc<dyn Fn(AppEvent) + Send + Sync>);

impl EventSink {
    pub(crate) fn new(deliver: impl Fn(AppEvent) + Send + Sync + 'static) -> Self {
        Self(Arc::new(deliver))
    }

    pub(crate) fn send(&self, event: AppEvent) {
        (self.0)(event);
    }

    pub(crate) fn status(&self, status: impl Into<String>) {
        self.send(AppEvent::Status(status.into()));
    }
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Launch an application through the platform boundary.
///
/// # Errors
/// Returns an error when the platform cannot activate the application.
pub(crate) fn launch_target(target: &LaunchTarget) -> Result<(), String> {
    let platform = platform_target(target);
    launch_application(&platform, target.arguments.as_deref(), target.working_directory.as_deref())
}

/// # Errors
/// Returns an error when the platform cannot elevate the application.
pub(crate) fn launch_target_as_administrator(
    target: &LaunchTarget,
    executable_path: &str,
) -> Result<(), String> {
    launch_application_as_administrator(
        executable_path,
        target.arguments.as_deref(),
        target.working_directory.as_deref(),
    )
}

/// # Errors
/// Returns an error when the file is gone or nothing can open it.
pub(crate) fn open_file(path: &str) -> Result<(), String> {
    open_with_default_application(path)
}

/// # Errors
/// Returns an error when no browser opens.
pub(crate) fn open_web_page(url: &str) -> Result<(), String> {
    open_url(url)
}

/// # Errors
/// Returns an error when File Explorer cannot be opened.
pub(crate) fn reveal_in_explorer(path: &str) -> Result<(), String> {
    reveal_application_in_explorer(path)
}

fn platform_target(target: &LaunchTarget) -> ApplicationTarget {
    if target.is_aumid {
        ApplicationTarget::Aumid(target.value.clone())
    } else {
        ApplicationTarget::Executable(target.value.clone())
    }
}

/// The foreground window, unless it is the launcher itself.
fn other_foreground(launcher: &AtomicIsize) -> Option<isize> {
    let launcher = launcher.load(Ordering::Acquire);
    foreground_window().filter(|handle| *handle != launcher)
}

/// Ask the resident launcher to show Root Search.
pub(crate) fn activate_root(native_hwnd: &AtomicIsize, ui_events: &EventSink) {
    ui_events.send(AppEvent::ActivateRoot { previous_foreground: other_foreground(native_hwnd) });
}

/// Handles the launcher uses to reach the worker threads.
#[derive(Clone)]
pub(crate) struct UiRuntime {
    pub worker: ClipboardWorker,
    pub applications: ApplicationsWorker,
    pub files: FilesWorker,
    pub updates: UpdateChecker,
    pub captures: CaptureStarter,
}

#[cfg(test)]
impl UiRuntime {
    /// Workers that only record what the interface asks for.
    pub(crate) fn recording() -> (Self, RecordedCommands) {
        let (clipboard_sender, clipboard) = mpsc::channel();
        let (application_sender, applications) = mpsc::channel();
        let (file_sender, files) = mpsc::channel();
        let (check_sender, update_checks) = mpsc::channel();
        let (capture_sender, captures) = mpsc::channel();
        let runtime = Self {
            worker: ClipboardWorker { sender: clipboard_sender },
            applications: ApplicationsWorker { sender: application_sender },
            files: FilesWorker { sender: file_sender },
            updates: UpdateChecker(Arc::new(move || {
                let _ = check_sender.send(());
            })),
            captures: CaptureStarter(Arc::new(move |kind, closing| {
                let _ = capture_sender.send((kind, closing));
            })),
        };
        (runtime, RecordedCommands { clipboard, applications, files, update_checks, captures })
    }
}

#[cfg(test)]
pub(crate) struct RecordedCommands {
    pub clipboard: mpsc::Receiver<WorkerCommand>,
    pub applications: mpsc::Receiver<ApplicationCommand>,
    pub files: mpsc::Receiver<FileCommand>,
    pub update_checks: mpsc::Receiver<()>,
    pub captures: mpsc::Receiver<(CaptureKind, Option<isize>)>,
}

#[cfg(test)]
fn event_channel() -> (EventSink, mpsc::Receiver<AppEvent>) {
    let (sender, receiver) = mpsc::channel();
    let sink = EventSink::new(move |event| {
        let _ = sender.send(event);
    });
    (sink, receiver)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activate_root_asks_the_ui_to_show_root_search() {
        let hwnd = AtomicIsize::new(0);
        let (sender, receiver) = event_channel();

        activate_root(&hwnd, &sender);

        assert!(matches!(receiver.try_recv(), Ok(AppEvent::ActivateRoot { .. })));
    }
}
