//! Keys that work anywhere in the launcher window.

use super::{
    ClipAction, ClipFilter, FileAction, Key, KeyEvent, Launcher, LauncherCommand, LauncherEffect,
    LauncherViewId, PAGE_ROWS, RootItemAction, Tx,
};

impl Launcher {
    fn cancel(&mut self) {
        if self.recording_hotkey.take().is_some() {
            "Shortcut recording cancelled".clone_into(&mut self.status);
        } else if self.editing.take().is_some() {
            "Editing cancelled".clone_into(&mut self.status);
            self.sync_input();
        } else {
            self.confirm_clear = false;
            self.dispatch(LauncherCommand::Escape);
        }
    }

    /// Window-wide keys, seen before the search field. Returns whether the key was used.
    #[expect(clippy::wildcard_enum_match_arm, reason = "most keys belong to the search field")]
    pub(crate) fn on_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if ev.key == Key::Escape {
            self.cancel();
            return true;
        }
        if let Some(key) = self.recording_hotkey.clone() {
            self.record_hotkey(&key, ev, tx);
            return true;
        }
        if self.editing.is_some() {
            if ev.key == Key::Enter {
                self.commit_edit();
                return true;
            }
            return ev.key == Key::Tab;
        }

        let mods = ev.mods;
        let plain = !(mods.cmd || mods.alt || mods.shift || mods.logo);
        let view = self.state.active_view();
        let clipboard = view == LauncherViewId::ClipboardHistory;
        match &ev.key {
            Key::Tab => self.toggle_actions(),
            Key::Enter if mods.cmd && view == LauncherViewId::RootSearch => {
                self.run_shortcut(RootItemAction::RunAsAdministrator);
            }
            Key::Enter => {
                self.dispatch(LauncherCommand::Execute);
            }
            Key::Up if clipboard && mods.cmd && mods.shift => {
                self.run_clip_action(ClipAction::MovePinUp);
            }
            Key::Down if clipboard && mods.cmd && mods.shift => {
                self.run_clip_action(ClipAction::MovePinDown);
            }
            Key::Up => self.step(LauncherCommand::SelectPrevious),
            Key::Down => self.step(LauncherCommand::SelectNext),
            Key::PageUp => self.page(false),
            Key::PageDown => self.page(true),
            // Holding the key to erase the query must not also leave the view.
            Key::Backspace if plain && !tx.key_repeat() => {
                return self.dispatch(LauncherCommand::NavigateBack) != LauncherEffect::None;
            }
            Key::Command(letter) if !mods.alt => {
                return self.on_command(letter.to_ascii_lowercase(), mods.shift);
            }
            _ => return false,
        }
        true
    }

    fn on_command(&mut self, letter: char, shift: bool) -> bool {
        if (letter, shift) == ('k', false) {
            self.toggle_actions();
            return true;
        }
        match self.state.active_view() {
            LauncherViewId::RootSearch if (letter, shift) == ('f', true) => {
                self.run_shortcut(RootItemAction::ShowInExplorer);
                true
            }
            LauncherViewId::RootSearch => false,
            LauncherViewId::ClipboardHistory => self.on_clip_command(letter, shift),
            LauncherViewId::SearchFiles => self.on_file_command(letter, shift),
        }
    }

    fn on_file_command(&mut self, letter: char, shift: bool) -> bool {
        match (letter, shift) {
            ('f', true) => self.run_file_action(FileAction::ShowInExplorer),
            ('c', false) => {
                let (start, end) = self.input.range();
                if start != end {
                    // The search field copies the selected part of the query.
                    return false;
                }
                self.run_file_action(FileAction::CopyPath);
            }
            _ => return false,
        }
        true
    }

    fn on_clip_command(&mut self, letter: char, shift: bool) -> bool {
        match (letter, shift) {
            ('c', false) => self.run_clip_action(ClipAction::Copy),
            ('p', false) => self.run_clip_action(ClipAction::TogglePin),
            ('l', false) => self.run_clip_action(ClipAction::SetLabel),
            ('d', false) => self.run_clip_action(ClipAction::Delete),
            ('1'..='6', false) => {
                let filter = ('1'..).zip(ClipFilter::ALL).find(|(digit, _)| *digit == letter);
                if let Some((_, filter)) = filter {
                    self.set_filter(filter);
                }
            }
            _ => return false,
        }
        true
    }

    fn step(&mut self, command: LauncherCommand) {
        self.confirm_clear = false;
        self.dispatch(command);
    }

    fn page(&mut self, down: bool) {
        self.state.close_actions();
        let selected = self.state.selected_result();
        let next = if down { selected + PAGE_ROWS } else { selected.saturating_sub(PAGE_ROWS) };
        self.state.select_result(next, self.visible_count());
        self.on_selection();
    }

    /// Run an application action from its shortcut when the selected item offers it.
    fn run_shortcut(&mut self, action: RootItemAction) {
        if let Some(item) = self.selected_root().cloned()
            && self.root_actions(&item).contains(&action)
        {
            self.run_root_action(&item, action);
        }
    }
}
