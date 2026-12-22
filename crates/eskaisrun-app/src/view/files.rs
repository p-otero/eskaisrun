//! The Search Files view.

use std::borrow::Cow;

use eskaisrun_core::files::FileAction;
use eskaisrun_providers::files::FileEntry;
use rune::{El, GrowthSpec, Icon, ScrollSpec, col, el, text};

use super::{BODY, CAPTION, MenuItem, ROOT_ROW_HEIGHT, empty, item_row, muted_icon, paint};
use crate::{
    icons,
    launcher::{FileSearch, Launcher},
    text::short_folder,
};

pub(super) fn files_content(launcher: &Launcher) -> El {
    if launcher.files.entries.is_empty() {
        return match &launcher.files.search {
            FileSearch::Failed(error) => empty("Files cannot be searched", error),
            FileSearch::Done => {
                empty("No matching files", "Only folders indexed by Windows are searched")
            }
            FileSearch::Running { .. } | FileSearch::Closed => col().w_full().grow(1.0),
        };
    }
    let selected = launcher.selected_file().map(|file| file.path.as_str());
    let list = col()
        .key("files")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(launcher.files.entries.len(), ROOT_ROW_HEIGHT, file_key, file_row)
        .virtual_selected_row(selected)
        .reveal_selected(true);
    col()
        .key("file-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .py(6.0)
        .scroll(ScrollSpec::default())
        .child(list)
}

fn file_key(launcher: &Launcher, index: usize) -> Cow<'_, str> {
    launcher.files.entries.get(index).map_or_default(|file| Cow::Borrowed(file.path.as_str()))
}

fn file_row(launcher: &Launcher, index: usize) -> El {
    let Some(file) = launcher.files.entries.get(index) else {
        return el();
    };
    let muted = |value: String| text(value).font(CAPTION).color(paint(|c| c.muted_foreground));
    let mut content = item_row(ROOT_ROW_HEIGHT, index == launcher.state.selected_result())
        .role("option")
        .label(file.name().to_owned())
        .child(muted_icon(file_icon(file)))
        .child(
            text(file.name().to_owned())
                .font(BODY)
                .color(paint(|c| c.foreground))
                .truncate()
                .shrink(),
        )
        .child(muted(short_folder(file.folder())).truncate().grow(1.0).shrink());
    if file.modified_at > 0 {
        content = content.child(muted(launcher.clock.describe(file.modified_at)));
    }
    let path = file.path.clone();
    content.on_press(move |s: &mut Launcher| {
        // The list may have changed since this row was built, so look the file up again.
        if let Some(index) = s.files.entries.iter().position(|file| file.path == path) {
            s.click_result(index);
        }
    })
}

fn file_icon(file: &FileEntry) -> &'static Icon {
    if file.is_folder {
        return &icons::FOLDER;
    }
    match file.extension().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "heic" | "psd" => {
            &icons::IMAGE
        }
        "rs" | "js" | "ts" | "tsx" | "jsx" | "py" | "cs" | "cpp" | "c" | "h" | "java" | "go"
        | "html" | "css" | "json" | "toml" | "yaml" | "yml" | "xml" | "sql" | "sh" | "ps1"
        | "php" => &icons::CODE,
        "txt" | "md" | "pdf" | "doc" | "docx" | "odt" | "rtf" | "xls" | "xlsx" | "csv" | "ppt"
        | "pptx" | "log" => &icons::FILE_TEXT,
        _ => &icons::FILE,
    }
}

pub(super) const fn file_menu_item(action: FileAction) -> MenuItem {
    let icon = match action {
        FileAction::Open => &icons::EXTERNAL_LINK,
        FileAction::ShowInExplorer => &icons::FOLDER_OPEN,
        FileAction::CopyPath => &icons::COPY,
    };
    MenuItem {
        icon,
        label: action.label(),
        shortcut: action.shortcut(),
        destructive: false,
        group: false,
    }
}
