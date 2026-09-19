//! Platform-agnostic launcher domain and interaction state.

/// Identifies the high-level source of a launcher result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Application,
    Clipboard,
    Secret,
    File,
}

/// Current interaction surface inside the launcher.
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
}

/// Side effects that the shell must perform outside the pure state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherEffect {
    None,
    ExecutePrimary { result_index: usize },
    ExecuteAction { result_index: usize, action_index: usize },
    ClearQuery,
    Hide,
}

/// Pure keyboard-first interaction state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LauncherState {
    query: String,
    mode: LauncherMode,
    selected_result: usize,
    selected_action: usize,
}

impl LauncherState {
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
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

    pub fn reset_for_show(&mut self) {
        self.mode = LauncherMode::Search;
        self.selected_action = 0;
    }

    pub fn dispatch(
        &mut self,
        command: LauncherCommand,
        result_count: usize,
        action_count: usize,
    ) -> LauncherEffect {
        match command {
            LauncherCommand::SetQuery(query) => {
                self.query = query;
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
            LauncherCommand::Escape => {
                if self.mode == LauncherMode::Actions {
                    self.mode = LauncherMode::Search;
                    self.selected_action = 0;
                    LauncherEffect::None
                } else if self.query.is_empty() {
                    LauncherEffect::Hide
                } else {
                    self.query.clear();
                    self.selected_result = 0;
                    LauncherEffect::ClearQuery
                }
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
    fn escape_steps_back_before_hiding() {
        let mut state = LauncherState::default();
        state.dispatch(LauncherCommand::SetQuery("vpn".into()), 2, 2);
        state.dispatch(LauncherCommand::OpenActions, 2, 2);

        assert_eq!(state.dispatch(LauncherCommand::Escape, 2, 2), LauncherEffect::None);
        assert_eq!(state.mode(), LauncherMode::Search);
        assert_eq!(state.dispatch(LauncherCommand::Escape, 2, 2), LauncherEffect::ClearQuery);
        assert_eq!(state.query(), "");
        assert_eq!(state.dispatch(LauncherCommand::Escape, 2, 2), LauncherEffect::Hide);
    }
}
