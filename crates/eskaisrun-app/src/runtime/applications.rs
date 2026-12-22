//! The thread that owns the application index and its icons.

use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::Cursor,
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use eskaisrun_platform::windows::apps::{
    ApplicationIconResolver, ApplicationKind, ApplicationTarget, IconRequest, InstalledApplication,
    discover_installed_applications,
};
use eskaisrun_providers::{
    applications::{
        ApplicationEntry, ApplicationPackaging, ApplicationStore, DiscoveredApplication,
        HotkeyUpdate, icon_cache_file, should_refresh_index,
    },
    clipboard::{StoredCommandHotkey, epoch_millis},
    clipboard_image::decode_scaled,
};
use rune::Pixels;

use super::{AppEvent, EventSink, LoadedApplicationHotkey, platform_target, text};

/// Application icons are drawn at 24 points, so this covers a 200% display.
const ICON_PIXELS: u32 = 48;
const ICON_BATCH_WINDOW: Duration = Duration::from_millis(120);
const DEFAULT_INDEX_TTL_MILLIS: i64 = 24 * 60 * 60 * 1_000;
const INDEX_TTL_ENV: &str = "ESKAISRUN_APP_INDEX_TTL_SECONDS";
const FORCE_REFRESH_ENV: &str = "ESKAISRUN_FORCE_APP_INDEX_REFRESH";

#[derive(Debug)]
pub(crate) enum ApplicationCommand {
    RecordUse(String),
    SetAlias {
        item_id: String,
        alias: Option<String>,
    },
    SetHotkey {
        item_id: String,
        hotkey: Option<StoredCommandHotkey>,
    },
    /// By item identifier.
    RequestIcons(Vec<String>),
}

#[derive(Clone)]
pub(crate) struct ApplicationsWorker {
    pub(super) sender: mpsc::Sender<ApplicationCommand>,
}

impl ApplicationsWorker {
    pub(crate) fn record_use(&self, item_id: impl Into<String>) {
        let _ = self.sender.send(ApplicationCommand::RecordUse(item_id.into()));
    }

    pub(crate) fn set_alias(&self, item_id: impl Into<String>, alias: Option<String>) {
        let _ = self.sender.send(ApplicationCommand::SetAlias { item_id: item_id.into(), alias });
    }

    pub(crate) fn set_hotkey(
        &self,
        item_id: impl Into<String>,
        hotkey: Option<StoredCommandHotkey>,
    ) {
        let _ = self.sender.send(ApplicationCommand::SetHotkey { item_id: item_id.into(), hotkey });
    }

    pub(crate) fn request_icons(&self, item_ids: Vec<String>) {
        if item_ids.is_empty() {
            return;
        }
        let _ = self.sender.send(ApplicationCommand::RequestIcons(item_ids));
    }
}

pub(crate) struct ApplicationStartup {
    pub entries: Vec<ApplicationEntry>,
    pub hotkeys: Vec<LoadedApplicationHotkey>,
    pub worker: ApplicationsWorker,
}

/// Start application index loading asynchronously.
///
/// The cached index is served immediately so first render is never blocked. Windows
/// discovery only runs when the cached index is missing or older than the TTL; icons are
/// requested lazily for the rows the launcher actually shows.
pub(crate) fn start_applications_worker(
    ui_events: EventSink,
) -> Result<ApplicationStartup, String> {
    let (command_tx, command_rx) = mpsc::channel::<ApplicationCommand>();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<Vec<ApplicationEntry>, String>>(1);

    thread::Builder::new()
        .name("eskaisrun-applications".to_owned())
        .spawn(move || {
            let opened = ApplicationStore::open_default()
                .and_then(|store| store.entries().map(|entries| (store, entries)));
            let (store, entries) = match opened {
                Ok(opened) => opened,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
            };
            if ready_tx.send(Ok(entries)).is_err() {
                return;
            }
            let mut index =
                ApplicationIndex { store, ui_events, icons: IconResolverSlot::default() };
            index.refresh_when_stale();
            index.serve(&command_rx);
        })
        .map_err(text)?;

    let entries = ready_rx.recv().map_err(text)??;
    let hotkeys = loaded_hotkeys(&entries);
    Ok(ApplicationStartup { entries, hotkeys, worker: ApplicationsWorker { sender: command_tx } })
}

/// What the applications thread owns.
struct ApplicationIndex {
    store: ApplicationStore,
    ui_events: EventSink,
    icons: IconResolverSlot,
}

impl ApplicationIndex {
    fn refresh_when_stale(&mut self) {
        let now = epoch_millis();
        let refreshed_at = self.store.index_refreshed_at().ok().flatten();
        if !force_index_refresh() && !should_refresh_index(refreshed_at, now, index_ttl_millis()) {
            let age = now.saturating_sub(refreshed_at.unwrap_or(now));
            eprintln!("[perf] app_index_cache_hit age_ms={age}");
            return;
        }

        let started = Instant::now();
        match refresh_application_index(&mut self.store) {
            Ok(()) => {
                let _ = self.store.mark_index_refreshed(now);
                self.icons = IconResolverSlot::default();
            }
            Err(error) => self
                .ui_events
                .status(format!("Application index refresh failed; using cache: {error}")),
        }
        let applications = self.store.entries().map_or(0, |entries| entries.len());
        eprintln!(
            "[perf] app_index_refresh_ms={:.3} applications={applications}",
            started.elapsed().as_secs_f64() * 1_000.0
        );
        publish_entries(&self.store, &self.ui_events);
    }

    /// Run commands until the launcher is gone.
    fn serve(&mut self, commands: &mpsc::Receiver<ApplicationCommand>) {
        let mut queued = VecDeque::new();
        while let Some(command) = queued.pop_front().or_else(|| commands.recv().ok()) {
            let changed = match command {
                ApplicationCommand::RecordUse(item_id) => {
                    self.store.record_use(&item_id, epoch_millis()).map_err(text)
                }
                ApplicationCommand::SetAlias { item_id, alias } => {
                    self.store.set_alias(&item_id, alias.as_deref()).map_err(text)
                }
                ApplicationCommand::SetHotkey { item_id, hotkey } => {
                    self.set_hotkey(&item_id, hotkey.as_ref())
                }
                ApplicationCommand::RequestIcons(mut requests) => {
                    queued.extend(gather_icon_requests(commands, &mut requests));
                    handle_icon_requests(&self.store, &requests, &self.ui_events, &mut self.icons);
                    Ok(false)
                }
            };
            match changed {
                Ok(true) => publish_entries(&self.store, &self.ui_events),
                Ok(false) => {}
                Err(error) => self.ui_events.status(error),
            }
        }
    }

    /// Returns whether the index changed.
    fn set_hotkey(
        &self,
        item_id: &str,
        hotkey: Option<&StoredCommandHotkey>,
    ) -> Result<bool, String> {
        match self.store.set_hotkey(item_id, hotkey).map_err(text)? {
            HotkeyUpdate::Applied => Ok(true),
            HotkeyUpdate::UnknownItem => Ok(false),
            HotkeyUpdate::Conflict { other_item_id } => {
                Err(format!("Shortcut already belongs to {other_item_id}"))
            }
        }
    }
}

/// Typing asks for icons on every key, so wait a moment to resolve them in one batch.
///
/// Returns the command that ended the wait, which still has to run.
fn gather_icon_requests(
    commands: &mpsc::Receiver<ApplicationCommand>,
    requests: &mut Vec<String>,
) -> Option<ApplicationCommand> {
    while let Ok(next) = commands.recv_timeout(ICON_BATCH_WINDOW) {
        let ApplicationCommand::RequestIcons(more) = next else {
            return Some(next);
        };
        requests.extend(more);
    }
    None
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
    let discovered = discover_installed_applications()?;
    if discovered.is_empty() {
        return Err("Windows discovery returned no applications".to_owned());
    }
    let discovered: Vec<DiscoveredApplication> =
        discovered.into_iter().map(map_discovered).collect();
    store.apply_discovery(&discovered).map_err(|error| error.to_string())?;
    Ok(())
}

fn map_discovered(application: InstalledApplication) -> DiscoveredApplication {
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
struct IconResolverSlot(Option<ApplicationIconResolver>);

fn handle_icon_requests(
    store: &ApplicationStore,
    requests: &[String],
    ui_events: &EventSink,
    resolver: &mut IconResolverSlot,
) {
    let started = Instant::now();
    let mut shell_millis = 0.0_f64;
    let mut cached = 0_usize;
    let mut seen = HashSet::new();
    let mut requested = Vec::new();
    let mut missing = Vec::new();
    for item_id in requests {
        if !seen.insert(item_id.as_str()) {
            continue;
        }
        requested.push(item_id.clone());
        let Ok(Some(entry)) = store.entry(item_id) else {
            continue;
        };
        let Ok(path) = icon_cache_file(&entry.item_id, &entry.name) else {
            continue;
        };
        if publish_cached_icon(&entry.item_id, &path, ui_events) {
            cached += 1;
        } else {
            missing.push(IconRequest {
                target: platform_target(&entry.launch_target()),
                item_id: entry.item_id,
            });
        }
    }

    if !missing.is_empty() {
        let shell_started = Instant::now();
        if let Err(error) = extract_icons(store, &missing, ui_events, resolver) {
            ui_events.status(error);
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

/// Returns whether the cache held a usable icon.
fn publish_cached_icon(item_id: &str, path: &Path, ui_events: &EventSink) -> bool {
    let Ok(png) = fs::read(path) else {
        return false;
    };
    let published = publish_icon(item_id, &png, ui_events);
    if !published {
        // A corrupt cache entry would fail on every start; drop it and extract it again.
        let _ = fs::remove_file(path);
    }
    published
}

/// Ask the Shell for icons, show them and cache them.
fn extract_icons(
    store: &ApplicationStore,
    requests: &[IconRequest],
    ui_events: &EventSink,
    resolver: &mut IconResolverSlot,
) -> Result<(), String> {
    let resolver = match &mut resolver.0 {
        Some(resolver) => resolver,
        empty @ None => empty.insert(ApplicationIconResolver::resolve()?),
    };
    for icon in resolver.extract_icons(requests)? {
        if !publish_icon(&icon.item_id, &icon.png, ui_events) {
            continue;
        }
        if let Ok(Some(entry)) = store.entry(&icon.item_id)
            && let Ok(path) = icon_cache_file(&entry.item_id, &entry.name)
        {
            let _ = path.parent().map(fs::create_dir_all);
            let _ = fs::write(&path, &icon.png);
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::event_channel;

    #[test]
    fn icon_requests_are_acknowledged_even_without_an_icon() -> Result<(), String> {
        let store = ApplicationStore::open_in_memory().map_err(|error| error.to_string())?;
        let (sender, receiver) = event_channel();
        let mut resolver = IconResolverSlot::default();
        let requests = vec!["missing-app".to_owned()];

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
}
