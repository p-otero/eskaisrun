//! What the launcher does with the selected item.

use super::{
    BUILTIN_COMMANDS, ClipAction, CommandTarget, Confirming, Editing, FileAction, HotkeyOwner,
    ItemLaunch, KeyEvent, Launcher, LauncherViewId, Ordering, RootConfigAction, RootItem,
    RootItemAction, RootItemKey, RootItemKind, SnippetAction, TextEdit, Tx, ViewOrigin,
    clip_actions, clip_traits, command_for_key, launch_target, launch_target_as_administrator,
    open_web_page, reveal_in_explorer, shortcut_from_key,
};
use crate::runtime::{ImageTextCommand, SnippetCommand};

impl Launcher {
    pub(super) fn execute(&mut self, index: usize) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                if let Some(item) = self.root_results.get(index).cloned() {
                    self.open_root_item(&item);
                }
            }
            LauncherViewId::ClipboardHistory => self.run_clip_action(ClipAction::Paste),
            LauncherViewId::SearchFiles => self.open_selected_file(),
            LauncherViewId::Settings => self.run_setting(0),
            LauncherViewId::Snippets => self.run_snippet_action(SnippetAction::Paste),
        }
    }

    pub(crate) fn execute_action(&mut self, index: usize) {
        match self.state.active_view() {
            LauncherViewId::RootSearch => {
                let Some(item) = self.selected_root().cloned() else {
                    return;
                };
                if let Some(action) = self.root_actions(&item).get(index).copied() {
                    self.run_root_action(&item, action);
                }
            }
            LauncherViewId::ClipboardHistory => {
                let Some(traits) = self.selected_clip().map(|entry| clip_traits(entry)) else {
                    return;
                };
                if let Some(action) = clip_actions(traits).get(index).copied() {
                    self.run_clip_action(action);
                }
            }
            LauncherViewId::SearchFiles => {
                if let Some(action) = FileAction::ALL.get(index).copied() {
                    self.run_file_action(action);
                }
            }
            LauncherViewId::Settings => self.run_setting(index),
            LauncherViewId::Snippets => {
                if let Some(action) = SnippetAction::ALL.get(index).copied() {
                    self.run_snippet_action(action);
                }
            }
        }
    }

    fn open_root_item(&mut self, item: &RootItem) {
        match item.key.kind {
            RootItemKind::Application => {
                self.launch_application(item, false);
                return;
            }
            RootItemKind::WebPage => {
                match open_web_page(&item.key.id) {
                    Ok(()) => self.hide(),
                    Err(error) => self.status = format!("Could not open the browser: {error}"),
                }
                return;
            }
            RootItemKind::BuiltInCommand => {}
        }
        let Some(command) =
            BUILTIN_COMMANDS.iter().find(|command| command.id.as_str() == item.key.id)
        else {
            return;
        };
        self.runtime.worker.record_command_use(command.id);
        match command.target {
            CommandTarget::View(view) => self.go_to(view),
            CommandTarget::Capture(kind) => {
                self.hide();
                let closing = self.native_hwnd.load(Ordering::Acquire);
                self.runtime.captures.start(kind, Some(closing));
            }
        }
    }

    /// Open a view from inside the launcher, so `Escape` comes back to Root Search.
    pub(super) fn go_to(&mut self, view: LauncherViewId) {
        self.open_view(view, ViewOrigin::RootSearch);
        self.release_preview();
        self.sync_input();
        self.refresh();
    }

    pub(super) fn run_root_action(&mut self, item: &RootItem, action: RootItemAction) {
        self.state.close_actions();
        match action {
            RootItemAction::Open => self.open_root_item(item),
            RootItemAction::RunAsAdministrator => self.launch_application(item, true),
            RootItemAction::ShowInExplorer => {
                let path =
                    self.application(&item.key).and_then(|entry| entry.executable_path.clone());
                if let Some(path) = path {
                    self.status = match reveal_in_explorer(&path) {
                        Ok(()) => "Shown in Explorer".to_owned(),
                        Err(error) => error,
                    };
                }
            }
            RootItemAction::Configure(RootConfigAction::SetHotkey) => {
                self.start_recording(HotkeyOwner::Item(item.key.clone()));
            }
            RootItemAction::Configure(RootConfigAction::ClearHotkey) => {
                self.clear_hotkey(&item.key);
            }
            RootItemAction::Configure(RootConfigAction::SetAlias) => {
                let alias = item.alias.clone().unwrap_or_default();
                self.edit(Editing::Alias(item.key.clone()), &alias);
            }
            RootItemAction::Configure(RootConfigAction::ClearAlias) => {
                self.save_alias(&item.key, None);
            }
        }
    }

    fn launch_application(&mut self, item: &RootItem, as_administrator: bool) {
        let Some(entry) = self.application(&item.key) else {
            "Application is no longer indexed".clone_into(&mut self.status);
            return;
        };
        let (id, name) = (entry.item_id.clone(), entry.name.clone());
        let target = entry.launch_target();
        let result = if as_administrator {
            entry.executable_path.as_ref().map_or_else(
                || Err("This application does not support elevation".to_owned()),
                |path| launch_target_as_administrator(&target, path),
            )
        } else {
            launch_target(&target)
        };

        match result {
            Ok(()) => {
                self.runtime.applications.record_use(id);
                self.hide();
                self.status = format!("Opened · {name}");
            }
            Err(error) => self.status = format!("Could not open {name}: {error}"),
        }
    }

    pub(crate) fn run_clip_action(&mut self, action: ClipAction) {
        let Some(entry) = self.selected_clip().cloned() else {
            return;
        };
        if action == ClipAction::ClearUnpinned && self.confirming != Some(Confirming::ClearUnpinned)
        {
            self.confirming = Some(Confirming::ClearUnpinned);
            "Press Enter again to delete everything that is not pinned"
                .clone_into(&mut self.status);
            return;
        }
        self.confirming = None;
        self.state.close_actions();

        let worker = self.runtime.worker.clone();
        match action {
            ClipAction::Paste => {
                let Some(target) = self.previous_foreground else {
                    worker.copy(entry.id);
                    "Copied · there is no previous application to paste into"
                        .clone_into(&mut self.status);
                    return;
                };
                self.hide();
                worker.paste(entry.id, self.native_hwnd.load(Ordering::Acquire), target);
                "Ready".clone_into(&mut self.status);
            }
            ClipAction::Copy => worker.copy(entry.id),
            ClipAction::CopyImageText => match entry.image_text.as_deref() {
                Some("") => "There is no text in this image".clone_into(&mut self.status),
                Some(_) => worker.image_text(ImageTextCommand::Copy(entry.id)),
                None if entry.image.is_some() => {
                    "The text of this image has not been read yet".clone_into(&mut self.status);
                }
                None => {}
            },
            ClipAction::TogglePin => {
                worker.toggle_pin(entry.id);
                if entry.pinned { "Unpinned" } else { "Pinned" }.clone_into(&mut self.status);
            }
            ClipAction::SetLabel => {
                let label = entry.label.clone().unwrap_or_default();
                self.edit(Editing::ClipLabel(entry.id), &label);
            }
            ClipAction::MovePinUp | ClipAction::MovePinDown => {
                if entry.pinned {
                    worker.move_pin(entry.id, action == ClipAction::MovePinUp);
                }
            }
            ClipAction::SaveAsSnippet => {
                if entry.image.is_none() {
                    self.edit(Editing::ClipSnippet(entry.id), entry.label.as_deref().unwrap_or(""));
                    "Name of the snippet · Enter saves · Esc cancels".clone_into(&mut self.status);
                }
            }
            ClipAction::Delete => {
                worker.delete(entry.id);
                "Deleted".clone_into(&mut self.status);
            }
            ClipAction::IgnoreSource => {
                if let Some(app) = &entry.source_app {
                    self.set_ignored(app, true);
                }
            }
            ClipAction::ClearUnpinned => worker.clear_unpinned(),
        }
    }

    /// Borrow the search field to type an alias or a label.
    pub(super) fn edit(&mut self, editing: Editing, value: &str) {
        self.editing = Some(editing);
        self.input = TextEdit::new(value);
        self.input.focused = true;
        "Enter saves · empty removes it · Esc cancels".clone_into(&mut self.status);
    }

    pub(super) fn commit_edit(&mut self) {
        let value = self.input.text.trim().to_owned();
        let value = (!value.is_empty()).then_some(value);
        match self.editing.take() {
            Some(Editing::Alias(key)) => self.save_alias(&key, value),
            Some(Editing::ClipLabel(id)) => {
                self.status = value
                    .as_ref()
                    .map_or_else(|| "Label removed".to_owned(), |label| format!("Label · {label}"));
                self.runtime.worker.set_label(id, value);
            }
            Some(Editing::ClipSnippet(clip)) => match value {
                Some(name) => {
                    self.runtime.worker.snippet(SnippetCommand::SaveClip { clip, name });
                }
                None => "A snippet needs a name".clone_into(&mut self.status),
            },
            // The editor has its own keys, and saves with them.
            Some(Editing::Snippet(_)) | None => {}
        }
        self.sync_input();
    }

    fn save_alias(&mut self, key: &RootItemKey, alias: Option<String>) {
        self.status = alias
            .as_ref()
            .map_or_else(|| "Alias cleared".to_owned(), |alias| format!("Alias · {alias}"));
        match command_for_key(key) {
            Some(command) => self.runtime.worker.save_alias(command, alias),
            None => self.runtime.applications.set_alias(key.id.clone(), alias),
        }
    }

    fn clear_hotkey(&mut self, key: &RootItemKey) {
        let Some(platform) = &mut self.platform else {
            return;
        };
        match platform.clear_item_hotkey(key) {
            Ok(()) => {
                if let Some(command) = command_for_key(key) {
                    self.command_states.entry(command).or_default().hotkey = None;
                }
                "Shortcut cleared".clone_into(&mut self.status);
            }
            Err(error) => self.status = format!("Could not clear shortcut: {error}"),
        }
    }

    pub(super) fn start_recording(&mut self, owner: HotkeyOwner) {
        self.recording_hotkey = Some(owner);
        "Press the new global shortcut · Esc cancels".clone_into(&mut self.status);
    }

    pub(super) fn record_hotkey(&mut self, owner: &HotkeyOwner, ev: &KeyEvent, tx: &Tx) {
        let hotkey = tx
            .physical_key()
            .and_then(|physical| shortcut_from_key(physical, tx.key_base(), ev.mods));
        let Some(hotkey) = hotkey else {
            "Use at least one modifier plus another key".clone_into(&mut self.status);
            return;
        };
        let key = match owner {
            HotkeyOwner::Launcher => {
                self.set_launcher_hotkey(hotkey);
                return;
            }
            HotkeyOwner::Item(key) => key,
        };
        let launch = match command_for_key(key) {
            Some(command) => Some(ItemLaunch::Command(command)),
            None => {
                self.application(key).map(|entry| ItemLaunch::Application(entry.launch_target()))
            }
        };
        let (Some(launch), Some(platform)) = (launch, &mut self.platform) else {
            "Application is no longer indexed".clone_into(&mut self.status);
            return;
        };
        match platform.set_item_hotkey(key, hotkey.clone(), &launch) {
            Ok(()) => {
                self.status = format!("Shortcut · {}", hotkey.display);
                if let Some(command) = command_for_key(key) {
                    self.command_states.entry(command).or_default().hotkey = Some(hotkey);
                }
                self.recording_hotkey = None;
            }
            Err(error) => self.status = format!("Shortcut unavailable: {error}"),
        }
    }
}
