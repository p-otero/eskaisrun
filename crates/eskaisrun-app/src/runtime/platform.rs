//! Global shortcuts, the tray and the clipboard listener.

use std::sync::{Arc, atomic::AtomicIsize};

use eskaisrun_core::{
    BUILTIN_COMMANDS, CommandId, CommandTarget, RootItemKey, RootItemKind, hotkey_slot,
};
use eskaisrun_platform::windows::{HotkeyRegistry, clipboard::ClipboardListener, tray::Tray};
use eskaisrun_providers::{
    applications::LaunchTarget,
    clipboard::{CommandState, StoredCommandHotkey},
};

use super::{
    AppEvent, ApplicationsWorker, CaptureStarter, ClipboardWorker, EventSink, activate_root,
    launch_target, other_foreground,
};

const LAUNCHER_HOTKEY_SLOT: &str = "launcher";

/// One persisted application shortcut loaded at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoadedApplicationHotkey {
    pub item_id: String,
    pub target: LaunchTarget,
    pub hotkey: StoredCommandHotkey,
}

/// What a registered global shortcut should do.
#[derive(Debug, Clone)]
pub(crate) enum ItemLaunch {
    Command(CommandId),
    Application(LaunchTarget),
}

/// One planned change when reconciling application shortcuts with the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApplicationHotkeyChange {
    Register(LoadedApplicationHotkey),
    Unregister(String),
}

/// Compute the shortcut registrations that must change after an index refresh.
#[must_use]
pub(crate) fn plan_application_hotkey_sync(
    current: &[LoadedApplicationHotkey],
    desired: &[LoadedApplicationHotkey],
) -> Vec<ApplicationHotkeyChange> {
    let mut changes = Vec::new();
    for desired in desired {
        let unchanged =
            current.iter().any(|current| current.item_id == desired.item_id && current == desired);
        if !unchanged {
            changes.push(ApplicationHotkeyChange::Register(desired.clone()));
        }
    }
    for current in current {
        if !desired.iter().any(|desired| desired.item_id == current.item_id) {
            changes.push(ApplicationHotkeyChange::Unregister(current.item_id.clone()));
        }
    }
    changes
}

fn command_from_key(key: &RootItemKey) -> Option<CommandId> {
    BUILTIN_COMMANDS
        .iter()
        .find(|definition| definition.id.as_str() == key.id)
        .map(|definition| definition.id)
}

fn start_tray(native_hwnd: &Arc<AtomicIsize>, ui_events: &EventSink) -> Option<Tray> {
    let open_hwnd = Arc::clone(native_hwnd);
    let open_events = ui_events.clone();
    let quit_events = ui_events.clone();

    match Tray::start(
        move || activate_root(&open_hwnd, &open_events),
        move || quit_events.send(AppEvent::Quit),
    ) {
        Ok(tray) => Some(tray),
        Err(error) => {
            ui_events.status(format!("System tray unavailable: {error}"));
            None
        }
    }
}

pub(crate) struct PlatformStartup<'a> {
    pub worker: ClipboardWorker,
    pub applications: ApplicationsWorker,
    pub captures: CaptureStarter,
    pub ui_events: EventSink,
    pub native_hwnd: Arc<AtomicIsize>,
    pub launcher_hotkey: Option<StoredCommandHotkey>,
    pub command_states: &'a [(CommandId, CommandState)],
    pub application_hotkeys: &'a [LoadedApplicationHotkey],
}

pub(crate) struct PlatformRuntime {
    hotkeys: HotkeyRegistry,
    _clipboard_listener: ClipboardListener,
    _tray: Option<Tray>,
    worker: ClipboardWorker,
    applications: ApplicationsWorker,
    captures: CaptureStarter,
    ui_events: EventSink,
    native_hwnd: Arc<AtomicIsize>,
    registered_application_hotkeys: Vec<LoadedApplicationHotkey>,
}

impl PlatformRuntime {
    /// # Errors
    ///
    /// Returns an error when the Win32 clipboard listener or global-hotkey
    /// manager cannot be initialized.
    pub(crate) fn start(startup: PlatformStartup<'_>) -> Result<Self, String> {
        let PlatformStartup {
            worker,
            applications,
            captures,
            ui_events,
            native_hwnd,
            launcher_hotkey,
            command_states,
            application_hotkeys,
        } = startup;
        let listener_worker = worker.clone();
        let clipboard_listener = ClipboardListener::start(move |capture| {
            listener_worker.ingest(capture);
        })?;

        let mut runtime = Self {
            hotkeys: HotkeyRegistry::new()?,
            _clipboard_listener: clipboard_listener,
            _tray: start_tray(&native_hwnd, &ui_events),
            worker,
            applications,
            captures,
            ui_events,
            native_hwnd,
            registered_application_hotkeys: Vec::new(),
        };

        if let Some(hotkey) = launcher_hotkey {
            // Another launcher may own the shortcut; the tray still opens this one.
            if let Err(error) = runtime.set_launcher_hotkey(&hotkey) {
                eprintln!("[startup] {} is not available: {error}", hotkey.display);
                runtime.ui_events.status(format!(
                    "{} belongs to another application · Ctrl+, chooses another shortcut",
                    hotkey.display
                ));
            }
        }

        for (command, state) in command_states {
            let Some(hotkey) = &state.hotkey else {
                continue;
            };
            let key = RootItemKey::new(RootItemKind::BuiltInCommand, command.as_str());
            if let Err(error) =
                runtime.register_item_hotkey(&key, hotkey, &ItemLaunch::Command(*command))
            {
                runtime.ui_events.status(format!(
                    "Saved shortcut for {} could not be registered: {error}",
                    command.as_str()
                ));
            }
        }

        for binding in application_hotkeys {
            match runtime.register_application_hotkey(binding) {
                Ok(()) => runtime.registered_application_hotkeys.push(binding.clone()),
                Err(error) => {
                    runtime.ui_events.status(format!(
                        "Saved shortcut for {} could not be registered: {error}",
                        binding.item_id
                    ));
                }
            }
        }

        Ok(runtime)
    }

    /// Register a user shortcut first, then persist it only when Windows accepts it.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid shortcuts or registration conflicts.
    pub(crate) fn set_item_hotkey(
        &mut self,
        key: &RootItemKey,
        hotkey: StoredCommandHotkey,
        launch: &ItemLaunch,
    ) -> Result<(), String> {
        self.register_item_hotkey(key, &hotkey, launch)?;
        match launch {
            ItemLaunch::Command(command) => {
                self.worker.save_command_hotkey(*command, Some(hotkey));
            }
            ItemLaunch::Application(target) => {
                self.applications.set_hotkey(key.id.clone(), Some(hotkey.clone()));
                self.registered_application_hotkeys.retain(|binding| binding.item_id != key.id);
                self.registered_application_hotkeys.push(LoadedApplicationHotkey {
                    item_id: key.id.clone(),
                    target: target.clone(),
                    hotkey,
                });
            }
        }
        Ok(())
    }

    /// # Errors
    /// Returns an error when Windows cannot unregister the active shortcut.
    pub(crate) fn clear_item_hotkey(&mut self, key: &RootItemKey) -> Result<(), String> {
        self.hotkeys.clear(&hotkey_slot(key))?;
        match key.kind {
            RootItemKind::BuiltInCommand => {
                if let Some(command) = command_from_key(key) {
                    self.worker.save_command_hotkey(command, None);
                }
            }
            RootItemKind::Application => {
                self.applications.set_hotkey(key.id.clone(), None);
            }
            RootItemKind::WebPage => {}
        }
        self.registered_application_hotkeys.retain(|binding| binding.item_id != key.id);
        Ok(())
    }

    /// Reconcile registered application shortcuts with the refreshed index.
    ///
    /// Applications whose launch target changed are re-registered, and shortcuts
    /// for applications that disappeared are unregistered.
    pub(crate) fn sync_application_hotkeys(&mut self, desired: &[LoadedApplicationHotkey]) {
        let changes = plan_application_hotkey_sync(&self.registered_application_hotkeys, desired);
        for change in changes {
            match change {
                ApplicationHotkeyChange::Register(binding) => {
                    match self.register_application_hotkey(&binding) {
                        Ok(()) => {
                            self.registered_application_hotkeys
                                .retain(|current| current.item_id != binding.item_id);
                            self.registered_application_hotkeys.push(binding);
                        }
                        Err(error) => {
                            self.ui_events.status(format!(
                                "Shortcut for {} could not be updated: {error}",
                                binding.item_id
                            ));
                        }
                    }
                }
                ApplicationHotkeyChange::Unregister(item_id) => {
                    let key = RootItemKey::new(RootItemKind::Application, item_id.clone());
                    match self.hotkeys.clear(&hotkey_slot(&key)) {
                        Ok(()) => {
                            self.registered_application_hotkeys
                                .retain(|current| current.item_id != item_id);
                        }
                        Err(error) => {
                            self.ui_events.status(format!(
                                "Shortcut for {item_id} could not be removed: {error}"
                            ));
                        }
                    }
                }
            }
        }
    }

    /// Shortcut that shows and hides the launcher. The previous one stays when this one fails.
    ///
    /// # Errors
    /// Returns an error for invalid shortcuts or registration conflicts.
    pub(crate) fn set_launcher_hotkey(
        &mut self,
        hotkey: &StoredCommandHotkey,
    ) -> Result<(), String> {
        let hwnd = Arc::clone(&self.native_hwnd);
        let ui_events = self.ui_events.clone();
        self.hotkeys.register(LAUNCHER_HOTKEY_SLOT, &hotkey.canonical, move || {
            ui_events.send(AppEvent::ToggleRoot { previous_foreground: other_foreground(&hwnd) });
        })
    }

    fn register_application_hotkey(
        &mut self,
        binding: &LoadedApplicationHotkey,
    ) -> Result<(), String> {
        let key = RootItemKey::new(RootItemKind::Application, binding.item_id.clone());
        self.register_item_hotkey(
            &key,
            &binding.hotkey,
            &ItemLaunch::Application(binding.target.clone()),
        )
    }

    fn register_item_hotkey(
        &mut self,
        key: &RootItemKey,
        hotkey: &StoredCommandHotkey,
        launch: &ItemLaunch,
    ) -> Result<(), String> {
        let slot = hotkey_slot(key);
        match launch {
            ItemLaunch::Command(command) => {
                let Some(definition) =
                    BUILTIN_COMMANDS.iter().find(|definition| definition.id == *command)
                else {
                    return Err("Command is not registered".to_owned());
                };
                let view = match definition.target {
                    CommandTarget::View(view) => view,
                    CommandTarget::Capture(kind) => {
                        // The launcher stays as it is: it may be what the user wants to capture.
                        let captures = self.captures.clone();
                        return self.hotkeys.register(&slot, &hotkey.canonical, move || {
                            captures.start(kind, None);
                        });
                    }
                };
                let hwnd = Arc::clone(&self.native_hwnd);
                let ui_events = self.ui_events.clone();
                self.hotkeys.register(&slot, &hotkey.canonical, move || {
                    let previous_foreground = other_foreground(&hwnd);
                    ui_events.send(AppEvent::ActivateView { view, previous_foreground });
                })
            }
            ItemLaunch::Application(target) => {
                let applications = self.applications.clone();
                let ui_events = self.ui_events.clone();
                let item_id = key.id.clone();
                let target = target.clone();
                self.hotkeys.register(&slot, &hotkey.canonical, move || {
                    ui_events.send(AppEvent::Hide);
                    match launch_target(&target) {
                        Ok(()) => applications.record_use(item_id.clone()),
                        Err(error) => {
                            ui_events.status(format!("Could not launch {item_id}: {error}"));
                        }
                    }
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(item_id: &str, value: &str, canonical: &str) -> LoadedApplicationHotkey {
        LoadedApplicationHotkey {
            item_id: item_id.to_owned(),
            target: LaunchTarget::executable(value),
            hotkey: StoredCommandHotkey {
                canonical: canonical.to_owned(),
                display: canonical.to_owned(),
            },
        }
    }

    #[test]
    fn hotkey_sync_registers_new_and_changed_targets() {
        let current = vec![binding("code", r"C:\Code\Code.exe", "control+alt+KeyS")];
        let desired = vec![
            binding("code", r"D:\Code\Code.exe", "control+alt+KeyS"),
            binding("spotify", "Spotify.exe", "control+alt+KeyP"),
        ];

        let changes = plan_application_hotkey_sync(&current, &desired);
        assert_eq!(changes.len(), 2);
        assert!(changes.contains(&ApplicationHotkeyChange::Register(desired[0].clone())));
        assert!(changes.contains(&ApplicationHotkeyChange::Register(desired[1].clone())));
    }

    #[test]
    fn hotkey_sync_leaves_unchanged_bindings_alone() {
        let current = vec![binding("code", r"C:\Code\Code.exe", "control+alt+KeyS")];
        assert_eq!(plan_application_hotkey_sync(&current, &current), []);
    }

    #[test]
    fn hotkey_sync_unregisters_removed_applications() {
        let current = vec![
            binding("code", r"C:\Code\Code.exe", "control+alt+KeyS"),
            binding("spotify", "Spotify.exe", "control+alt+KeyP"),
        ];
        let desired = vec![binding("code", r"C:\Code\Code.exe", "control+alt+KeyS")];

        let changes = plan_application_hotkey_sync(&current, &desired);
        assert_eq!(changes, vec![ApplicationHotkeyChange::Unregister("spotify".to_owned())]);
    }
}
