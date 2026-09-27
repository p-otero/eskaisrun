use std::{
    collections::HashSet,
    fs,
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
        mpsc,
    },
    thread,
};

use async_channel::{Receiver, Sender};
use eskaisrun_core::{
    BUILTIN_COMMANDS, CommandId, CommandTarget, LauncherViewId, RootItemKey, RootItemKind,
    hotkey_slot,
};
use eskaisrun_providers::applications::{
    ApplicationEntry, ApplicationStore, HotkeyUpdate, LaunchTarget, icon_cache_file,
    should_refresh_index,
};
#[cfg(target_os = "windows")]
use eskaisrun_providers::applications::{ApplicationPackaging, DiscoveredApplication};
use eskaisrun_providers::clipboard::{
    ClipboardEntry, ClipboardError, ClipboardIngestionGate, ClipboardStore, CommandState,
    StoredCommandHotkey, epoch_millis,
};
use gpui_kit::{Global, RenderImage};
use image::{Frame, ImageFormat};

#[cfg(target_os = "windows")]
use eskaisrun_platform::windows::tray::Tray;
#[cfg(target_os = "windows")]
use eskaisrun_platform::windows::{
    ClipboardListener, HotkeyRegistry, LauncherHotkeyBinding, foreground_window, hide_window,
    show_window, toggle_window,
};

const SNAPSHOT_LIMIT: usize = 10_000;
const LAUNCHER_HOTKEY_SLOT: &str = "launcher";
const DEFAULT_INDEX_TTL_MILLIS: i64 = 24 * 60 * 60 * 1_000;
const INDEX_TTL_ENV: &str = "ESKAISRUN_APP_INDEX_TTL_SECONDS";
const FORCE_REFRESH_ENV: &str = "ESKAISRUN_FORCE_APP_INDEX_REFRESH";

#[derive(Clone)]
pub enum AppEvent {
    ClipboardSnapshot(Vec<ClipboardEntry>),
    ApplicationSnapshot(Vec<ApplicationEntry>),
    ApplicationIcon { item_id: String, image: Arc<RenderImage> },
    IconsResolved { item_ids: Vec<String> },
    CommandState { command: CommandId, state: CommandState },
    ActivateRoot { previous_foreground: Option<isize> },
    ActivateView { view: LauncherViewId, previous_foreground: Option<isize> },
    Quit,
    Status(String),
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
            Self::ActivateRoot { previous_foreground } => f
                .debug_struct("ActivateRoot")
                .field("previous_foreground", previous_foreground)
                .finish(),
            Self::ActivateView { view, previous_foreground } => f
                .debug_struct("ActivateView")
                .field("view", view)
                .field("previous_foreground", previous_foreground)
                .finish(),
            Self::Quit => f.write_str("Quit"),
            Self::Status(status) => f.debug_tuple("Status").field(status).finish(),
        }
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
enum WorkerCommand {
    Ingest(String),
    TogglePin(i64),
    RecordUse(i64),
    SaveCommandHotkey { command: CommandId, hotkey: Option<StoredCommandHotkey> },
    SaveAlias { command: CommandId, alias: Option<String> },
    RecordCommandUse(CommandId),
    SuppressNext { text: String, ack: mpsc::SyncSender<()> },
    ClearSuppression,
}

#[derive(Clone)]
pub struct ClipboardWorker {
    sender: mpsc::Sender<WorkerCommand>,
}

impl ClipboardWorker {
    pub fn ingest(&self, text: String) {
        let _ = self.sender.send(WorkerCommand::Ingest(text));
    }

    pub fn toggle_pin(&self, id: i64) {
        let _ = self.sender.send(WorkerCommand::TogglePin(id));
    }

    pub fn record_use(&self, id: i64) {
        let _ = self.sender.send(WorkerCommand::RecordUse(id));
    }

    pub fn save_command_hotkey(&self, command: CommandId, hotkey: Option<StoredCommandHotkey>) {
        let _ = self.sender.send(WorkerCommand::SaveCommandHotkey { command, hotkey });
    }

    pub fn save_alias(&self, command: CommandId, alias: Option<String>) {
        let _ = self.sender.send(WorkerCommand::SaveAlias { command, alias });
    }

    pub fn record_command_use(&self, command: CommandId) {
        let _ = self.sender.send(WorkerCommand::RecordCommandUse(command));
    }

    /// Arm self-write suppression before `EskaisRun` writes to the native clipboard.
    ///
    /// # Errors
    ///
    /// Returns an error when the worker is unavailable or cannot acknowledge the
    /// suppression barrier.
    pub fn suppress_next(&self, text: &str) -> Result<(), String> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(0);
        self.sender
            .send(WorkerCommand::SuppressNext { text: text.to_owned(), ack: ack_tx })
            .map_err(|error| error.to_string())?;
        ack_rx.recv().map_err(|error| error.to_string())
    }

    pub fn clear_suppression(&self) {
        let _ = self.sender.send(WorkerCommand::ClearSuppression);
    }
}

pub struct ClipboardStartup {
    pub entries: Vec<ClipboardEntry>,
    pub command_states: Vec<(CommandId, CommandState)>,
    pub worker: ClipboardWorker,
}

pub fn start_clipboard_worker(ui_events: Sender<AppEvent>) -> Result<ClipboardStartup, String> {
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

            let mut ingestion_gate = ClipboardIngestionGate::default();
            while let Ok(command) = command_rx.recv() {
                match command {
                    WorkerCommand::Ingest(text) => {
                        if ingestion_gate.should_ingest(&text) {
                            match store.ingest_text(&text, None, epoch_millis()) {
                                Ok(Some(_)) => publish_snapshot(&store, &ui_events),
                                Ok(None) => {}
                                Err(error) => publish_error(&ui_events, &error),
                            }
                        }
                    }
                    WorkerCommand::TogglePin(id) => match store.toggle_pinned(id) {
                        Ok(Some(_)) => publish_snapshot(&store, &ui_events),
                        Ok(None) => {
                            publish_status(&ui_events, "Clipboard item no longer exists");
                        }
                        Err(error) => publish_error(&ui_events, &error),
                    },
                    WorkerCommand::RecordUse(id) => {
                        if let Err(error) = store.record_use(id, epoch_millis()) {
                            publish_error(&ui_events, &error);
                        } else {
                            publish_snapshot(&store, &ui_events);
                        }
                    }
                    WorkerCommand::SaveCommandHotkey { command, hotkey } => {
                        let result = match hotkey {
                            Some(hotkey) => store.save_command_hotkey(command, &hotkey),
                            None => store.clear_command_hotkey(command),
                        };
                        if let Err(error) = result {
                            publish_error(&ui_events, &error);
                        }
                    }
                    WorkerCommand::SaveAlias { command, alias } => {
                        if let Err(error) = store.save_command_alias(command, alias.as_deref()) {
                            publish_error(&ui_events, &error);
                        } else {
                            publish_command_state(&store, &ui_events, command);
                        }
                    }
                    WorkerCommand::RecordCommandUse(command) => {
                        if let Err(error) = store.record_command_use(command, epoch_millis()) {
                            publish_error(&ui_events, &error);
                        } else {
                            publish_command_state(&store, &ui_events, command);
                        }
                    }
                    WorkerCommand::SuppressNext { text, ack } => {
                        ingestion_gate.suppress_next(&text);
                        let _ = ack.send(());
                    }
                    WorkerCommand::ClearSuppression => ingestion_gate.clear_suppression(),
                }
            }
        })
        .map_err(|error| error.to_string())?;

    let (entries, command_states) = ready_rx.recv().map_err(|error| error.to_string())??;

    Ok(ClipboardStartup { entries, command_states, worker: ClipboardWorker { sender: command_tx } })
}

/// One lazily requested application icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconRequestSpec {
    pub item_id: String,
    pub target: LaunchTarget,
}

#[derive(Debug)]
enum ApplicationCommand {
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
pub fn start_applications_worker(
    ui_events: Sender<AppEvent>,
) -> Result<ApplicationStartup, String> {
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
                        publish_status(
                            &ui_events,
                            format!("Application index refresh failed; using cache: {error}"),
                        );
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

            while let Ok(command) = command_rx.recv() {
                match command {
                    ApplicationCommand::RecordUse(item_id) => {
                        if let Err(error) = store.record_use(&item_id, epoch_millis()) {
                            publish_status(&ui_events, error.to_string());
                        } else {
                            publish_entries(&store, &ui_events);
                        }
                    }
                    ApplicationCommand::SetAlias { item_id, alias } => {
                        match store.set_alias(&item_id, alias.as_deref()) {
                            Ok(true) => publish_entries(&store, &ui_events),
                            Ok(false) => {}
                            Err(error) => publish_status(&ui_events, error.to_string()),
                        }
                    }
                    ApplicationCommand::SetHotkey { item_id, hotkey } => {
                        match store.set_hotkey(&item_id, hotkey.as_ref()) {
                            Ok(HotkeyUpdate::Applied) => publish_entries(&store, &ui_events),
                            Ok(HotkeyUpdate::UnknownItem) => {}
                            Ok(HotkeyUpdate::Conflict { other_item_id }) => publish_status(
                                &ui_events,
                                format!("Shortcut already belongs to {other_item_id}"),
                            ),
                            Err(error) => publish_status(&ui_events, error.to_string()),
                        }
                    }
                    ApplicationCommand::RequestIcons(requests) => {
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
    #[cfg(target_os = "windows")]
    {
        let discovered = eskaisrun_platform::windows::apps::discover_installed_applications()?;
        if discovered.is_empty() {
            return Err("Windows discovery returned no applications".to_owned());
        }
        let discovered: Vec<DiscoveredApplication> =
            discovered.into_iter().map(map_discovered).collect();
        store.apply_discovery(&discovered).map_err(|error| error.to_string())?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = store;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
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
#[cfg(target_os = "windows")]
#[derive(Default)]
struct IconResolverSlot(Option<eskaisrun_platform::windows::apps::ApplicationIconResolver>);

#[cfg(not(target_os = "windows"))]
#[derive(Default)]
struct IconResolverSlot;

fn handle_icon_requests(
    store: &ApplicationStore,
    requests: &[IconRequestSpec],
    ui_events: &Sender<AppEvent>,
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
        #[cfg(target_os = "windows")]
        {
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
                    Err(error) => publish_status(ui_events, error),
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
                Some(Err(error)) => publish_status(ui_events, error),
                None => {}
            }
            shell_millis = shell_started.elapsed().as_secs_f64() * 1_000.0;
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (missing, ui_events, resolver);
        }
    }

    // The Shell can fail to produce an icon for a request; the launcher still has to
    // stop treating it as pending so a later refresh can retry it.
    publish(ui_events, AppEvent::IconsResolved { item_ids: requested });

    eprintln!(
        "[perf] icon_batch requested={} cached={cached} shell_ms={shell_millis:.3} batch_ms={:.3}",
        requests.len(),
        started.elapsed().as_secs_f64() * 1_000.0
    );
}

fn decode_icon(png: &[u8]) -> Option<Arc<RenderImage>> {
    let decoded = image::load_from_memory_with_format(png, ImageFormat::Png).ok()?;
    let mut rgba = decoded.to_rgba8();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([Frame::new(rgba)])))
}

fn publish_icon(item_id: &str, png: &[u8], ui_events: &Sender<AppEvent>) -> bool {
    let Some(image) = decode_icon(png) else {
        return false;
    };
    publish(ui_events, AppEvent::ApplicationIcon { item_id: item_id.to_owned(), image });
    true
}

fn publish_entries(store: &ApplicationStore, ui_events: &Sender<AppEvent>) {
    match store.entries() {
        Ok(entries) => publish(ui_events, AppEvent::ApplicationSnapshot(entries)),
        Err(error) => publish_status(ui_events, error.to_string()),
    }
}

fn publish_snapshot(store: &ClipboardStore, ui_events: &Sender<AppEvent>) {
    match store.recent(SNAPSHOT_LIMIT) {
        Ok(entries) => publish(ui_events, AppEvent::ClipboardSnapshot(entries)),
        Err(error) => publish_error(ui_events, &error),
    }
}

fn publish_command_state(store: &ClipboardStore, ui_events: &Sender<AppEvent>, command: CommandId) {
    match store.command_state(command) {
        Ok(state) => publish(ui_events, AppEvent::CommandState { command, state }),
        Err(error) => publish_error(ui_events, &error),
    }
}

/// Deliver a worker event without dropping it when the UI channel is full.
fn publish(ui_events: &Sender<AppEvent>, event: AppEvent) {
    let _ = ui_events.send_blocking(event);
}

fn publish_status(ui_events: &Sender<AppEvent>, status: impl Into<String>) {
    let _ = ui_events.try_send(AppEvent::Status(status.into()));
}

fn publish_error(ui_events: &Sender<AppEvent>, error: &ClipboardError) {
    publish_status(ui_events, error.to_string());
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
    #[cfg(target_os = "windows")]
    {
        let platform = platform_target(target);
        eskaisrun_platform::windows::apps::launch_application(
            &platform,
            target.arguments.as_deref(),
            target.working_directory.as_deref(),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target;
        Err("Application launch is only available on Windows".to_owned())
    }
}

/// # Errors
/// Returns an error when the platform cannot elevate the application.
pub fn launch_target_as_administrator(
    target: &LaunchTarget,
    executable_path: &str,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        eskaisrun_platform::windows::apps::launch_application_as_administrator(
            executable_path,
            target.arguments.as_deref(),
            target.working_directory.as_deref(),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (target, executable_path);
        Err("Elevation is only available on Windows".to_owned())
    }
}

/// # Errors
/// Returns an error when File Explorer cannot be opened.
pub fn reveal_in_explorer(executable_path: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        eskaisrun_platform::windows::apps::reveal_application_in_explorer(executable_path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = executable_path;
        Err("Explorer integration is only available on Windows".to_owned())
    }
}

#[cfg(target_os = "windows")]
fn platform_target(target: &LaunchTarget) -> eskaisrun_platform::windows::apps::ApplicationTarget {
    use eskaisrun_platform::windows::apps::ApplicationTarget;

    if target.is_aumid {
        ApplicationTarget::Aumid(target.value.clone())
    } else {
        ApplicationTarget::Executable(target.value.clone())
    }
}

/// Show the resident launcher and ask the UI to reset to Root Search.
#[cfg(target_os = "windows")]
pub fn activate_root(native_hwnd: &AtomicIsize, ui_events: &Sender<AppEvent>) {
    let hwnd = native_hwnd.load(Ordering::Acquire);
    let previous_foreground =
        if hwnd == 0 { None } else { foreground_window().filter(|handle| *handle != hwnd) };
    if hwnd != 0 {
        show_window(hwnd);
    }
    let _ = ui_events.try_send(AppEvent::ActivateRoot { previous_foreground });
}

#[cfg(target_os = "windows")]
fn start_tray(native_hwnd: &Arc<AtomicIsize>, ui_events: &Sender<AppEvent>) -> Option<Tray> {
    let open_hwnd = Arc::clone(native_hwnd);
    let open_events = ui_events.clone();
    let quit_events = ui_events.clone();

    match Tray::start(
        move || activate_root(&open_hwnd, &open_events),
        move || {
            let _ = quit_events.try_send(AppEvent::Quit);
        },
    ) {
        Ok(tray) => Some(tray),
        Err(error) => {
            let _ =
                ui_events.try_send(AppEvent::Status(format!("System tray unavailable: {error}")));
            None
        }
    }
}

#[cfg(target_os = "windows")]
pub struct PlatformRuntime {
    hotkeys: HotkeyRegistry,
    _clipboard_listener: ClipboardListener,
    _tray: Option<Tray>,
    worker: ClipboardWorker,
    applications: ApplicationsWorker,
    ui_events: Sender<AppEvent>,
    native_hwnd: Arc<AtomicIsize>,
    registered_application_hotkeys: Vec<LoadedApplicationHotkey>,
}

#[cfg(target_os = "windows")]
impl Global for PlatformRuntime {}

#[cfg(target_os = "windows")]
impl PlatformRuntime {
    /// # Errors
    ///
    /// Returns an error when the Win32 clipboard listener or global-hotkey
    /// manager cannot be initialized.
    pub fn start(
        worker: ClipboardWorker,
        applications: ApplicationsWorker,
        ui_events: Sender<AppEvent>,
        native_hwnd: Arc<AtomicIsize>,
        launcher_binding: Option<LauncherHotkeyBinding>,
        command_states: &[(CommandId, CommandState)],
        application_hotkeys: &[LoadedApplicationHotkey],
    ) -> Result<Self, String> {
        let listener_worker = worker.clone();
        let clipboard_listener = ClipboardListener::start(move |text| {
            listener_worker.ingest(text);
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
            runtime.register_launcher_hotkey(binding)?;
        }

        for (command, state) in command_states {
            let Some(hotkey) = &state.hotkey else {
                continue;
            };
            let key = RootItemKey::new(RootItemKind::BuiltInCommand, command.as_str());
            if let Err(error) =
                runtime.register_item_hotkey(&key, hotkey, &ItemLaunch::Command(*command))
            {
                let _ = runtime.ui_events.try_send(AppEvent::Status(format!(
                    "Saved shortcut for {} could not be registered: {error}",
                    command.as_str()
                )));
            }
        }

        for binding in application_hotkeys {
            match runtime.register_application_hotkey(binding) {
                Ok(()) => runtime.registered_application_hotkeys.push(binding.clone()),
                Err(error) => {
                    let _ = runtime.ui_events.try_send(AppEvent::Status(format!(
                        "Saved shortcut for {} could not be registered: {error}",
                        binding.item_id
                    )));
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
                            let _ = self.ui_events.try_send(AppEvent::Status(format!(
                                "Shortcut for {} could not be updated: {error}",
                                binding.item_id
                            )));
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
                            let _ = self.ui_events.try_send(AppEvent::Status(format!(
                                "Shortcut for {item_id} could not be removed: {error}"
                            )));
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
            let native_hwnd = hwnd.load(Ordering::Acquire);
            if native_hwnd == 0 {
                return;
            }

            let foreground = foreground_window().filter(|handle| *handle != native_hwnd);
            if toggle_window(native_hwnd) {
                let _ =
                    ui_events.try_send(AppEvent::ActivateRoot { previous_foreground: foreground });
            }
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
                    let native_hwnd = hwnd.load(Ordering::Acquire);
                    if native_hwnd == 0 {
                        return;
                    }

                    let foreground = foreground_window().filter(|handle| *handle != native_hwnd);
                    show_window(native_hwnd);
                    let _ = ui_events
                        .try_send(AppEvent::ActivateView { view, previous_foreground: foreground });
                })
            }
            ItemLaunch::Application(target) => {
                let hwnd = Arc::clone(&self.native_hwnd);
                let applications = self.applications.clone();
                let ui_events = self.ui_events.clone();
                let item_id = key.id.clone();
                let target = target.clone();
                self.hotkeys.register(&slot, &hotkey.canonical, move || {
                    let native_hwnd = hwnd.load(Ordering::Acquire);
                    if native_hwnd != 0 {
                        hide_window(native_hwnd);
                    }
                    match launch_target(&target) {
                        Ok(()) => applications.record_use(item_id.clone()),
                        Err(error) => {
                            let _ = ui_events.try_send(AppEvent::Status(format!(
                                "Could not launch {item_id}: {error}"
                            )));
                        }
                    }
                })
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub struct PlatformRuntime;

#[cfg(not(target_os = "windows"))]
impl Global for PlatformRuntime {}

pub struct UiRuntime {
    pub events: Receiver<AppEvent>,
    pub worker: ClipboardWorker,
    pub applications: ApplicationsWorker,
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (sender, receiver) = async_channel::bounded::<AppEvent>(4);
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
        let (sender, receiver) = async_channel::bounded::<AppEvent>(1);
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
        assert!(plan_application_hotkey_sync(&current, &current).is_empty());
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

    #[test]
    fn worker_events_are_not_dropped_when_the_channel_is_full() {
        let (sender, receiver) = async_channel::bounded::<AppEvent>(1);
        let producer = thread::spawn(move || {
            for index in 0..3 {
                publish(&sender, AppEvent::Status(format!("event-{index}")));
            }
        });

        for index in 0..3 {
            let event = receiver.recv_blocking().ok();
            let wanted = format!("event-{index}");
            assert!(
                matches!(event, Some(AppEvent::Status(ref status)) if status == &wanted),
                "event {index} was dropped"
            );
        }
        let _ = producer.join();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn activate_root_asks_the_ui_to_show_root_search() {
        let hwnd = AtomicIsize::new(0);
        let (sender, receiver) = async_channel::bounded::<AppEvent>(4);

        activate_root(&hwnd, &sender);

        assert!(matches!(
            receiver.try_recv().ok(),
            Some(AppEvent::ActivateRoot { previous_foreground: None })
        ));
    }
}
