//! The Snippets view and its editor.

use std::borrow::Cow;

use eskaisrun_core::snippets::SnippetAction;
use eskaisrun_providers::clipboard::Snippet;
use rune::{El, GrowthSpec, ScrollSpec, col, el, text, text_input};

use super::{
    BODY, CAPTION, MenuItem, ROW_HEIGHT, empty, item_row, list_and_preview, muted_icon, paint,
};
use crate::{
    icons,
    launcher::{Launcher, SNIPPET_TEXT},
    text::one_line,
};

pub(super) fn snippets_content(launcher: &Launcher) -> El {
    if launcher.snippets.shown.is_empty() {
        return if launcher.input.text.is_empty() {
            empty("No snippets yet", "Ctrl+N writes one · Ctrl+S saves one from Clipboard History")
        } else {
            empty("No matching snippets", "Try other words")
        };
    }
    let selected = launcher.selected_snippet();
    let selected_key = selected.map(|snippet| row_key(snippet));
    let list = col()
        .key("snippets")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            launcher.snippets.shown.len(),
            ROW_HEIGHT,
            |s: &Launcher, index| {
                s.snippets.shown.get(index).map_or_default(|snippet| Cow::Owned(row_key(snippet)))
            },
            snippet_row,
        )
        .virtual_selected_row(selected_key.as_deref())
        .reveal_selected(true);
    let list = col().w_full().py(6.0).child(list);
    list_and_preview("snippet-list", list, selected.map(|snippet| preview(snippet)))
}

fn row_key(snippet: &Snippet) -> String {
    format!("snippet-{}", snippet.id)
}

fn snippet_row(launcher: &Launcher, index: usize) -> El {
    let Some(snippet) = launcher.snippets.shown.get(index) else {
        return el();
    };
    let id = snippet.id;
    item_row(ROW_HEIGHT, index == launcher.state.selected_result())
        .role("option")
        .label(snippet.name.clone())
        .child(muted_icon(&icons::TEXT_QUOTE))
        .child(
            text(snippet.name.clone())
                .font(BODY)
                .color(paint(|c| c.foreground))
                .truncate()
                .shrink(),
        )
        .child(
            text(one_line(&snippet.text))
                .font(CAPTION)
                .color(paint(|c| c.muted_foreground))
                .truncate()
                .grow(1.0)
                .shrink(),
        )
        .on_press(move |s: &mut Launcher| {
            if let Some(index) = s.snippets.shown.iter().position(|snippet| snippet.id == id) {
                s.click_result(index);
            }
        })
}

fn preview(snippet: &Snippet) -> El {
    col()
        // A key per snippet starts each preview at its top.
        .key(format!("snippet-preview-{}", snippet.id))
        .grow(1.0)
        .shrink()
        .h_full()
        .min_h(0.0)
        .padding(16.0)
        .scroll(ScrollSpec::default())
        .child(
            text(snippet.text.clone())
                .font(BODY.lh(20.0))
                .color(paint(|c| c.foreground))
                .wrap()
                .w_full(),
        )
}

/// The text of the snippet being written. Its name goes in the search field above.
pub(super) fn editor(launcher: &Launcher) -> El {
    let placeholder = "Text to paste";
    let field = text_input(&launcher.snippets.draft, BODY.lh(20.0))
        .key(SNIPPET_TEXT)
        .label(placeholder)
        .return_inserts_newline(true)
        .w_full()
        .min_h(320.0)
        .color(paint(|c| c.foreground))
        .placeholder(placeholder, paint(|c| c.muted_foreground))
        .on_edit(|s: &mut Launcher| &mut s.snippets.draft);
    col()
        .key("snippet-editor")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(16.0)
        .scroll(ScrollSpec::default())
        .child(field)
}

pub(super) fn snippet_menu_item(action: SnippetAction, confirming: bool) -> MenuItem {
    let icon = match action {
        SnippetAction::Paste => &icons::CLIPBOARD_PASTE,
        SnippetAction::Copy => &icons::COPY,
        SnippetAction::Edit => &icons::PENCIL,
        SnippetAction::New => &icons::PLUS,
        SnippetAction::Delete => &icons::TRASH_2,
    };
    let delete = action == SnippetAction::Delete;
    MenuItem {
        icon,
        label: if confirming && delete { "Confirm: Delete" } else { action.label() },
        shortcut: action.shortcut(),
        destructive: delete,
        group: matches!(action, SnippetAction::Edit | SnippetAction::Delete),
    }
}
