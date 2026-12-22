//! Launcher state: what the window shows and how it reacts to keys and events.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
    },
    time::Instant,
};

use eskaisrun_core::{
    BUILTIN_COMMANDS, CommandId, CommandTarget, LauncherCommand, LauncherEffect, LauncherMode,
    LauncherState, LauncherViewId, RootConfigAction, RootItemAction, RootItemKey, RootItemKind,
    ViewOrigin,
    clipboard::{ClipAction, ClipFilter, ClipSection, clip_actions},
    root_item_actions,
};
use eskaisrun_platform::windows::local_offset_millis;
use eskaisrun_providers::{
    applications::{ApplicationEntry, ApplicationPackaging},
    clipboard::{ClipboardEntry, ClipboardSearch, CommandState, epoch_millis},
    root_search::{RootItem, RootSearch},
};
use rune::{AppHandle, Key, KeyEvent, Pixels, TextEdit, Tx};

use crate::{
    runtime::{
        AppEvent, ClipPreview, IconRequestSpec, ItemLaunch, LoadedApplicationHotkey,
        PlatformRuntime, UiRuntime, launch_target, launch_target_as_administrator,
        reveal_in_explorer,
    },
    text::{Clock, shortcut_from_key},
};

/// Element key of the search field.
pub const QUERY: &str = "query";
const CLIPBOARD_RESULT_LIMIT: usize = 500;
const ROOT_RESULT_LIMIT: usize = 100;
const ICON_CACHE_CAPACITY: usize = 48;
const ICON_PREFETCH: usize = 32;
const PAGE_ROWS: usize = 8;
/// Image previews are decoded at most this large: the pane at 200% scaling.
const PREVIEW_BOUNDS: (u32, u32) = (880, 640);

/// Small LRU cache for decoded application icons.
pub struct IconCache {
    entries: HashMap<String, Pixels>,
    order: VecDeque<String>,
    capacity: usize,
}

impl IconCache {
    fn new(capacity: usize) -> Self {
        Self { entries: HashMap::new(), order: VecDeque::new(), capacity }
    }

    pub fn get(&self, item_id: &str) -> Option<&Pixels> {
        self.entries.get(item_id)
    }

    /// Mark an icon as recently used. Returns whether it is cached.
    fn touch(&mut self, item_id: &str) -> bool {
        if !self.entries.contains_key(item_id) {
            return false;
        }
        self.order.retain(|current| current != item_id);
        self.order.push_back(item_id.to_owned());
        true
    }

    fn insert(&mut self, item_id: String, image: Pixels) {
        self.order.retain(|current| current != &item_id);
        self.entries.insert(item_id.clone(), image);
        self.order.push_back(item_id);
        while self.entries.len() > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            }
        }
    }
}

/// One row of the Clipboard History list. Entries are indexes into `clips`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipRow {
    Section(ClipSection),
    Entry(usize),
}

/// What the search field is being used for instead of searching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Editing {
    Alias(RootItemKey),
    ClipLabel(i64),
}

pub struct LauncherStartup {
    pub initial_clipboard: Vec<ClipboardEntry>,
    pub initial_applications: Vec<ApplicationEntry>,
    pub command_states: Vec<(CommandId, CommandState)>,
    pub runtime: UiRuntime,
    pub native_hwnd: Arc<AtomicIsize>,
    /// Called from search threads when more matches are ready.
    pub search_notify: Arc<dyn Fn() + Send + Sync>,
}

pub struct Launcher {
    pub input: TextEdit,
    pub state: LauncherState,
    pub status: String,
    pub clips: Vec<Arc<ClipboardEntry>>,
    pub clip_rows: Vec<ClipRow>,
    pub filter: ClipFilter,
    pub root_results: Vec<RootItem>,
    pub applications_loading: bool,
    pub icons: IconCache,
    pub recording_hotkey: Option<RootItemKey>,
    pub editing: Option<Editing>,
    pub confirm_clear: bool,
    pub clock: Clock,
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
    pub fn new(startup: LauncherStartup) -> Self {
        let command_states = startup.command_states.into_iter().collect();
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
            applications_loading: startup.initial_applications.is_empty(),
            icons: IconCache::new(ICON_CACHE_CAPACITY),
            recording_hotkey: None,
            editing: None,
            confirm_clear: false,
            clock: Clock::default(),
            window: None,
            platform: None,
            preview: None,
            requested_preview: None,
            previous_foreground: None,
            native_hwnd: startup.native_hwnd,
            clipboard_search: ClipboardSearch::new_with_notify(
                startup.initial_clipboard,
                Arc::clone(&notify),
            ),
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

    pub fn apply_event(&mut self, event: AppEvent, tx: &mut Tx) {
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
            AppEvent::ToggleRoot { previous_foreground } => {
                if self.window.as_ref().is_some_and(AppHandle::is_visible) {
                    self.hide();
                } else {
                    self.activate_root(previous_foreground, tx);
                }
            }
            AppEvent::ActivateRoot { previous_foreground } => {
                self.activate_root(previous_foreground, tx);
            }
            AppEvent::ActivateView { view, previous_foreground } => {
                self.state.open_view(view, ViewOrigin::DirectHotkey);
                self.filter = ClipFilter::All;
                self.show(previous_foreground, tx);
            }
            AppEvent::Hide => self.hide(),
            AppEvent::Quit => tx.quit(),
            AppEvent::Status(status) => self.status = status,
        }
    }

    fn activate_root(&mut self, previous_foreground: Option<isize>, tx: &mut Tx) {
        self.state.reset_for_root_show();
        self.state.dispatch(LauncherCommand::SetQuery(String::new()), 0, 0);
        self.show(previous_foreground, tx);
    }

    fn show(&mut self, previous_foreground: Option<isize>, tx: &mut Tx) {
        if previous_foreground.is_some() {
            self.previous_foreground = previous_foreground;
        }
        self.recording_hotkey = None;
        self.editing = None;
        self.sync_input();
        self.refresh();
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

    pub fn hide(&mut self) {
        self.recording_hotkey = None;
        self.editing = None;
        self.confirm_clear = false;
        self.release_preview();
        if let Some(window) = &self.window {
            // Closing instead of hiding frees the window's memory. Opening it again takes a moment
            // more, but the launcher spends most of its life out of sight.
            window.close();
        }
    }

    /// Free the decoded preview; it is loaded again when it is needed.
    pub fn release_preview(&mut self) {
        self.preview = None;
        self.requested_preview = None;
    }

    /// New search matches arrived from the search threads. Returns whether to redraw.
    pub fn on_matches(&mut self) -> bool {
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
        match self.state.active_view() {
            LauncherViewId::RootSearch => self.refresh_root(),
            LauncherViewId::ClipboardHistory => self.refresh_clips(),
        }
    }

    fn refresh_clips(&mut self) {
        self.clipboard_search.set_query(self.state.query());
        let _ = self.clipboard_search.tick(0);
        self.collect_clips();
    }

    fn collect_clips(&mut self) {
        self.clock = Clock { now: epoch_millis(), offset: local_offset_millis() };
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
                requests.push(IconRequestSpec {
                    item_id: entry.item_id.clone(),
                    target: entry.launch_target(),
                });
            }
        }
        self.pending_icons.extend(requests.iter().map(|request| request.item_id.clone()));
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
    pub fn preview_of(&self, id: i64) -> Option<&ClipPreview> {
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

    fn visible_count(&self) -> usize {
        match self.state.active_view() {
            LauncherViewId::RootSearch => self.root_results.len(),
            LauncherViewId::ClipboardHistory => self.clips.len(),
        }
    }

    pub fn selected_root(&self) -> Option<&RootItem> {
        self.root_results.get(self.state.selected_result())
    }

    pub fn selected_clip(&self) -> Option<&Arc<ClipboardEntry>> {
        if self.state.active_view() != LauncherViewId::ClipboardHistory {
            return None;
        }
        self.clips.get(self.state.selected_result())
    }

    pub fn application(&self, key: &RootItemKey) -> Option<&ApplicationEntry> {
        (key.kind == RootItemKind::Application)
            .then(|| self.applications.iter().find(|entry| entry.item_id == key.id))
            .flatten()
    }

    pub fn hotkey_label(&self, key: &RootItemKey) -> Option<&str> {
        let hotkey = match key.kind {
            RootItemKind::BuiltInCommand => {
                self.command_states.get(&command_for_key(key)?)?.hotkey.as_ref()
            }
            RootItemKind::Application => self.application(key)?.hotkey.as_ref(),
        };
        hotkey.map(|hotkey| hotkey.display.as_str())
    }

    pub fn root_actions(&self, item: &RootItem) -> Vec<RootItemAction> {
        root_item_actions(
            item.key.kind,
            item.alias.is_some(),
            self.hotkey_label(&item.key).is_some(),
            self.application(&item.key)
                .is_some_and(ApplicationEntry::supports_administrator_actions),
        )
    }

    fn action_count(&self) -> usize {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                self.selected_root().map_or(0, |item| self.root_actions(item).len())
            }
            LauncherViewId::ClipboardHistory => {
                self.selected_clip().map_or(0, |entry| clip_actions(entry.pinned).len())
            }
        }
    }

    fn dispatch(&mut self, command: LauncherCommand) -> LauncherEffect {
        let selected = self.state.selected_result();
        let view = self.state.active_view();
        let effect = self.state.dispatch(command, self.visible_count(), self.action_count());
        match effect {
            LauncherEffect::None => {
                if self.state.selected_result() != selected {
                    match view {
                        LauncherViewId::RootSearch => self.request_icons(),
                        LauncherViewId::ClipboardHistory => self.request_preview(),
                    }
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
    pub fn on_query(&mut self) {
        if self.editing.is_some() {
            return;
        }
        self.confirm_clear = false;
        self.dispatch(LauncherCommand::SetQuery(self.input.text.clone()));
        self.refresh();
    }

    pub fn set_filter(&mut self, filter: ClipFilter) {
        self.filter = filter;
        self.state.close_actions();
        self.state.select_result(0, 0);
        self.refresh_clips();
    }

    /// A click selects a row; clicking the selected row runs it.
    pub fn click_result(&mut self, index: usize) {
        self.state.close_actions();
        if index == self.state.selected_result() {
            self.dispatch(LauncherCommand::Execute);
        } else {
            self.state.select_result(index, self.visible_count());
            match self.state.active_view() {
                LauncherViewId::RootSearch => self.request_icons(),
                LauncherViewId::ClipboardHistory => self.request_preview(),
            }
        }
    }

    pub fn toggle_actions(&mut self) {
        if self.recording_hotkey.is_some() || self.editing.is_some() {
            return;
        }
        self.confirm_clear = false;
        if self.state.mode() == LauncherMode::Actions {
            self.state.close_actions();
        } else {
            self.dispatch(LauncherCommand::OpenActions);
        }
    }

    fn execute(&mut self, index: usize) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                if let Some(item) = self.root_results.get(index).cloned() {
                    self.open_root_item(&item);
                }
            }
            LauncherViewId::ClipboardHistory => self.run_clip_action(ClipAction::Paste),
        }
    }

    pub fn execute_action(&mut self, index: usize) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                let Some(item) = self.selected_root().cloned() else {
                    return;
                };
                if let Some(action) = self.root_actions(&item).get(index).copied() {
                    self.run_root_action(&item, action);
                }
            }
            LauncherViewId::ClipboardHistory => {
                let Some(pinned) = self.selected_clip().map(|entry| entry.pinned) else {
                    return;
                };
                if let Some(action) = clip_actions(pinned).get(index).copied() {
                    self.run_clip_action(action);
                }
            }
        }
    }

    fn open_root_item(&mut self, item: &RootItem) {
        if item.key.kind == RootItemKind::Application {
            self.launch_application(item, false);
            return;
        }
        let Some(command) =
            BUILTIN_COMMANDS.iter().find(|command| command.id.as_str() == item.key.id)
        else {
            return;
        };
        let CommandTarget::View(view) = command.target;
        self.state.open_view(view, ViewOrigin::RootSearch);
        self.runtime.worker.record_command_use(command.id);
        self.filter = ClipFilter::All;
        self.sync_input();
        self.refresh();
        command.name.clone_into(&mut self.status);
    }

    fn run_root_action(&mut self, item: &RootItem, action: RootItemAction) {
        self.state.close_actions();
        match action {
            RootItemAction::Open => self.open_root_item(item),
            RootItemAction::RunAsAdministrator => self.launch_application(item, true),
            RootItemAction::ShowInExplorer => {
                let path =
                    self.application(&item.key).and_then(|entry| entry.executable_path.clone());
                if let Some(path) = path {
                    self.status = match reveal_in_explorer(&path) {
                        Ok(()) => "Shown in Explorer".to_owned(),
                        Err(error) => error,
                    };
                }
            }
            RootItemAction::Configure(RootConfigAction::SetHotkey) => {
                self.recording_hotkey = Some(item.key.clone());
                "Press the new global shortcut · Esc cancels".clone_into(&mut self.status);
            }
            RootItemAction::Configure(RootConfigAction::ClearHotkey) => {
                self.clear_hotkey(&item.key);
            }
            RootItemAction::Configure(RootConfigAction::SetAlias) => {
                let alias = item.alias.clone().unwrap_or_default();
                self.edit(Editing::Alias(item.key.clone()), &alias);
            }
            RootItemAction::Configure(RootConfigAction::ClearAlias) => {
                self.save_alias(&item.key, None);
            }
        }
    }

    fn launch_application(&mut self, item: &RootItem, as_administrator: bool) {
        let Some(entry) = self.application(&item.key) else {
            "Application is no longer indexed".clone_into(&mut self.status);
            return;
        };
        let (id, name) = (entry.item_id.clone(), entry.name.clone());
        let target = entry.launch_target();
        let result = if as_administrator {
            entry.executable_path.as_ref().map_or_else(
                || Err("This application does not support elevation".to_owned()),
                |path| launch_target_as_administrator(&target, path),
            )
        } else {
            launch_target(&target)
        };

        match result {
            Ok(()) => {
                self.runtime.applications.record_use(id);
                self.hide();
                self.status = format!("Opened · {name}");
            }
            Err(error) => self.status = format!("Could not open {name}: {error}"),
        }
    }

    pub fn run_clip_action(&mut self, action: ClipAction) {
        let Some(entry) = self.selected_clip().cloned() else {
            return;
        };
        if action == ClipAction::ClearUnpinned && !self.confirm_clear {
            self.confirm_clear = true;
            "Press Enter again to delete everything that is not pinned"
                .clone_into(&mut self.status);
            return;
        }
        self.confirm_clear = false;
        self.state.close_actions();

        let worker = self.runtime.worker.clone();
        match action {
            ClipAction::Paste => {
                let Some(target) = self.previous_foreground else {
                    worker.copy(entry.id);
                    "Copied · there is no previous application to paste into"
                        .clone_into(&mut self.status);
                    return;
                };
                self.hide();
                worker.paste(entry.id, self.native_hwnd.load(Ordering::Acquire), target);
                "Ready".clone_into(&mut self.status);
            }
            ClipAction::Copy => worker.copy(entry.id),
            ClipAction::TogglePin => {
                worker.toggle_pin(entry.id);
                if entry.pinned { "Unpinned" } else { "Pinned" }.clone_into(&mut self.status);
            }
            ClipAction::SetLabel => {
                let label = entry.label.clone().unwrap_or_default();
                self.edit(Editing::ClipLabel(entry.id), &label);
            }
            ClipAction::MovePinUp | ClipAction::MovePinDown => {
                if entry.pinned {
                    worker.move_pin(entry.id, action == ClipAction::MovePinUp);
                }
            }
            ClipAction::Delete => {
                worker.delete(entry.id);
                "Deleted".clone_into(&mut self.status);
            }
            ClipAction::ClearUnpinned => worker.clear_unpinned(),
        }
    }

    /// Borrow the search field to type an alias or a label.
    fn edit(&mut self, editing: Editing, value: &str) {
        self.editing = Some(editing);
        self.input = TextEdit::new(value);
        self.input.focused = true;
        "Enter saves · empty removes it · Esc cancels".clone_into(&mut self.status);
    }

    fn commit_edit(&mut self) {
        let value = self.input.text.trim().to_owned();
        let value = (!value.is_empty()).then_some(value);
        match self.editing.take() {
            Some(Editing::Alias(key)) => self.save_alias(&key, value),
            Some(Editing::ClipLabel(id)) => {
                self.status = value
                    .as_ref()
                    .map_or_else(|| "Label removed".to_owned(), |label| format!("Label · {label}"));
                self.runtime.worker.set_label(id, value);
            }
            None => {}
        }
        self.sync_input();
    }

    fn save_alias(&mut self, key: &RootItemKey, alias: Option<String>) {
        self.status = alias
            .as_ref()
            .map_or_else(|| "Alias cleared".to_owned(), |alias| format!("Alias · {alias}"));
        match command_for_key(key) {
            Some(command) => self.runtime.worker.save_alias(command, alias),
            None => self.runtime.applications.set_alias(key.id.clone(), alias),
        }
    }

    fn clear_hotkey(&mut self, key: &RootItemKey) {
        let Some(platform) = &mut self.platform else {
            return;
        };
        match platform.clear_item_hotkey(key) {
            Ok(()) => {
                if let Some(command) = command_for_key(key) {
                    self.command_states.entry(command).or_default().hotkey = None;
                }
                "Shortcut cleared".clone_into(&mut self.status);
            }
            Err(error) => self.status = format!("Could not clear shortcut: {error}"),
        }
    }

    fn record_hotkey(&mut self, key: &RootItemKey, ev: &KeyEvent, tx: &Tx) {
        let hotkey = tx
            .physical_key()
            .and_then(|physical| shortcut_from_key(physical, tx.key_base(), ev.mods));
        let Some(hotkey) = hotkey else {
            "Use at least one modifier plus another key".clone_into(&mut self.status);
            return;
        };
        let launch = match command_for_key(key) {
            Some(command) => Some(ItemLaunch::Command(command)),
            None => {
                self.application(key).map(|entry| ItemLaunch::Application(entry.launch_target()))
            }
        };
        let (Some(launch), Some(platform)) = (launch, &mut self.platform) else {
            "Application is no longer indexed".clone_into(&mut self.status);
            return;
        };
        match platform.set_item_hotkey(key, hotkey.clone(), &launch) {
            Ok(()) => {
                self.status = format!("Shortcut · {}", hotkey.display);
                if let Some(command) = command_for_key(key) {
                    self.command_states.entry(command).or_default().hotkey = Some(hotkey);
                }
                self.recording_hotkey = None;
            }
            Err(error) => self.status = format!("Shortcut unavailable: {error}"),
        }
    }

    fn cancel(&mut self) {
        if self.recording_hotkey.take().is_some() {
            "Shortcut recording cancelled".clone_into(&mut self.status);
        } else if self.editing.take().is_some() {
            "Editing cancelled".clone_into(&mut self.status);
            self.sync_input();
        } else {
            self.confirm_clear = false;
            self.dispatch(LauncherCommand::Escape);
        }
    }

    /// Window-wide keys, seen before the search field. Returns whether the key was used.
    pub fn on_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if ev.key == Key::Escape {
            self.cancel();
            return true;
        }
        if let Some(key) = self.recording_hotkey.clone() {
            self.record_hotkey(&key, ev, tx);
            return true;
        }
        if self.editing.is_some() {
            if ev.key == Key::Enter {
                self.commit_edit();
                return true;
            }
            return ev.key == Key::Tab;
        }

        let mods = ev.mods;
        let plain = !(mods.cmd || mods.alt || mods.shift || mods.logo);
        let clipboard = self.state.active_view() == LauncherViewId::ClipboardHistory;
        match &ev.key {
            Key::Tab => self.toggle_actions(),
            Key::Enter if mods.cmd && !clipboard => {
                self.run_shortcut(RootItemAction::RunAsAdministrator);
            }
            Key::Enter => {
                self.dispatch(LauncherCommand::Execute);
            }
            Key::Up if clipboard && mods.cmd && mods.shift => {
                self.run_clip_action(ClipAction::MovePinUp);
            }
            Key::Down if clipboard && mods.cmd && mods.shift => {
                self.run_clip_action(ClipAction::MovePinDown);
            }
            Key::Up => self.step(LauncherCommand::SelectPrevious),
            Key::Down => self.step(LauncherCommand::SelectNext),
            Key::PageUp => self.page(false),
            Key::PageDown => self.page(true),
            // Holding the key to erase the query must not also leave the view.
            Key::Backspace if plain && !tx.key_repeat() => {
                return self.dispatch(LauncherCommand::NavigateBack) != LauncherEffect::None;
            }
            Key::Command(letter) if !mods.alt => {
                return self.on_command(letter.to_ascii_lowercase(), mods.shift);
            }
            _ => return false,
        }
        true
    }

    fn on_command(&mut self, letter: char, shift: bool) -> bool {
        let clipboard = self.state.active_view() == LauncherViewId::ClipboardHistory;
        match (letter, shift) {
            ('k', false) => self.toggle_actions(),
            ('f', true) if !clipboard => self.run_shortcut(RootItemAction::ShowInExplorer),
            ('c', false) if clipboard => self.run_clip_action(ClipAction::Copy),
            ('p', false) if clipboard => self.run_clip_action(ClipAction::TogglePin),
            ('l', false) if clipboard => self.run_clip_action(ClipAction::SetLabel),
            ('d', false) if clipboard => self.run_clip_action(ClipAction::Delete),
            ('1'..='6', false) if clipboard => {
                let index = usize::from(u8::try_from(letter).unwrap_or(b'1') - b'1');
                self.set_filter(ClipFilter::ALL[index]);
            }
            _ => return false,
        }
        true
    }

    fn step(&mut self, command: LauncherCommand) {
        self.confirm_clear = false;
        self.dispatch(command);
    }

    fn page(&mut self, down: bool) {
        self.state.close_actions();
        let selected = self.state.selected_result();
        let next = if down { selected + PAGE_ROWS } else { selected.saturating_sub(PAGE_ROWS) };
        self.state.select_result(next, self.visible_count());
        match self.state.active_view() {
            LauncherViewId::RootSearch => self.request_icons(),
            LauncherViewId::ClipboardHistory => self.request_preview(),
        }
    }

    /// Run an application action from its shortcut when the selected item offers it.
    fn run_shortcut(&mut self, action: RootItemAction) {
        if let Some(item) = self.selected_root().cloned()
            && self.root_actions(&item).contains(&action)
        {
            self.run_root_action(&item, action);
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
        items.push(RootItem {
            key: RootItemKey::new(RootItemKind::BuiltInCommand, command.id.as_str()),
            title: command.name.to_owned(),
            subtitle: Some("EskaisRun Command".to_owned()),
            terms: vec!["EskaisRun".to_owned(), "command".to_owned()],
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

pub fn command_for_key(key: &RootItemKey) -> Option<CommandId> {
    if key.kind != RootItemKind::BuiltInCommand {
        return None;
    }
    BUILTIN_COMMANDS.iter().find(|command| command.id.as_str() == key.id).map(|command| command.id)
}

#[cfg(test)]
#[path = "launcher_tests.rs"]
mod tests;
