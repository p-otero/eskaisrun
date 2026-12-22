//! The Settings view.

use std::borrow::Cow;

use eskaisrun_core::settings::SettingAction;
use rune::{El, GrowthSpec, ScrollSpec, col, el, text};

use super::{BODY, CAPTION, MenuItem, ROOT_ROW_HEIGHT, badge, empty, item_row, muted_icon, paint};
use crate::{
    icons,
    launcher::{Launcher, SettingRow, Update, VERSION},
};

pub(super) fn settings_content(launcher: &Launcher) -> El {
    if launcher.settings.rows.is_empty() {
        return empty("No matching settings", "Try other words");
    }
    let selected = launcher.selected_setting().map(row_key);
    let list = col()
        .key("settings")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            launcher.settings.rows.len(),
            ROOT_ROW_HEIGHT,
            |s: &Launcher, index| {
                s.settings.rows.get(index).map_or_default(|row| Cow::Owned(row_key(row)))
            },
            setting_row,
        )
        .virtual_selected_row(selected.as_deref())
        .reveal_selected(true);
    let help = "To leave an application out of Clipboard History, select something copied from it \
                and choose Stop Recording This Application.";
    col()
        .key("setting-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .py(6.0)
        .scroll(ScrollSpec::default())
        .child(list)
        .child(
            col().w_full().px(10.0).py(10.0).child(
                text(help).font(CAPTION).color(paint(|c| c.muted_foreground)).wrap().w_full(),
            ),
        )
}

fn row_key(row: &SettingRow) -> String {
    match row {
        SettingRow::Shortcut => "setting-shortcut".to_owned(),
        SettingRow::SearchEngine => "setting-search-engine".to_owned(),
        SettingRow::UpdateChecks => "setting-updates".to_owned(),
        SettingRow::Version => "setting-version".to_owned(),
        SettingRow::IgnoredApp(name) => format!("ignored-{name}"),
    }
}

fn setting_row(launcher: &Launcher, index: usize) -> El {
    let Some(setting) = launcher.settings.rows.get(index) else {
        return el();
    };
    let muted = |value: String| text(value).font(CAPTION).color(paint(|c| c.muted_foreground));
    let glyph = match setting {
        SettingRow::Shortcut => &icons::KEYBOARD,
        SettingRow::SearchEngine => &icons::GLOBE,
        SettingRow::UpdateChecks => &icons::BELL,
        SettingRow::Version => &icons::DOWNLOAD,
        SettingRow::IgnoredApp(_) => &icons::BAN,
    };
    let content = item_row(ROOT_ROW_HEIGHT, index == launcher.state.selected_result())
        .role("option")
        .label(setting.title().to_owned())
        .child(muted_icon(glyph))
        .child(
            text(setting.title().to_owned())
                .font(BODY)
                .color(paint(|c| c.foreground))
                .truncate()
                .shrink(),
        );
    let (detail, value) = match setting {
        SettingRow::Shortcut => {
            (String::new(), super::shortcut(&launcher.settings.stored.launcher_hotkey.display))
        }
        SettingRow::SearchEngine => {
            (String::new(), badge(launcher.settings.stored.search_engine.name()))
        }
        SettingRow::UpdateChecks => {
            let on = launcher.settings.stored.check_updates;
            ("Asks GitHub once a day".to_owned(), badge(if on { "On" } else { "Off" }))
        }
        SettingRow::Version => (update_detail(&launcher.settings.update), badge(VERSION)),
        SettingRow::IgnoredApp(_) => {
            ("Not recorded in Clipboard History".to_owned(), badge("Ignored"))
        }
    };
    let key = row_key(setting);
    content.child(muted(detail).truncate().grow(1.0).shrink()).child(value).on_press(
        move |s: &mut Launcher| {
            if let Some(index) = s.settings.rows.iter().position(|row| row_key(row) == key) {
                s.click_result(index);
            }
        },
    )
}

fn update_detail(update: &Update) -> String {
    match update {
        Update::Unknown => String::new(),
        Update::Checking => "Checking…".to_owned(),
        Update::Latest => "This is the latest version".to_owned(),
        Update::Available(version) => format!("{version} is available"),
        Update::Failed(error) => format!("Could not check: {error}"),
    }
}

pub(super) const fn setting_menu_item(action: SettingAction) -> MenuItem {
    let icon = match action {
        SettingAction::ChangeShortcut => &icons::KEYBOARD,
        SettingAction::ResetShortcut | SettingAction::CheckNow => &icons::REFRESH_CW,
        SettingAction::SearchWith(_) => &icons::GLOBE,
        SettingAction::TurnUpdatesOn | SettingAction::TurnUpdatesOff => &icons::BELL,
        SettingAction::OpenDownload => &icons::EXTERNAL_LINK,
        SettingAction::RecordAgain => &icons::CLIPBOARD_LIST,
    };
    MenuItem { icon, label: action.label(), shortcut: "", destructive: false, group: false }
}
