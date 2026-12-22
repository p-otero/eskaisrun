//! Platform-agnostic launcher domain and interaction state.

use std::fmt;

pub mod clipboard;
pub mod files;
pub mod settings;
pub mod snippets;
pub mod web;

/// Identifies the high-level source of a launcher result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Application,
    Clipboard,
    Secret,
    File,
}

/// Stable identifier for a built-in `EskaisRun` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandId {
    AnnotateArea,
    CaptureArea,
    CaptureText,
    ClipboardHistory,
    SearchFiles,
    Settings,
    Snippets,
}

impl CommandId {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AnnotateArea => "annotate-area",
            Self::CaptureArea => "capture-area",
            Self::CaptureText => "capture-text",
            Self::ClipboardHistory => "clipboard-history",
            Self::SearchFiles => "search-files",
            Self::Settings => "settings",
            Self::Snippets => "snippets",
        }
    }
}

/// Category used to group built-in commands in Root Search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandCategory {
    Utilities,
}

/// A launcher surface that can be addressed by a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LauncherViewId {
    #[default]
    RootSearch,
    ClipboardHistory,
    SearchFiles,
    Settings,
    Snippets,
}

/// Where a dedicated view was opened from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewOrigin {
    #[default]
    RootSearch,
    DirectHotkey,
}

/// Execution target for a built-in command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandTarget {
    View(LauncherViewId),
    Capture(CaptureKind),
}

/// What happens once a part of the screen is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    /// It is copied at once.
    Copy,
    /// The user can draw on it first.
    Annotate,
    /// Only the text in it is copied.
    Text,
}

/// Immutable metadata for a built-in command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandDefinition {
    pub id: CommandId,
    pub name: &'static str,
    pub category: CommandCategory,
    pub icon: Option<&'static str>,
    pub target: CommandTarget,
}

/// Kind of Root Search item exposed on the shared launcher surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RootItemKind {
    Application,
    BuiltInCommand,
    /// Its identifier is the address.
    WebPage,
}

impl RootItemKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Application => "application",
            Self::BuiltInCommand => "built-in-command",
            Self::WebPage => "web-page",
        }
    }
}

/// Stable identity of a Root Search item across application index refreshes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RootItemKey {
    pub kind: RootItemKind,
    pub id: String,
}

impl RootItemKey {
    #[must_use]
    pub fn new(kind: RootItemKind, id: impl Into<String>) -> Self {
        Self { kind, id: id.into() }
    }
}

impl fmt::Display for RootItemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind.as_str(), self.id)
    }
}

/// Slot name used to register and persist an item's global shortcut.
#[must_use]
pub fn hotkey_slot(key: &RootItemKey) -> String {
    format!("item:{}:{}", key.kind.as_str(), key.id)
}

/// Configuration actions offered from the Root Search action panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootConfigAction {
    SetHotkey,
    ClearHotkey,
    SetAlias,
    ClearAlias,
}

/// Actions shown in the Root Search action panel for a selected item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootItemAction {
    Open,
    RunAsAdministrator,
    ShowInExplorer,
    Configure(RootConfigAction),
}

impl RootItemAction {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::RunAsAdministrator => "Run as administrator",
            Self::ShowInExplorer => "Show in Explorer",
            Self::Configure(RootConfigAction::SetHotkey) => "Configure · Set Hotkey",
            Self::Configure(RootConfigAction::ClearHotkey) => "Configure · Clear Hotkey",
            Self::Configure(RootConfigAction::SetAlias) => "Configure · Set Alias",
            Self::Configure(RootConfigAction::ClearAlias) => "Configure · Clear Alias",
        }
    }

    #[must_use]
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::RunAsAdministrator => "ctrl+enter",
            Self::ShowInExplorer => "ctrl+shift+f",
            Self::Open | Self::Configure(_) => "enter",
        }
    }
}

/// What decides the actions of a Root Search item, besides its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RootItemTraits {
    pub has_alias: bool,
    pub has_hotkey: bool,
    pub supports_administrator_actions: bool,
}

/// Action panel entries for a selected Root Search item.
#[must_use]
pub fn root_item_actions(kind: RootItemKind, traits: RootItemTraits) -> Vec<RootItemAction> {
    let mut actions = vec![RootItemAction::Open];
    // It only lasts as long as the query, so there is nothing to configure.
    if kind == RootItemKind::WebPage {
        return actions;
    }
    if kind == RootItemKind::Application && traits.supports_administrator_actions {
        actions.push(RootItemAction::RunAsAdministrator);
        actions.push(RootItemAction::ShowInExplorer);
    }

    actions.push(RootItemAction::Configure(RootConfigAction::SetHotkey));
    if traits.has_hotkey {
        actions.push(RootItemAction::Configure(RootConfigAction::ClearHotkey));
    }
    actions.push(RootItemAction::Configure(RootConfigAction::SetAlias));
    if traits.has_alias {
        actions.push(RootItemAction::Configure(RootConfigAction::ClearAlias));
    }
    actions
}

pub const ANNOTATE_AREA_COMMAND: CommandDefinition = CommandDefinition {
    id: CommandId::AnnotateArea,
    name: "Screenshot and Annotate",
    category: CommandCategory::Utilities,
    icon: Some("A"),
    target: CommandTarget::Capture(CaptureKind::Annotate),
};

pub const CAPTURE_AREA_COMMAND: CommandDefinition = CommandDefinition {
    id: CommandId::CaptureArea,
    name: "Screenshot Area",
    category: CommandCategory::Utilities,
    icon: Some("X"),
    target: CommandTarget::Capture(CaptureKind::Copy),
};

pub const CAPTURE_TEXT_COMMAND: CommandDefinition = CommandDefinition {
    id: CommandId::CaptureText,
    name: "Copy Text from Screen",
    category: CommandCategory::Utilities,
    icon: Some("T"),
    target: CommandTarget::Capture(CaptureKind::Text),
};

/// Clipboard History is deliberately a command, not a Root Search provider.
pub const CLIPBOARD_HISTORY_COMMAND: CommandDefinition = CommandDefinition {
    id: CommandId::ClipboardHistory,
    name: "Clipboard History",
    category: CommandCategory::Utilities,
    icon: Some("C"),
    target: CommandTarget::View(LauncherViewId::ClipboardHistory),
};

/// Files have their own view for the same reason: a long list would bury the applications.
pub const SEARCH_FILES_COMMAND: CommandDefinition = CommandDefinition {
    id: CommandId::SearchFiles,
    name: "Search Files",
    category: CommandCategory::Utilities,
    icon: Some("F"),
    target: CommandTarget::View(LauncherViewId::SearchFiles),
};

pub const SETTINGS_COMMAND: CommandDefinition = CommandDefinition {
    id: CommandId::Settings,
    name: "Settings",
    category: CommandCategory::Utilities,
    icon: Some("S"),
    target: CommandTarget::View(LauncherViewId::Settings),
};

pub const SNIPPETS_COMMAND: CommandDefinition = CommandDefinition {
    id: CommandId::Snippets,
    name: "Snippets",
    category: CommandCategory::Utilities,
    icon: Some("T"),
    target: CommandTarget::View(LauncherViewId::Snippets),
};

/// Built-in commands currently discoverable from Root Search.
pub const BUILTIN_COMMANDS: [CommandDefinition; 7] = [
    ANNOTATE_AREA_COMMAND,
    CAPTURE_AREA_COMMAND,
    CAPTURE_TEXT_COMMAND,
    CLIPBOARD_HISTORY_COMMAND,
    SEARCH_FILES_COMMAND,
    SETTINGS_COMMAND,
    SNIPPETS_COMMAND,
];

/// Current interaction mode inside a launcher view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LauncherMode {
    #[default]
    Search,
    Actions,
}

/// Commands emitted by keyboard bindings or UI controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherCommand {
    SetQuery(String),
    SelectNext,
    SelectPrevious,
    Execute,
    OpenActions,
    Escape,
    NavigateBack,
}

/// Side effects that the shell must perform outside the pure state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherEffect {
    None,
    ExecutePrimary { result_index: usize },
    ExecuteAction { result_index: usize, action_index: usize },
    ClearQuery,
    ViewChanged(LauncherViewId),
    Hide,
}

/// Pure keyboard-first interaction and navigation state.
///
/// Root Search and dedicated command views keep independent queries so returning
/// from a command does not destroy the Root Search context that opened it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LauncherState {
    active_view: LauncherViewId,
    view_origin: ViewOrigin,
    root_query: String,
    clipboard_query: String,
    files_query: String,
    settings_query: String,
    snippets_query: String,
    mode: LauncherMode,
    selected_result: usize,
    selected_action: usize,
}

impl LauncherState {
    #[must_use]
    pub fn query(&self) -> &str {
        match self.active_view {
            LauncherViewId::RootSearch => &self.root_query,
            LauncherViewId::ClipboardHistory => &self.clipboard_query,
            LauncherViewId::SearchFiles => &self.files_query,
            LauncherViewId::Settings => &self.settings_query,
            LauncherViewId::Snippets => &self.snippets_query,
        }
    }

    const fn query_mut(&mut self) -> &mut String {
        match self.active_view {
            LauncherViewId::RootSearch => &mut self.root_query,
            LauncherViewId::ClipboardHistory => &mut self.clipboard_query,
            LauncherViewId::SearchFiles => &mut self.files_query,
            LauncherViewId::Settings => &mut self.settings_query,
            LauncherViewId::Snippets => &mut self.snippets_query,
        }
    }

    #[must_use]
    pub const fn active_view(&self) -> LauncherViewId {
        self.active_view
    }

    #[must_use]
    pub const fn view_origin(&self) -> ViewOrigin {
        self.view_origin
    }

    #[must_use]
    pub const fn mode(&self) -> LauncherMode {
        self.mode
    }

    #[must_use]
    pub const fn selected_result(&self) -> usize {
        self.selected_result
    }

    #[must_use]
    pub const fn selected_action(&self) -> usize {
        self.selected_action
    }

    /// Reset the launcher to Root Search for a normal launcher activation.
    pub const fn reset_for_root_show(&mut self) {
        self.active_view = LauncherViewId::RootSearch;
        self.view_origin = ViewOrigin::RootSearch;
        self.mode = LauncherMode::Search;
        self.selected_result = 0;
        self.selected_action = 0;
    }

    /// Keep M1 callers source-compatible while normal launcher activation
    /// continues to mean Root Search.
    pub const fn reset_for_show(&mut self) {
        self.reset_for_root_show();
    }

    /// Open a dedicated view and remember how it should behave on Escape.
    pub fn open_view(&mut self, view: LauncherViewId, origin: ViewOrigin) {
        self.active_view = view;
        self.view_origin = origin;
        self.mode = LauncherMode::Search;
        self.selected_result = 0;
        self.selected_action = 0;

        // Root Search keeps its query for when the view closes.
        if view != LauncherViewId::RootSearch {
            self.query_mut().clear();
        }
    }

    pub fn dispatch(
        &mut self,
        command: LauncherCommand,
        result_count: usize,
        action_count: usize,
    ) -> LauncherEffect {
        match command {
            LauncherCommand::SetQuery(query) => {
                *self.query_mut() = query;
                self.mode = LauncherMode::Search;
                self.selected_result = 0;
                self.selected_action = 0;
                LauncherEffect::None
            }
            LauncherCommand::SelectNext => {
                if self.mode == LauncherMode::Actions {
                    self.selected_action = next_index(self.selected_action, action_count);
                } else {
                    self.selected_result = next_index(self.selected_result, result_count);
                }
                LauncherEffect::None
            }
            LauncherCommand::SelectPrevious => {
                if self.mode == LauncherMode::Actions {
                    self.selected_action = previous_index(self.selected_action, action_count);
                } else {
                    self.selected_result = previous_index(self.selected_result, result_count);
                }
                LauncherEffect::None
            }
            LauncherCommand::Execute => {
                if result_count == 0 {
                    return LauncherEffect::None;
                }

                self.selected_result = self.selected_result.min(result_count.saturating_sub(1));
                if self.mode == LauncherMode::Actions {
                    if action_count == 0 {
                        LauncherEffect::None
                    } else {
                        self.selected_action = self.selected_action.min(action_count - 1);
                        LauncherEffect::ExecuteAction {
                            result_index: self.selected_result,
                            action_index: self.selected_action,
                        }
                    }
                } else {
                    LauncherEffect::ExecutePrimary { result_index: self.selected_result }
                }
            }
            LauncherCommand::OpenActions => {
                if result_count > 0 && action_count > 0 {
                    self.mode = LauncherMode::Actions;
                    self.selected_action = 0;
                }
                LauncherEffect::None
            }
            LauncherCommand::Escape => self.escape(),
            LauncherCommand::NavigateBack => self.navigate_back(),
        }
    }

    /// Leave the action panel without touching the active query.
    pub fn close_actions(&mut self) {
        if self.mode == LauncherMode::Actions {
            self.mode = LauncherMode::Search;
            self.selected_action = 0;
        }
    }

    /// Select a result directly, as a mouse click or a refreshed list does.
    pub fn select_result(&mut self, index: usize, result_count: usize) {
        self.selected_result = index;
        self.clamp_result_selection(result_count);
    }

    /// Keep the selection inside the currently visible result range.
    pub fn clamp_result_selection(&mut self, result_count: usize) {
        if result_count == 0 {
            self.selected_result = 0;
        } else {
            self.selected_result = self.selected_result.min(result_count - 1);
        }
    }

    /// `Backspace` navigation over dedicated views.
    ///
    /// With a non-empty query the key belongs to the text input, so navigation
    /// reports no effect and the shell leaves the keystroke untouched. With an
    /// empty query it pops the current dedicated view back to the view that
    /// opened it, which keeps future views reusable without special cases.
    fn navigate_back(&mut self) -> LauncherEffect {
        if !self.query().is_empty() {
            return LauncherEffect::None;
        }

        match (self.active_view, self.view_origin) {
            (LauncherViewId::RootSearch, _) => LauncherEffect::None,
            (_, ViewOrigin::DirectHotkey) => LauncherEffect::Hide,
            (_, ViewOrigin::RootSearch) => {
                self.active_view = LauncherViewId::RootSearch;
                self.mode = LauncherMode::Search;
                self.selected_result = 0;
                self.selected_action = 0;
                LauncherEffect::ViewChanged(LauncherViewId::RootSearch)
            }
        }
    }

    fn escape(&mut self) -> LauncherEffect {
        if self.mode == LauncherMode::Actions {
            self.mode = LauncherMode::Search;
            self.selected_action = 0;
            return LauncherEffect::None;
        }

        if !self.query().is_empty() {
            self.query_mut().clear();
            self.selected_result = 0;
            return LauncherEffect::ClearQuery;
        }

        match (self.active_view, self.view_origin) {
            (LauncherViewId::RootSearch, _) | (_, ViewOrigin::DirectHotkey) => LauncherEffect::Hide,
            (_, ViewOrigin::RootSearch) => {
                self.active_view = LauncherViewId::RootSearch;
                self.mode = LauncherMode::Search;
                self.selected_result = 0;
                self.selected_action = 0;
                LauncherEffect::ViewChanged(LauncherViewId::RootSearch)
            }
        }
    }
}

const fn next_index(current: usize, count: usize) -> usize {
    if count == 0 { 0 } else { (current + 1) % count }
}

const fn previous_index(current: usize, count: usize) -> usize {
    if count == 0 {
        0
    } else if current == 0 || current >= count {
        count - 1
    } else {
        current - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_does_its_own_thing() {
        use CommandTarget::{Capture, View};

        assert_eq!(
            BUILTIN_COMMANDS.map(|command| (command.id.as_str(), command.target)),
            [
                ("annotate-area", Capture(CaptureKind::Annotate)),
                ("capture-area", Capture(CaptureKind::Copy)),
                ("capture-text", Capture(CaptureKind::Text)),
                ("clipboard-history", View(LauncherViewId::ClipboardHistory)),
                ("search-files", View(LauncherViewId::SearchFiles)),
                ("settings", View(LauncherViewId::Settings)),
                ("snippets", View(LauncherViewId::Snippets)),
            ]
        );
    }

    #[test]
    fn a_web_page_can_only_be_opened() {
        let actions = root_item_actions(RootItemKind::WebPage, RootItemTraits::default());
        assert_eq!(actions, vec![RootItemAction::Open]);
    }

    #[test]
    fn each_view_keeps_its_own_query() {
        let mut state = LauncherState::default();
        state.dispatch(LauncherCommand::SetQuery("files".into()), 1, 0);
        state.open_view(LauncherViewId::SearchFiles, ViewOrigin::RootSearch);
        assert_eq!(state.query(), "");

        state.dispatch(LauncherCommand::SetQuery("report".into()), 0, 0);
        assert_eq!(state.dispatch(LauncherCommand::Escape, 0, 0), LauncherEffect::ClearQuery);
        assert_eq!(
            state.dispatch(LauncherCommand::Escape, 0, 0),
            LauncherEffect::ViewChanged(LauncherViewId::RootSearch)
        );
        assert_eq!(state.query(), "files");
    }

    #[test]
    fn root_item_keys_render_as_stable_strings() {
        let key = RootItemKey::new(RootItemKind::Application, "Microsoft.WindowsTerminal");
        assert_eq!(key.to_string(), "application:Microsoft.WindowsTerminal");
        assert_eq!(hotkey_slot(&key), "item:application:Microsoft.WindowsTerminal");
    }

    #[test]
    fn action_panel_splits_by_item_kind() {
        let command_actions =
            root_item_actions(RootItemKind::BuiltInCommand, RootItemTraits::default());
        assert_eq!(
            command_actions,
            vec![
                RootItemAction::Open,
                RootItemAction::Configure(RootConfigAction::SetHotkey),
                RootItemAction::Configure(RootConfigAction::SetAlias),
            ]
        );

        let packaged =
            RootItemTraits { has_alias: true, has_hotkey: true, ..RootItemTraits::default() };
        let packaged_actions = root_item_actions(RootItemKind::Application, packaged);
        assert!(packaged_actions.iter().all(|action| !matches!(
            action,
            RootItemAction::RunAsAdministrator | RootItemAction::ShowInExplorer
        )));
        assert!(
            packaged_actions.contains(&RootItemAction::Configure(RootConfigAction::ClearHotkey))
        );
        assert!(
            packaged_actions.contains(&RootItemAction::Configure(RootConfigAction::ClearAlias))
        );

        let classic_actions = root_item_actions(
            RootItemKind::Application,
            RootItemTraits { supports_administrator_actions: true, ..packaged },
        );
        assert!(classic_actions.contains(&RootItemAction::RunAsAdministrator));
        assert!(classic_actions.contains(&RootItemAction::ShowInExplorer));
    }

    #[test]
    fn closing_actions_keeps_the_query_and_selection() {
        let mut state = LauncherState::default();
        state.dispatch(LauncherCommand::SetQuery("clip".into()), 3, 2);
        state.dispatch(LauncherCommand::SelectNext, 3, 2);
        state.dispatch(LauncherCommand::OpenActions, 3, 2);
        state.close_actions();

        assert_eq!(state.mode(), LauncherMode::Search);
        assert_eq!(state.query(), "clip");
        assert_eq!(state.selected_result(), 1);
        assert_eq!(state.selected_action(), 0);
    }

    #[test]
    fn result_selection_is_clamped_when_the_result_set_shrinks() {
        let mut state = LauncherState::default();
        state.dispatch(LauncherCommand::SelectNext, 5, 0);
        state.dispatch(LauncherCommand::SelectNext, 5, 0);
        state.dispatch(LauncherCommand::SelectNext, 5, 0);
        assert_eq!(state.selected_result(), 3);

        state.clamp_result_selection(2);
        assert_eq!(state.selected_result(), 1);
        state.clamp_result_selection(0);
        assert_eq!(state.selected_result(), 0);
    }

    #[test]
    fn result_navigation_wraps() {
        let mut state = LauncherState::default();
        state.dispatch(LauncherCommand::SelectPrevious, 3, 0);
        assert_eq!(state.selected_result(), 2);

        state.dispatch(LauncherCommand::SelectNext, 3, 0);
        assert_eq!(state.selected_result(), 0);
    }

    #[test]
    fn actions_have_their_own_selection() {
        let mut state = LauncherState::default();
        state.dispatch(LauncherCommand::OpenActions, 2, 3);
        state.dispatch(LauncherCommand::SelectNext, 2, 3);

        assert_eq!(state.mode(), LauncherMode::Actions);
        assert_eq!(state.selected_result(), 0);
        assert_eq!(state.selected_action(), 1);
        assert_eq!(
            state.dispatch(LauncherCommand::Execute, 2, 3),
            LauncherEffect::ExecuteAction { result_index: 0, action_index: 1 }
        );
    }

    #[test]
    fn open_actions_is_shared_by_commands_and_applications() {
        // Built-in commands expose three actions, applications expose their own
        // set; both open the panel through the same command and transition.
        for action_count in [3, 5] {
            let mut state = LauncherState::default();

            assert_eq!(
                state.dispatch(LauncherCommand::OpenActions, 1, action_count),
                LauncherEffect::None
            );
            assert_eq!(state.mode(), LauncherMode::Actions);
            assert_eq!(state.selected_result(), 0);
            assert_eq!(state.selected_action(), 0);
        }
    }

    #[test]
    fn root_escape_steps_back_before_hiding() {
        let mut state = LauncherState::default();
        state.dispatch(LauncherCommand::SetQuery("clipboard".into()), 1, 2);
        state.dispatch(LauncherCommand::OpenActions, 1, 2);

        assert_eq!(state.dispatch(LauncherCommand::Escape, 1, 2), LauncherEffect::None);
        assert_eq!(state.mode(), LauncherMode::Search);
        assert_eq!(state.dispatch(LauncherCommand::Escape, 1, 2), LauncherEffect::ClearQuery);
        assert_eq!(state.query(), "");
        assert_eq!(state.dispatch(LauncherCommand::Escape, 1, 2), LauncherEffect::Hide);
    }

    #[test]
    fn clipboard_escape_returns_to_root_when_opened_from_root() {
        let mut state = LauncherState::default();
        state.dispatch(LauncherCommand::SetQuery("clip".into()), 1, 0);
        state.open_view(LauncherViewId::ClipboardHistory, ViewOrigin::RootSearch);

        assert_eq!(state.active_view(), LauncherViewId::ClipboardHistory);
        assert_eq!(
            state.dispatch(LauncherCommand::Escape, 4, 3),
            LauncherEffect::ViewChanged(LauncherViewId::RootSearch)
        );
        assert_eq!(state.active_view(), LauncherViewId::RootSearch);
        assert_eq!(state.query(), "clip");
    }

    #[test]
    fn clipboard_escape_hides_when_opened_from_direct_hotkey() {
        let mut state = LauncherState::default();
        state.open_view(LauncherViewId::ClipboardHistory, ViewOrigin::DirectHotkey);

        assert_eq!(state.dispatch(LauncherCommand::Escape, 4, 3), LauncherEffect::Hide);
    }

    #[test]
    fn clipboard_query_is_cleared_before_navigation() {
        let mut state = LauncherState::default();
        state.open_view(LauncherViewId::ClipboardHistory, ViewOrigin::RootSearch);
        state.dispatch(LauncherCommand::SetQuery("docker".into()), 3, 3);

        assert_eq!(state.dispatch(LauncherCommand::Escape, 3, 3), LauncherEffect::ClearQuery);
        assert_eq!(state.active_view(), LauncherViewId::ClipboardHistory);
        assert_eq!(state.query(), "");
        assert_eq!(
            state.dispatch(LauncherCommand::Escape, 3, 3),
            LauncherEffect::ViewChanged(LauncherViewId::RootSearch)
        );
    }

    #[test]
    fn backspace_with_empty_clipboard_query_returns_to_root() {
        let mut state = LauncherState::default();
        state.open_view(LauncherViewId::ClipboardHistory, ViewOrigin::RootSearch);

        let effect = state.dispatch(LauncherCommand::NavigateBack, 4, 3);
        assert_eq!(effect, LauncherEffect::ViewChanged(LauncherViewId::RootSearch));
        assert_eq!(state.active_view(), LauncherViewId::RootSearch);
        assert_eq!(state.query(), "");
    }

    #[test]
    fn backspace_with_text_does_not_navigate() {
        let mut state = LauncherState::default();
        state.open_view(LauncherViewId::ClipboardHistory, ViewOrigin::RootSearch);
        state.dispatch(LauncherCommand::SetQuery("docker".into()), 4, 3);

        let effect = state.dispatch(LauncherCommand::NavigateBack, 4, 3);
        assert_eq!(effect, LauncherEffect::None);
        assert_eq!(state.active_view(), LauncherViewId::ClipboardHistory);
        assert_eq!(state.query(), "docker");
    }

    #[test]
    fn backspace_hides_a_direct_hotkey_view() {
        let mut state = LauncherState::default();
        state.open_view(LauncherViewId::ClipboardHistory, ViewOrigin::DirectHotkey);

        assert_eq!(state.dispatch(LauncherCommand::NavigateBack, 4, 3), LauncherEffect::Hide);
        assert_eq!(state.active_view(), LauncherViewId::ClipboardHistory);
    }

    #[test]
    fn backspace_on_root_has_no_effect() {
        let mut state = LauncherState::default();

        assert_eq!(state.dispatch(LauncherCommand::NavigateBack, 4, 3), LauncherEffect::None);
        assert_eq!(state.active_view(), LauncherViewId::RootSearch);
    }
}
