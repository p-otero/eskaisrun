use std::{
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
        mpsc,
    },
    thread,
};

use async_channel::{Receiver, Sender};
use eskaisrun_core::CommandId;
use eskaisrun_providers::clipboard::{
    ClipboardEntry, ClipboardError, ClipboardIngestionGate, ClipboardStore, StoredCommandHotkey,
    epoch_millis,
};
use gpui_kit::Global;

#[cfg(target_os = "windows")]
use eskaisrun_platform::windows::{
    ClipboardListener, HotkeyRegistry, LauncherHotkeyBinding, foreground_window, show_window,
    toggle_window,
};

const SNAPSHOT_LIMIT: usize = 10_000;
const LAUNCHER_HOTKEY_SLOT: &str = "launcher";
const CLIPBOARD_HOTKEY_SLOT: &str = "clipboard-history";

#[derive(Debug, Clone)]
pub enum AppEvent {
    ClipboardSnapshot(Vec<ClipboardEntry>),
    ActivateRoot { previous_foreground: Option<isize> },
    ActivateClipboard { previous_foreground: Option<isize> },
    Status(String),
}

#[derive(Debug)]
enum WorkerCommand {
    Ingest(String),
    TogglePin(i64),
    RecordUse(i64),
    SaveHotkey(Option<StoredCommandHotkey>),
    SuppressNext { text: String, ack: mpsc::SyncSender<()> },
    ClearSuppression,
}

#[derive(Clone)]
pub struct ClipboardWorker {
    sender: mpsc::Sender<WorkerCommand>,
}

impl ClipboardWorker {
    pub fn ingest(&self, text: String) {
        let _ = self.sender.send(WorkerCommand::Ingest(text));
    }

    pub fn toggle_pin(&self, id: i64) {
        let _ = self.sender.send(WorkerCommand::TogglePin(id));
    }

    pub fn record_use(&self, id: i64) {
        let _ = self.sender.send(WorkerCommand::RecordUse(id));
    }

    pub fn save_hotkey(&self, hotkey: Option<StoredCommandHotkey>) {
        let _ = self.sender.send(WorkerCommand::SaveHotkey(hotkey));
    }

    /// Arm self-write suppression before `EskaisRun` writes to the native clipboard.
    ///
    /// # Errors
    ///
    /// Returns an error when the worker is unavailable or cannot acknowledge the
    /// suppression barrier.
    pub fn suppress_next(&self, text: &str) -> Result<(), String> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(0);
        self.sender
            .send(WorkerCommand::SuppressNext { text: text.to_owned(), ack: ack_tx })
            .map_err(|error| error.to_string())?;
        ack_rx.recv().map_err(|error| error.to_string())
    }

    pub fn clear_suppression(&self) {
        let _ = self.sender.send(WorkerCommand::ClearSuppression);
    }
}

pub struct ClipboardStartup {
    pub entries: Vec<ClipboardEntry>,
    pub command_hotkey: Option<StoredCommandHotkey>,
    pub worker: ClipboardWorker,
}

pub fn start_clipboard_worker(ui_events: Sender<AppEvent>) -> Result<ClipboardStartup, String> {
    let (command_tx, command_rx) = mpsc::channel::<WorkerCommand>();
    let (ready_tx, ready_rx) =
        mpsc::sync_channel::<Result<(Vec<ClipboardEntry>, Option<StoredCommandHotkey>), String>>(1);

    thread::Builder::new()
        .name("eskaisrun-clipboard-store".to_owned())
        .spawn(move || {
            let store = match ClipboardStore::open_default() {
                Ok(store) => store,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
            };

            let startup = store
                .recent(SNAPSHOT_LIMIT)
                .and_then(|entries| {
                    store
                        .command_hotkey(CommandId::ClipboardHistory)
                        .map(|hotkey| (entries, hotkey))
                })
                .map_err(|error| error.to_string());

            if ready_tx.send(startup).is_err() {
                return;
            }

            let mut ingestion_gate = ClipboardIngestionGate::default();
            while let Ok(command) = command_rx.recv() {
                match command {
                    WorkerCommand::Ingest(text) => {
                        if ingestion_gate.should_ingest(&text) {
                            match store.ingest_text(&text, None, epoch_millis()) {
                                Ok(Some(_)) => publish_snapshot(&store, &ui_events),
                                Ok(None) => {}
                                Err(error) => publish_error(&ui_events, &error),
                            }
                        }
                    }
                    WorkerCommand::TogglePin(id) => match store.toggle_pinned(id) {
                        Ok(Some(_)) => publish_snapshot(&store, &ui_events),
                        Ok(None) => {
                            let _ = ui_events.try_send(AppEvent::Status(
                                "Clipboard item no longer exists".to_owned(),
                            ));
                        }
                        Err(error) => publish_error(&ui_events, &error),
                    },
                    WorkerCommand::RecordUse(id) => {
                        if let Err(error) = store.record_use(id, epoch_millis()) {
                            publish_error(&ui_events, &error);
                        } else {
                            publish_snapshot(&store, &ui_events);
                        }
                    }
                    WorkerCommand::SaveHotkey(hotkey) => {
                        let result = if let Some(hotkey) = hotkey {
                            store.save_command_hotkey(CommandId::ClipboardHistory, &hotkey)
                        } else {
                            store.clear_command_hotkey(CommandId::ClipboardHistory)
                        };
                        if let Err(error) = result {
                            publish_error(&ui_events, &error);
                        }
                    }
                    WorkerCommand::SuppressNext { text, ack } => {
                        ingestion_gate.suppress_next(&text);
                        let _ = ack.send(());
                    }
                    WorkerCommand::ClearSuppression => ingestion_gate.clear_suppression(),
                }
            }
        })
        .map_err(|error| error.to_string())?;

    let (entries, command_hotkey) = ready_rx.recv().map_err(|error| error.to_string())??;

    Ok(ClipboardStartup { entries, command_hotkey, worker: ClipboardWorker { sender: command_tx } })
}

fn publish_snapshot(store: &ClipboardStore, ui_events: &Sender<AppEvent>) {
    match store.recent(SNAPSHOT_LIMIT) {
        Ok(entries) => {
            let _ = ui_events.try_send(AppEvent::ClipboardSnapshot(entries));
        }
        Err(error) => publish_error(ui_events, &error),
    }
}

fn publish_error(ui_events: &Sender<AppEvent>, error: &ClipboardError) {
    let _ = ui_events.try_send(AppEvent::Status(error.to_string()));
}

#[cfg(target_os = "windows")]
pub struct PlatformRuntime {
    hotkeys: HotkeyRegistry,
    _clipboard_listener: ClipboardListener,
    worker: ClipboardWorker,
    ui_events: Sender<AppEvent>,
    native_hwnd: Arc<AtomicIsize>,
}

#[cfg(target_os = "windows")]
impl Global for PlatformRuntime {}

#[cfg(target_os = "windows")]
impl PlatformRuntime {
    /// # Errors
    ///
    /// Returns an error when the Win32 clipboard listener or global-hotkey
    /// manager cannot be initialized.
    pub fn start(
        worker: ClipboardWorker,
        ui_events: Sender<AppEvent>,
        native_hwnd: Arc<AtomicIsize>,
        launcher_binding: Option<LauncherHotkeyBinding>,
        stored_clipboard_hotkey: Option<&StoredCommandHotkey>,
    ) -> Result<Self, String> {
        let listener_worker = worker.clone();
        let clipboard_listener = ClipboardListener::start(move |text| {
            listener_worker.ingest(text);
        })?;

        let mut runtime = Self {
            hotkeys: HotkeyRegistry::new()?,
            _clipboard_listener: clipboard_listener,
            worker,
            ui_events,
            native_hwnd,
        };

        if let Some(binding) = launcher_binding {
            runtime.register_launcher_hotkey(binding)?;
        }

        if let Some(hotkey) = stored_clipboard_hotkey {
            if let Err(error) = runtime.register_clipboard_hotkey_internal(hotkey) {
                let _ = runtime.ui_events.try_send(AppEvent::Status(format!(
                    "Saved Clipboard History shortcut could not be registered: {error}"
                )));
            }
        }

        Ok(runtime)
    }

    /// Register a user shortcut first, then persist it only when Windows accepts it.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid shortcuts or registration conflicts.
    pub fn set_clipboard_hotkey(&mut self, hotkey: StoredCommandHotkey) -> Result<(), String> {
        self.register_clipboard_hotkey_internal(&hotkey)?;
        self.worker.save_hotkey(Some(hotkey));
        Ok(())
    }

    /// # Errors
    ///
    /// Returns an error when Windows cannot unregister the active shortcut.
    pub fn clear_clipboard_hotkey(&mut self) -> Result<(), String> {
        self.hotkeys.clear(CLIPBOARD_HOTKEY_SLOT)?;
        self.worker.save_hotkey(None);
        Ok(())
    }

    fn register_launcher_hotkey(&mut self, binding: LauncherHotkeyBinding) -> Result<(), String> {
        let hwnd = Arc::clone(&self.native_hwnd);
        let ui_events = self.ui_events.clone();
        self.hotkeys.register(LAUNCHER_HOTKEY_SLOT, binding.canonical(), move || {
            let native_hwnd = hwnd.load(Ordering::Acquire);
            if native_hwnd == 0 {
                return;
            }

            let foreground = foreground_window().filter(|handle| *handle != native_hwnd);
            if toggle_window(native_hwnd) {
                let _ =
                    ui_events.try_send(AppEvent::ActivateRoot { previous_foreground: foreground });
            }
        })
    }

    fn register_clipboard_hotkey_internal(
        &mut self,
        hotkey: &StoredCommandHotkey,
    ) -> Result<(), String> {
        let hwnd = Arc::clone(&self.native_hwnd);
        let ui_events = self.ui_events.clone();
        self.hotkeys.register(CLIPBOARD_HOTKEY_SLOT, &hotkey.canonical, move || {
            let native_hwnd = hwnd.load(Ordering::Acquire);
            if native_hwnd == 0 {
                return;
            }

            let foreground = foreground_window().filter(|handle| *handle != native_hwnd);
            show_window(native_hwnd);
            let _ =
                ui_events.try_send(AppEvent::ActivateClipboard { previous_foreground: foreground });
        })
    }
}

#[cfg(not(target_os = "windows"))]
pub struct PlatformRuntime;

#[cfg(not(target_os = "windows"))]
impl Global for PlatformRuntime {}

pub struct UiRuntime {
    pub events: Receiver<AppEvent>,
    pub worker: ClipboardWorker,
}
