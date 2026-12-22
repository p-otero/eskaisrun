use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::{BufReader, Cursor},
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use eskaisrun_core::{
    BUILTIN_COMMANDS, CommandId, CommandTarget, LauncherViewId, RootItemKey, RootItemKind,
    hotkey_slot,
};
use eskaisrun_platform::windows::{
    HotkeyRegistry, LauncherHotkeyBinding,
    clipboard::{
        ClipboardCapture, ClipboardContent, ClipboardListener, ClipboardWrite,
        restore_foreground_and_paste, write_clipboard,
    },
    foreground_window,
    tray::Tray,
};
use eskaisrun_providers::{
    applications::{
        ApplicationEntry, ApplicationPackaging, ApplicationStore, DiscoveredApplication,
        HotkeyUpdate, LaunchTarget, icon_cache_file, should_refresh_index,
    },
    clipboard::{ClipboardEntry, ClipboardStore, CommandState, StoredCommandHotkey, epoch_millis},
    clipboard_image::{decode_scaled, dib_to_png, png_size, png_to_dib},
};
use rune::Pixels;

/// Longest text shown in the preview pane; the rest is still pasted and copied.
pub const PREVIEW_TEXT_CHARS: usize = 20_000;
/// Application icons are drawn at 24 points, so this covers a 200% display.
const ICON_PIXELS: u32 = 48;
const ICON_BATCH_WINDOW: Duration = Duration::from_millis(120);
const SNAPSHOT_LIMIT: usize = 10_000;
const LAUNCHER_HOTKEY_SLOT: &str = "launcher";
const DEFAULT_INDEX_TTL_MILLIS: i64 = 24 * 60 * 60 * 1_000;
const INDEX_TTL_ENV: &str = "ESKAISRUN_APP_INDEX_TTL_SECONDS";
const FORCE_REFRESH_ENV: &str = "ESKAISRUN_FORCE_APP_INDEX_REFRESH";

#[derive(Clone)]
pub enum AppEvent {
    ClipboardSnapshot(Vec<ClipboardEntry>),
    ApplicationSnapshot(Vec<ApplicationEntry>),
    ApplicationIcon { item_id: String, image: Pixels },
    IconsResolved { item_ids: Vec<String> },
    CommandState { command: CommandId, state: CommandState },
    ClipboardPreview { id: i64, preview: ClipPreview },
    ToggleRoot { previous_foreground: Option<isize> },
    ActivateRoot { previous_foreground: Option<isize> },
    ActivateView { view: LauncherViewId, previous_foreground: Option<isize> },
    Hide,
    Quit,
    Status(String),
}

/// Content of the preview pane for one clipboard entry.
#[derive(Clone)]
pub enum ClipPreview {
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
pub struct EventSink(Arc<dyn Fn(AppEvent) + Send + Sync>);

impl EventSink {
    pub fn new(deliver: impl Fn(AppEvent) + Send + Sync + 'static) -> Self {
        Self(Arc::new(deliver))
    }

    pub fn send(&self, event: AppEvent) {
        (self.0)(event);
    }

    pub fn status(&self, status: impl Into<String>) {
        self.send(AppEvent::Status(status.into()));
    }
}

/// One persisted application shortcut loaded at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedApplicationHotkey {
    pub item_id: String,
    pub target: LaunchTarget,
    pub hotkey: StoredCommandHotkey,
}

#[derive(Debug)]
pub enum WorkerCommand {
    Ingest(ClipboardCapture),
    TogglePin(i64),
    MovePin { id: i64, up: bool },
    SetLabel { id: i64, label: Option<String> },
    Delete(i64),
    ClearUnpinned,
    Copy(i64),
    Paste { id: i64, launcher: isize, target: isize },
    LoadPreview { id: i64, bounds: (u32, u32) },
    SaveCommandHotkey { command: CommandId, hotkey: Option<StoredCommandHotkey> },
    SaveAlias { command: CommandId, alias: Option<String> },
    RecordCommandUse(CommandId),
}

#[derive(Clone)]
pub struct ClipboardWorker {
    sender: mpsc::Sender<WorkerCommand>,
}

impl ClipboardWorker {
    fn send(&self, command: WorkerCommand) {
        let _ = self.sender.send(command);
    }

    pub fn ingest(&self, capture: ClipboardCapture) {
        self.send(WorkerCommand::Ingest(capture));
    }

    pub fn toggle_pin(&self, id: i64) {
        self.send(WorkerCommand::TogglePin(id));
    }

    pub fn move_pin(&self, id: i64, up: bool) {
        self.send(WorkerCommand::MovePin { id, up });
    }

    pub fn set_label(&self, id: i64, label: Option<String>) {
        self.send(WorkerCommand::SetLabel { id, label });
    }

    pub fn delete(&self, id: i64) {
        self.send(WorkerCommand::Delete(id));
    }

    pub fn clear_unpinned(&self) {
        self.send(WorkerCommand::ClearUnpinned);
    }

    pub fn copy(&self, id: i64) {
        self.send(WorkerCommand::Copy(id));
    }

    /// Copy the entry and paste it into `target` once the launcher window is hidden.
    pub fn paste(&self, id: i64, launcher: isize, target: isize) {
        self.send(WorkerCommand::Paste { id, launcher, target });
    }

    /// Load the full text or the image, scaled down to fit `bounds` pixels.
    pub fn load_preview(&self, id: i64, bounds: (u32, u32)) {
        self.send(WorkerCommand::LoadPreview { id, bounds });
    }

    pub fn save_command_hotkey(&self, command: CommandId, hotkey: Option<StoredCommandHotkey>) {
        self.send(WorkerCommand::SaveCommandHotkey { command, hotkey });
    }

    pub fn save_alias(&self, command: CommandId, alias: Option<String>) {
        self.send(WorkerCommand::SaveAlias { command, alias });
    }

    pub fn record_command_use(&self, command: CommandId) {
        self.send(WorkerCommand::RecordCommandUse(command));
    }
}

pub struct ClipboardStartup {
    pub entries: Vec<ClipboardEntry>,
    pub command_states: Vec<(CommandId, CommandState)>,
    pub worker: ClipboardWorker,
}

pub fn start_clipboard_worker(ui_events: EventSink) -> Result<ClipboardStartup, String> {
    let (command_tx, command_rx) = mpsc::channel::<WorkerCommand>();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<
        Result<(Vec<ClipboardEntry>, Vec<(CommandId, CommandState)>), String>,
    >(1);

    thread::Builder::new()
        .name("eskaisrun-clipboard-store".to_owned())
        .spawn(move || {
            let store = match ClipboardStore::open_default() {
                Ok(store) => store,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
            };

            let startup = store
                .recent(SNAPSHOT_LIMIT)
                .and_then(|entries| store.command_states().map(|states| (entries, states)))
                .map_err(|error| error.to_string());

            if ready_tx.send(startup).is_err() {
                return;
            }

            while let Ok(command) = command_rx.recv() {
                if let Err(error) = run_clipboard_command(&store, &ui_events, command) {
                    ui_events.status(error);
                }
            }
        })
        .map_err(|error| error.to_string())?;

    let (entries, command_states) = ready_rx.recv().map_err(|error| error.to_string())??;

    Ok(ClipboardStartup { entries, command_states, worker: ClipboardWorker { sender: command_tx } })
}

fn run_clipboard_command(
    store: &ClipboardStore,
    ui_events: &EventSink,
    command: WorkerCommand,
) -> Result<(), String> {
    match command {
        WorkerCommand::Ingest(capture) => {
            if !ingest(store, capture)? {
                return Ok(());
            }
        }
        WorkerCommand::TogglePin(id) => {
            if store.toggle_pinned(id).map_err(text)?.is_none() {
                return Err("Clipboard item no longer exists".to_owned());
            }
        }
        WorkerCommand::MovePin { id, up } => {
            if !store.move_pin(id, up).map_err(text)? {
                return Ok(());
            }
        }
        WorkerCommand::SetLabel { id, label } => {
            store.set_label(id, label.as_deref()).map_err(text)?;
        }
        WorkerCommand::Delete(id) => {
            store.delete(id).map_err(text)?;
        }
        WorkerCommand::ClearUnpinned => {
            let count = store.clear_unpinned().map_err(text)?;
            ui_events.status(format!("Deleted {count} unpinned items"));
        }
        WorkerCommand::Copy(id) => {
            copy_entry(store, id)?;
            ui_events.status("Copied");
        }
        WorkerCommand::Paste { id, launcher, target } => {
            copy_entry(store, id)?;
            restore_foreground_and_paste(launcher, target)
                .map_err(|error| format!("Paste failed: {error}. It is on the clipboard"))?;
        }
        WorkerCommand::LoadPreview { id, bounds } => {
            let preview = load_preview(store, id, bounds).unwrap_or_else(ClipPreview::Failed);
            ui_events.send(AppEvent::ClipboardPreview { id, preview });
            return Ok(());
        }
        WorkerCommand::SaveCommandHotkey { command, hotkey } => {
            return match hotkey {
                Some(hotkey) => store.save_command_hotkey(command, &hotkey),
                None => store.clear_command_hotkey(command),
            }
            .map_err(text);
        }
        WorkerCommand::SaveAlias { command, alias } => {
            store.save_command_alias(command, alias.as_deref()).map_err(text)?;
            return publish_command_state(store, ui_events, command);
        }
        WorkerCommand::RecordCommandUse(command) => {
            store.record_command_use(command, epoch_millis()).map_err(text)?;
            return publish_command_state(store, ui_events, command);
        }
    }

    let entries = store.recent(SNAPSHOT_LIMIT).map_err(text)?;
    ui_events.send(AppEvent::ClipboardSnapshot(entries));
    Ok(())
}

/// Store a copy. Returns whether the history changed.
fn ingest(store: &ClipboardStore, capture: ClipboardCapture) -> Result<bool, String> {
    let source = capture.source_app.as_deref();
    let now = epoch_millis();
    let (png, size) = match capture.content {
        ClipboardContent::Text(copied) => {
            return Ok(store.ingest_text(&copied, source, now).map_err(text)?.is_some());
        }
        ClipboardContent::Png(png) => {
            let size = png_size(&png)?;
            (png, size)
        }
        ClipboardContent::Dib(dib) => dib_to_png(&dib)?,
    };
    Ok(store.ingest_image(&png, size, source, now).map_err(text)?.is_some())
}

fn copy_entry(store: &ClipboardStore, id: i64) -> Result<(), String> {
    let missing = || "Clipboard item no longer exists".to_owned();
    let entry = store.entry(id).map_err(text)?.ok_or_else(missing)?;
    if let Some(path) = store.image_path(&entry) {
        let png = fs::read(path).map_err(text)?;
        write_clipboard(ClipboardWrite::Image { png: &png, dib: &png_to_dib(&png)? })?;
    } else {
        let full = store.full_text(id).map_err(text)?.ok_or_else(missing)?;
        write_clipboard(ClipboardWrite::Text(&full))?;
    }
    store.record_use(id, epoch_millis()).map_err(text)
}

fn load_preview(
    store: &ClipboardStore,
    id: i64,
    bounds: (u32, u32),
) -> Result<ClipPreview, String> {
    let missing = || "This item no longer exists".to_owned();
    let entry = store.entry(id).map_err(text)?.ok_or_else(missing)?;
    if let Some(path) = store.image_path(&entry) {
        let file = fs::File::open(path).map_err(text)?;
        let image = decode_scaled(BufReader::new(file), bounds)?;
        return Ok(ClipPreview::Image(Pixels::from_rgba(image.width, image.height, image.pixels)));
    }
    let mut full = store.full_text(id).map_err(text)?.ok_or_else(missing)?;
    if let Some((end, _)) = full.char_indices().nth(PREVIEW_TEXT_CHARS) {
        full.truncate(end);
        full.shrink_to_fit();
    }
    Ok(ClipPreview::Text(full))
}

fn publish_command_state(
    store: &ClipboardStore,
    ui_events: &EventSink,
    command: CommandId,
) -> Result<(), String> {
    let state = store.command_state(command).map_err(text)?;
    ui_events.send(AppEvent::CommandState { command, state });
    Ok(())
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// One lazily requested application icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconRequestSpec {
    pub item_id: String,
    pub target: LaunchTarget,
}

#[derive(Debug)]
pub enum ApplicationCommand {
    RecordUse(String),
    SetAlias { item_id: String, alias: Option<String> },
    SetHotkey { item_id: String, hotkey: Option<StoredCommandHotkey> },
    RequestIcons(Vec<IconRequestSpec>),
}

#[derive(Clone)]
pub struct ApplicationsWorker {
    sender: mpsc::Sender<ApplicationCommand>,
}

impl ApplicationsWorker {
    pub fn record_use(&self, item_id: impl Into<String>) {
        let _ = self.sender.send(ApplicationCommand::RecordUse(item_id.into()));
    }

    pub fn set_alias(&self, item_id: impl Into<String>, alias: Option<String>) {
        let _ = self.sender.send(ApplicationCommand::SetAlias { item_id: item_id.into(), alias });
    }

    pub fn set_hotkey(&self, item_id: impl Into<String>, hotkey: Option<StoredCommandHotkey>) {
        let _ = self.sender.send(ApplicationCommand::SetHotkey { item_id: item_id.into(), hotkey });
    }

    pub fn request_icons(&self, requests: Vec<IconRequestSpec>) {
        if requests.is_empty() {
            return;
        }
        let _ = self.sender.send(ApplicationCommand::RequestIcons(requests));
    }
}

pub struct ApplicationStartup {
    pub entries: Vec<ApplicationEntry>,
    pub hotkeys: Vec<LoadedApplicationHotkey>,
    pub worker: ApplicationsWorker,
}

/// Start application index loading asynchronously.
///
/// The cached index is served immediately so first render is never blocked. Windows
/// discovery only runs when the cached index is missing or older than the TTL; icons are
/// requested lazily for the rows the launcher actually shows.
pub fn start_applications_worker(ui_events: EventSink) -> Result<ApplicationStartup, String> {
    let (command_tx, command_rx) = mpsc::channel::<ApplicationCommand>();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<
        Result<(Vec<ApplicationEntry>, Vec<LoadedApplicationHotkey>), String>,
    >(1);

    thread::Builder::new()
        .name("eskaisrun-applications".to_owned())
        .spawn(move || {
            let mut store = match ApplicationStore::open_default() {
                Ok(store) => store,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
            };
            let entries = match store.entries() {
                Ok(entries) => entries,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
            };
            let hotkeys = loaded_hotkeys(&entries);
            if ready_tx.send(Ok((entries, hotkeys))).is_err() {
                return;
            }

            let mut icon_resolver = IconResolverSlot::default();
            let now = epoch_millis();
            let refreshed_at = store.index_refreshed_at().ok().flatten();
            if force_index_refresh() || should_refresh_index(refreshed_at, now, index_ttl_millis())
            {
                let started = std::time::Instant::now();
                match refresh_application_index(&mut store) {
                    Ok(()) => {
                        let _ = store.mark_index_refreshed(now);
                        icon_resolver = IconResolverSlot::default();
                    }
                    Err(error) => {
                        ui_events.status(format!(
                            "Application index refresh failed; using cache: {error}"
                        ));
                    }
                }
                let applications = store.entries().map_or(0, |entries| entries.len());
                eprintln!(
                    "[perf] app_index_refresh_ms={:.3} applications={applications}",
                    started.elapsed().as_secs_f64() * 1_000.0
                );
                publish_entries(&store, &ui_events);
            } else if let Some(refreshed_at) = refreshed_at {
                eprintln!("[perf] app_index_cache_hit age_ms={}", now.saturating_sub(refreshed_at));
            }

            let mut queued = VecDeque::new();
            while let Some(command) = queued.pop_front().or_else(|| command_rx.recv().ok()) {
                match command {
                    ApplicationCommand::RecordUse(item_id) => {
                        if let Err(error) = store.record_use(&item_id, epoch_millis()) {
                            ui_events.status(error.to_string());
                        } else {
                            publish_entries(&store, &ui_events);
                        }
                    }
                    ApplicationCommand::SetAlias { item_id, alias } => {
                        match store.set_alias(&item_id, alias.as_deref()) {
                            Ok(true) => publish_entries(&store, &ui_events),
                            Ok(false) => {}
                            Err(error) => ui_events.status(error.to_string()),
                        }
                    }
                    ApplicationCommand::SetHotkey { item_id, hotkey } => {
                        match store.set_hotkey(&item_id, hotkey.as_ref()) {
                            Ok(HotkeyUpdate::Applied) => publish_entries(&store, &ui_events),
                            Ok(HotkeyUpdate::UnknownItem) => {}
                            Ok(HotkeyUpdate::Conflict { other_item_id }) => ui_events
                                .status(format!("Shortcut already belongs to {other_item_id}")),
                            Err(error) => ui_events.status(error.to_string()),
                        }
                    }
                    ApplicationCommand::RequestIcons(mut requests) => {
                        // Typing asks for icons on every key; resolve them in one batch.
                        while let Ok(next) = command_rx.recv_timeout(ICON_BATCH_WINDOW) {
                            match next {
                                ApplicationCommand::RequestIcons(more) => requests.extend(more),
                                other => {
                                    queued.push_back(other);
                                    break;
                                }
                            }
                        }
                        handle_icon_requests(&store, &requests, &ui_events, &mut icon_resolver);
                    }
                }
            }
        })
        .map_err(|error| error.to_string())?;

    let (entries, hotkeys) = ready_rx.recv().map_err(|error| error.to_string())??;
    Ok(ApplicationStartup { entries, hotkeys, worker: ApplicationsWorker { sender: command_tx } })
}

fn index_ttl_millis() -> i64 {
    std::env::var(INDEX_TTL_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|seconds| *seconds >= 0)
        .map_or(DEFAULT_INDEX_TTL_MILLIS, |seconds| seconds.saturating_mul(1_000))
}

fn force_index_refresh() -> bool {
    std::env::var(FORCE_REFRESH_ENV).is_ok_and(|value| value == "1")
}

fn loaded_hotkeys(entries: &[ApplicationEntry]) -> Vec<LoadedApplicationHotkey> {
    entries
        .iter()
        .filter_map(|entry| {
            entry.hotkey.clone().map(|hotkey| LoadedApplicationHotkey {
                item_id: entry.item_id.clone(),
                target: entry.launch_target(),
                hotkey,
            })
        })
        .collect()
}

fn refresh_application_index(store: &mut ApplicationStore) -> Result<(), String> {
    let discovered = eskaisrun_platform::windows::apps::discover_installed_applications()?;
    if discovered.is_empty() {
        return Err("Windows discovery returned no applications".to_owned());
    }
    let discovered: Vec<DiscoveredApplication> =
        discovered.into_iter().map(map_discovered).collect();
    store.apply_discovery(&discovered).map_err(|error| error.to_string())?;
    Ok(())
}

fn map_discovered(
    application: eskaisrun_platform::windows::apps::InstalledApplication,
) -> DiscoveredApplication {
    use eskaisrun_platform::windows::apps::{ApplicationKind, ApplicationTarget};

    let (launch_target, launch_is_aumid) = match application.target {
        ApplicationTarget::Aumid(aumid) => (aumid, true),
        ApplicationTarget::Executable(path) => (path, false),
    };
    DiscoveredApplication {
        item_id: application.item_id,
        name: application.name,
        subtitle: application.subtitle,
        packaging: match application.kind {
            ApplicationKind::ClassicWin32 => ApplicationPackaging::ClassicWin32,
            ApplicationKind::Packaged => ApplicationPackaging::Packaged,
        },
        launch_target,
        launch_is_aumid,
        executable_path: application.executable_path,
        arguments: application.arguments,
        working_directory: application.working_directory,
    }
}

/// Keeps the Shell icon resolver alive across icon batches.
///
/// The resolver holds the `AppsFolder` enumeration and the COM apartment, so
/// successive batches do not walk the namespace again. It is rebuilt after the
/// application index is refreshed so newly installed applications are picked up.
#[derive(Default)]
struct IconResolverSlot(Option<eskaisrun_platform::windows::apps::ApplicationIconResolver>);

fn handle_icon_requests(
    store: &ApplicationStore,
    requests: &[IconRequestSpec],
    ui_events: &EventSink,
    resolver: &mut IconResolverSlot,
) {
    let started = std::time::Instant::now();
    let mut shell_millis = 0.0_f64;
    let mut cached = 0_usize;
    let mut seen = HashSet::new();
    let mut requested = Vec::new();
    let mut missing: Vec<IconRequestSpec> = Vec::new();
    for request in requests {
        if !seen.insert(request.item_id.as_str()) {
            continue;
        }
        requested.push(request.item_id.clone());
        let Ok(Some(entry)) = store.entry(&request.item_id) else {
            continue;
        };
        let Ok(path) = icon_cache_file(&entry.item_id, &entry.name) else {
            continue;
        };
        match fs::read(&path) {
            Ok(png) if publish_icon(&entry.item_id, &png, ui_events) => cached += 1,
            Ok(_) => {
                // A corrupt cache entry would fail on every start; drop and re-extract it.
                let _ = fs::remove_file(&path);
                missing.push(IconRequestSpec {
                    item_id: entry.item_id.clone(),
                    target: entry.launch_target(),
                });
            }
            Err(_) => missing.push(IconRequestSpec {
                item_id: entry.item_id.clone(),
                target: entry.launch_target(),
            }),
        }
    }

    if !missing.is_empty() {
        use eskaisrun_platform::windows::apps::{
            ApplicationIconResolver, ApplicationTarget, IconRequest,
        };

        let shell_started = std::time::Instant::now();
        let platform_requests: Vec<IconRequest> = missing
            .iter()
            .map(|request| IconRequest {
                item_id: request.item_id.clone(),
                target: if request.target.is_aumid {
                    ApplicationTarget::Aumid(request.target.value.clone())
                } else {
                    ApplicationTarget::Executable(request.target.value.clone())
                },
            })
            .collect();
        if resolver.0.is_none() {
            match ApplicationIconResolver::resolve() {
                Ok(icon_resolver) => resolver.0 = Some(icon_resolver),
                Err(error) => ui_events.status(error),
            }
        }
        match resolver.0.as_ref().map(|resolved| resolved.extract_icons(&platform_requests)) {
            Some(Ok(icons)) => {
                for icon in icons {
                    if !publish_icon(&icon.item_id, &icon.png, ui_events) {
                        continue;
                    }
                    if let Ok(Some(entry)) = store.entry(&icon.item_id)
                        && let Ok(path) = icon_cache_file(&entry.item_id, &entry.name)
                    {
                        if let Some(parent) = path.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let _ = fs::write(&path, &icon.png);
                    }
                }
            }
            Some(Err(error)) => ui_events.status(error),
            None => {}
        }
        shell_millis = shell_started.elapsed().as_secs_f64() * 1_000.0;
    }

    // The Shell can fail to produce an icon for a request; the launcher still has to
    // stop treating it as pending so a later refresh can retry it.
    ui_events.send(AppEvent::IconsResolved { item_ids: requested });

    eprintln!(
        "[perf] icon_batch requested={} cached={cached} shell_ms={shell_millis:.3} batch_ms={:.3}",
        requests.len(),
        started.elapsed().as_secs_f64() * 1_000.0
    );
}

fn publish_icon(item_id: &str, png: &[u8], ui_events: &EventSink) -> bool {
    let Ok(icon) = decode_scaled(Cursor::new(png), (ICON_PIXELS, ICON_PIXELS)) else {
        return false;
    };
    ui_events.send(AppEvent::ApplicationIcon {
        item_id: item_id.to_owned(),
        image: Pixels::from_rgba(icon.width, icon.height, icon.pixels),
    });
    true
}

fn publish_entries(store: &ApplicationStore, ui_events: &EventSink) {
    match store.entries() {
        Ok(entries) => ui_events.send(AppEvent::ApplicationSnapshot(entries)),
        Err(error) => ui_events.status(error.to_string()),
    }
}

/// What a registered global shortcut should do.
#[derive(Debug, Clone)]
pub enum ItemLaunch {
    Command(CommandId),
    Application(LaunchTarget),
}

/// One planned change when reconciling application shortcuts with the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplicationHotkeyChange {
    Register(LoadedApplicationHotkey),
    Unregister(String),
}

/// Compute the shortcut registrations that must change after an index refresh.
#[must_use]
pub fn plan_application_hotkey_sync(
    current: &[LoadedApplicationHotkey],
    desired: &[LoadedApplicationHotkey],
) -> Vec<ApplicationHotkeyChange> {
    let mut changes = Vec::new();
    for desired in desired {
        let unchanged =
            current.iter().any(|current| current.item_id == desired.item_id && current == desired);
        if !unchanged {
            changes.push(ApplicationHotkeyChange::Register(desired.clone()));
        }
    }
    for current in current {
        if !desired.iter().any(|desired| desired.item_id == current.item_id) {
            changes.push(ApplicationHotkeyChange::Unregister(current.item_id.clone()));
        }
    }
    changes
}

fn command_from_key(key: &RootItemKey) -> Option<CommandId> {
    BUILTIN_COMMANDS
        .iter()
        .find(|definition| definition.id.as_str() == key.id)
        .map(|definition| definition.id)
}

/// Launch an application through the platform boundary.
///
/// # Errors
/// Returns an error when the platform cannot activate the application.
pub fn launch_target(target: &LaunchTarget) -> Result<(), String> {
    let platform = platform_target(target);
    eskaisrun_platform::windows::apps::launch_application(
        &platform,
        target.arguments.as_deref(),
        target.working_directory.as_deref(),
    )
}

/// # Errors
/// Returns an error when the platform cannot elevate the application.
pub fn launch_target_as_administrator(
    target: &LaunchTarget,
    executable_path: &str,
) -> Result<(), String> {
    eskaisrun_platform::windows::apps::launch_application_as_administrator(
        executable_path,
        target.arguments.as_deref(),
        target.working_directory.as_deref(),
    )
}

/// # Errors
/// Returns an error when File Explorer cannot be opened.
pub fn reveal_in_explorer(executable_path: &str) -> Result<(), String> {
    eskaisrun_platform::windows::apps::reveal_application_in_explorer(executable_path)
}

fn platform_target(target: &LaunchTarget) -> eskaisrun_platform::windows::apps::ApplicationTarget {
    use eskaisrun_platform::windows::apps::ApplicationTarget;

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
pub fn activate_root(native_hwnd: &AtomicIsize, ui_events: &EventSink) {
    ui_events.send(AppEvent::ActivateRoot { previous_foreground: other_foreground(native_hwnd) });
}

fn start_tray(native_hwnd: &Arc<AtomicIsize>, ui_events: &EventSink) -> Option<Tray> {
    let open_hwnd = Arc::clone(native_hwnd);
    let open_events = ui_events.clone();
    let quit_events = ui_events.clone();

    match Tray::start(
        move || activate_root(&open_hwnd, &open_events),
        move || quit_events.send(AppEvent::Quit),
    ) {
        Ok(tray) => Some(tray),
        Err(error) => {
            ui_events.status(format!("System tray unavailable: {error}"));
            None
        }
    }
}

pub struct PlatformRuntime {
    hotkeys: HotkeyRegistry,
    _clipboard_listener: ClipboardListener,
    _tray: Option<Tray>,
    worker: ClipboardWorker,
    applications: ApplicationsWorker,
    ui_events: EventSink,
    native_hwnd: Arc<AtomicIsize>,
    registered_application_hotkeys: Vec<LoadedApplicationHotkey>,
}

impl PlatformRuntime {
    /// # Errors
    ///
    /// Returns an error when the Win32 clipboard listener or global-hotkey
    /// manager cannot be initialized.
    pub fn start(
        worker: ClipboardWorker,
        applications: ApplicationsWorker,
        ui_events: EventSink,
        native_hwnd: Arc<AtomicIsize>,
        launcher_binding: Option<LauncherHotkeyBinding>,
        command_states: &[(CommandId, CommandState)],
        application_hotkeys: &[LoadedApplicationHotkey],
    ) -> Result<Self, String> {
        let listener_worker = worker.clone();
        let clipboard_listener = ClipboardListener::start(move |capture| {
            listener_worker.ingest(capture);
        })?;

        let mut runtime = Self {
            hotkeys: HotkeyRegistry::new()?,
            _clipboard_listener: clipboard_listener,
            _tray: start_tray(&native_hwnd, &ui_events),
            worker,
            applications,
            ui_events,
            native_hwnd,
            registered_application_hotkeys: Vec::new(),
        };

        if let Some(binding) = launcher_binding {
            // Another launcher may own the shortcut; the tray still opens this one.
            if let Err(error) = runtime.register_launcher_hotkey(binding) {
                eprintln!("[startup] {} is not available: {error}", binding.label());
                runtime.ui_events.status(format!(
                    "{} is used by another application · open EskaisRun from the tray",
                    binding.label()
                ));
            }
        }

        for (command, state) in command_states {
            let Some(hotkey) = &state.hotkey else {
                continue;
            };
            let key = RootItemKey::new(RootItemKind::BuiltInCommand, command.as_str());
            if let Err(error) =
                runtime.register_item_hotkey(&key, hotkey, &ItemLaunch::Command(*command))
            {
                runtime.ui_events.status(format!(
                    "Saved shortcut for {} could not be registered: {error}",
                    command.as_str()
                ));
            }
        }

        for binding in application_hotkeys {
            match runtime.register_application_hotkey(binding) {
                Ok(()) => runtime.registered_application_hotkeys.push(binding.clone()),
                Err(error) => {
                    runtime.ui_events.status(format!(
                        "Saved shortcut for {} could not be registered: {error}",
                        binding.item_id
                    ));
                }
            }
        }

        Ok(runtime)
    }

    /// Register a user shortcut first, then persist it only when Windows accepts it.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid shortcuts or registration conflicts.
    pub fn set_item_hotkey(
        &mut self,
        key: &RootItemKey,
        hotkey: StoredCommandHotkey,
        launch: &ItemLaunch,
    ) -> Result<(), String> {
        self.register_item_hotkey(key, &hotkey, launch)?;
        match launch {
            ItemLaunch::Command(command) => {
                self.worker.save_command_hotkey(*command, Some(hotkey));
            }
            ItemLaunch::Application(target) => {
                self.applications.set_hotkey(key.id.clone(), Some(hotkey.clone()));
                self.registered_application_hotkeys.retain(|binding| binding.item_id != key.id);
                self.registered_application_hotkeys.push(LoadedApplicationHotkey {
                    item_id: key.id.clone(),
                    target: target.clone(),
                    hotkey,
                });
            }
        }
        Ok(())
    }

    /// # Errors
    /// Returns an error when Windows cannot unregister the active shortcut.
    pub fn clear_item_hotkey(&mut self, key: &RootItemKey) -> Result<(), String> {
        self.hotkeys.clear(&hotkey_slot(key))?;
        match key.kind {
            RootItemKind::BuiltInCommand => {
                if let Some(command) = command_from_key(key) {
                    self.worker.save_command_hotkey(command, None);
                }
            }
            RootItemKind::Application => {
                self.applications.set_hotkey(key.id.clone(), None);
            }
        }
        self.registered_application_hotkeys.retain(|binding| binding.item_id != key.id);
        Ok(())
    }

    /// Reconcile registered application shortcuts with the refreshed index.
    ///
    /// Applications whose launch target changed are re-registered, and shortcuts
    /// for applications that disappeared are unregistered.
    pub fn sync_application_hotkeys(&mut self, desired: &[LoadedApplicationHotkey]) {
        let changes = plan_application_hotkey_sync(&self.registered_application_hotkeys, desired);
        for change in changes {
            match change {
                ApplicationHotkeyChange::Register(binding) => {
                    match self.register_application_hotkey(&binding) {
                        Ok(()) => {
                            self.registered_application_hotkeys
                                .retain(|current| current.item_id != binding.item_id);
                            self.registered_application_hotkeys.push(binding);
                        }
                        Err(error) => {
                            self.ui_events.status(format!(
                                "Shortcut for {} could not be updated: {error}",
                                binding.item_id
                            ));
                        }
                    }
                }
                ApplicationHotkeyChange::Unregister(item_id) => {
                    let key = RootItemKey::new(RootItemKind::Application, item_id.clone());
                    match self.hotkeys.clear(&hotkey_slot(&key)) {
                        Ok(()) => {
                            self.registered_application_hotkeys
                                .retain(|current| current.item_id != item_id);
                        }
                        Err(error) => {
                            self.ui_events.status(format!(
                                "Shortcut for {item_id} could not be removed: {error}"
                            ));
                        }
                    }
                }
            }
        }
    }

    fn register_launcher_hotkey(&mut self, binding: LauncherHotkeyBinding) -> Result<(), String> {
        let hwnd = Arc::clone(&self.native_hwnd);
        let ui_events = self.ui_events.clone();
        self.hotkeys.register(LAUNCHER_HOTKEY_SLOT, binding.canonical(), move || {
            ui_events.send(AppEvent::ToggleRoot { previous_foreground: other_foreground(&hwnd) });
        })
    }

    fn register_application_hotkey(
        &mut self,
        binding: &LoadedApplicationHotkey,
    ) -> Result<(), String> {
        let key = RootItemKey::new(RootItemKind::Application, binding.item_id.clone());
        self.register_item_hotkey(
            &key,
            &binding.hotkey,
            &ItemLaunch::Application(binding.target.clone()),
        )
    }

    fn register_item_hotkey(
        &mut self,
        key: &RootItemKey,
        hotkey: &StoredCommandHotkey,
        launch: &ItemLaunch,
    ) -> Result<(), String> {
        let slot = hotkey_slot(key);
        match launch {
            ItemLaunch::Command(command) => {
                let Some(definition) =
                    BUILTIN_COMMANDS.iter().find(|definition| definition.id == *command)
                else {
                    return Err("Command is not registered".to_owned());
                };
                let CommandTarget::View(view) = definition.target;
                let hwnd = Arc::clone(&self.native_hwnd);
                let ui_events = self.ui_events.clone();
                self.hotkeys.register(&slot, &hotkey.canonical, move || {
                    let previous_foreground = other_foreground(&hwnd);
                    ui_events.send(AppEvent::ActivateView { view, previous_foreground });
                })
            }
            ItemLaunch::Application(target) => {
                let applications = self.applications.clone();
                let ui_events = self.ui_events.clone();
                let item_id = key.id.clone();
                let target = target.clone();
                self.hotkeys.register(&slot, &hotkey.canonical, move || {
                    ui_events.send(AppEvent::Hide);
                    match launch_target(&target) {
                        Ok(()) => applications.record_use(item_id.clone()),
                        Err(error) => {
                            ui_events.status(format!("Could not launch {item_id}: {error}"));
                        }
                    }
                })
            }
        }
    }
}

/// Handles the launcher uses to reach the worker threads.
#[derive(Clone)]
pub struct UiRuntime {
    pub worker: ClipboardWorker,
    pub applications: ApplicationsWorker,
}

#[cfg(test)]
impl UiRuntime {
    /// Workers that only record what the interface asks for.
    pub fn recording() -> (Self, mpsc::Receiver<WorkerCommand>, mpsc::Receiver<ApplicationCommand>)
    {
        let (sender, commands) = mpsc::channel();
        let (application_sender, application_commands) = mpsc::channel();
        let runtime = Self {
            worker: ClipboardWorker { sender },
            applications: ApplicationsWorker { sender: application_sender },
        };
        (runtime, commands, application_commands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event_channel() -> (EventSink, mpsc::Receiver<AppEvent>) {
        let (sender, receiver) = mpsc::channel();
        let sink = EventSink::new(move |event| {
            let _ = sender.send(event);
        });
        (sink, receiver)
    }

    fn binding(item_id: &str, value: &str, canonical: &str) -> LoadedApplicationHotkey {
        LoadedApplicationHotkey {
            item_id: item_id.to_owned(),
            target: LaunchTarget::executable(value),
            hotkey: StoredCommandHotkey {
                canonical: canonical.to_owned(),
                display: canonical.to_owned(),
            },
        }
    }

    #[test]
    fn icon_requests_are_acknowledged_even_without_an_icon() -> Result<(), String> {
        let store = ApplicationStore::open_in_memory().map_err(|error| error.to_string())?;
        let (sender, receiver) = event_channel();
        let mut resolver = IconResolverSlot::default();
        let requests = vec![IconRequestSpec {
            item_id: "missing-app".to_owned(),
            target: LaunchTarget::executable("C:\\Missing\\missing.exe"),
        }];

        handle_icon_requests(&store, &requests, &sender, &mut resolver);

        let mut acknowledged = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            if let AppEvent::IconsResolved { item_ids } = event {
                acknowledged = item_ids;
            }
        }
        assert_eq!(acknowledged, vec!["missing-app".to_owned()]);
        Ok(())
    }

    #[test]
    fn corrupt_icon_bytes_are_not_published() {
        let (sender, receiver) = event_channel();
        assert!(!publish_icon("corrupt", b"not a png", &sender));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn hotkey_sync_registers_new_and_changed_targets() {
        let current = vec![binding("code", r"C:\Code\Code.exe", "control+alt+KeyS")];
        let desired = vec![
            binding("code", r"D:\Code\Code.exe", "control+alt+KeyS"),
            binding("spotify", "Spotify.exe", "control+alt+KeyP"),
        ];

        let changes = plan_application_hotkey_sync(&current, &desired);
        assert_eq!(changes.len(), 2);
        assert!(changes.contains(&ApplicationHotkeyChange::Register(desired[0].clone())));
        assert!(changes.contains(&ApplicationHotkeyChange::Register(desired[1].clone())));
    }

    #[test]
    fn hotkey_sync_leaves_unchanged_bindings_alone() {
        let current = vec![binding("code", r"C:\Code\Code.exe", "control+alt+KeyS")];
        assert_eq!(plan_application_hotkey_sync(&current, &current), []);
    }

    #[test]
    fn hotkey_sync_unregisters_removed_applications() {
        let current = vec![
            binding("code", r"C:\Code\Code.exe", "control+alt+KeyS"),
            binding("spotify", "Spotify.exe", "control+alt+KeyP"),
        ];
        let desired = vec![binding("code", r"C:\Code\Code.exe", "control+alt+KeyS")];

        let changes = plan_application_hotkey_sync(&current, &desired);
        assert_eq!(changes, vec![ApplicationHotkeyChange::Unregister("spotify".to_owned())]);
    }

    fn capture(text: &str) -> WorkerCommand {
        WorkerCommand::Ingest(ClipboardCapture {
            content: ClipboardContent::Text(text.to_owned()),
            source_app: Some("Notepad".to_owned()),
        })
    }

    #[test]
    fn clipboard_commands_publish_the_new_history() -> Result<(), String> {
        let store = ClipboardStore::open_in_memory().map_err(text)?;
        let (sink, events) = event_channel();
        let history = |command| -> Result<Vec<ClipboardEntry>, String> {
            run_clipboard_command(&store, &sink, command)?;
            match events.try_recv() {
                Ok(AppEvent::ClipboardSnapshot(entries)) => Ok(entries),
                other => Err(format!("expected a snapshot, got {other:?}")),
            }
        };

        let id = history(capture("one"))?[0].id;
        assert_eq!(history(capture("two"))?.len(), 2);
        assert!(history(WorkerCommand::TogglePin(id))?[0].pinned);
        let label = Some("First".to_owned());
        let entries = history(WorkerCommand::SetLabel { id, label: label.clone() })?;
        assert_eq!((entries[0].id, &entries[0].label), (id, &label));
        assert_eq!(entries[0].source_app.as_deref(), Some("Notepad"));
        assert_eq!(history(WorkerCommand::Delete(id))?.len(), 1);
        Ok(())
    }

    #[test]
    fn previews_carry_the_start_of_long_texts() -> Result<(), String> {
        let store = ClipboardStore::open_in_memory().map_err(text)?;
        let long = "é".repeat(PREVIEW_TEXT_CHARS + 1);
        let entry = store.ingest_text(&long, None, 1).map_err(text)?.ok_or("missing")?;
        let (sink, events) = event_channel();
        run_clipboard_command(
            &store,
            &sink,
            WorkerCommand::LoadPreview { id: entry.id, bounds: (10, 10) },
        )?;
        assert!(matches!(
            events.try_recv(),
            Ok(AppEvent::ClipboardPreview { preview: ClipPreview::Text(shown), .. })
                if shown.chars().count() == PREVIEW_TEXT_CHARS
        ));
        Ok(())
    }

    #[test]
    fn activate_root_asks_the_ui_to_show_root_search() {
        let hwnd = AtomicIsize::new(0);
        let (sender, receiver) = event_channel();

        activate_root(&hwnd, &sender);

        assert!(matches!(receiver.try_recv(), Ok(AppEvent::ActivateRoot { .. })));
    }
}
