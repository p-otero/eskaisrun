//! What the launcher window draws. Reads the state, never changes it.

mod files;

use std::borrow::Cow;

use eskaisrun_core::{
    CommandId, LauncherMode, LauncherViewId, RootConfigAction, RootItemAction,
    clipboard::{ClipAction, ClipFilter, ClipKind, clip_actions, parse_color},
    files::FileAction,
};
use eskaisrun_providers::{
    applications::ApplicationPackaging, clipboard::ClipboardEntry, root_search::RootItem,
};
use rune::{
    Color, Cx, El, GrowthSpec, Icon, Pixels, ScrollSpec, SurfaceFit, col, el, icon, row, spacer,
    text, text_input,
    tok::{Family, TextStyle},
};

use crate::{
    icons,
    launcher::{ClipRow, Editing, Launcher, QUERY, command_for_key},
    runtime::{ClipPreview, PREVIEW_TEXT_CHARS},
    text::{byte_size, clip_title, count, fallback_glyph, one_line},
};

pub(crate) const WINDOW_SIZE: (f32, f32) = (780.0, 500.0);
const LIST_WIDTH: f32 = 312.0;
/// `--control-height-sm`: rows, menu items and toggles.
const ROW_HEIGHT: f32 = 32.0;
const ROOT_ROW_HEIGHT: f32 = 36.0;
const SECTION_HEIGHT: f32 = 28.0;
const ICON_SIZE: f32 = 16.0;

/// Font files of the app: Geist, the Eskais typeface. Licence: `assets/fonts/OFL.txt`.
pub(crate) const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Geist-Regular.ttf"),
    include_bytes!("../assets/fonts/Geist-Medium.ttf"),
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
        LauncherViewId::ClipboardHistory => clipboard_content(launcher),
        LauncherViewId::SearchFiles => files::files_content(launcher),
    };
    let mut root = col()
        .key("launcher")
        .w_full()
        .h_full()
        .fill(paint(|c| c.popover))
        .child(search_bar(launcher, view))
        .child(separator());
    if view == LauncherViewId::ClipboardHistory {
        root = root.child(filter_bar(launcher));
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
        (None, Some(_)) => (&icons::SEARCH, "Press the new shortcut…"),
        (None, None) => match view {
            LauncherViewId::RootSearch => (&icons::SEARCH, "Search EskaisRun…"),
            LauncherViewId::ClipboardHistory => {
                (&icons::CLIPBOARD_LIST, "Search clipboard history…")
            }
            LauncherViewId::SearchFiles => (&icons::FILE_SEARCH, "Search files by name…"),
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

fn filter_bar(launcher: &Launcher) -> El {
    let mut bar = row().h(42.0).px(10.0).gap(4.0).center_y();
    for (index, filter) in ClipFilter::ALL.into_iter().enumerate() {
        let on = filter == launcher.filter;
        bar = bar.child(
            row()
                .key(format!("filter-{index}"))
                .role("button")
                .label(filter.label())
                .a11y_selected(on)
                .h(26.0)
                .px(12.0)
                .radius(13.0)
                .center_y()
                .fill(if on { paint(|c| c.primary) } else { Color::TRANSPARENT })
                .hover(if on { paint(|c| c.primary) } else { paint(|c| c.hover) })
                .child(text(filter.label()).font(LABEL).color(if on {
                    paint(|c| c.primary_foreground)
                } else {
                    paint(|c| c.muted_foreground)
                }))
                .on_press(move |s: &mut Launcher| s.set_filter(filter)),
        );
    }
    bar.child(spacer()).child(
        text(count(i64::try_from(launcher.clips.len()).unwrap_or(0), "item"))
            .font(CAPTION)
            .color(paint(|c| c.muted_foreground)),
    )
}

fn clipboard_content(launcher: &Launcher) -> El {
    if launcher.clips.is_empty() {
        return if launcher.input.text.is_empty() {
            empty("Nothing here yet", "Text and images you copy will appear here")
        } else {
            empty("No matching items", "Try other words or another type")
        };
    }
    let selected = launcher.selected_clip().map(|entry| clip_key(entry.id));
    let list = col()
        .key("clips")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(launcher.clip_rows.len(), ROW_HEIGHT, list_row_key, list_row)
        .virtual_selected_row(selected.as_deref())
        .reveal_selected(true);

    let mut content = row().w_full().grow(1.0).min_h(0.0).child(
        col()
            .key("clip-list")
            .w(LIST_WIDTH)
            .h_full()
            .px(6.0)
            .scroll(ScrollSpec::default())
            .child(list),
    );
    if let Some(entry) = launcher.selected_clip() {
        content = content
            .child(el().w(1.0).h_full().fill(paint(|c| c.border)))
            .child(preview_pane(launcher, entry));
    }
    content
}

fn clip_key(id: i64) -> String {
    format!("clip-{id}")
}

fn list_row_key(launcher: &Launcher, index: usize) -> Cow<'_, str> {
    match launcher.clip_rows.get(index) {
        Some(ClipRow::Section(section)) => Cow::Borrowed(section.label()),
        Some(ClipRow::Entry(entry)) => {
            launcher.clips.get(*entry).map_or_default(|entry| Cow::Owned(clip_key(entry.id)))
        }
        None => Cow::default(),
    }
}

fn list_row(launcher: &Launcher, index: usize) -> El {
    match launcher.clip_rows.get(index) {
        Some(ClipRow::Section(section)) => row()
            .h(SECTION_HEIGHT)
            .px(10.0)
            .center_y()
            .child(text(section.label()).font(LABEL).color(paint(|c| c.muted_foreground))),
        Some(ClipRow::Entry(entry)) => clip_row(launcher, *entry),
        None => el(),
    }
}

fn clip_row(launcher: &Launcher, index: usize) -> El {
    let Some(entry) = launcher.clips.get(index) else {
        return el();
    };
    let title = clip_title(entry);
    let mut content = item_row(ROW_HEIGHT, index == launcher.state.selected_result())
        .role("option")
        .label(entry.label.as_ref().unwrap_or(&title).clone())
        .child(clip_icon(entry));
    content = match &entry.label {
        Some(label) => content
            .child(
                text(label.clone()).font(STRONG).color(paint(|c| c.foreground)).truncate().shrink(),
            )
            .child(
                text(title)
                    .font(CAPTION)
                    .color(paint(|c| c.muted_foreground))
                    .truncate()
                    .grow(1.0)
                    .shrink(),
            ),
        None => content.child(
            text(title).font(BODY).color(paint(|c| c.foreground)).truncate().grow(1.0).shrink(),
        ),
    };
    if entry.pinned {
        content = content.child(icon(&icons::PIN, 12.0).color(paint(|c| c.muted_foreground)));
    }
    let id = entry.id;
    content.on_press(move |s: &mut Launcher| {
        // The list may have changed since this row was built, so look the entry up again.
        if let Some(index) = s.clips.iter().position(|entry| entry.id == id) {
            s.click_result(index);
        }
    })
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

fn clip_icon(entry: &ClipboardEntry) -> El {
    if let Some([r, g, b]) = parse_color(&entry.text).filter(|_| entry.kind == ClipKind::Color) {
        return el()
            .w(16.0)
            .h(16.0)
            .radius(4.0)
            .fill(Color::srgb_u8(r, g, b))
            .border(1.0, Color::WHITE.alpha(0.2));
    }
    muted_icon(match entry.kind {
        ClipKind::Text | ClipKind::Color => &icons::FILE_TEXT,
        ClipKind::Link => &icons::LINK,
        ClipKind::Code => &icons::CODE,
        ClipKind::Image => &icons::IMAGE,
    })
}

fn preview_pane(launcher: &Launcher, entry: &ClipboardEntry) -> El {
    let loaded = launcher.preview_of(entry.id);
    let shown = match loaded {
        Some(ClipPreview::Text(full)) => full.as_str(),
        _ => entry.text.as_str(),
    };
    let body = match loaded {
        Some(ClipPreview::Image(pixels)) => image_preview(pixels),
        Some(ClipPreview::Failed(error)) => empty("Preview unavailable", error),
        _ if entry.image.is_some() => col().grow(1.0),
        _ => text_preview(entry, shown),
    };
    col()
        .key("preview")
        .grow(1.0)
        .shrink()
        .h_full()
        .child(body)
        .child(separator())
        .child(details(launcher, entry, shown))
}

fn image_preview(pixels: &Pixels) -> El {
    let picture = el()
        .key("preview-image")
        .role("img")
        .label("Copied image")
        .pixels_fit(pixels, SurfaceFit::Fit);
    // Icons and other small images stay at their own size instead of being blown up.
    let picture = match pixels.size() {
        (width @ 0..=200, height @ 0..=120) => picture.w(points(width)).h(points(height)),
        _ => picture.w_full().grow(1.0).min_h(0.0),
    };
    col().w_full().grow(1.0).min_h(0.0).padding(16.0).center().child(picture)
}

fn points(pixels: u32) -> f32 {
    u16::try_from(pixels).map_or_else(|_| f32::from(u16::MAX), f32::from)
}

fn text_preview(entry: &ClipboardEntry, shown: &str) -> El {
    let mut body = col()
        // A key per entry starts each preview at its top.
        .key(format!("preview-text-{}", entry.id))
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .scroll(ScrollSpec::default());
    if let Some([r, g, b]) = parse_color(shown).filter(|_| entry.kind == ClipKind::Color) {
        body = body.child(
            el().w_full()
                .h(120.0)
                .radius(10.0)
                .fill(Color::srgb_u8(r, g, b))
                .border(1.0, Color::WHITE.alpha(0.12)),
        );
    }
    let style = if entry.kind == ClipKind::Code { CODE } else { BODY.lh(20.0) };
    body.child(text(shown.to_owned()).font(style).color(paint(|c| c.foreground)).wrap().w_full())
}

fn details(launcher: &Launcher, entry: &ClipboardEntry, shown: &str) -> El {
    let size = match entry.image {
        Some(image) => {
            format!("{} × {} · {}", image.width, image.height, byte_size(image.byte_size))
        }
        None => text_size(entry, shown),
    };
    let mut lines = vec![("Size", size)];
    if let Some(source) = &entry.source_app {
        lines.push(("Copied from", one_line(source)));
    }
    lines.push(("Copied", launcher.clock.describe(entry.created_at)));
    if entry.use_count > 0 {
        let last = launcher.clock.describe(entry.last_used_at);
        lines.push(("Used", format!("{} · {last}", count(entry.use_count, "time"))));
    }
    let line = |name: &'static str| {
        row()
            .h(24.0)
            .gap(12.0)
            .center_y()
            .child(text(name).font(CAPTION).color(paint(|c| c.muted_foreground)))
            .child(spacer())
    };
    col()
        .key("details")
        .w_full()
        .px(16.0)
        .py(10.0)
        .child(line("Type").child(badge(entry.kind.label())))
        .children(lines.into_iter().map(|(name, value)| {
            line(name)
                .child(text(value).font(CAPTION).color(paint(|c| c.foreground)).truncate().shrink())
        }))
}

fn text_size(entry: &ClipboardEntry, shown: &str) -> String {
    let characters = count(entry.char_count, "character");
    let complete = shown.chars().count() == usize::try_from(entry.char_count).unwrap_or(0);
    if !complete {
        let limit = i64::try_from(PREVIEW_TEXT_CHARS).unwrap_or(i64::MAX);
        return if entry.char_count > limit {
            format!("{characters} · showing the first {limit}")
        } else {
            characters
        };
    }
    let words = i64::try_from(shown.split_whitespace().count()).unwrap_or(0);
    let lines = i64::try_from(shown.lines().count()).unwrap_or(0);
    format!("{characters} · {} · {}", count(words, "word"), count(lines, "line"))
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
            CommandId::ClipboardHistory => &icons::CLIPBOARD_LIST,
            CommandId::SearchFiles => &icons::FILE_SEARCH,
        };
        return tile.child(icon(glyph, ICON_SIZE).color(paint(|c| c.foreground)));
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
    if launcher.editing.is_some() || launcher.recording_hotkey.is_some() {
        return bar.child(hint("Esc", "Cancel"));
    }
    if view == LauncherViewId::ClipboardHistory {
        bar = bar.child(hint("Ctrl+P", "Pin")).child(hint("Enter", "Paste"));
    } else {
        bar = bar.child(hint("Enter", "Open"));
    }
    bar.child(
        hint("Tab", "Actions")
            .key("actions-hint")
            .role("button")
            .label("Show actions")
            .on_press(|s: &mut Launcher| s.toggle_actions()),
    )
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

fn clip_menu_item(action: ClipAction, pinned: bool, confirm_clear: bool) -> MenuItem {
    let icon = match action {
        ClipAction::Paste => &icons::CLIPBOARD_PASTE,
        ClipAction::Copy => &icons::COPY,
        ClipAction::TogglePin if pinned => &icons::PIN_OFF,
        ClipAction::TogglePin => &icons::PIN,
        ClipAction::SetLabel => &icons::PENCIL,
        ClipAction::MovePinUp => &icons::ARROW_UP,
        ClipAction::MovePinDown => &icons::ARROW_DOWN,
        ClipAction::Delete => &icons::TRASH_2,
        ClipAction::ClearUnpinned => &icons::ERASER,
    };
    let label = if confirm_clear && action == ClipAction::ClearUnpinned {
        "Confirm: Delete All"
    } else {
        action.label(pinned)
    };
    MenuItem {
        icon,
        label,
        shortcut: action.shortcut(),
        destructive: matches!(action, ClipAction::Delete | ClipAction::ClearUnpinned),
        group: matches!(action, ClipAction::TogglePin | ClipAction::Delete),
    }
}

fn action_panel(launcher: &Launcher) -> El {
    let items: Vec<MenuItem> = match launcher.state.active_view() {
        LauncherViewId::RootSearch => launcher.selected_root().map_or_else(Vec::new, |item| {
            launcher.root_actions(item).into_iter().map(root_menu_item).collect()
        }),
        LauncherViewId::ClipboardHistory => {
            launcher.selected_clip().map_or_else(Vec::new, |entry| {
                clip_actions(entry.pinned)
                    .into_iter()
                    .map(|action| clip_menu_item(action, entry.pinned, launcher.confirm_clear))
                    .collect()
            })
        }
        LauncherViewId::SearchFiles => {
            FileAction::ALL.into_iter().map(files::file_menu_item).collect()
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
