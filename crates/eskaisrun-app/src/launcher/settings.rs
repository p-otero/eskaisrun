//! Settings: the shortcut of the launcher, the search engine, new versions and ignored applications.

use eskaisrun_core::{
    LauncherViewId,
    settings::{SettingAction, is_newer},
    web::SearchEngine,
};
use eskaisrun_providers::clipboard::{Settings, StoredCommandHotkey};

use super::{HotkeyOwner, Launcher};
use crate::runtime::{SettingCommand, open_download_page};

/// Version of this program.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const HOUR: i64 = 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SettingRow {
    Shortcut,
    SearchEngine,
    UpdateChecks,
    Version,
    /// An application left out of the clipboard history.
    IgnoredApp(String),
}

impl SettingRow {
    pub(crate) fn title(&self) -> &str {
        match self {
            Self::Shortcut => "Shortcut to Open EskaisRun",
            Self::SearchEngine => "Search the Web With",
            Self::UpdateChecks => "Look for New Versions",
            Self::Version => "Version",
            Self::IgnoredApp(name) => name,
        }
    }
}

/// What is known about newer versions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Update {
    #[default]
    Unknown,
    Checking,
    Latest,
    Available(String),
    Failed(String),
}

pub(crate) struct SettingsState {
    pub stored: Settings,
    pub rows: Vec<SettingRow>,
    pub update: Update,
    /// When the next automatic check may run.
    next_check: i64,
}

impl SettingsState {
    pub(super) fn new(stored: Settings) -> Self {
        Self { stored, rows: Vec::new(), update: Update::default(), next_check: 0 }
    }
}

impl Launcher {
    pub(super) fn refresh_settings(&mut self) {
        let query = self.state.query().trim().to_lowercase();
        let ignored = self.settings.stored.ignored_apps.iter().cloned().map(SettingRow::IgnoredApp);
        let rows = [
            SettingRow::Shortcut,
            SettingRow::SearchEngine,
            SettingRow::UpdateChecks,
            SettingRow::Version,
        ];
        self.settings.rows = rows
            .into_iter()
            .chain(ignored)
            .filter(|row| row.title().to_lowercase().contains(&query))
            .collect();
        self.state.clamp_result_selection(self.settings.rows.len());
    }

    pub(crate) fn selected_setting(&self) -> Option<&SettingRow> {
        (self.state.active_view() == LauncherViewId::Settings)
            .then(|| self.settings.rows.get(self.state.selected_result()))
            .flatten()
    }

    pub(crate) fn setting_actions(&self, row: &SettingRow) -> Vec<SettingAction> {
        match row {
            SettingRow::Shortcut => {
                let default = Settings::default().launcher_hotkey;
                let mut actions = vec![SettingAction::ChangeShortcut];
                if self.settings.stored.launcher_hotkey != default {
                    actions.push(SettingAction::ResetShortcut);
                }
                actions
            }
            SettingRow::SearchEngine => SearchEngine::ALL
                .into_iter()
                .filter(|engine| *engine != self.settings.stored.search_engine)
                .map(SettingAction::SearchWith)
                .collect(),
            SettingRow::UpdateChecks if self.settings.stored.check_updates => {
                vec![SettingAction::TurnUpdatesOff]
            }
            SettingRow::UpdateChecks => vec![SettingAction::TurnUpdatesOn],
            SettingRow::Version if matches!(self.settings.update, Update::Available(_)) => {
                vec![SettingAction::OpenDownload, SettingAction::CheckNow]
            }
            SettingRow::Version => vec![SettingAction::CheckNow],
            SettingRow::IgnoredApp(_) => vec![SettingAction::RecordAgain],
        }
    }

    pub(super) fn run_setting(&mut self, action_index: usize) {
        let Some(row) = self.selected_setting().cloned() else {
            return;
        };
        let Some(action) = self.setting_actions(&row).get(action_index).copied() else {
            return;
        };
        self.state.close_actions();
        match action {
            SettingAction::ChangeShortcut => self.start_recording(HotkeyOwner::Launcher),
            SettingAction::ResetShortcut => {
                self.set_launcher_hotkey(Settings::default().launcher_hotkey);
            }
            SettingAction::SearchWith(engine) => {
                self.settings.stored.search_engine = engine;
                self.runtime.worker.save_setting(SettingCommand::SearchEngine(engine));
            }
            SettingAction::TurnUpdatesOn => {
                self.save_update_checks(true);
                self.check_for_update();
            }
            SettingAction::TurnUpdatesOff => {
                self.settings.update = Update::Unknown;
                self.save_update_checks(false);
            }
            SettingAction::CheckNow => self.check_for_update(),
            SettingAction::OpenDownload => self.open_download(),
            SettingAction::RecordAgain => self.set_ignored(row.title(), false),
        }
    }

    fn save_update_checks(&mut self, enabled: bool) {
        self.settings.stored.check_updates = enabled;
        self.runtime.worker.save_setting(SettingCommand::CheckUpdates(enabled));
    }

    pub(super) fn set_ignored(&mut self, app: &str, ignored: bool) {
        self.runtime.worker.save_setting(SettingCommand::Ignore { app: app.to_owned(), ignored });
        self.status = if ignored {
            format!("Not recording {app} from now on · Ctrl+, undoes it")
        } else {
            format!("Recording {app} again")
        };
    }

    pub(super) fn on_ignored_apps(&mut self, apps: Vec<String>) {
        self.settings.stored.ignored_apps = apps;
        if self.state.active_view() == LauncherViewId::Settings {
            self.refresh_settings();
        }
    }

    /// Use another shortcut for the launcher. The current one stays when Windows refuses it.
    pub(super) fn set_launcher_hotkey(&mut self, hotkey: StoredCommandHotkey) {
        let Some(platform) = &mut self.platform else {
            return;
        };
        match platform.set_launcher_hotkey(&hotkey) {
            Ok(()) => {
                self.status = format!("EskaisRun opens with {}", hotkey.display);
                self.runtime.worker.save_setting(SettingCommand::LauncherHotkey(hotkey.clone()));
                self.settings.stored.launcher_hotkey = hotkey;
                self.recording_hotkey = None;
            }
            Err(error) => self.status = format!("Shortcut unavailable: {error}"),
        }
    }

    fn check_for_update(&mut self) {
        self.settings.update = Update::Checking;
        // An answer sets this again. Without one, as with no network, do not insist.
        self.settings.next_check = self.clock.now + HOUR;
        self.runtime.updates.check();
    }

    /// Look for a new version, at most once a day and only while the user wants it.
    pub(crate) fn check_for_update_when_due(&mut self) {
        self.clock = (self.read_clock)();
        if self.settings.stored.check_updates
            && !matches!(self.settings.update, Update::Checking | Update::Available(_))
            && self.clock.now >= self.settings.next_check
        {
            self.check_for_update();
        }
    }

    pub(super) fn on_update_checked(&mut self, result: Result<String, String>) {
        // Turned off while the answer was on its way.
        if self.settings.update != Update::Checking {
            return;
        }
        self.settings.update = match result {
            Ok(latest) => {
                self.settings.next_check = self.clock.now + 24 * HOUR;
                if is_newer(&latest, VERSION) { Update::Available(latest) } else { Update::Latest }
            }
            Err(error) => Update::Failed(error),
        };
    }

    pub(crate) fn open_download(&mut self) {
        let Update::Available(version) = &self.settings.update else {
            return;
        };
        match open_download_page(version) {
            Ok(()) => self.hide(),
            Err(error) => self.status = error,
        }
    }
}
