use std::{
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
    },
    time::Instant,
};

use eskaisrun_core::{
    BUILTIN_COMMANDS, LauncherCommand, LauncherEffect, LauncherMode, LauncherState, LauncherViewId,
    ProviderKind, ViewOrigin,
};
use eskaisrun_providers::clipboard::{
    ClipboardEntry, ClipboardSearch, StoredCommandHotkey, epoch_millis,
};
use gpui_kit::component::{
    ActiveTheme as _, StyledExt as _, h_flex,
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement,
    KeyBinding, KeyDownEvent, Keystroke, ParentElement, Render, SharedString, Styled, Subscription,
    Window, actions, div, px,
};

use crate::runtime::{AppEvent, PlatformRuntime, UiRuntime};

#[cfg(target_os = "windows")]
use eskaisrun_platform::windows::{
    hide_window, restore_foreground_and_paste, write_clipboard_text,
};
#[cfg(target_os = "windows")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const KEY_CONTEXT: &str = "EskaisRun";
const CLIPBOARD_RESULT_LIMIT: usize = 500;

actions!(eskaisrun, [MoveDown, MoveUp, ShowActions, Cancel]);

#[derive(Clone, Copy)]
struct ResultAction {
    label: &'static str,
    shortcut: &'static str,
}

#[derive(Clone, Copy)]
struct DemoItem {
    title: &'static str,
    subtitle: &'static str,
    provider: ProviderKind,
    glyph: &'static str,
    actions: &'static [ResultAction],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RootResult {
    Demo(usize),
    ClipboardHistoryCommand,
}

struct ActionRow {
    label: String,
    shortcut: String,
}

const APP_ACTIONS: &[ResultAction] = &[
    ResultAction { label: "Open", shortcut: "enter" },
    ResultAction { label: "Run as administrator", shortcut: "ctrl-enter" },
    ResultAction { label: "Show in Explorer", shortcut: "ctrl-shift-f" },
];

const SECRET_ACTIONS: &[ResultAction] = &[
    ResultAction { label: "Open URL", shortcut: "enter" },
    ResultAction { label: "Copy username", shortcut: "ctrl-c" },
    ResultAction { label: "Copy password", shortcut: "ctrl-shift-c" },
    ResultAction { label: "Copy TOTP", shortcut: "ctrl-t" },
];

const FILE_ACTIONS: &[ResultAction] = &[
    ResultAction { label: "Open", shortcut: "enter" },
    ResultAction { label: "Show in Explorer", shortcut: "ctrl-shift-f" },
];

const DEMO_ITEMS: &[DemoItem] = &[
    DemoItem {
        title: "Google Chrome",
        subtitle: "Application",
        provider: ProviderKind::Application,
        glyph: "A",
        actions: APP_ACTIONS,
    },
    DemoItem {
        title: "Altia / Project VPN",
        subtitle: "KeePass · work · vpn",
        provider: ProviderKind::Secret,
        glyph: "S",
        actions: SECRET_ACTIONS,
    },
    DemoItem {
        title: "PostgreSQL PRE",
        subtitle: "KeePass · Project A · database",
        provider: ProviderKind::Secret,
        glyph: "S",
        actions: SECRET_ACTIONS,
    },
    DemoItem {
        title: "IntelliJ IDEA",
        subtitle: "Application",
        provider: ProviderKind::Application,
        glyph: "A",
        actions: APP_ACTIONS,
    },
    DemoItem {
        title: "architecture-notes.md",
        subtitle: "~/Documents/work",
        provider: ProviderKind::File,
        glyph: "F",
        actions: FILE_ACTIONS,
    },
];

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("down", MoveDown, Some(KEY_CONTEXT)),
        KeyBinding::new("up", MoveUp, Some(KEY_CONTEXT)),
        KeyBinding::new("tab", ShowActions, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(KEY_CONTEXT)),
    ]);
}

pub struct LauncherView {
    input: Entity<InputState>,
    state: LauncherState,
    status: SharedString,
    native_hwnd: Option<isize>,
    previous_foreground: Option<isize>,
    clipboard_search: ClipboardSearch,
    clipboard_results: Vec<ClipboardEntry>,
    runtime: UiRuntime,
    command_hotkey: Option<StoredCommandHotkey>,
    recording_hotkey: bool,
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
        initial_clipboard: Vec<ClipboardEntry>,
        runtime: UiRuntime,
        command_hotkey: Option<StoredCommandHotkey>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search EskaisRun...").context_menu(false)
        });

        let subscriptions = vec![cx.subscribe_in(&input, window, {
            let input = input.clone();
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value().to_string();
                    this.dispatch(LauncherCommand::SetQuery(query), window, cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.dispatch(LauncherCommand::Execute, window, cx);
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
        let events = runtime.events.clone();

        cx.spawn_in(window, async move |this, cx| {
            while search_notify_rx.recv().await.is_ok() {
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

        Self {
            input,
            state: LauncherState::default(),
            status: "Ready".into(),
            native_hwnd,
            previous_foreground: None,
            clipboard_search,
            clipboard_results,
            runtime,
            command_hotkey,
            recording_hotkey: false,
            startup_started,
            first_frame_logged: false,
            _subscriptions: subscriptions,
        }
    }

    fn apply_event(&mut self, event: AppEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            AppEvent::ClipboardSnapshot(entries) => {
                self.clipboard_search.replace_entries(entries);
                self.refresh_clipboard_results();
            }
            AppEvent::ActivateRoot { previous_foreground } => {
                if previous_foreground.is_some() {
                    self.previous_foreground = previous_foreground;
                }
                self.recording_hotkey = false;
                self.state.reset_for_root_show();
                let _ = self.state.dispatch(LauncherCommand::SetQuery(String::new()), 0, 0);
                self.sync_input(window, cx);
            }
            AppEvent::ActivateClipboard { previous_foreground } => {
                if previous_foreground.is_some() {
                    self.previous_foreground = previous_foreground;
                }
                self.recording_hotkey = false;
                self.state.open_view(LauncherViewId::ClipboardHistory, ViewOrigin::DirectHotkey);
                self.refresh_clipboard_results();
                self.sync_input(window, cx);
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
    }

    fn root_results(&self) -> Vec<RootResult> {
        let query = self.state.query().trim().to_lowercase();
        let mut results = Vec::with_capacity(DEMO_ITEMS.len() + 1);

        if query.is_empty()
            || BUILTIN_COMMANDS[0].name.to_lowercase().contains(&query)
            || "utilities".contains(&query)
        {
            results.push(RootResult::ClipboardHistoryCommand);
        }

        results.extend(DEMO_ITEMS.iter().enumerate().filter_map(|(index, item)| {
            let haystack =
                format!("{} {} {}", item.title, item.subtitle, provider_label(item.provider))
                    .to_lowercase();
            haystack.contains(&query).then_some(RootResult::Demo(index))
        }));

        results
    }

    fn visible_count(&self) -> usize {
        match self.state.active_view() {
            LauncherViewId::RootSearch => self.root_results().len(),
            LauncherViewId::ClipboardHistory => self.clipboard_results.len(),
        }
    }

    fn selected_root_result(&self, results: &[RootResult]) -> Option<RootResult> {
        results.get(self.state.selected_result()).copied()
    }

    fn selected_clipboard_entry(&self) -> Option<&ClipboardEntry> {
        self.clipboard_results.get(self.state.selected_result())
    }

    fn action_count(&self) -> usize {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                let results = self.root_results();
                match self.selected_root_result(&results) {
                    Some(RootResult::Demo(index)) => {
                        DEMO_ITEMS.get(index).map_or(0, |item| item.actions.len())
                    }
                    Some(RootResult::ClipboardHistoryCommand) => {
                        1 + usize::from(self.command_hotkey.is_some())
                    }
                    None => 0,
                }
            }
            LauncherViewId::ClipboardHistory => {
                usize::from(self.selected_clipboard_entry().is_some()) * 3
            }
        }
    }

    fn dispatch(&mut self, command: LauncherCommand, window: &mut Window, cx: &mut Context<Self>) {
        let result_count = self.visible_count();
        let action_count = self.action_count();
        let effect = self.state.dispatch(command, result_count, action_count);

        if self.state.active_view() == LauncherViewId::ClipboardHistory {
            self.refresh_clipboard_results();
        }

        match effect {
            LauncherEffect::None => {}
            LauncherEffect::ClearQuery | LauncherEffect::ViewChanged(_) => {
                if self.state.active_view() == LauncherViewId::ClipboardHistory {
                    self.refresh_clipboard_results();
                }
                self.sync_input(window, cx);
            }
            LauncherEffect::Hide => {
                self.recording_hotkey = false;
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

        cx.notify();
    }

    fn execute_primary(
        &mut self,
        result_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                let results = self.root_results();
                match results.get(result_index).copied() {
                    Some(RootResult::ClipboardHistoryCommand) => {
                        self.state
                            .open_view(LauncherViewId::ClipboardHistory, ViewOrigin::RootSearch);
                        self.refresh_clipboard_results();
                        self.sync_input(window, cx);
                        self.status = "Clipboard History".into();
                    }
                    Some(RootResult::Demo(index)) => {
                        if let Some(item) = DEMO_ITEMS.get(index) {
                            self.status = format!("Open · {}", item.title).into();
                        }
                    }
                    None => {}
                }
            }
            LauncherViewId::ClipboardHistory => {
                self.paste_clipboard_entry(result_index);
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
                let results = self.root_results();
                match results.get(result_index).copied() {
                    Some(RootResult::ClipboardHistoryCommand) => {
                        self.execute_command_action(action_index, window, cx);
                    }
                    Some(RootResult::Demo(index)) => {
                        let Some(item) = DEMO_ITEMS.get(index) else {
                            return;
                        };
                        let Some(action) = item.actions.get(action_index) else {
                            return;
                        };
                        self.status = format!("{} · {}", action.label, item.title).into();
                    }
                    None => {}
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

    fn execute_command_action(
        &mut self,
        action_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action_index {
            0 => {
                self.recording_hotkey = true;
                self.status = "Press the new Clipboard History shortcut · Esc cancels".into();
                let _ = self.state.dispatch(LauncherCommand::Escape, 1, self.action_count());
                self.input.read(cx).focus_handle(cx).focus(window, cx);
            }
            1 if self.command_hotkey.is_some() => {
                #[cfg(target_os = "windows")]
                {
                    let result = cx.global_mut::<PlatformRuntime>().clear_clipboard_hotkey();
                    match result {
                        Ok(()) => {
                            self.command_hotkey = None;
                            self.status = "Clipboard History shortcut cleared".into();
                        }
                        Err(error) => {
                            self.status = format!("Could not clear shortcut: {error}").into();
                        }
                    }
                }
            }
            _ => {}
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

    fn on_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(LauncherCommand::SelectNext, window, cx);
    }

    fn on_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(LauncherCommand::SelectPrevious, window, cx);
    }

    fn on_show_actions(&mut self, _: &ShowActions, window: &mut Window, cx: &mut Context<Self>) {
        if !self.recording_hotkey {
            self.dispatch(LauncherCommand::OpenActions, window, cx);
        }
    }

    fn on_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording_hotkey {
            self.recording_hotkey = false;
            self.status = "Shortcut recording cancelled".into();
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
        if self.recording_hotkey {
            if event.keystroke.key.eq_ignore_ascii_case("escape") {
                self.recording_hotkey = false;
                self.status = "Shortcut recording cancelled".into();
            } else {
                self.record_hotkey(&event.keystroke, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if self.state.active_view() != LauncherViewId::ClipboardHistory {
            return;
        }

        let key = event.keystroke.key.to_ascii_lowercase();
        let modifiers = event.keystroke.modifiers;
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
        let Some(hotkey) = shortcut_from_keystroke(keystroke) else {
            self.status = "Use at least one modifier plus a supported key".into();
            return;
        };

        #[cfg(target_os = "windows")]
        {
            let result = cx.global_mut::<PlatformRuntime>().set_clipboard_hotkey(hotkey.clone());
            match result {
                Ok(()) => {
                    self.command_hotkey = Some(hotkey.clone());
                    self.recording_hotkey = false;
                    self.status = format!("Clipboard History shortcut · {}", hotkey.display).into();
                }
                Err(error) => {
                    self.status = format!("Shortcut unavailable: {error}").into();
                }
            }
        }
    }

    fn render_root(&self, cx: &mut Context<Self>) -> AnyElement {
        let results = self.root_results();
        if results.is_empty() {
            return empty_state(
                "No matching results",
                "Try a different app, command, secret or file",
                cx,
            );
        }

        let selected = self.state.selected_result().min(results.len().saturating_sub(1));
        v_flex()
            .flex_1()
            .p_2()
            .gap_1()
            .children(results.into_iter().enumerate().filter_map(
                |(position, result)| match result {
                    RootResult::Demo(index) => DEMO_ITEMS.get(index).map(|item| {
                        render_result_row(
                            item.glyph,
                            item.title.to_owned(),
                            item.subtitle.to_owned(),
                            provider_label(item.provider),
                            position == selected,
                            cx,
                        )
                        .into_any_element()
                    }),
                    RootResult::ClipboardHistoryCommand => {
                        let subtitle = self.command_hotkey.as_ref().map_or_else(
                            || "Utilities · Dedicated command".to_owned(),
                            |hotkey| format!("Utilities · {}", hotkey.display),
                        );
                        Some(
                            render_result_row(
                                "C",
                                BUILTIN_COMMANDS[0].name.to_owned(),
                                subtitle,
                                "Command",
                                position == selected,
                                cx,
                            )
                            .into_any_element(),
                        )
                    }
                },
            ))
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
            .p_2()
            .gap_1()
            .children(self.clipboard_results.iter().enumerate().map(|(position, entry)| {
                let subtitle = clipboard_subtitle(entry);
                render_result_row(
                    if entry.pinned { "P" } else { "C" },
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

    fn render_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let (glyph, title, actions) = self.selected_action_model();
        let Some(title) = title else {
            return v_flex().flex_1().into_any_element();
        };

        v_flex()
            .flex_1()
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
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                h_flex()
                                    .size(px(30.))
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(cx.theme().border.alpha(0.50))
                                    .bg(cx.theme().background.alpha(0.24))
                                    .font_semibold()
                                    .child(glyph),
                            )
                            .child(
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
            .children(actions.into_iter().enumerate().map(|(index, action)| {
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

    fn selected_action_model(&self) -> (&'static str, Option<String>, Vec<ActionRow>) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                let results = self.root_results();
                match self.selected_root_result(&results) {
                    Some(RootResult::Demo(index)) => {
                        let Some(item) = DEMO_ITEMS.get(index) else {
                            return ("", None, Vec::new());
                        };
                        let actions = item
                            .actions
                            .iter()
                            .map(|action| ActionRow {
                                label: action.label.to_owned(),
                                shortcut: action.shortcut.to_owned(),
                            })
                            .collect();
                        (item.glyph, Some(item.title.to_owned()), actions)
                    }
                    Some(RootResult::ClipboardHistoryCommand) => {
                        let mut actions = vec![ActionRow {
                            label: "Configure Command · Set Hotkey".to_owned(),
                            shortcut: "enter".to_owned(),
                        }];
                        if self.command_hotkey.is_some() {
                            actions.push(ActionRow {
                                label: "Configure Command · Clear Hotkey".to_owned(),
                                shortcut: "enter".to_owned(),
                            });
                        }
                        ("C", Some("Clipboard History".to_owned()), actions)
                    }
                    None => ("", None, Vec::new()),
                }
            }
            LauncherViewId::ClipboardHistory => {
                let Some(entry) = self.selected_clipboard_entry() else {
                    return ("", None, Vec::new());
                };
                (
                    if entry.pinned { "P" } else { "C" },
                    Some(preview_text(&entry.text)),
                    vec![
                        ActionRow { label: "Paste".to_owned(), shortcut: "enter".to_owned() },
                        ActionRow { label: "Copy".to_owned(), shortcut: "ctrl-c".to_owned() },
                        ActionRow {
                            label: if entry.pinned { "Unpin" } else { "Pin" }.to_owned(),
                            shortcut: "ctrl-p".to_owned(),
                        },
                    ],
                )
            }
        }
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

        let view_label = match self.state.active_view() {
            LauncherViewId::RootSearch => "Search",
            LauncherViewId::ClipboardHistory => "Clipboard History",
        };

        v_flex()
            .key_context(KEY_CONTEXT)
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_action(cx.listener(Self::on_move_down))
            .on_action(cx.listener(Self::on_move_up))
            .on_action(cx.listener(Self::on_show_actions))
            .on_action(cx.listener(Self::on_cancel))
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
                            .min_w(px(96.))
                            .gap_2()
                            .items_center()
                            .text_xs()
                            .font_semibold()
                            .text_color(cx.theme().muted_foreground)
                            .child(if self.state.active_view() == LauncherViewId::RootSearch {
                                "⌕"
                            } else {
                                "C"
                            })
                            .child(view_label),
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
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(kbd("up"))
                            .child(kbd("down"))
                            .child("Navigate")
                            .child(kbd("tab"))
                            .child("Actions")
                            .child(kbd("escape")),
                    ),
            )
    }
}

fn render_result_row(
    glyph: &'static str,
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

    row.child(
        h_flex()
            .size(px(30.))
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().border.alpha(0.50))
            .bg(cx.theme().background.alpha(0.28))
            .text_xs()
            .font_semibold()
            .child(glyph),
    )
    .child(
        v_flex()
            .flex_1()
            .gap_0p5()
            .child(div().text_sm().font_medium().child(title))
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(subtitle)),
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

const fn provider_label(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Application => "Apps",
        ProviderKind::Clipboard => "Clipboard",
        ProviderKind::Secret => "Secrets",
        ProviderKind::File => "Files",
    }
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
}
