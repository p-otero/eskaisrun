use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};

use eskaisrun_core::{
    BUILTIN_COMMANDS, CommandId, CommandTarget, LauncherCommand, LauncherEffect, LauncherMode,
    LauncherState, LauncherViewId, RootConfigAction, RootItemAction, RootItemKey, RootItemKind,
    ViewOrigin, root_item_actions,
};
use eskaisrun_providers::{
    applications::{ApplicationEntry, ApplicationPackaging},
    clipboard::{ClipboardEntry, ClipboardSearch, CommandState, StoredCommandHotkey, epoch_millis},
    root_search::{RootItem, RootSearch},
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, StyledExt as _, h_flex,
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement,
    KeyBinding, KeyDownEvent, Keystroke, ParentElement, Render, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, actions, div, img, px,
};
use gpui_kit_assets::IconName;

use crate::runtime::{
    AppEvent, IconRequestSpec, ItemLaunch, PlatformRuntime, UiRuntime, launch_target,
    launch_target_as_administrator, reveal_in_explorer,
};

/// Initial state handed to the launcher by the composition root.
pub struct LauncherStartup {
    pub initial_clipboard: Vec<ClipboardEntry>,
    pub initial_applications: Vec<ApplicationEntry>,
    pub command_states: Vec<(CommandId, CommandState)>,
    pub runtime: UiRuntime,
}

#[cfg(target_os = "windows")]
use eskaisrun_platform::windows::{
    hide_window, restore_foreground_and_paste, show_window, write_clipboard_text,
};
#[cfg(target_os = "windows")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const KEY_CONTEXT: &str = "EskaisRun";
/// Shortcuts that open the Action Panel. `Ctrl+K` matches Raycast; `Tab` stays
/// for compatibility. Both bind to the same `ShowActions` action so keyboard and
/// pointer input share one code path.
const ACTION_PANEL_SHORTCUTS: [&str; 2] = ["tab", "ctrl-k"];
const CLIPBOARD_RESULT_LIMIT: usize = 500;
const ROOT_RESULT_LIMIT: usize = 100;
const ICON_SIZE: f32 = 24.0;
const ICON_CACHE_CAPACITY: usize = 48;
const ICON_PREFETCH: usize = 32;
const ICON_DEBOUNCE_MILLIS: u64 = 120;

actions!(eskaisrun, [MoveDown, MoveUp, ShowActions, Cancel, RunAsAdministrator, ShowInExplorer]);

/// Small LRU cache for decoded application icons.
struct IconCache {
    entries: HashMap<String, Arc<RenderImage>>,
    order: VecDeque<String>,
    capacity: usize,
}

impl IconCache {
    fn new(capacity: usize) -> Self {
        Self { entries: HashMap::new(), order: VecDeque::new(), capacity }
    }

    fn peek(&self, item_id: &str) -> Option<Arc<RenderImage>> {
        self.entries.get(item_id).cloned()
    }

    fn contains(&self, item_id: &str) -> bool {
        self.entries.contains_key(item_id)
    }

    fn touch(&mut self, item_id: &str) {
        if !self.entries.contains_key(item_id) {
            return;
        }
        self.order.retain(|current| current != item_id);
        self.order.push_back(item_id.to_owned());
    }

    fn insert(&mut self, item_id: String, image: Arc<RenderImage>) {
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

struct ActionRow {
    label: String,
    shortcut: String,
}

struct ActionPanel {
    title: Option<String>,
    avatar: RowAvatar,
    actions: Vec<ActionRow>,
}

impl ActionPanel {
    fn empty() -> Self {
        Self { title: None, avatar: RowAvatar::Glyph(String::new()), actions: Vec::new() }
    }
}

/// Icon shown in front of a result row: a real application icon, a named icon
/// from the bundled catalog, or a generated letter fallback.
enum RowAvatar {
    Image(Arc<RenderImage>),
    Icon(IconName),
    Glyph(String),
}

pub fn init(cx: &mut App) {
    let mut bindings = vec![
        KeyBinding::new("down", MoveDown, Some(KEY_CONTEXT)),
        KeyBinding::new("up", MoveUp, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-enter", RunAsAdministrator, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-shift-f", ShowInExplorer, Some(KEY_CONTEXT)),
    ];
    bindings.extend(action_panel_key_bindings());
    cx.bind_keys(bindings);
}

fn action_panel_key_bindings() -> impl Iterator<Item = KeyBinding> {
    ACTION_PANEL_SHORTCUTS
        .into_iter()
        .map(|shortcut| KeyBinding::new(shortcut, ShowActions, Some(KEY_CONTEXT)))
}

pub struct LauncherView {
    input: Entity<InputState>,
    state: LauncherState,
    status: SharedString,
    native_hwnd: Option<isize>,
    previous_foreground: Option<isize>,
    clipboard_search: ClipboardSearch,
    clipboard_results: Vec<ClipboardEntry>,
    root_search: RootSearch,
    root_items: Vec<RootItem>,
    root_results: Vec<RootItem>,
    applications: Vec<ApplicationEntry>,
    icons: IconCache,
    pending_icons: HashSet<String>,
    icon_batch: Vec<IconRequestSpec>,
    icon_debounce_scheduled: bool,
    applications_loading: bool,
    command_states: HashMap<CommandId, CommandState>,
    runtime: UiRuntime,
    recording_hotkey: Option<RootItemKey>,
    alias_editing: Option<RootItemKey>,
    startup_started: Instant,
    first_frame_logged: bool,
    _subscriptions: Vec<Subscription>,
}

impl LauncherView {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        native_hwnd_sink: &AtomicIsize,
        startup_started: Instant,
        startup: LauncherStartup,
    ) -> Self {
        let LauncherStartup { initial_clipboard, initial_applications, command_states, runtime } =
            startup;
        let command_states: HashMap<CommandId, CommandState> = command_states.into_iter().collect();
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search EskaisRun…").context_menu(false)
        });

        let subscriptions = vec![cx.subscribe_in(&input, window, {
            let input = input.clone();
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.alias_editing.is_some() {
                        return;
                    }
                    let query = input.read(cx).value().to_string();
                    this.dispatch(LauncherCommand::SetQuery(query), window, cx);
                }
                InputEvent::PressEnter { .. } => {
                    if this.alias_editing.is_some() {
                        this.commit_alias(window, cx);
                    } else {
                        this.dispatch(LauncherCommand::Execute, window, cx);
                    }
                }
                InputEvent::Focus | InputEvent::Blur => {}
            }
        })];

        let native_hwnd = native_hwnd(window);
        if let Some(hwnd) = native_hwnd {
            native_hwnd_sink.store(hwnd, Ordering::Release);
        }

        input.read(cx).focus_handle(cx).focus(window, cx);

        let clipboard_results =
            initial_clipboard.iter().take(CLIPBOARD_RESULT_LIMIT).cloned().collect();
        let (search_notify_tx, search_notify_rx) = async_channel::bounded::<()>(1);
        let search_notify = Arc::new(move || {
            let _ = search_notify_tx.try_send(());
        });
        let mut clipboard_search =
            ClipboardSearch::new_with_notify(initial_clipboard, search_notify);
        let _ = clipboard_search.tick(0);

        let (root_notify_tx, root_notify_rx) = async_channel::bounded::<()>(1);
        let root_notify = Arc::new(move || {
            let _ = root_notify_tx.try_send(());
        });
        let root_items = root_items(&initial_applications, &command_states);
        let mut root_search = RootSearch::new_with_notify(root_items.clone(), root_notify);
        let _ = root_search.tick(0);
        let root_results = root_search.results(ROOT_RESULT_LIMIT);
        let applications_loading = initial_applications.is_empty();
        let events = runtime.events.clone();

        spawn_clipboard_refresh(cx, window, search_notify_rx);
        spawn_root_refresh(cx, window, root_notify_rx);
        spawn_event_pump(cx, window, events);

        let mut view = Self {
            input,
            state: LauncherState::default(),
            status: "Ready".into(),
            native_hwnd,
            previous_foreground: None,
            clipboard_search,
            clipboard_results,
            root_search,
            root_items,
            root_results,
            applications: initial_applications,
            icons: IconCache::new(ICON_CACHE_CAPACITY),
            pending_icons: HashSet::new(),
            icon_batch: Vec::new(),
            icon_debounce_scheduled: false,
            applications_loading,
            command_states,
            runtime,
            recording_hotkey: None,
            alias_editing: None,
            startup_started,
            first_frame_logged: false,
            _subscriptions: subscriptions,
        };
        view.queue_visible_icons(window, cx);
        view
    }

    fn apply_event(&mut self, event: AppEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            AppEvent::ClipboardSnapshot(entries) => {
                self.clipboard_search.replace_entries(entries);
                self.refresh_clipboard_results();
            }
            AppEvent::ApplicationSnapshot(entries) => {
                let first_snapshot = self.applications_loading;
                self.applications_loading = false;
                if first_snapshot {
                    self.status = format!("{} applications indexed", entries.len()).into();
                }
                self.applications = entries;
                self.sync_application_hotkeys(cx);
                self.refresh_root_results(window, cx);
            }
            AppEvent::ApplicationIcon { item_id, image } => {
                let _ = self.pending_icons.remove(&item_id);
                self.icons.insert(item_id, image);
            }
            AppEvent::IconsResolved { item_ids } => {
                for item_id in &item_ids {
                    let _ = self.pending_icons.remove(item_id);
                }
            }
            AppEvent::CommandState { command, state } => {
                let _ = self.command_states.insert(command, state);
                self.refresh_root_results(window, cx);
            }
            AppEvent::ActivateRoot { previous_foreground } => {
                if previous_foreground.is_some() {
                    self.previous_foreground = previous_foreground;
                }
                #[cfg(target_os = "windows")]
                if let Some(hwnd) = self.native_hwnd {
                    show_window(hwnd);
                }
                self.recording_hotkey = None;
                self.alias_editing = None;
                self.state.reset_for_root_show();
                let _ = self.state.dispatch(LauncherCommand::SetQuery(String::new()), 0, 0);
                self.sync_input(window, cx);
                self.refresh_root_results(window, cx);
            }
            AppEvent::ActivateView { view, previous_foreground } => {
                if previous_foreground.is_some() {
                    self.previous_foreground = previous_foreground;
                }
                #[cfg(target_os = "windows")]
                if let Some(hwnd) = self.native_hwnd {
                    show_window(hwnd);
                }
                self.recording_hotkey = None;
                self.alias_editing = None;
                self.state.open_view(view, ViewOrigin::DirectHotkey);
                self.refresh_active_view(window, cx);
                self.sync_input(window, cx);
            }
            AppEvent::Quit => {
                cx.quit();
                return;
            }
            AppEvent::Status(status) => {
                self.status = status.into();
            }
        }

        self.input.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn sync_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.state.query().to_owned();
        self.input.update(cx, |input, cx| {
            input.set_value(&query, window, cx);
        });
    }

    fn refresh_clipboard_results(&mut self) {
        self.clipboard_search.set_query(self.state.query());
        if self.clipboard_search.tick(0) {
            self.clipboard_results = self.clipboard_search.results(CLIPBOARD_RESULT_LIMIT);
        }
        self.state.clamp_result_selection(self.clipboard_results.len());
    }

    fn refresh_root_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = root_items(&self.applications, &self.command_states);
        if items != self.root_items {
            self.root_search.replace_items(items.clone());
            self.root_items = items;
        }
        self.root_search.set_query(self.state.query());
        let _ = self.root_search.tick(0);
        self.root_results = self.root_search.results(ROOT_RESULT_LIMIT);
        self.state.clamp_result_selection(self.root_results.len());
        self.queue_visible_icons(window, cx);
    }

    fn refresh_active_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => self.refresh_root_results(window, cx),
            LauncherViewId::ClipboardHistory => self.refresh_clipboard_results(),
        }
    }

    fn icon_request(&self, index: usize) -> Option<IconRequestSpec> {
        let item = self.root_results.get(index)?;
        if item.key.kind != RootItemKind::Application {
            return None;
        }
        let entry = self.application_entry(&item.key.id)?;
        Some(IconRequestSpec { item_id: entry.item_id.clone(), target: entry.launch_target() })
    }

    /// Request icons for the rows the launcher can currently show, plus a window
    /// around the selection. Requests are debounced and batched so the Shell is
    /// enumerated at most once per batch.
    fn queue_visible_icons(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_view() != LauncherViewId::RootSearch {
            return;
        }

        let mut specs = Vec::new();
        for index in 0..self.root_results.len().min(ICON_PREFETCH) {
            if let Some(spec) = self.icon_request(index) {
                specs.push(spec);
            }
        }
        let selected = self.state.selected_result();
        for index in selected.saturating_sub(4)..(selected + 8).min(self.root_results.len()) {
            if let Some(spec) = self.icon_request(index) {
                specs.push(spec);
            }
        }
        self.request_icons(specs, window, cx);
    }

    fn request_icons(
        &mut self,
        specs: Vec<IconRequestSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for spec in specs {
            if self.icons.contains(&spec.item_id) {
                self.icons.touch(&spec.item_id);
                continue;
            }
            if !self.pending_icons.insert(spec.item_id.clone()) {
                continue;
            }
            self.icon_batch.push(spec);
        }

        if self.icon_batch.is_empty() || self.icon_debounce_scheduled {
            return;
        }
        self.icon_debounce_scheduled = true;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(ICON_DEBOUNCE_MILLIS)).await;
            let _ = this.update_in(cx, |this, _, _| {
                this.icon_debounce_scheduled = false;
                let requests = std::mem::take(&mut this.icon_batch);
                this.runtime.applications.request_icons(requests);
            });
        })
        .detach();
    }

    fn sync_application_hotkeys(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        {
            let desired: Vec<crate::runtime::LoadedApplicationHotkey> = self
                .applications
                .iter()
                .filter_map(|entry| {
                    entry.hotkey.clone().map(|hotkey| crate::runtime::LoadedApplicationHotkey {
                        item_id: entry.item_id.clone(),
                        target: entry.launch_target(),
                        hotkey,
                    })
                })
                .collect();
            cx.global_mut::<PlatformRuntime>().sync_application_hotkeys(&desired);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = cx;
        }
    }

    fn visible_count(&self) -> usize {
        match self.state.active_view() {
            LauncherViewId::RootSearch => self.root_results.len(),
            LauncherViewId::ClipboardHistory => self.clipboard_results.len(),
        }
    }

    fn selected_root_item(&self) -> Option<RootItem> {
        self.root_results.get(self.state.selected_result()).cloned()
    }

    fn selected_clipboard_entry(&self) -> Option<&ClipboardEntry> {
        self.clipboard_results.get(self.state.selected_result())
    }

    fn application_entry(&self, item_id: &str) -> Option<&ApplicationEntry> {
        self.applications.iter().find(|entry| entry.item_id == item_id)
    }

    fn root_actions(&self, item: &RootItem) -> Vec<RootItemAction> {
        let has_hotkey = match item.key.kind {
            RootItemKind::BuiltInCommand => command_for_key(&item.key)
                .and_then(|command| self.command_states.get(&command))
                .is_some_and(|state| state.hotkey.is_some()),
            RootItemKind::Application => {
                self.application_entry(&item.key.id).is_some_and(|entry| entry.hotkey.is_some())
            }
        };
        let supports_administrator_actions = item.key.kind == RootItemKind::Application
            && self
                .application_entry(&item.key.id)
                .is_some_and(ApplicationEntry::supports_administrator_actions);
        root_item_actions(
            item.key.kind,
            item.alias.is_some(),
            has_hotkey,
            supports_administrator_actions,
        )
    }

    fn action_count(&self) -> usize {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                self.selected_root_item().map_or(0, |item| self.root_actions(&item).len())
            }
            LauncherViewId::ClipboardHistory => {
                usize::from(self.selected_clipboard_entry().is_some()) * 3
            }
        }
    }

    fn action_hint_visible(&self) -> bool {
        should_show_action_hint(
            self.state.active_view(),
            self.state.mode(),
            self.root_results.len(),
        )
    }

    fn dispatch(
        &mut self,
        command: LauncherCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> LauncherEffect {
        let result_count = self.visible_count();
        let action_count = self.action_count();
        let effect = self.state.dispatch(command, result_count, action_count);

        match effect {
            LauncherEffect::None => {}
            LauncherEffect::ClearQuery | LauncherEffect::ViewChanged(_) => {
                self.sync_input(window, cx);
            }
            LauncherEffect::Hide => {
                self.recording_hotkey = None;
                self.alias_editing = None;
                #[cfg(target_os = "windows")]
                if let Some(hwnd) = self.native_hwnd {
                    hide_window(hwnd);
                }
            }
            LauncherEffect::ExecutePrimary { result_index } => {
                self.execute_primary(result_index, window, cx);
            }
            LauncherEffect::ExecuteAction { result_index, action_index } => {
                self.execute_action(result_index, action_index, window, cx);
            }
        }

        self.refresh_active_view(window, cx);
        cx.notify();
        effect
    }

    fn execute_primary(
        &mut self,
        result_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                if let Some(item) = self.root_results.get(result_index).cloned() {
                    self.execute_root_item(&item, window, cx);
                }
            }
            LauncherViewId::ClipboardHistory => {
                self.paste_clipboard_entry(result_index);
            }
        }
    }

    fn execute_root_item(&mut self, item: &RootItem, window: &mut Window, cx: &mut Context<Self>) {
        match item.key.kind {
            RootItemKind::BuiltInCommand => self.open_command(item, window, cx),
            RootItemKind::Application => self.launch_application_item(item, false),
        }
    }

    fn open_command(&mut self, item: &RootItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(definition) =
            BUILTIN_COMMANDS.iter().find(|command| command.id.as_str() == item.key.id)
        else {
            return;
        };
        let CommandTarget::View(view) = definition.target;
        self.state.open_view(view, ViewOrigin::RootSearch);
        self.runtime.worker.record_command_use(definition.id);
        self.refresh_clipboard_results();
        self.sync_input(window, cx);
        self.status = definition.name.into();
    }

    fn launch_application_item(&mut self, item: &RootItem, as_administrator: bool) {
        let Some(entry) = self.application_entry(&item.key.id) else {
            self.status = "Application is no longer indexed".into();
            return;
        };
        let name = entry.name.clone();
        let target = entry.launch_target();
        let result = if as_administrator {
            match &entry.executable_path {
                Some(path) => launch_target_as_administrator(&target, path),
                None => Err("This application does not support elevation".to_owned()),
            }
        } else {
            launch_target(&target)
        };

        match result {
            Ok(()) => {
                self.runtime.applications.record_use(entry.item_id.clone());
                #[cfg(target_os = "windows")]
                if let Some(hwnd) = self.native_hwnd {
                    hide_window(hwnd);
                }
                self.status = format!("Opened · {name}").into();
            }
            Err(error) => {
                self.status = format!("Could not open {name}: {error}").into();
            }
        }
    }

    fn execute_action(
        &mut self,
        result_index: usize,
        action_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                let Some(item) = self.root_results.get(result_index).cloned() else {
                    return;
                };
                let Some(action) = self.root_actions(&item).get(action_index).copied() else {
                    return;
                };
                match action {
                    RootItemAction::Open => self.execute_root_item(&item, window, cx),
                    RootItemAction::RunAsAdministrator => {
                        self.launch_application_item(&item, true);
                    }
                    RootItemAction::ShowInExplorer => {
                        let Some(path) = self
                            .application_entry(&item.key.id)
                            .and_then(|entry| entry.executable_path.clone())
                        else {
                            return;
                        };
                        match reveal_in_explorer(&path) {
                            Ok(()) => self.status = "Shown in Explorer".into(),
                            Err(error) => self.status = error.into(),
                        }
                    }
                    RootItemAction::Configure(RootConfigAction::SetHotkey) => {
                        self.begin_hotkey_recording(item.key.clone(), window, cx);
                    }
                    RootItemAction::Configure(RootConfigAction::ClearHotkey) => {
                        self.clear_item_hotkey(&item.key, window, cx);
                    }
                    RootItemAction::Configure(RootConfigAction::SetAlias) => {
                        self.begin_alias_editing(item.key.clone(), window, cx);
                    }
                    RootItemAction::Configure(RootConfigAction::ClearAlias) => {
                        self.clear_alias(&item.key);
                    }
                }
            }
            LauncherViewId::ClipboardHistory => match action_index {
                0 => self.paste_clipboard_entry(result_index),
                1 => self.copy_clipboard_entry(result_index),
                2 => self.toggle_pin(result_index),
                _ => {}
            },
        }
    }

    fn begin_hotkey_recording(
        &mut self,
        key: RootItemKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.close_actions();
        self.recording_hotkey = Some(key);
        self.status = "Press the new global shortcut · Esc cancels".into();
        self.input.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn clear_item_hotkey(
        &mut self,
        key: &RootItemKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "windows")]
        {
            let result = cx.global_mut::<PlatformRuntime>().clear_item_hotkey(key);
            match result {
                Ok(()) => {
                    if let Some(command) = command_for_key(key) {
                        self.command_states.entry(command).or_default().hotkey = None;
                    }
                    self.refresh_root_results(window, cx);
                    self.status = "Shortcut cleared".into();
                }
                Err(error) => {
                    self.status = format!("Could not clear shortcut: {error}").into();
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (key, cx);
        }
    }

    fn begin_alias_editing(
        &mut self,
        key: RootItemKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.close_actions();
        self.alias_editing = Some(key);
        self.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.input.read(cx).focus_handle(cx).focus(window, cx);
        self.status = "Type an alias and press Enter · Esc cancels".into();
    }

    fn commit_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.alias_editing.take() else {
            return;
        };
        let value = self.input.read(cx).value().trim().to_owned();
        let alias = (!value.is_empty()).then_some(value);
        self.apply_alias(&key, alias.clone());
        self.status = match &alias {
            Some(alias) => format!("Alias · {alias}").into(),
            None => "Alias cleared".into(),
        };
        self.sync_input(window, cx);
    }

    fn clear_alias(&mut self, key: &RootItemKey) {
        self.apply_alias(key, None);
        self.status = "Alias cleared".into();
    }

    fn apply_alias(&mut self, key: &RootItemKey, alias: Option<String>) {
        match key.kind {
            RootItemKind::BuiltInCommand => {
                if let Some(command) = command_for_key(key) {
                    self.runtime.worker.save_alias(command, alias);
                }
            }
            RootItemKind::Application => {
                self.runtime.applications.set_alias(key.id.clone(), alias);
            }
        }
    }

    fn paste_clipboard_entry(&mut self, result_index: usize) {
        let Some(entry) = self.clipboard_results.get(result_index).cloned() else {
            return;
        };
        let Some(previous_foreground) = self.previous_foreground else {
            self.status = "No previous application is available for paste".into();
            return;
        };

        if let Err(error) = self.runtime.worker.suppress_next(&entry.text) {
            self.status = format!("Clipboard suppression failed: {error}").into();
            return;
        }

        #[cfg(target_os = "windows")]
        {
            if let Err(error) = write_clipboard_text(&entry.text) {
                self.runtime.worker.clear_suppression();
                self.status = format!("Clipboard write failed: {error}").into();
                return;
            }

            self.runtime.worker.record_use(entry.id);
            if let Some(hwnd) = self.native_hwnd {
                hide_window(hwnd);
            }
            if let Err(error) = restore_foreground_and_paste(previous_foreground) {
                self.status = format!("Paste failed: {error}").into();
            } else {
                self.status = format!("Pasted · {}", preview_text(&entry.text)).into();
            }
        }
    }

    fn copy_clipboard_entry(&mut self, result_index: usize) {
        let Some(entry) = self.clipboard_results.get(result_index).cloned() else {
            return;
        };

        if let Err(error) = self.runtime.worker.suppress_next(&entry.text) {
            self.status = format!("Clipboard suppression failed: {error}").into();
            return;
        }

        #[cfg(target_os = "windows")]
        match write_clipboard_text(&entry.text) {
            Ok(()) => {
                self.runtime.worker.record_use(entry.id);
                self.status = format!("Copied · {}", preview_text(&entry.text)).into();
            }
            Err(error) => {
                self.runtime.worker.clear_suppression();
                self.status = format!("Clipboard write failed: {error}").into();
            }
        }
    }

    fn toggle_pin(&mut self, result_index: usize) {
        let Some(entry) = self.clipboard_results.get(result_index) else {
            return;
        };
        self.runtime.worker.toggle_pin(entry.id);
        self.status = if entry.pinned { "Unpinned" } else { "Pinned" }.into();
    }

    fn on_run_as_administrator(
        &mut self,
        _: &RunAsAdministrator,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.active_view() != LauncherViewId::RootSearch {
            return;
        }
        if let Some(item) = self.selected_root_item() {
            self.launch_application_item(&item, true);
        }
        cx.notify();
    }

    fn on_show_in_explorer(
        &mut self,
        _: &ShowInExplorer,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.active_view() != LauncherViewId::RootSearch {
            return;
        }
        let Some(item) = self.selected_root_item() else {
            return;
        };
        let Some(path) =
            self.application_entry(&item.key.id).and_then(|entry| entry.executable_path.clone())
        else {
            return;
        };
        match reveal_in_explorer(&path) {
            Ok(()) => self.status = "Shown in Explorer".into(),
            Err(error) => self.status = error.into(),
        }
        cx.notify();
    }

    fn on_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(LauncherCommand::SelectNext, window, cx);
    }

    fn on_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(LauncherCommand::SelectPrevious, window, cx);
    }

    fn on_show_actions(&mut self, _: &ShowActions, window: &mut Window, cx: &mut Context<Self>) {
        self.request_actions(window, cx);
    }

    /// Single entry point for the Action Panel, shared by `Tab`, `Ctrl+K` and the
    /// clickable footer hint.
    fn request_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording_hotkey.is_none() && self.alias_editing.is_none() {
            self.dispatch(LauncherCommand::OpenActions, window, cx);
        }
    }

    fn on_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording_hotkey.is_some() {
            self.recording_hotkey = None;
            self.status = "Shortcut recording cancelled".into();
            cx.notify();
            return;
        }
        if self.alias_editing.is_some() {
            self.alias_editing = None;
            self.status = "Alias editing cancelled".into();
            self.sync_input(window, cx);
            cx.notify();
            return;
        }
        self.dispatch(LauncherCommand::Escape, window, cx);
    }

    fn on_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_hotkey.is_some() {
            if event.keystroke.key.eq_ignore_ascii_case("escape") {
                self.recording_hotkey = None;
                self.status = "Shortcut recording cancelled".into();
            } else {
                self.record_hotkey(&event.keystroke, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if self.alias_editing.is_some() {
            return;
        }

        let key = event.keystroke.key.to_ascii_lowercase();
        let modifiers = event.keystroke.modifiers;
        if key == "backspace"
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.shift
            && !modifiers.platform
        {
            let effect = self.dispatch(LauncherCommand::NavigateBack, window, cx);
            if effect != LauncherEffect::None {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }

        if self.state.active_view() != LauncherViewId::ClipboardHistory {
            return;
        }

        if modifiers.control && !modifiers.alt && !modifiers.platform {
            match key.as_str() {
                "c" => {
                    let selected = self.state.selected_result();
                    self.copy_clipboard_entry(selected);
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }
                "p" => {
                    let selected = self.state.selected_result();
                    self.toggle_pin(selected);
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {}
            }
        }
    }

    fn record_hotkey(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let Some(key) = self.recording_hotkey.clone() else {
            return;
        };
        let Some(hotkey) = shortcut_from_keystroke(keystroke) else {
            self.status = "Use at least one modifier plus a supported key".into();
            return;
        };

        #[cfg(target_os = "windows")]
        let launch = match key.kind {
            RootItemKind::BuiltInCommand => command_for_key(&key).map(ItemLaunch::Command),
            RootItemKind::Application => self
                .application_entry(&key.id)
                .map(|entry| ItemLaunch::Application(entry.launch_target())),
        };

        #[cfg(target_os = "windows")]
        {
            let Some(launch) = launch else {
                self.status = "Application is no longer indexed".into();
                return;
            };

            let result =
                cx.global_mut::<PlatformRuntime>().set_item_hotkey(&key, hotkey.clone(), &launch);
            match result {
                Ok(()) => {
                    if let Some(command) = command_for_key(&key) {
                        self.command_states.entry(command).or_default().hotkey =
                            Some(hotkey.clone());
                    }
                    self.recording_hotkey = None;
                    self.status = format!("Shortcut · {}", hotkey.display).into();
                }
                Err(error) => {
                    self.status = format!("Shortcut unavailable: {error}").into();
                }
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (key, hotkey, cx);
        }
    }

    fn root_subtitle(&self, item: &RootItem) -> String {
        let mut parts = Vec::new();
        match item.key.kind {
            RootItemKind::BuiltInCommand => parts.push("EskaisRun Command".to_owned()),
            RootItemKind::Application => {
                parts.push(
                    match self.application_entry(&item.key.id).map(|entry| entry.packaging) {
                        Some(ApplicationPackaging::Packaged) => "Microsoft Store App",
                        _ => "Application",
                    }
                    .to_owned(),
                );
            }
        }
        if let Some(alias) = &item.alias {
            parts.push(format!("alias · {alias}"));
        }
        let hotkey = match item.key.kind {
            RootItemKind::BuiltInCommand => command_for_key(&item.key)
                .and_then(|command| self.command_states.get(&command))
                .and_then(|state| state.hotkey.clone()),
            RootItemKind::Application => {
                self.application_entry(&item.key.id).and_then(|entry| entry.hotkey.clone())
            }
        };
        if let Some(hotkey) = hotkey {
            parts.push(hotkey.display);
        }
        if let Some(folder) =
            self.application_entry(&item.key.id).and_then(|entry| entry.subtitle.clone())
        {
            parts.push(folder);
        }
        parts.join(" · ")
    }

    fn item_icon(&self, item: &RootItem) -> Option<Arc<RenderImage>> {
        (item.key.kind == RootItemKind::Application)
            .then(|| self.icons.peek(&item.key.id))
            .flatten()
    }

    fn root_avatar(&self, item: &RootItem) -> RowAvatar {
        if let Some(command) = command_for_key(&item.key) {
            return RowAvatar::Icon(command_icon(command));
        }
        self.item_icon(item)
            .map_or_else(|| RowAvatar::Glyph(fallback_glyph(&item.title)), RowAvatar::Image)
    }

    fn render_root(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.root_results.is_empty() {
            return if self.applications_loading {
                empty_state(
                    "Indexing applications…",
                    "Root Search will refresh as soon as the index is ready",
                    cx,
                )
            } else {
                empty_state("No matching results", "Try a different application or command", cx)
            };
        }

        let selected = self.state.selected_result().min(self.root_results.len().saturating_sub(1));
        v_flex()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .p_2()
            .gap_1()
            .children(self.root_results.iter().enumerate().map(|(position, item)| {
                render_root_row(
                    self.root_avatar(item),
                    item,
                    self.root_subtitle(item),
                    position == selected,
                    cx,
                )
                .into_any_element()
            }))
            .into_any_element()
    }

    fn render_clipboard(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.clipboard_results.is_empty() {
            let detail = if self.state.query().is_empty() {
                "Copy some text and it will appear here"
            } else {
                "Try a different clipboard query"
            };
            return empty_state("No clipboard items", detail, cx);
        }

        let selected =
            self.state.selected_result().min(self.clipboard_results.len().saturating_sub(1));
        v_flex()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .p_2()
            .gap_1()
            .children(self.clipboard_results.iter().enumerate().map(|(position, entry)| {
                let subtitle = clipboard_subtitle(entry);
                render_result_row(
                    clipboard_avatar(entry.pinned),
                    preview_text(&entry.text),
                    subtitle,
                    "Clipboard",
                    position == selected,
                    cx,
                )
                .into_any_element()
            }))
            .into_any_element()
    }

    fn action_panel(&self) -> ActionPanel {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                let Some(item) = self.selected_root_item() else {
                    return ActionPanel::empty();
                };
                let actions = self
                    .root_actions(&item)
                    .into_iter()
                    .map(|action| ActionRow {
                        label: action.label().to_owned(),
                        shortcut: action.shortcut().to_owned(),
                    })
                    .collect();
                ActionPanel {
                    title: Some(item.title.clone()),
                    avatar: self.root_avatar(&item),
                    actions,
                }
            }
            LauncherViewId::ClipboardHistory => {
                let Some(entry) = self.selected_clipboard_entry() else {
                    return ActionPanel::empty();
                };
                ActionPanel {
                    title: Some(preview_text(&entry.text)),
                    avatar: clipboard_avatar(entry.pinned),
                    actions: vec![
                        ActionRow { label: "Paste".to_owned(), shortcut: "enter".to_owned() },
                        ActionRow { label: "Copy".to_owned(), shortcut: "ctrl-c".to_owned() },
                        ActionRow {
                            label: if entry.pinned { "Unpin" } else { "Pin" }.to_owned(),
                            shortcut: "ctrl-p".to_owned(),
                        },
                    ],
                }
            }
        }
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let panel = self.action_panel();
        let Some(title) = panel.title else {
            return v_flex().flex_1().into_any_element();
        };

        v_flex()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .p_2()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_2()
                    .child(
                        h_flex().gap_2().items_center().child(avatar(panel.avatar, cx)).child(
                            v_flex()
                                .gap_0p5()
                                .child(div().text_sm().font_medium().child(title))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Choose an action"),
                                ),
                        ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(kbd("escape"))
                            .child("Back"),
                    ),
            )
            .child(div().h(px(1.)).w_full().bg(cx.theme().border.alpha(0.40)))
            .children(panel.actions.into_iter().enumerate().map(|(index, action)| {
                let mut row = h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .px_3()
                    .py_2()
                    .rounded(px(8.));
                if index == self.state.selected_action() {
                    row = row
                        .bg(cx.theme().secondary.alpha(0.58))
                        .border_1()
                        .border_color(cx.theme().border.alpha(0.58));
                }
                row.child(div().text_sm().font_medium().child(action.label))
                    .child(kbd(&action.shortcut))
            }))
            .into_any_element()
    }
}

impl Render for LauncherView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            eprintln!(
                "[perf] startup_to_first_render_ms={:.3}",
                self.startup_started.elapsed().as_secs_f64() * 1_000.0
            );
        }

        let content = if self.state.mode() == LauncherMode::Actions {
            self.render_actions(cx)
        } else {
            match self.state.active_view() {
                LauncherViewId::RootSearch => self.render_root(cx),
                LauncherViewId::ClipboardHistory => self.render_clipboard(cx),
            }
        };

        let (view_label, view_icon) = match self.state.active_view() {
            LauncherViewId::RootSearch => ("Search", IconName::Search),
            LauncherViewId::ClipboardHistory => ("Clipboard History", IconName::ClipboardList),
        };

        v_flex()
            .key_context(KEY_CONTEXT)
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_action(cx.listener(Self::on_move_down))
            .on_action(cx.listener(Self::on_move_up))
            .on_action(cx.listener(Self::on_show_actions))
            .on_action(cx.listener(Self::on_cancel))
            .on_action(cx.listener(Self::on_run_as_administrator))
            .on_action(cx.listener(Self::on_show_in_explorer))
            .size_full()
            .overflow_hidden()
            .rounded(px(12.))
            .border_1()
            .border_color(cx.theme().border.alpha(0.58))
            .bg(cx.theme().background.alpha(0.58))
            .text_color(cx.theme().foreground)
            .child(
                h_flex()
                    .h(px(56.))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border.alpha(0.40))
                    .bg(cx.theme().background.alpha(0.22))
                    .child(
                        h_flex()
                            .min_w(px(132.))
                            .gap_2()
                            .items_center()
                            .text_xs()
                            .font_semibold()
                            .text_color(cx.theme().muted_foreground)
                            .child(brand_mark(cx))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Icon::new(view_icon)
                                            .size(px(14.))
                                            .text_color(cx.theme().muted_foreground),
                                    )
                                    .child(view_label),
                            ),
                    )
                    .child(div().flex_1().child(Input::new(&self.input).appearance(false))),
            )
            .child(content)
            .child(
                h_flex()
                    .min_h(px(36.))
                    .px_3()
                    .gap_3()
                    .justify_between()
                    .items_center()
                    .border_t_1()
                    .border_color(cx.theme().border.alpha(0.40))
                    .bg(cx.theme().background.alpha(0.18))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.status.clone())
                    .child({
                        let mut hints = h_flex()
                            .gap_2()
                            .items_center()
                            .child(kbd("up"))
                            .child(kbd("down"))
                            .child("Navigate");
                        if self.action_hint_visible() {
                            hints = hints.child(actions_hint(cx));
                        }
                        hints.child(kbd("escape"))
                    }),
            )
    }
}

fn spawn_clipboard_refresh(
    cx: &mut Context<LauncherView>,
    window: &mut Window,
    notifications: async_channel::Receiver<()>,
) {
    cx.spawn_in(window, async move |this, cx| {
        while notifications.recv().await.is_ok() {
            if this
                .update_in(cx, |this, _, cx| {
                    if this.clipboard_search.tick(0) {
                        this.clipboard_results =
                            this.clipboard_search.results(CLIPBOARD_RESULT_LIMIT);
                        cx.notify();
                    }
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

fn spawn_root_refresh(
    cx: &mut Context<LauncherView>,
    window: &mut Window,
    notifications: async_channel::Receiver<()>,
) {
    cx.spawn_in(window, async move |this, cx| {
        while notifications.recv().await.is_ok() {
            if this
                .update_in(cx, |this, window, cx| {
                    let _ = this.root_search.tick(0);
                    this.root_results = this.root_search.results(ROOT_RESULT_LIMIT);
                    this.queue_visible_icons(window, cx);
                    cx.notify();
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

fn spawn_event_pump(
    cx: &mut Context<LauncherView>,
    window: &mut Window,
    events: async_channel::Receiver<AppEvent>,
) {
    cx.spawn_in(window, async move |this, cx| {
        while let Ok(event) = events.recv().await {
            if this
                .update_in(cx, |this, window, cx| {
                    this.apply_event(event, window, cx);
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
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

fn command_for_key(key: &RootItemKey) -> Option<CommandId> {
    if key.kind != RootItemKind::BuiltInCommand {
        return None;
    }
    BUILTIN_COMMANDS.iter().find(|command| command.id.as_str() == key.id).map(|command| command.id)
}

fn command_icon(command: CommandId) -> IconName {
    match command {
        CommandId::ClipboardHistory => IconName::ClipboardList,
    }
}

fn fallback_glyph(title: &str) -> String {
    let glyph = title
        .trim()
        .chars()
        .next()
        .map(|character| character.to_uppercase().to_string())
        .unwrap_or_default();
    if glyph.is_empty() { "?".to_owned() } else { glyph }
}

fn avatar(avatar: RowAvatar, cx: &mut Context<LauncherView>) -> AnyElement {
    match avatar {
        RowAvatar::Image(icon) => img(icon).size(px(ICON_SIZE)).flex_none().into_any_element(),
        RowAvatar::Icon(name) => h_flex()
            .size(px(ICON_SIZE + 6.0))
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().border.alpha(0.50))
            .bg(cx.theme().background.alpha(0.28))
            .child(
                Icon::new(name).size(px(ICON_SIZE - 4.0)).text_color(cx.theme().muted_foreground),
            )
            .into_any_element(),
        RowAvatar::Glyph(glyph) => h_flex()
            .size(px(ICON_SIZE + 6.0))
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().border.alpha(0.50))
            .bg(cx.theme().background.alpha(0.28))
            .text_xs()
            .font_semibold()
            .child(glyph)
            .into_any_element(),
    }
}

fn clipboard_avatar(pinned: bool) -> RowAvatar {
    RowAvatar::Icon(if pinned { IconName::Pin } else { IconName::Clipboard })
}

fn brand_mark(cx: &mut Context<LauncherView>) -> Icon {
    Icon::default()
        .data(include_bytes!("../assets/brand/eskais-symbol.svg"))
        .size(px(22.))
        .text_color(cx.theme().foreground)
}

fn render_root_row(
    avatar_kind: RowAvatar,
    item: &RootItem,
    subtitle: String,
    selected: bool,
    cx: &mut Context<LauncherView>,
) -> impl IntoElement {
    let kind = match item.key.kind {
        RootItemKind::BuiltInCommand => "Command",
        RootItemKind::Application => "App",
    };

    let mut row = h_flex().w_full().gap_2().px_2().py_1().rounded(px(8.)).items_center();
    if selected {
        row = row
            .bg(cx.theme().secondary.alpha(0.58))
            .border_1()
            .border_color(cx.theme().border.alpha(0.58));
    }

    row.child(avatar(avatar_kind, cx))
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_0p5()
                .child(div().text_sm().font_medium().truncate().child(item.title.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(subtitle),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(cx.theme().border.alpha(0.30))
                        .bg(cx.theme().secondary.alpha(0.34))
                        .child(kind),
                )
                .when(selected, |this| this.child(kbd("enter"))),
        )
}

fn render_result_row(
    avatar_kind: RowAvatar,
    title: String,
    subtitle: String,
    kind: &'static str,
    selected: bool,
    cx: &mut Context<LauncherView>,
) -> impl IntoElement {
    let mut row = h_flex().w_full().gap_2().px_2().py_1().rounded(px(8.)).items_center();
    if selected {
        row = row
            .bg(cx.theme().secondary.alpha(0.58))
            .border_1()
            .border_color(cx.theme().border.alpha(0.58));
    }

    row.child(avatar(avatar_kind, cx))
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_0p5()
                .child(div().text_sm().font_medium().truncate().child(title))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(subtitle),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(cx.theme().border.alpha(0.30))
                        .bg(cx.theme().secondary.alpha(0.34))
                        .child(kind),
                )
                .when(selected, |this| this.child(kbd("enter"))),
        )
}

fn empty_state(
    title: &'static str,
    detail: &'static str,
    cx: &mut Context<LauncherView>,
) -> AnyElement {
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_1()
        .text_color(cx.theme().muted_foreground)
        .child(div().text_sm().font_medium().child(title))
        .child(div().text_xs().child(detail))
        .into_any_element()
}

fn kbd(shortcut: &str) -> Kbd {
    let keystroke = Keystroke::parse(shortcut)
        .unwrap_or_else(|_| Keystroke { key: shortcut.to_owned(), ..Keystroke::default() });
    Kbd::new(keystroke)
}

/// The Action Panel hint only makes sense on Root Search with a visible
/// selection and while the panel is closed.
fn should_show_action_hint(view: LauncherViewId, mode: LauncherMode, result_count: usize) -> bool {
    view == LauncherViewId::RootSearch && mode == LauncherMode::Search && result_count > 0
}

fn actions_hint(cx: &mut Context<LauncherView>) -> AnyElement {
    h_flex()
        .gap_2()
        .items_center()
        .px_2()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(cx.theme().border.alpha(0.30))
        .bg(cx.theme().secondary.alpha(0.34))
        .id("actions-hint")
        .tooltip(|window, cx| Tooltip::new("Open actions").build(window, cx))
        .on_click(cx.listener(|this, _, window, cx| {
            this.request_actions(window, cx);
        }))
        .child("Actions")
        .child(kbd("ctrl-k"))
        .into_any_element()
}

fn clipboard_subtitle(entry: &ClipboardEntry) -> String {
    let age = epoch_millis().saturating_sub(entry.last_used_at);
    let recency = if age < 60_000 {
        "now".to_owned()
    } else if age < 3_600_000 {
        format!("{}m ago", age / 60_000)
    } else if age < 86_400_000 {
        format!("{}h ago", age / 3_600_000)
    } else {
        format!("{}d ago", age / 86_400_000)
    };

    match &entry.source_app {
        Some(source) if entry.pinned => format!("Pinned · {recency} · {source}"),
        Some(source) => format!("{recency} · {source}"),
        None if entry.pinned => format!("Pinned · {recency}"),
        None => recency,
    }
}

fn preview_text(text: &str) -> String {
    let single_line = text.replace("\r\n", " ↵ ").replace(['\r', '\n'], " ↵ ");
    let mut chars = single_line.chars();
    let preview: String = chars.by_ref().take(96).collect();
    if chars.next().is_some() { format!("{preview}…") } else { preview }
}

fn shortcut_from_keystroke(keystroke: &Keystroke) -> Option<StoredCommandHotkey> {
    let modifiers = keystroke.modifiers;
    if !(modifiers.control || modifiers.alt || modifiers.shift || modifiers.platform) {
        return None;
    }

    let code = global_hotkey_code(&keystroke.key)?;
    let mut canonical = Vec::new();
    let mut display = Vec::new();

    if modifiers.control {
        canonical.push("control");
        display.push("Ctrl".to_owned());
    }
    if modifiers.alt {
        canonical.push("alt");
        display.push("Alt".to_owned());
    }
    if modifiers.shift {
        canonical.push("shift");
        display.push("Shift".to_owned());
    }
    if modifiers.platform {
        canonical.push("super");
        display.push("Win".to_owned());
    }

    let canonical = format!("{}+{code}", canonical.join("+"));
    let display_key = keystroke
        .key_char
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or(&keystroke.key)
        .to_uppercase();
    display.push(display_key);

    Some(StoredCommandHotkey { canonical, display: display.join("+") })
}

fn global_hotkey_code(key: &str) -> Option<String> {
    let lower = key.to_ascii_lowercase();
    if lower.len() == 1 {
        let character = lower.chars().next()?;
        if character.is_ascii_alphabetic() {
            return Some(format!("Key{}", character.to_ascii_uppercase()));
        }
        if character.is_ascii_digit() {
            return Some(format!("Digit{character}"));
        }
    }

    let code = match lower.as_str() {
        " " | "space" => "Space",
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        ";" => "Semicolon",
        "," => "Comma",
        "." => "Period",
        "/" => "Slash",
        "\\" => "Backslash",
        "[" => "BracketLeft",
        "]" => "BracketRight",
        "-" => "Minus",
        "=" => "Equal",
        "'" => "Quote",
        "`" => "Backquote",
        _ if lower.starts_with('f')
            && lower[1..].parse::<u8>().is_ok_and(|number| (1..=24).contains(&number)) =>
        {
            return Some(lower.to_ascii_uppercase());
        }
        _ => return None,
    };

    Some(code.to_owned())
}

#[cfg(target_os = "windows")]
fn native_hwnd(window: &Window) -> Option<isize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(handle.hwnd.get())
}

#[cfg(not(target_os = "windows"))]
fn native_hwnd(_: &Window) -> Option<isize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_keeps_storage_out_of_display_normalization() {
        assert_eq!(preview_text("a\r\nb\nc"), "a ↵ b ↵ c");
    }

    #[test]
    fn shortcut_conversion_uses_physical_code_and_typed_display() {
        let keystroke = Keystroke {
            modifiers: gpui_kit::Modifiers { control: true, ..Default::default() },
            key: ";".to_owned(),
            key_char: Some("ñ".to_owned()),
        };
        let hotkey = shortcut_from_keystroke(&keystroke);
        assert_eq!(
            hotkey,
            Some(StoredCommandHotkey {
                canonical: "control+Semicolon".to_owned(),
                display: "Ctrl+Ñ".to_owned(),
            })
        );
    }

    #[test]
    fn root_items_only_contain_applications_and_commands() -> Result<(), String> {
        let applications = vec![ApplicationEntry {
            item_id: "code".to_owned(),
            name: "Visual Studio Code".to_owned(),
            subtitle: None,
            packaging: ApplicationPackaging::ClassicWin32,
            launch_target: "C:\\Code\\Code.exe".to_owned(),
            launch_is_aumid: false,
            executable_path: Some("C:\\Code\\Code.exe".to_owned()),
            arguments: None,
            working_directory: None,
            alias: Some("vs".to_owned()),
            hotkey: None,
            use_count: 3,
            last_used_at: 100,
        }];
        let command_states = HashMap::from([(
            CommandId::ClipboardHistory,
            CommandState { alias: Some("cb".to_owned()), use_count: 5, ..CommandState::default() },
        )]);
        let items = root_items(&applications, &command_states);
        assert_eq!(items.len(), 2);
        assert!(items.iter().any(|item| item.key.kind == RootItemKind::Application));
        assert!(items.iter().any(|item| item.key.id == "clipboard-history"));
        assert_eq!(
            items
                .iter()
                .find(|item| item.key.kind == RootItemKind::Application)
                .and_then(|item| item.alias.clone()),
            Some("vs".to_owned())
        );
        let command = items
            .iter()
            .find(|item| item.key.id == "clipboard-history")
            .ok_or("clipboard-history item is missing")?;
        assert_eq!(command.alias.as_deref(), Some("cb"));
        assert_eq!(command.use_count, 5);
        Ok(())
    }

    fn tiny_image() -> Arc<RenderImage> {
        Arc::new(RenderImage::new([image::Frame::new(image::RgbaImage::new(1, 1))]))
    }

    #[test]
    fn icon_cache_evicts_the_least_recently_used_entries() {
        let mut cache = IconCache::new(2);
        cache.insert("a".to_owned(), tiny_image());
        cache.insert("b".to_owned(), tiny_image());
        cache.touch("a");
        cache.insert("c".to_owned(), tiny_image());

        assert!(cache.contains("a"));
        assert!(!cache.contains("b"));
        assert!(cache.contains("c"));
    }

    #[test]
    fn action_shortcuts_parse_into_keystrokes() {
        assert!(Keystroke::parse("ctrl-enter").is_ok());
        assert!(Keystroke::parse("ctrl-shift-f").is_ok());
    }

    #[test]
    fn fallback_glyphs_are_stable_for_empty_titles() {
        assert_eq!(fallback_glyph("visual studio code"), "V");
        assert_eq!(fallback_glyph("  "), "?");
    }

    #[test]
    fn clipboard_history_is_addressable_as_a_root_command() {
        let key = RootItemKey::new(RootItemKind::BuiltInCommand, "clipboard-history");
        assert_eq!(command_for_key(&key), Some(CommandId::ClipboardHistory));
        let application = RootItemKey::new(RootItemKind::Application, "clipboard-history");
        assert_eq!(command_for_key(&application), None);
    }

    #[test]
    fn action_panel_shortcuts_are_tab_and_ctrl_k() {
        assert_eq!(ACTION_PANEL_SHORTCUTS, ["tab", "ctrl-k"]);
        assert!(Keystroke::parse(ACTION_PANEL_SHORTCUTS[0]).is_ok());
        assert!(Keystroke::parse(ACTION_PANEL_SHORTCUTS[1]).is_ok());
    }

    #[test]
    fn tab_and_ctrl_k_bind_the_same_show_actions_action() {
        let bindings: Vec<KeyBinding> = action_panel_key_bindings().collect();
        assert_eq!(bindings.len(), ACTION_PANEL_SHORTCUTS.len());
        let action = bindings[0].action().name();
        assert!(bindings.iter().all(|binding| binding.action().name() == action));
    }

    #[test]
    fn action_hint_only_shows_on_root_search_with_a_selection() {
        assert!(should_show_action_hint(LauncherViewId::RootSearch, LauncherMode::Search, 1));
        assert!(!should_show_action_hint(LauncherViewId::RootSearch, LauncherMode::Search, 0));
        assert!(!should_show_action_hint(LauncherViewId::RootSearch, LauncherMode::Actions, 1));
        assert!(!should_show_action_hint(
            LauncherViewId::ClipboardHistory,
            LauncherMode::Search,
            1
        ));
    }
}
