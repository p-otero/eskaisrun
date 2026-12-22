//! What the launcher window draws. Reads the state, never changes it.

mod clipboard;
mod files;
mod settings;
mod snippets;

use std::borrow::Cow;

use eskaisrun_core::{
    CommandId, LauncherMode, LauncherViewId, RootConfigAction, RootItemAction, RootItemKind,
    clipboard::clip_actions, files::FileAction, snippets::SnippetAction,
};
use eskaisrun_providers::{applications::ApplicationPackaging, root_search::RootItem};
use rune::{
    Color, Cx, El, GrowthSpec, Icon, ScrollSpec, SurfaceFit, Tx, col, el, icon, row, spacer, text,
    text_input,
    tok::{Family, TextStyle},
};

use crate::{
    icons,
    launcher::{
        Confirming, Editing, HotkeyOwner, Launcher, QUERY, Update, clip_traits, command_for_key,
    },
    text::fallback_glyph,
};

pub(crate) const WINDOW_SIZE: (f32, f32) = (780.0, 500.0);
const LIST_WIDTH: f32 = 312.0;
/// `--control-height-sm`: rows, menu items and toggles.
const ROW_HEIGHT: f32 = 32.0;
const ROOT_ROW_HEIGHT: f32 = 36.0;
const SECTION_HEIGHT: f32 = 28.0;
const ICON_SIZE: f32 = 16.0;

/// The font of labels, also outside the launcher window.
pub(crate) const INTERFACE_FONT: &[u8] = include_bytes!("../assets/fonts/Geist-Medium.ttf");
/// Font files of the app: Geist, the Eskais typeface. Licence: `assets/fonts/OFL.txt`.
pub(crate) const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Geist-Regular.ttf"),
    INTERFACE_FONT,
    include_bytes!("../assets/fonts/GeistMono-Regular.ttf"),
];
/// Sans and mono families. The Windows ones cover scripts Geist lacks.
pub(crate) const FAMILIES: (&str, &str) =
    ("Geist, Segoe UI Variable, Segoe UI", "Geist Mono, Cascadia Mono, Consolas");

// The type scale of eskais-ui: `body-sm`, `caption` and `entry`.
const BODY: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);
const STRONG: TextStyle = TextStyle::new(13.0, 500.0).lh(18.0);
const CAPTION: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
const LABEL: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0);
const ENTRY: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
const CODE: TextStyle = TextStyle::new(12.0, 400.0).family(Family::Named(FAMILIES.1)).lh(18.0);

/// The dark theme of eskais-ui (`registry/styles/theme.css`) in sRGB. Translucent tokens are
/// already mixed with the surface they sit on. `Color` holds linear light, hence the conversion.
struct Palette {
    popover: Color,
    foreground: Color,
    muted: Color,
    muted_foreground: Color,
    primary: Color,
    primary_foreground: Color,
    border: Color,
    kbd_border: Color,
    highlight: Color,
    highlight_border: Color,
    hover: Color,
    destructive: Color,
}

thread_local! {
    static PALETTE: Palette = Palette {
        popover: grey(23),
        foreground: grey(250),
        muted: grey(38),
        muted_foreground: grey(177),
        primary: grey(229),
        primary_foreground: grey(23),
        border: grey(46),
        kbd_border: grey(60),
        highlight: grey(46),
        highlight_border: grey(77),
        hover: grey(34),
        destructive: Color::srgb_u8(255, 100, 103),
    };
}

fn grey(level: u8) -> Color {
    Color::srgb_u8(level, level, level)
}

fn paint(pick: impl FnOnce(&Palette) -> Color) -> Color {
    PALETTE.with(pick)
}

pub(crate) fn view(launcher: &Launcher, _: &mut Cx<Launcher>) -> El {
    let view = launcher.state.active_view();
    let content = match view {
        LauncherViewId::RootSearch => root_content(launcher),
        LauncherViewId::ClipboardHistory => clipboard::clipboard_content(launcher),
        LauncherViewId::SearchFiles => files::files_content(launcher),
        LauncherViewId::Settings => settings::settings_content(launcher),
        LauncherViewId::Snippets if launcher.drafting() => snippets::editor(launcher),
        LauncherViewId::Snippets => snippets::snippets_content(launcher),
    };
    let mut root = col()
        .key("launcher")
        .w_full()
        .h_full()
        .fill(paint(|c| c.popover))
        .child(search_bar(launcher, view))
        .child(separator());
    if view == LauncherViewId::ClipboardHistory {
        root = root.child(clipboard::filter_bar(launcher));
    }
    root = root.child(content).child(separator()).child(footer(launcher, view));
    if launcher.state.mode() == LauncherMode::Actions {
        root = root.child(action_panel(launcher));
    }
    root
}

fn search_bar(launcher: &Launcher, view: LauncherViewId) -> El {
    let (glyph, placeholder) = match (&launcher.editing, &launcher.recording_hotkey) {
        (Some(Editing::Alias(_)), _) => (&icons::SEARCH, "Alias"),
        (Some(Editing::ClipLabel(_)), _) => (&icons::PIN, "Label for this item"),
        (Some(Editing::ClipSnippet(_) | Editing::Snippet(_)), _) => {
            (&icons::TEXT_QUOTE, "Name of the snippet")
        }
        (None, Some(HotkeyOwner::Launcher | HotkeyOwner::Item(_))) => {
            (&icons::KEYBOARD, "Press the new shortcut…")
        }
        (None, None) => match view {
            LauncherViewId::RootSearch => (&icons::SEARCH, "Search EskaisRun…"),
            LauncherViewId::ClipboardHistory => {
                (&icons::CLIPBOARD_LIST, "Search clipboard history…")
            }
            LauncherViewId::SearchFiles => (&icons::FILE_SEARCH, "Search files by name…"),
            LauncherViewId::Settings => (&icons::SETTINGS, "Search settings…"),
            LauncherViewId::Snippets => (&icons::TEXT_QUOTE, "Search snippets…"),
        },
    };
    let field = text_input(&launcher.input, ENTRY)
        .key(QUERY)
        .label(placeholder)
        .single_line()
        .grow(1.0)
        .color(paint(|c| c.foreground))
        .placeholder(placeholder, paint(|c| c.muted_foreground))
        .on_edit(|s: &mut Launcher| &mut s.input)
        .on_input_change(|s: &mut Launcher, _| s.on_query());
    row().h(48.0).px(16.0).gap(10.0).center_y().window_drag().child(muted_icon(glyph)).child(field)
}

/// A list with the content of its selected row next to it.
fn list_and_preview(key: &'static str, list: El, preview: Option<El>) -> El {
    let content = row().w_full().grow(1.0).min_h(0.0).child(
        col().key(key).w(LIST_WIDTH).h_full().px(6.0).scroll(ScrollSpec::default()).child(list),
    );
    match preview {
        Some(preview) => {
            content.child(el().w(1.0).h_full().fill(paint(|c| c.border))).child(preview)
        }
        None => content,
    }
}

/// A row of a list or menu. The selected one takes the `item-highlight` fill and inset ring.
fn item_row(height: f32, selected: bool) -> El {
    let (fill, ring) = if selected {
        (paint(|c| c.highlight), paint(|c| c.highlight_border))
    } else {
        (Color::TRANSPARENT, Color::TRANSPARENT)
    };
    row()
        .h(height)
        .px(10.0)
        .gap(8.0)
        .radius(height / 2.0)
        .center_y()
        .fill(fill)
        .border(1.0, ring)
        .hover(if selected { fill } else { paint(|c| c.hover) })
}

fn muted_icon(glyph: &'static Icon) -> El {
    icon(glyph, ICON_SIZE).color(paint(|c| c.muted_foreground))
}

fn root_content(launcher: &Launcher) -> El {
    if launcher.root_results.is_empty() {
        return if launcher.applications_loading {
            empty("Indexing applications…", "Results will appear as soon as the index is ready")
        } else {
            empty("No matching results", "Try a different application or command")
        };
    }
    let selected = launcher.selected_root().map(|item| item.key.to_string());
    let list = col()
        .key("results")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            launcher.root_results.len(),
            ROOT_ROW_HEIGHT,
            |s: &Launcher, index| {
                s.root_results.get(index).map_or_default(|item| Cow::Owned(item.key.to_string()))
            },
            root_row,
        )
        .virtual_selected_row(selected.as_deref())
        .reveal_selected(true);
    col()
        .key("root-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .py(6.0)
        .scroll(ScrollSpec::default())
        .child(list)
}

fn root_row(launcher: &Launcher, index: usize) -> El {
    let Some(item) = launcher.root_results.get(index) else {
        return el();
    };
    let selected = index == launcher.state.selected_result();
    let mut content = item_row(ROOT_ROW_HEIGHT, selected)
        .role("option")
        .label(item.title.clone())
        .child(root_icon(launcher, item))
        .child(
            text(item.title.clone()).font(BODY).color(paint(|c| c.foreground)).truncate().shrink(),
        );
    let entry = launcher.application(&item.key);
    let folder = entry.and_then(|entry| entry.subtitle.clone()).unwrap_or_default();
    content = content.child(
        text(folder)
            .font(CAPTION)
            .color(paint(|c| c.muted_foreground))
            .truncate()
            .grow(1.0)
            .shrink(),
    );
    if let Some(alias) = &item.alias {
        content = content.child(badge(alias));
    }
    if let Some(hotkey) = launcher.hotkey_label(&item.key) {
        content = content.child(shortcut(hotkey));
    }
    let kind = match entry.map(|entry| entry.packaging) {
        None if item.key.kind == RootItemKind::WebPage => "Browser",
        None => "Command",
        Some(ApplicationPackaging::Packaged) => "Store App",
        Some(ApplicationPackaging::ClassicWin32) => "Application",
    };
    let key = item.key.clone();
    content.child(text(kind).font(CAPTION).color(paint(|c| c.muted_foreground))).on_press(
        move |s: &mut Launcher| {
            if let Some(index) = s.root_results.iter().position(|item| item.key == key) {
                s.click_result(index);
            }
        },
    )
}

fn root_icon(launcher: &Launcher, item: &RootItem) -> El {
    let tile = el().w(20.0).h(20.0);
    if let Some(icon) = launcher.icons.get(&item.key.id) {
        return tile.pixels_fit(icon, SurfaceFit::Fit);
    }
    let tile = tile.center();
    if let Some(command) = command_for_key(&item.key) {
        let glyph = match command {
            CommandId::AnnotateArea => &icons::PENCIL,
            CommandId::CaptureArea => &icons::CROP,
            CommandId::CaptureText => &icons::SCAN_TEXT,
            CommandId::ClipboardHistory => &icons::CLIPBOARD_LIST,
            CommandId::SearchFiles => &icons::FILE_SEARCH,
            CommandId::Settings => &icons::SETTINGS,
            CommandId::Snippets => &icons::TEXT_QUOTE,
        };
        return tile.child(icon(glyph, ICON_SIZE).color(paint(|c| c.foreground)));
    }
    if item.key.kind == RootItemKind::WebPage {
        return tile.child(muted_icon(&icons::GLOBE));
    }
    let tile = tile.radius(6.0).fill(paint(|c| c.muted));
    tile.child(text(fallback_glyph(&item.title)).font(CAPTION).color(paint(|c| c.muted_foreground)))
}

fn footer(launcher: &Launcher, view: LauncherViewId) -> El {
    let hint = |key: &str, label: &'static str| {
        row()
            .gap(6.0)
            .center_y()
            .child(text(label).font(CAPTION).color(paint(|c| c.muted_foreground)))
            .child(shortcut(key))
    };
    let mut bar = row().h(40.0).px(16.0).gap(14.0).center_y().child(
        text(launcher.status.clone())
            .key("status")
            .role("status")
            .font(CAPTION)
            .color(paint(|c| c.muted_foreground))
            .truncate()
            .grow(1.0)
            .shrink(),
    );
    if launcher.drafting() {
        bar = bar.child(
            hint("Ctrl+Enter", "Save")
                .key("save-snippet")
                .role("button")
                .label("Save the snippet")
                .on_press(|s: &mut Launcher, tx: &mut Tx| s.save_draft(tx)),
        );
    }
    if launcher.editing.is_some() || launcher.recording_hotkey.is_some() {
        return bar.child(hint("Esc", "Cancel"));
    }
    bar = match view {
        LauncherViewId::RootSearch => {
            if let Update::Available(version) = &launcher.settings.update {
                bar = bar.child(update_notice(version));
            }
            bar.child(hint("Enter", "Open"))
        }
        LauncherViewId::ClipboardHistory => {
            bar.child(hint("Ctrl+P", "Pin")).child(hint("Enter", "Paste"))
        }
        LauncherViewId::SearchFiles => bar.child(hint("Enter", "Open")),
        LauncherViewId::Settings => bar.child(hint("Enter", "Change")),
        LauncherViewId::Snippets => bar
            .child(
                hint("Ctrl+N", "New")
                    .key("new-snippet")
                    .role("button")
                    .label("New snippet")
                    .on_press(|s: &mut Launcher| s.run_snippet_action(SnippetAction::New)),
            )
            .child(hint("Enter", "Paste")),
    };
    bar.child(
        hint("Tab", "Actions")
            .key("actions-hint")
            .role("button")
            .label("Show actions")
            .on_press(|s: &mut Launcher| s.toggle_actions()),
    )
}

/// A click opens the page to download it. From the keyboard, Settings does.
fn update_notice(version: &str) -> El {
    row()
        .key("update-notice")
        .role("button")
        .label("Download the new version")
        .h(24.0)
        .px(10.0)
        .gap(6.0)
        .radius(12.0)
        .center_y()
        .fill(paint(|c| c.primary))
        .child(icon(&icons::DOWNLOAD, 12.0).color(paint(|c| c.primary_foreground)))
        .child(
            text(format!("EskaisRun {version}")).font(LABEL).color(paint(|c| c.primary_foreground)),
        )
        .on_press(|s: &mut Launcher| s.open_download())
}

/// One entry of the action menu.
struct MenuItem {
    icon: &'static Icon,
    label: &'static str,
    shortcut: &'static str,
    destructive: bool,
    /// Starts a new group, so a line goes above it.
    group: bool,
}

fn root_menu_item(action: RootItemAction) -> MenuItem {
    let (icon, shortcut) = match action {
        RootItemAction::Open => (&icons::EXTERNAL_LINK, "Enter"),
        RootItemAction::RunAsAdministrator => (&icons::SHIELD, "Ctrl+Enter"),
        RootItemAction::ShowInExplorer => (&icons::FOLDER_OPEN, "Ctrl+Shift+F"),
        RootItemAction::Configure(RootConfigAction::SetHotkey | RootConfigAction::ClearHotkey) => {
            (&icons::KEYBOARD, "")
        }
        RootItemAction::Configure(RootConfigAction::SetAlias | RootConfigAction::ClearAlias) => {
            (&icons::PENCIL, "")
        }
    };
    let group = action == RootItemAction::Configure(RootConfigAction::SetHotkey);
    MenuItem { icon, label: action.label(), shortcut, destructive: false, group }
}

fn action_panel(launcher: &Launcher) -> El {
    let items: Vec<MenuItem> = match launcher.state.active_view() {
        LauncherViewId::RootSearch => launcher.selected_root().map_or_else(Vec::new, |item| {
            launcher.root_actions(item).into_iter().map(root_menu_item).collect()
        }),
        LauncherViewId::ClipboardHistory => {
            launcher.selected_clip().map_or_else(Vec::new, |entry| {
                let confirming = launcher.confirming == Some(Confirming::ClearUnpinned);
                clip_actions(clip_traits(entry))
                    .into_iter()
                    .map(|action| clipboard::clip_menu_item(action, entry.pinned, confirming))
                    .collect()
            })
        }
        LauncherViewId::SearchFiles => {
            FileAction::ALL.into_iter().map(files::file_menu_item).collect()
        }
        LauncherViewId::Settings => launcher.selected_setting().map_or_else(Vec::new, |row| {
            launcher.setting_actions(row).into_iter().map(settings::setting_menu_item).collect()
        }),
        LauncherViewId::Snippets => {
            let confirming = launcher.confirming == Some(Confirming::DeleteSnippet);
            SnippetAction::ALL
                .into_iter()
                .map(|action| snippets::snippet_menu_item(action, confirming))
                .collect()
        }
    };
    let selected = launcher.state.selected_action();
    let mut menu = col()
        .key("actions")
        .role("menu")
        .label("Actions")
        .pin(None, None, Some(10.0), Some(46.0))
        .w(300.0)
        .padding(6.0)
        .radius(22.0)
        .fill(paint(|c| c.popover))
        .border(1.0, paint(|c| c.kbd_border))
        .shadow(8.0, 24.0, Color::BLACK.alpha(0.5));
    for (index, item) in items.into_iter().enumerate() {
        if item.group {
            menu = menu.child(col().w_full().py(6.0).child(separator()));
        }
        let (ink, glyph) = if item.destructive {
            (paint(|c| c.destructive), paint(|c| c.destructive))
        } else {
            (paint(|c| c.foreground), paint(|c| c.muted_foreground))
        };
        menu = menu.child(
            item_row(ROW_HEIGHT, index == selected)
                .key(format!("action-{index}"))
                .role("menuitem")
                .label(item.label)
                .child(icon(item.icon, ICON_SIZE).color(glyph))
                .child(text(item.label).font(BODY).color(ink))
                .child(spacer())
                .child(shortcut(item.shortcut))
                .on_press(move |s: &mut Launcher| s.execute_action(index)),
        );
    }
    menu
}

/// The keys of a shortcut such as `Ctrl+P`, one cap each. Nothing for an empty one.
fn shortcut(keys: &str) -> El {
    row().gap(4.0).center_y().children(keys.split('+').filter(|key| !key.is_empty()).map(|key| {
        let name = match key {
            "Up" => "↑",
            "Down" => "↓",
            _ => key,
        };
        row()
            .h(20.0)
            .min_w(20.0)
            .px(6.0)
            .radius(6.0)
            .center()
            .fill(paint(|c| c.muted))
            .border(1.0, paint(|c| c.kbd_border))
            .child(
                text(name.to_owned())
                    .font(TextStyle::new(11.0, 500.0).lh(14.0))
                    .color(paint(|c| c.muted_foreground)),
            )
    }))
}

fn badge(label: &str) -> El {
    row()
        .h(20.0)
        .px(8.0)
        .radius(10.0)
        .center_y()
        .fill(paint(|c| c.muted))
        .border(1.0, paint(|c| c.kbd_border))
        .child(text(label.to_owned()).font(LABEL).color(paint(|c| c.foreground)))
}

fn separator() -> El {
    el().h(1.0).w_full().fill(paint(|c| c.border))
}

fn empty(title: &str, detail: &str) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(6.0)
        .child(text(title.to_owned()).font(STRONG).color(paint(|c| c.foreground)))
        .child(text(detail.to_owned()).font(CAPTION).color(paint(|c| c.muted_foreground)))
}
