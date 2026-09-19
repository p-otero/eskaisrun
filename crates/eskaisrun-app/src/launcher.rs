use std::{
    sync::atomic::{AtomicIsize, Ordering},
    time::Instant,
};

use eskaisrun_core::{LauncherCommand, LauncherEffect, LauncherMode, LauncherState, ProviderKind};
use gpui_kit::component::{
    ActiveTheme as _, StyledExt as _, h_flex,
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement,
    KeyBinding, Keystroke, ParentElement, Render, SharedString, Styled, Subscription, Window,
    actions, div, px,
};

#[cfg(target_os = "windows")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const KEY_CONTEXT: &str = "EskaisRun";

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

const APP_ACTIONS: &[ResultAction] = &[
    ResultAction { label: "Open", shortcut: "enter" },
    ResultAction { label: "Run as administrator", shortcut: "ctrl-enter" },
    ResultAction { label: "Show in Explorer", shortcut: "ctrl-shift-f" },
];

const CLIPBOARD_ACTIONS: &[ResultAction] = &[
    ResultAction { label: "Paste", shortcut: "enter" },
    ResultAction { label: "Copy", shortcut: "ctrl-c" },
    ResultAction { label: "Pin", shortcut: "ctrl-p" },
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
        title: "docker compose up -d",
        subtitle: "Clipboard · 4h ago",
        provider: ProviderKind::Clipboard,
        glyph: "C",
        actions: CLIPBOARD_ACTIONS,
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
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search apps, clipboard, secrets and files...")
                .context_menu(false)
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

        Self {
            input,
            state: LauncherState::default(),
            status: "Ready".into(),
            native_hwnd,
            startup_started,
            first_frame_logged: false,
            _subscriptions: subscriptions,
        }
    }

    fn filtered_indices(&self) -> Vec<usize> {
        let query = self.state.query().trim().to_lowercase();
        if query.is_empty() {
            return (0..DEMO_ITEMS.len()).collect();
        }

        DEMO_ITEMS
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let haystack =
                    format!("{} {} {}", item.title, item.subtitle, provider_label(item.provider))
                        .to_lowercase();
                haystack.contains(&query).then_some(index)
            })
            .collect()
    }

    fn selected_item(&self, filtered: &[usize]) -> Option<&'static DemoItem> {
        let selected = filtered.get(self.state.selected_result())?;
        DEMO_ITEMS.get(*selected)
    }

    fn dispatch(&mut self, command: LauncherCommand, window: &mut Window, cx: &mut Context<Self>) {
        let filtered = self.filtered_indices();
        let action_count = self.selected_item(&filtered).map_or(0, |item| item.actions.len());
        let effect = self.state.dispatch(command, filtered.len(), action_count);

        match effect {
            LauncherEffect::None => {}
            LauncherEffect::ClearQuery => {
                self.input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
            }
            LauncherEffect::Hide =>
            {
                #[cfg(target_os = "windows")]
                if let Some(hwnd) = self.native_hwnd {
                    eskaisrun_platform::windows::hide_window(hwnd);
                }
            }
            LauncherEffect::ExecutePrimary { result_index } => {
                self.describe_action(&filtered, result_index, 0);
            }
            LauncherEffect::ExecuteAction { result_index, action_index } => {
                self.describe_action(&filtered, result_index, action_index);
            }
        }

        cx.notify();
    }

    fn describe_action(&mut self, filtered: &[usize], result_index: usize, action_index: usize) {
        let Some(item_index) = filtered.get(result_index) else {
            return;
        };
        let Some(item) = DEMO_ITEMS.get(*item_index) else {
            return;
        };
        let Some(action) = item.actions.get(action_index) else {
            return;
        };

        self.status = format!("{} · {}", action.label, item.title).into();
    }

    fn on_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(LauncherCommand::SelectNext, window, cx);
    }

    fn on_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(LauncherCommand::SelectPrevious, window, cx);
    }

    fn on_show_actions(&mut self, _: &ShowActions, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(LauncherCommand::OpenActions, window, cx);
    }

    fn on_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(LauncherCommand::Escape, window, cx);
    }

    fn render_result(item: &DemoItem, selected: bool, cx: &mut Context<Self>) -> impl IntoElement {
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
                .child(item.glyph),
        )
        .child(
            v_flex()
                .flex_1()
                .gap_0p5()
                .child(div().text_sm().font_medium().child(item.title))
                .child(
                    div().text_xs().text_color(cx.theme().muted_foreground).child(item.subtitle),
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
                        .child(provider_label(item.provider)),
                )
                .when(selected, |this| this.child(kbd("enter"))),
        )
    }

    fn render_actions(&self, filtered: &[usize], cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.selected_item(filtered) else {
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
                                    .child(item.glyph),
                            )
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(div().text_sm().font_medium().child(item.title))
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
            .children(item.actions.iter().enumerate().map(|(index, action)| {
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
                    .child(kbd(action.shortcut))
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

        let filtered = self.filtered_indices();
        let selected_result = if filtered.is_empty() {
            0
        } else {
            self.state.selected_result().min(filtered.len() - 1)
        };

        let content = if self.state.mode() == LauncherMode::Actions {
            self.render_actions(&filtered, cx)
        } else if filtered.is_empty() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .text_color(cx.theme().muted_foreground)
                .child(div().text_sm().font_medium().child("No matching results"))
                .child(div().text_xs().child("Try a different app, clipboard item, secret or file"))
                .into_any_element()
        } else {
            v_flex()
                .flex_1()
                .p_2()
                .gap_1()
                .children(filtered.iter().enumerate().filter_map(|(position, item_index)| {
                    DEMO_ITEMS.get(*item_index).map(|item| {
                        Self::render_result(item, position == selected_result, cx)
                            .into_any_element()
                    })
                }))
                .into_any_element()
        };

        v_flex()
            .key_context(KEY_CONTEXT)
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
                            .size(px(28.))
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .border_1()
                            .border_color(cx.theme().border.alpha(0.28))
                            .bg(cx.theme().secondary.alpha(0.30))
                            .text_color(cx.theme().muted_foreground)
                            .child("⌕"),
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

fn kbd(shortcut: &str) -> Kbd {
    let keystroke = Keystroke::parse(shortcut)
        .unwrap_or_else(|_| Keystroke { key: shortcut.to_owned(), ..Keystroke::default() });
    Kbd::new(keystroke)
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
