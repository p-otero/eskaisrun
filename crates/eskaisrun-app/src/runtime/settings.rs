//! What the clipboard thread does with settings.

use eskaisrun_core::web::SearchEngine;
use eskaisrun_providers::clipboard::{ClipboardStore, StoredCommandHotkey};

use super::{AppEvent, EventSink, clipboard::ClipboardWorker, text};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SettingCommand {
    LauncherHotkey(StoredCommandHotkey),
    CheckUpdates(bool),
    SearchEngine(SearchEngine),
    /// Leave an application out of the history, or record it again.
    Ignore {
        app: String,
        ignored: bool,
    },
}

impl ClipboardWorker {
    pub(crate) fn save_setting(&self, command: SettingCommand) {
        self.send(super::clipboard::WorkerCommand::Setting(command));
    }
}

pub(super) fn run(
    store: &ClipboardStore,
    ui_events: &EventSink,
    command: SettingCommand,
) -> Result<(), String> {
    match command {
        SettingCommand::LauncherHotkey(hotkey) => store.save_launcher_hotkey(&hotkey),
        SettingCommand::CheckUpdates(enabled) => store.save_update_checks(enabled),
        SettingCommand::SearchEngine(engine) => store.save_search_engine(engine),
        SettingCommand::Ignore { app, ignored } => {
            store.set_ignored(&app, ignored).map_err(text)?;
            ui_events.send(AppEvent::IgnoredApps(store.ignored_apps().map_err(text)?));
            Ok(())
        }
    }
    .map_err(text)
}
