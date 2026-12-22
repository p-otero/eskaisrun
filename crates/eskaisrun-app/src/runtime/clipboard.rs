//! The thread that owns the clipboard history.

use std::{fs, io::BufReader, sync::mpsc, thread};

use eskaisrun_core::CommandId;
use eskaisrun_platform::windows::clipboard::{
    ClipboardCapture, ClipboardContent, ClipboardWrite, restore_foreground_and_paste,
    write_clipboard,
};
use eskaisrun_providers::{
    clipboard::{
        ClipboardEntry, ClipboardStore, CommandState, Settings, Snippet, StoredCommandHotkey,
        epoch_millis,
    },
    clipboard_image::{decode_scaled, dib_to_png, png_size, png_to_dib},
};
use rune::Pixels;

use super::{
    AppEvent, ClipPreview, EventSink, PREVIEW_TEXT_CHARS, SettingCommand, SnippetCommand,
    image_text::{self, ImageTextCommand, ImageTextQueue},
    settings, snippets, text,
};

const SNAPSHOT_LIMIT: usize = 10_000;

#[derive(Debug)]
pub(crate) enum WorkerCommand {
    Ingest(ClipboardCapture),
    /// A part of the screen, as a `CF_DIB` block, to copy and keep.
    Captured(Vec<u8>),
    TogglePin(i64),
    MovePin {
        id: i64,
        up: bool,
    },
    SetLabel {
        id: i64,
        label: Option<String>,
    },
    Delete(i64),
    ClearUnpinned,
    Copy(i64),
    CopyText(String),
    Paste {
        id: i64,
        launcher: isize,
        target: isize,
    },
    LoadPreview {
        id: i64,
        bounds: (u32, u32),
    },
    SaveCommandHotkey {
        command: CommandId,
        hotkey: Option<StoredCommandHotkey>,
    },
    SaveAlias {
        command: CommandId,
        alias: Option<String>,
    },
    RecordCommandUse(CommandId),
    Snippet(SnippetCommand),
    ImageText(ImageTextCommand),
    Setting(SettingCommand),
}

#[derive(Clone)]
pub(crate) struct ClipboardWorker {
    pub(super) sender: mpsc::Sender<WorkerCommand>,
}

impl ClipboardWorker {
    pub(super) fn send(&self, command: WorkerCommand) {
        let _ = self.sender.send(command);
    }

    pub(crate) fn ingest(&self, capture: ClipboardCapture) {
        self.send(WorkerCommand::Ingest(capture));
    }

    pub(crate) fn captured(&self, picture: Vec<u8>) {
        self.send(WorkerCommand::Captured(picture));
    }

    pub(crate) fn toggle_pin(&self, id: i64) {
        self.send(WorkerCommand::TogglePin(id));
    }

    pub(crate) fn move_pin(&self, id: i64, up: bool) {
        self.send(WorkerCommand::MovePin { id, up });
    }

    pub(crate) fn set_label(&self, id: i64, label: Option<String>) {
        self.send(WorkerCommand::SetLabel { id, label });
    }

    pub(crate) fn delete(&self, id: i64) {
        self.send(WorkerCommand::Delete(id));
    }

    pub(crate) fn clear_unpinned(&self) {
        self.send(WorkerCommand::ClearUnpinned);
    }

    pub(crate) fn copy(&self, id: i64) {
        self.send(WorkerCommand::Copy(id));
    }

    pub(crate) fn copy_text(&self, text: String) {
        self.send(WorkerCommand::CopyText(text));
    }

    /// Copy the entry and paste it into `target` once the launcher window is hidden.
    pub(crate) fn paste(&self, id: i64, launcher: isize, target: isize) {
        self.send(WorkerCommand::Paste { id, launcher, target });
    }

    /// Load the full text or the image, scaled down to fit `bounds` pixels.
    pub(crate) fn load_preview(&self, id: i64, bounds: (u32, u32)) {
        self.send(WorkerCommand::LoadPreview { id, bounds });
    }

    pub(crate) fn save_command_hotkey(
        &self,
        command: CommandId,
        hotkey: Option<StoredCommandHotkey>,
    ) {
        self.send(WorkerCommand::SaveCommandHotkey { command, hotkey });
    }

    pub(crate) fn save_alias(&self, command: CommandId, alias: Option<String>) {
        self.send(WorkerCommand::SaveAlias { command, alias });
    }

    pub(crate) fn record_command_use(&self, command: CommandId) {
        self.send(WorkerCommand::RecordCommandUse(command));
    }
}

/// What the clipboard database holds when the program starts.
pub(crate) struct StoredState {
    pub entries: Vec<ClipboardEntry>,
    pub command_states: Vec<(CommandId, CommandState)>,
    pub snippets: Vec<Snippet>,
    pub settings: Settings,
}

impl StoredState {
    fn read(store: &ClipboardStore) -> Result<Self, String> {
        Ok(Self {
            entries: store.recent(SNAPSHOT_LIMIT).map_err(text)?,
            command_states: store.command_states().map_err(text)?,
            snippets: store.snippets().map_err(text)?,
            settings: store.settings().map_err(text)?,
        })
    }
}

pub(crate) fn start_clipboard_worker(
    ui_events: EventSink,
) -> Result<(StoredState, ClipboardWorker), String> {
    let (command_tx, command_rx) = mpsc::channel::<WorkerCommand>();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let worker = ClipboardWorker { sender: command_tx };
    let images = ImageTextQueue::start(worker.clone(), ui_events.clone())?;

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

            if ready_tx.send(StoredState::read(&store)).is_err() {
                return;
            }

            if let Err(error) = images.push_unread(&store) {
                ui_events.status(error);
            }
            while let Ok(command) = command_rx.recv() {
                if let Err(error) = run_clipboard_command(&store, &ui_events, &images, command) {
                    ui_events.status(error);
                }
            }
        })
        .map_err(|error| error.to_string())?;

    let stored = ready_rx.recv().map_err(|error| error.to_string())??;
    Ok((stored, worker))
}

fn run_clipboard_command(
    store: &ClipboardStore,
    ui_events: &EventSink,
    images: &ImageTextQueue,
    command: WorkerCommand,
) -> Result<(), String> {
    match command {
        WorkerCommand::Ingest(capture) => {
            if !ingest(store, images, capture)? {
                return Ok(());
            }
        }
        WorkerCommand::Captured(dib) => {
            let (width, height) = copy_capture(store, images, &dib)?;
            ui_events.status(format!("Copied · {width} × {height}"));
        }
        WorkerCommand::TogglePin(id) => {
            if store.toggle_pinned(id).map_err(text)?.is_none() {
                return Err("Clipboard item no longer exists".to_owned());
            }
        }
        WorkerCommand::MovePin { id, up } => {
            if !store.move_pin(id, up).map_err(text)? {
                return Ok(());
            }
        }
        WorkerCommand::SetLabel { id, label } => {
            store.set_label(id, label.as_deref()).map_err(text)?;
        }
        WorkerCommand::Delete(id) => {
            store.delete(id).map_err(text)?;
        }
        WorkerCommand::ClearUnpinned => {
            let count = store.clear_unpinned().map_err(text)?;
            ui_events.status(format!("Deleted {count} unpinned items"));
        }
        WorkerCommand::Copy(id) => {
            copy_entry(store, id)?;
            ui_events.status("Copied");
        }
        WorkerCommand::CopyText(copied) => {
            write_clipboard(ClipboardWrite::Text(&copied))?;
            ui_events.status("Copied");
            return Ok(());
        }
        WorkerCommand::Paste { id, launcher, target } => {
            copy_entry(store, id)?;
            restore_foreground_and_paste(launcher, target)
                .map_err(|error| format!("Paste failed: {error}. It is on the clipboard"))?;
        }
        WorkerCommand::LoadPreview { id, bounds } => {
            let preview = load_preview(store, id, bounds).unwrap_or_else(ClipPreview::Failed);
            ui_events.send(AppEvent::ClipboardPreview { id, preview });
            return Ok(());
        }
        WorkerCommand::SaveCommandHotkey { command, hotkey } => {
            return match hotkey {
                Some(hotkey) => store.save_command_hotkey(command, &hotkey),
                None => store.clear_command_hotkey(command),
            }
            .map_err(text);
        }
        WorkerCommand::SaveAlias { command, alias } => {
            store.save_command_alias(command, alias.as_deref()).map_err(text)?;
            return publish_command_state(store, ui_events, command);
        }
        WorkerCommand::RecordCommandUse(command) => {
            store.record_command_use(command, epoch_millis()).map_err(text)?;
            return publish_command_state(store, ui_events, command);
        }
        WorkerCommand::ImageText(command) => {
            return image_text::run(store, ui_events, images, command);
        }
        WorkerCommand::Snippet(command) => return snippets::run(store, ui_events, command),
        WorkerCommand::Setting(command) => return settings::run(store, ui_events, command),
    }

    publish_history(store, ui_events)
}

pub(super) fn publish_history(store: &ClipboardStore, ui_events: &EventSink) -> Result<(), String> {
    let entries = store.recent(SNAPSHOT_LIMIT).map_err(text)?;
    ui_events.send(AppEvent::ClipboardSnapshot(entries));
    Ok(())
}

/// Store a copy. Returns whether the history changed.
fn ingest(
    store: &ClipboardStore,
    images: &ImageTextQueue,
    capture: ClipboardCapture,
) -> Result<bool, String> {
    let source = capture.source_app.as_deref();
    if source.map(|app| store.is_ignored(app)).transpose().map_err(text)? == Some(true) {
        return Ok(false);
    }
    let now = epoch_millis();
    let (png, size) = match capture.content {
        ClipboardContent::Text(copied) => {
            return Ok(store.ingest_text(&copied, source, now).map_err(text)?.is_some());
        }
        ClipboardContent::Png(png) => {
            let size = png_size(&png)?;
            (png, size)
        }
        ClipboardContent::Dib(dib) => dib_to_png(&dib)?,
    };
    let entry = store.ingest_image(&png, size, source, now).map_err(text)?;
    if let Some(entry) = &entry {
        images.push_entry(store, entry);
    }
    Ok(entry.is_some())
}

/// Copy a part of the screen and keep it. Returns its size.
fn copy_capture(
    store: &ClipboardStore,
    images: &ImageTextQueue,
    dib: &[u8],
) -> Result<(u32, u32), String> {
    let (png, size) = dib_to_png(dib)?;
    // The user is about to paste it, so the history can wait.
    write_clipboard(ClipboardWrite::Image { png: &png, dib })?;
    if let Some(entry) = store.ingest_image(&png, size, None, epoch_millis()).map_err(text)? {
        images.push_entry(store, &entry);
    }
    Ok(size)
}

fn copy_entry(store: &ClipboardStore, id: i64) -> Result<(), String> {
    let missing = || "Clipboard item no longer exists".to_owned();
    let entry = store.entry(id).map_err(text)?.ok_or_else(missing)?;
    if let Some(path) = store.image_path(&entry) {
        let png = fs::read(path).map_err(text)?;
        write_clipboard(ClipboardWrite::Image { png: &png, dib: &png_to_dib(&png)? })?;
    } else {
        let full = store.full_text(id).map_err(text)?.ok_or_else(missing)?;
        write_clipboard(ClipboardWrite::Text(&full))?;
    }
    store.record_use(id, epoch_millis()).map_err(text)
}

fn load_preview(
    store: &ClipboardStore,
    id: i64,
    bounds: (u32, u32),
) -> Result<ClipPreview, String> {
    let missing = || "This item no longer exists".to_owned();
    let entry = store.entry(id).map_err(text)?.ok_or_else(missing)?;
    if let Some(path) = store.image_path(&entry) {
        let file = fs::File::open(path).map_err(text)?;
        let image = decode_scaled(BufReader::new(file), bounds)?;
        return Ok(ClipPreview::Image(Pixels::from_rgba(image.width, image.height, image.pixels)));
    }
    let mut full = store.full_text(id).map_err(text)?.ok_or_else(missing)?;
    if let Some((end, _)) = full.char_indices().nth(PREVIEW_TEXT_CHARS) {
        full.truncate(end);
        full.shrink_to_fit();
    }
    Ok(ClipPreview::Text(full))
}

fn publish_command_state(
    store: &ClipboardStore,
    ui_events: &EventSink,
    command: CommandId,
) -> Result<(), String> {
    let state = store.command_state(command).map_err(text)?;
    ui_events.send(AppEvent::CommandState { command, state });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{image_text::ImageTextJob, *};
    use crate::runtime::event_channel;

    fn no_images() -> ImageTextQueue {
        ImageTextQueue(mpsc::channel().0)
    }

    fn capture(text: &str) -> WorkerCommand {
        WorkerCommand::Ingest(ClipboardCapture {
            content: ClipboardContent::Text(text.to_owned()),
            source_app: Some("Notepad".to_owned()),
        })
    }

    #[test]
    fn clipboard_commands_publish_the_new_history() -> Result<(), String> {
        let store = ClipboardStore::open_in_memory().map_err(text)?;
        let (sink, events) = event_channel();
        let history = |command| -> Result<Vec<ClipboardEntry>, String> {
            run_clipboard_command(&store, &sink, &no_images(), command)?;
            match events.try_recv() {
                Ok(AppEvent::ClipboardSnapshot(entries)) => Ok(entries),
                other => Err(format!("expected a snapshot, got {other:?}")),
            }
        };

        let id = history(capture("one"))?[0].id;
        assert_eq!(history(capture("two"))?.len(), 2);
        assert!(history(WorkerCommand::TogglePin(id))?[0].pinned);
        let label = Some("First".to_owned());
        let entries = history(WorkerCommand::SetLabel { id, label: label.clone() })?;
        assert_eq!((entries[0].id, &entries[0].label), (id, &label));
        assert_eq!(entries[0].source_app.as_deref(), Some("Notepad"));
        assert_eq!(history(WorkerCommand::Delete(id))?.len(), 1);
        Ok(())
    }

    #[test]
    fn copies_from_ignored_applications_leave_no_trace() -> Result<(), String> {
        let store = ClipboardStore::open_in_memory().map_err(text)?;
        let (sink, events) = event_channel();
        let ignore = |ignored| {
            let app = "notepad".to_owned();
            WorkerCommand::Setting(SettingCommand::Ignore { app, ignored })
        };
        run_clipboard_command(&store, &sink, &no_images(), ignore(true))?;
        assert!(matches!(events.try_recv(), Ok(AppEvent::IgnoredApps(apps)) if apps.len() == 1));
        run_clipboard_command(&store, &sink, &no_images(), capture("secret"))?;
        assert!(events.try_recv().is_err());
        assert_eq!(store.recent(10).map_err(text)?, Vec::new());

        run_clipboard_command(&store, &sink, &no_images(), ignore(false))?;
        run_clipboard_command(&store, &sink, &no_images(), capture("public"))?;
        assert_eq!(store.recent(10).map_err(text)?.len(), 1);
        Ok(())
    }

    #[test]
    fn previews_carry_the_start_of_long_texts() -> Result<(), String> {
        let store = ClipboardStore::open_in_memory().map_err(text)?;
        let long = "é".repeat(PREVIEW_TEXT_CHARS + 1);
        let entry = store.ingest_text(&long, None, 1).map_err(text)?.ok_or("missing")?;
        let (sink, events) = event_channel();
        run_clipboard_command(
            &store,
            &sink,
            &no_images(),
            WorkerCommand::LoadPreview { id: entry.id, bounds: (10, 10) },
        )?;
        assert!(matches!(
            events.try_recv(),
            Ok(AppEvent::ClipboardPreview { preview: ClipPreview::Text(shown), .. })
                if shown.chars().count() == PREVIEW_TEXT_CHARS
        ));
        Ok(())
    }

    #[test]
    fn copied_images_are_read_once() -> Result<(), String> {
        let folder = std::env::temp_dir().join(format!("eskaisrun-read-{}", std::process::id()));
        let store = ClipboardStore::open(folder.join("test.sqlite")).map_err(text)?;
        let (sink, _events) = event_channel();
        let (sender, jobs) = mpsc::channel();
        let images = ImageTextQueue(sender);
        let run = |command| run_clipboard_command(&store, &sink, &images, command);
        // A white pixel, as a bottom-up bitmap of 32 bits.
        let mut dib = vec![0_u8; 40];
        for (at, value) in [(0, 40), (4, 1), (8, 1), (12, 1), (14, 32)] {
            dib[at] = value;
        }
        dib.extend([255; 4]);
        let copied = || {
            let content = ClipboardContent::Dib(dib.clone());
            WorkerCommand::Ingest(ClipboardCapture { content, source_app: None })
        };

        run(copied())?;
        let Ok(ImageTextJob::Entry { id, path }) = jobs.try_recv() else {
            return Err("the image was not read".to_owned());
        };
        assert!(path.exists());
        run(WorkerCommand::ImageText(ImageTextCommand::Found(vec![(
            id,
            " Total 12 ".to_owned(),
        )])))?;
        assert_eq!(store.image_text(id).map_err(text)?.as_deref(), Some("Total 12"));

        run(copied())?;
        assert!(jobs.try_recv().is_err(), "its text is already known");
        run(WorkerCommand::ImageText(ImageTextCommand::ReadScreen(dib.clone())))?;
        assert!(matches!(jobs.try_recv(), Ok(ImageTextJob::Screen(_))));
        assert_eq!(store.recent(10).map_err(text)?.len(), 1, "only its text is wanted");
        drop(store);
        fs::remove_dir_all(folder).map_err(text)
    }
}
