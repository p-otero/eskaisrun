//! Launcher state: what the window shows and how it follows events.

mod actions;
mod files;
mod icon_cache;
mod keys;
mod settings;
mod snippets;

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
    },
    time::Instant,
};

use eskaisrun_core::{
    BUILTIN_COMMANDS, CommandId, CommandTarget, LauncherCommand, LauncherEffect, LauncherMode,
    LauncherState, LauncherViewId, RootConfigAction, RootItemAction, RootItemKey, RootItemKind,
    RootItemTraits, ViewOrigin,
    clipboard::{ClipAction, ClipContent, ClipFilter, ClipSection, ClipTraits, clip_actions},
    files::FileAction,
    root_item_actions,
    snippets::SnippetAction,
    web::{SearchEngine, web_pages},
};
use eskaisrun_providers::{
    applications::{ApplicationEntry, ApplicationPackaging},
    clipboard::{ClipboardEntry, ClipboardSearch, CommandState},
    root_search::{RootItem, RootSearch},
};
use rune::{AppHandle, Key, KeyEvent, TextEdit, Tx};

use crate::{
    runtime::{
        AppEvent, ClipPreview, ItemLaunch, LoadedApplicationHotkey, PlatformRuntime, StoredState,
        UiRuntime, launch_target, launch_target_as_administrator, open_web_page,
        reveal_in_explorer,
    },
    text::{Clock, shortcut_from_key},
};

pub(crate) use files::{FileResults, FileSearch};
use icon_cache::IconCache;
pub(crate) use settings::{SettingRow, SettingsState, Update, VERSION};
pub(crate) use snippets::{SNIPPET_TEXT, SnippetList};

/// Element key of the search field.
pub(crate) const QUERY: &str = "query";
const CLIPBOARD_RESULT_LIMIT: usize = 500;
const ROOT_RESULT_LIMIT: usize = 100;
const ICON_CACHE_CAPACITY: usize = 48;
const ICON_PREFETCH: usize = 32;
const PAGE_ROWS: usize = 8;
/// Image previews are decoded at most this large: the pane at 200% scaling.
const PREVIEW_BOUNDS: (u32, u32) = (880, 640);

/// One row of the Clipboard History list. Entries are indexes into `clips`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipRow {
    Section(ClipSection),
    Entry(usize),
}

/// What the search field is being used for instead of searching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Editing {
    Alias(RootItemKey),
    ClipLabel(i64),
    /// Name of the snippet that a clipboard entry becomes.
    ClipSnippet(i64),
    /// Name of a snippet, next to its text. Without an id it is a new one.
    Snippet(Option<i64>),
}

/// Whose shortcut is being recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HotkeyOwner {
    Launcher,
    Item(RootItemKey),
}

/// What only happens when it is asked for twice in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Confirming {
    ClearUnpinned,
    DeleteSnippet,
    DiscardDraft,
}

pub(crate) struct LauncherStartup {
    pub stored: StoredState,
    pub initial_applications: Vec<ApplicationEntry>,
    pub runtime: UiRuntime,
    pub native_hwnd: Arc<AtomicIsize>,
    /// Reads the time; tests stop it, so dates never depend on when they run.
    pub clock: fn() -> Clock,
    /// Called from search threads when more matches are ready.
    pub search_notify: Arc<dyn Fn() + Send + Sync>,
}

pub(crate) struct Launcher {
    pub input: TextEdit,
    pub state: LauncherState,
    pub status: String,
    pub clips: Vec<Arc<ClipboardEntry>>,
    pub clip_rows: Vec<ClipRow>,
    pub filter: ClipFilter,
    pub root_results: Vec<RootItem>,
    pub files: FileResults,
    pub snippets: SnippetList,
    pub settings: SettingsState,
    pub applications_loading: bool,
    pub icons: IconCache,
    pub recording_hotkey: Option<HotkeyOwner>,
    pub editing: Option<Editing>,
    pub confirming: Option<Confirming>,
    pub clock: Clock,
    read_clock: fn() -> Clock,
    /// Set once the window exists; headless tests run without either.
    pub window: Option<AppHandle<Self>>,
    pub platform: Option<PlatformRuntime>,
    preview: Option<(i64, ClipPreview)>,
    requested_preview: Option<i64>,
    previous_foreground: Option<isize>,
    native_hwnd: Arc<AtomicIsize>,
    clipboard_search: ClipboardSearch,
    root_search: RootSearch,
    root_items: Vec<RootItem>,
    applications: Vec<ApplicationEntry>,
    command_states: HashMap<CommandId, CommandState>,
    pending_icons: HashSet<String>,
    runtime: UiRuntime,
}

impl Launcher {
    pub(crate) fn new(startup: LauncherStartup) -> Self {
        let stored = startup.stored;
        let command_states = stored.command_states.into_iter().collect();
        let root_items = root_items(&startup.initial_applications, &command_states);
        let notify = startup.search_notify;
        let mut input = TextEdit::new("");
        input.focused = true;
        let mut launcher = Self {
            input,
            state: LauncherState::default(),
            status: "Ready".to_owned(),
            clips: Vec::new(),
            clip_rows: Vec::new(),
            filter: ClipFilter::All,
            root_results: Vec::new(),
            files: FileResults::default(),
            snippets: SnippetList::new(stored.snippets),
            settings: SettingsState::new(stored.settings),
            applications_loading: startup.initial_applications.is_empty(),
            icons: IconCache::new(ICON_CACHE_CAPACITY),
            recording_hotkey: None,
            editing: None,
            confirming: None,
            clock: (startup.clock)(),
            read_clock: startup.clock,
            window: None,
            platform: None,
            preview: None,
            requested_preview: None,
            previous_foreground: None,
            native_hwnd: startup.native_hwnd,
            clipboard_search: ClipboardSearch::new_with_notify(stored.entries, Arc::clone(&notify)),
            root_search: RootSearch::new_with_notify(root_items.clone(), notify),
            root_items,
            applications: startup.initial_applications,
            command_states,
            pending_icons: HashSet::new(),
            runtime: startup.runtime,
        };
        launcher.refresh();
        launcher
    }

    pub(crate) fn apply_event(&mut self, event: AppEvent, tx: &mut Tx) {
        match event {
            AppEvent::ClipboardSnapshot(entries) => {
                let selected = self.selected_clip().map(|entry| entry.id);
                self.clipboard_search.refresh_entries(entries);
                self.collect_clips();
                self.select_clip(selected);
            }
            AppEvent::ApplicationSnapshot(entries) => {
                if std::mem::take(&mut self.applications_loading) {
                    self.status = format!("{} applications indexed", entries.len());
                }
                self.applications = entries;
                self.sync_application_hotkeys();
                self.refresh_root();
            }
            AppEvent::ApplicationIcon { item_id, image } => {
                self.pending_icons.remove(&item_id);
                self.icons.insert(item_id, image);
            }
            AppEvent::IconsResolved { item_ids } => {
                for item_id in &item_ids {
                    self.pending_icons.remove(item_id);
                }
            }
            AppEvent::CommandState { command, state } => {
                self.command_states.insert(command, state);
                self.refresh_root();
            }
            AppEvent::ClipboardPreview { id, preview } => {
                // Answers for entries the selection already left are dropped.
                if self.requested_preview == Some(id) {
                    self.preview = Some((id, preview));
                }
            }
            AppEvent::Files { query, result } => self.on_files(&query, result),
            AppEvent::Snippets(snippets) => self.on_snippets(snippets),
            AppEvent::IgnoredApps(apps) => self.on_ignored_apps(apps),
            AppEvent::UpdateChecked(result) => self.on_update_checked(result),
            AppEvent::ToggleRoot { previous_foreground } => {
                if self.in_front(previous_foreground) {
                    self.hide();
                } else {
                    self.activate_root(previous_foreground, tx);
                }
            }
            AppEvent::ActivateRoot { previous_foreground } => {
                self.activate_root(previous_foreground, tx);
            }
            AppEvent::ActivateView { view, previous_foreground } => {
                if self.state.active_view() == view && self.in_front(previous_foreground) {
                    self.hide();
                } else {
                    if !self.drafting() {
                        self.open_view(view, ViewOrigin::DirectHotkey);
                    }
                    self.show(previous_foreground, tx);
                }
            }
            AppEvent::Hide => self.hide(),
            AppEvent::Quit => tx.quit(),
            AppEvent::Status(status) => self.status = status,
        }
    }

    /// Whether the launcher is what the user is looking at, so its shortcut should close it.
    /// Behind another window, the shortcut brings it to the front instead.
    fn in_front(&self, previous_foreground: Option<isize>) -> bool {
        previous_foreground.is_none() && self.window.as_ref().is_some_and(AppHandle::is_visible)
    }

    fn activate_root(&mut self, previous_foreground: Option<isize>, tx: &mut Tx) {
        if !self.drafting() {
            if self.state.active_view() != LauncherViewId::RootSearch {
                "Ready".clone_into(&mut self.status);
            }
            self.state.reset_for_root_show();
            self.state.dispatch(LauncherCommand::SetQuery(String::new()), 0, 0);
        }
        self.show(previous_foreground, tx);
    }

    /// Go to the view of a command, which gives the footer its name.
    fn open_view(&mut self, view: LauncherViewId, origin: ViewOrigin) {
        self.state.open_view(view, origin);
        self.filter = ClipFilter::All;
        let command =
            BUILTIN_COMMANDS.iter().find(|command| command.target == CommandTarget::View(view));
        command.map_or("Ready", |command| command.name).clone_into(&mut self.status);
    }

    fn show(&mut self, previous_foreground: Option<isize>, tx: &mut Tx) {
        if previous_foreground.is_some() {
            self.previous_foreground = previous_foreground;
        }
        self.recording_hotkey = None;
        if !self.drafting() {
            self.editing = None;
            self.sync_input();
            self.refresh();
        }
        self.check_for_update_when_due();
        if let Some(window) = &self.window {
            // Creates the window again: a hidden launcher has none.
            window.open();
        }
        let activated = Instant::now();
        tx.after_presented(move |_: &mut Self, outcome, _| {
            eprintln!(
                "[perf] activation_to_first_frame_ms={:.3} {outcome:?}",
                activated.elapsed().as_secs_f64() * 1_000.0
            );
        });
        tx.focus(QUERY, false);
    }

    pub(crate) fn hide(&mut self) {
        self.recording_hotkey = None;
        if !self.drafting() {
            self.editing = None;
        }
        self.confirming = None;
        self.release_preview();
        self.release_files();
        if let Some(window) = &self.window {
            // Closing instead of hiding frees the window's memory. Opening it again takes a moment
            // more, but the launcher spends most of its life out of sight.
            window.close();
        }
    }

    /// Free the decoded preview; it is loaded again when it is needed.
    pub(crate) fn release_preview(&mut self) {
        self.preview = None;
        self.requested_preview = None;
    }

    /// New search matches arrived from the search threads. Returns whether to redraw.
    pub(crate) fn on_matches(&mut self) -> bool {
        let clips = self.clipboard_search.tick(0);
        let root = self.root_search.tick(0);
        if clips {
            self.collect_clips();
        }
        if root {
            self.collect_root();
        }
        clips || root
    }

    fn sync_input(&mut self) {
        self.input = TextEdit::new(self.state.query());
        self.input.focused = true;
    }

    fn refresh(&mut self) {
        let view = self.state.active_view();
        if view != LauncherViewId::SearchFiles {
            self.release_files();
        }
        match view {
            LauncherViewId::RootSearch => self.refresh_root(),
            LauncherViewId::ClipboardHistory => self.refresh_clips(),
            LauncherViewId::SearchFiles => self.refresh_files(),
            LauncherViewId::Settings => self.refresh_settings(),
            LauncherViewId::Snippets => self.refresh_snippets(),
        }
    }

    fn refresh_clips(&mut self) {
        self.clipboard_search.set_query(self.state.query());
        let _ = self.clipboard_search.tick(0);
        self.collect_clips();
    }

    fn collect_clips(&mut self) {
        self.clock = (self.read_clock)();
        self.clips = self.clipboard_search.results_for(self.filter, CLIPBOARD_RESULT_LIMIT);
        // Search results are ranked by match, so headings only make sense without a query.
        let sectioned = self.state.query().is_empty();
        let mut current = None;
        self.clip_rows.clear();
        for (index, entry) in self.clips.iter().enumerate() {
            let section = self.clock.section(entry);
            if sectioned && current != Some(section) {
                current = Some(section);
                self.clip_rows.push(ClipRow::Section(section));
            }
            self.clip_rows.push(ClipRow::Entry(index));
        }
        if self.state.active_view() == LauncherViewId::ClipboardHistory {
            self.state.clamp_result_selection(self.clips.len());
            self.request_preview();
        }
    }

    /// Keep the same entry selected when the list around it changed.
    fn select_clip(&mut self, id: Option<i64>) {
        if self.state.active_view() == LauncherViewId::ClipboardHistory
            && let Some(id) = id
            && let Some(index) = self.clips.iter().position(|entry| entry.id == id)
        {
            self.state.select_result(index, self.clips.len());
            self.request_preview();
        }
    }

    fn refresh_root(&mut self) {
        let items = root_items(&self.applications, &self.command_states);
        if items != self.root_items {
            self.root_search.replace_items(items.clone());
            self.root_items = items;
        }
        if self.state.active_view() == LauncherViewId::RootSearch {
            self.root_search.set_query(self.state.query());
        }
        let _ = self.root_search.tick(0);
        self.collect_root();
    }

    fn collect_root(&mut self) {
        self.root_results = self.root_search.results(ROOT_RESULT_LIMIT);
        if self.state.active_view() == LauncherViewId::RootSearch {
            let engine = self.settings.stored.search_engine;
            self.root_results.extend(web_items(self.state.query(), engine));
        }
        if self.state.active_view() == LauncherViewId::RootSearch {
            self.state.clamp_result_selection(self.root_results.len());
            self.request_icons();
        }
    }

    /// Request icons for the first rows plus a window around the selection.
    fn request_icons(&mut self) {
        let selected = self.state.selected_result();
        let mut requests = Vec::new();
        for (index, item) in self.root_results.iter().enumerate() {
            let near = (selected.saturating_sub(PAGE_ROWS)..selected + PAGE_ROWS).contains(&index);
            if !(near || index < ICON_PREFETCH) || self.icons.touch(&item.key.id) {
                continue;
            }
            let Some(entry) = self.application(&item.key) else {
                continue;
            };
            if !self.pending_icons.contains(&entry.item_id) {
                requests.push(entry.item_id.clone());
            }
        }
        self.pending_icons.extend(requests.iter().cloned());
        self.runtime.applications.request_icons(requests);
    }

    /// Ask for the selected entry's full content when the list does not hold it.
    fn request_preview(&mut self) {
        let wanted = self
            .selected_clip()
            .filter(|entry| entry.image.is_some() || entry.is_truncated())
            .map(|entry| entry.id);
        if wanted == self.requested_preview {
            return;
        }
        self.preview = None;
        self.requested_preview = wanted;
        if let Some(id) = wanted {
            self.runtime.worker.load_preview(id, PREVIEW_BOUNDS);
        }
    }

    /// Loaded content of an entry, when it needed loading and is ready.
    pub(crate) fn preview_of(&self, id: i64) -> Option<&ClipPreview> {
        self.preview.as_ref().filter(|(loaded, _)| *loaded == id).map(|(_, preview)| preview)
    }

    fn sync_application_hotkeys(&mut self) {
        let Some(platform) = &mut self.platform else {
            return;
        };
        let desired: Vec<LoadedApplicationHotkey> = self
            .applications
            .iter()
            .filter_map(|entry| {
                Some(LoadedApplicationHotkey {
                    item_id: entry.item_id.clone(),
                    target: entry.launch_target(),
                    hotkey: entry.hotkey.clone()?,
                })
            })
            .collect();
        platform.sync_application_hotkeys(&desired);
    }

    const fn visible_count(&self) -> usize {
        match self.state.active_view() {
            LauncherViewId::RootSearch => self.root_results.len(),
            LauncherViewId::ClipboardHistory => self.clips.len(),
            LauncherViewId::SearchFiles => self.files.entries.len(),
            LauncherViewId::Settings => self.settings.rows.len(),
            LauncherViewId::Snippets => self.snippets.shown.len(),
        }
    }

    pub(crate) fn selected_root(&self) -> Option<&RootItem> {
        self.root_results.get(self.state.selected_result())
    }

    pub(crate) fn selected_clip(&self) -> Option<&Arc<ClipboardEntry>> {
        if self.state.active_view() != LauncherViewId::ClipboardHistory {
            return None;
        }
        self.clips.get(self.state.selected_result())
    }

    pub(crate) fn application(&self, key: &RootItemKey) -> Option<&ApplicationEntry> {
        (key.kind == RootItemKind::Application)
            .then(|| self.applications.iter().find(|entry| entry.item_id == key.id))
            .flatten()
    }

    pub(crate) fn hotkey_label(&self, key: &RootItemKey) -> Option<&str> {
        let hotkey = match key.kind {
            RootItemKind::BuiltInCommand => {
                self.command_states.get(&command_for_key(key)?)?.hotkey.as_ref()
            }
            RootItemKind::Application => self.application(key)?.hotkey.as_ref(),
            RootItemKind::WebPage => None,
        };
        hotkey.map(|hotkey| hotkey.display.as_str())
    }

    pub(crate) fn root_actions(&self, item: &RootItem) -> Vec<RootItemAction> {
        root_item_actions(
            item.key.kind,
            RootItemTraits {
                has_alias: item.alias.is_some(),
                has_hotkey: self.hotkey_label(&item.key).is_some(),
                supports_administrator_actions: self
                    .application(&item.key)
                    .is_some_and(ApplicationEntry::supports_administrator_actions),
            },
        )
    }

    fn action_count(&self) -> usize {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                self.selected_root().map_or(0, |item| self.root_actions(item).len())
            }
            LauncherViewId::ClipboardHistory => {
                self.selected_clip().map_or(0, |entry| clip_actions(clip_traits(entry)).len())
            }
            LauncherViewId::SearchFiles => {
                self.selected_file().map_or(0, |_| FileAction::ALL.len())
            }
            LauncherViewId::Settings => {
                self.selected_setting().map_or(0, |row| self.setting_actions(row).len())
            }
            LauncherViewId::Snippets => {
                self.selected_snippet().map_or(0, |_| SnippetAction::ALL.len())
            }
        }
    }

    fn dispatch(&mut self, command: LauncherCommand) -> LauncherEffect {
        let selected = self.state.selected_result();
        let effect = self.state.dispatch(command, self.visible_count(), self.action_count());
        match effect {
            LauncherEffect::None => {
                if self.state.selected_result() != selected {
                    self.on_selection();
                }
            }
            LauncherEffect::ClearQuery | LauncherEffect::ViewChanged(_) => {
                if matches!(effect, LauncherEffect::ViewChanged(_)) {
                    "Ready".clone_into(&mut self.status);
                }
                self.release_preview();
                self.sync_input();
                self.refresh();
            }
            LauncherEffect::Hide => self.hide(),
            LauncherEffect::ExecutePrimary { result_index } => self.execute(result_index),
            LauncherEffect::ExecuteAction { action_index, .. } => {
                self.execute_action(action_index);
            }
        }
        effect
    }

    /// The search field changed.
    pub(crate) fn on_query(&mut self) {
        if self.editing.is_some() {
            return;
        }
        self.confirming = None;
        self.dispatch(LauncherCommand::SetQuery(self.input.text.clone()));
        self.refresh();
    }

    pub(crate) fn set_filter(&mut self, filter: ClipFilter) {
        self.filter = filter;
        self.state.close_actions();
        self.state.select_result(0, 0);
        self.refresh_clips();
    }

    /// A click selects a row; clicking the selected row runs it.
    pub(crate) fn click_result(&mut self, index: usize) {
        self.state.close_actions();
        if index == self.state.selected_result() {
            self.dispatch(LauncherCommand::Execute);
        } else {
            self.state.select_result(index, self.visible_count());
            self.on_selection();
        }
    }

    /// Load what the newly selected row and its neighbours show.
    fn on_selection(&mut self) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => self.request_icons(),
            LauncherViewId::ClipboardHistory => self.request_preview(),
            LauncherViewId::SearchFiles | LauncherViewId::Settings | LauncherViewId::Snippets => {}
        }
    }

    pub(crate) fn toggle_actions(&mut self) {
        if self.recording_hotkey.is_some() || self.editing.is_some() {
            return;
        }
        self.confirming = None;
        if self.state.mode() == LauncherMode::Actions {
            self.state.close_actions();
        } else {
            self.dispatch(LauncherCommand::OpenActions);
        }
    }
}

fn root_items(
    applications: &[ApplicationEntry],
    command_states: &HashMap<CommandId, CommandState>,
) -> Vec<RootItem> {
    let mut items = Vec::with_capacity(applications.len() + BUILTIN_COMMANDS.len());
    for command in &BUILTIN_COMMANDS {
        let state = command_states.get(&command.id);
        let mut terms = vec!["EskaisRun".to_owned(), "command".to_owned()];
        if matches!(command.target, CommandTarget::Capture(_)) {
            terms.push("capture".to_owned());
        }
        if command.id == CommandId::CaptureText {
            terms.push("OCR".to_owned());
        }
        items.push(RootItem {
            key: RootItemKey::new(RootItemKind::BuiltInCommand, command.id.as_str()),
            title: command.name.to_owned(),
            subtitle: Some("EskaisRun Command".to_owned()),
            terms,
            alias: state.and_then(|state| state.alias.clone()),
            use_count: state.map_or(0, |state| state.use_count),
            last_used_at: state.map_or(0, |state| state.last_used_at),
        });
    }
    for application in applications {
        let mut terms = vec!["application".to_owned()];
        if application.packaging == ApplicationPackaging::Packaged {
            terms.push("store".to_owned());
            terms.push("packaged".to_owned());
        }
        items.push(RootItem {
            key: RootItemKey::new(RootItemKind::Application, application.item_id.clone()),
            title: application.name.clone(),
            subtitle: application.subtitle.clone(),
            terms,
            alias: application.alias.clone(),
            use_count: application.use_count,
            last_used_at: application.last_used_at,
        });
    }
    items
}

/// The web comes after every application and command. `Up` goes straight to it.
fn web_items(query: &str, engine: SearchEngine) -> impl Iterator<Item = RootItem> {
    web_pages(query, engine).into_iter().map(|page| RootItem {
        key: RootItemKey::new(RootItemKind::WebPage, page.url),
        title: page.title,
        subtitle: None,
        terms: Vec::new(),
        alias: None,
        use_count: 0,
        last_used_at: 0,
    })
}

pub(crate) const fn clip_traits(entry: &ClipboardEntry) -> ClipTraits {
    ClipTraits {
        pinned: entry.pinned,
        content: match (&entry.image, &entry.image_text) {
            (None, _) => ClipContent::Text,
            (Some(_), Some(found)) if !found.is_empty() => ClipContent::ImageWithText,
            (Some(_), _) => ClipContent::Image,
        },
        has_source: entry.source_app.is_some(),
    }
}

pub(crate) fn command_for_key(key: &RootItemKey) -> Option<CommandId> {
    if key.kind != RootItemKind::BuiltInCommand {
        return None;
    }
    BUILTIN_COMMANDS.iter().find(|command| command.id.as_str() == key.id).map(|command| command.id)
}

#[cfg(test)]
#[path = "launcher_tests.rs"]
mod tests;
