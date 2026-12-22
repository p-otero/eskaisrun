//! The Clipboard History view.

use std::borrow::Cow;

use eskaisrun_core::clipboard::{ClipAction, ClipFilter, ClipKind, parse_color};
use eskaisrun_providers::clipboard::ClipboardEntry;
use rune::{
    Color, El, GrowthSpec, Pixels, ScrollSpec, SurfaceFit, col, el, icon, row, spacer, text,
};

use super::{
    BODY, CAPTION, CODE, LABEL, MenuItem, ROW_HEIGHT, SECTION_HEIGHT, STRONG, badge, empty,
    item_row, list_and_preview, muted_icon, paint, separator,
};
use crate::{
    icons,
    launcher::{ClipRow, Launcher},
    runtime::{ClipPreview, PREVIEW_TEXT_CHARS},
    text::{byte_size, clip_title, count, one_line},
};

pub(super) fn filter_bar(launcher: &Launcher) -> El {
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

pub(super) fn clipboard_content(launcher: &Launcher) -> El {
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

    let preview = launcher.selected_clip().map(|entry| preview_pane(launcher, entry));
    list_and_preview("clip-list", list, preview)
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
    if let Some(found) = entry.image_text.as_deref().filter(|found| !found.is_empty()) {
        lines.push(("Text", one_line(found)));
    }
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

pub(super) fn clip_menu_item(action: ClipAction, pinned: bool, confirming: bool) -> MenuItem {
    let icon = match action {
        ClipAction::Paste => &icons::CLIPBOARD_PASTE,
        ClipAction::Copy => &icons::COPY,
        ClipAction::CopyImageText => &icons::SCAN_TEXT,
        ClipAction::TogglePin if pinned => &icons::PIN_OFF,
        ClipAction::TogglePin => &icons::PIN,
        ClipAction::SetLabel => &icons::PENCIL,
        ClipAction::MovePinUp => &icons::ARROW_UP,
        ClipAction::MovePinDown => &icons::ARROW_DOWN,
        ClipAction::SaveAsSnippet => &icons::TEXT_QUOTE,
        ClipAction::Delete => &icons::TRASH_2,
        ClipAction::IgnoreSource => &icons::BAN,
        ClipAction::ClearUnpinned => &icons::ERASER,
    };
    let label = if confirming && action == ClipAction::ClearUnpinned {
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
