//! Reads the text of images without making the clipboard history wait.

use std::{
    fs,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

use eskaisrun_platform::windows::{
    beep,
    clipboard::{ClipboardWrite, write_clipboard},
    image_text::TextReader,
};
use eskaisrun_providers::{
    clipboard::{ClipboardEntry, ClipboardStore, epoch_millis},
    clipboard_image::dib_to_png,
};

use super::{
    ClipboardWorker, EventSink,
    clipboard::{WorkerCommand, publish_history},
    text,
};

/// How long the process that reads waits for another image before it ends.
const IDLE: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(crate) enum ImageTextCommand {
    /// Copy what was found in an image of the history.
    Copy(i64),
    /// Read a part of the screen, given as a `CF_DIB` block.
    ReadScreen(Vec<u8>),
    ScreenText(String),
    /// What was found in images of the history.
    Found(Vec<(i64, String)>),
}

impl ClipboardWorker {
    pub(crate) fn image_text(&self, command: ImageTextCommand) {
        self.send(WorkerCommand::ImageText(command));
    }
}

/// Runs in the thread that owns the history.
pub(super) fn run(
    store: &ClipboardStore,
    ui_events: &EventSink,
    images: &ImageTextQueue,
    command: ImageTextCommand,
) -> Result<(), String> {
    match command {
        ImageTextCommand::Copy(id) => {
            let found = store.image_text(id).map_err(text)?;
            let found = found.ok_or("There is no text in this image")?;
            write_clipboard(ClipboardWrite::Text(&found))?;
            ui_events.status("Copied the text of the image");
            Ok(())
        }
        ImageTextCommand::ReadScreen(dib) => {
            images.push(ImageTextJob::Screen(dib_to_png(&dib)?.0));
            Ok(())
        }
        ImageTextCommand::ScreenText(found) => copy_screen_text(store, ui_events, found.trim()),
        ImageTextCommand::Found(found) => {
            for (id, found) in found {
                store.set_image_text(id, &found).map_err(text)?;
            }
            publish_history(store, ui_events)
        }
    }
}

/// Copy the text of a part of the screen and keep it.
fn copy_screen_text(
    store: &ClipboardStore,
    ui_events: &EventSink,
    found: &str,
) -> Result<(), String> {
    if found.is_empty() {
        // The launcher is hidden, and without a sound the user would paste something older.
        beep();
        return Err("There is no text in that part of the screen".to_owned());
    }
    write_clipboard(ClipboardWrite::Text(found))?;
    store.ingest_text(found, None, epoch_millis()).map_err(text)?;
    ui_events.status("Copied the text of the screen");
    publish_history(store, ui_events)
}

#[derive(Debug)]
pub(super) enum ImageTextJob {
    /// An image of the history.
    Entry { id: i64, path: PathBuf },
    /// A part of the screen, as a PNG file. Only its text is wanted.
    Screen(Vec<u8>),
}

pub(super) struct ImageTextQueue(pub(super) Sender<ImageTextJob>);

impl ImageTextQueue {
    /// What is read goes to `worker`.
    pub(super) fn start(worker: ClipboardWorker, ui_events: EventSink) -> Result<Self, String> {
        let (sender, jobs) = mpsc::channel();
        thread::Builder::new()
            .name("eskaisrun-image-text".to_owned())
            .spawn(move || work(&jobs, &worker, &ui_events))
            .map_err(text)?;
        Ok(Self(sender))
    }

    fn push(&self, job: ImageTextJob) {
        let _ = self.0.send(job);
    }

    /// Read an image of the history, unless that is done.
    pub(super) fn push_entry(&self, store: &ClipboardStore, entry: &ClipboardEntry) {
        if entry.image_text.is_none()
            && let Some(path) = store.image_path(entry)
        {
            self.push(ImageTextJob::Entry { id: entry.id, path });
        }
    }

    /// Read images copied before this version, or while they could not be read.
    pub(super) fn push_unread(&self, store: &ClipboardStore) -> Result<(), String> {
        for (id, path) in store.unread_images().map_err(text)? {
            self.push(ImageTextJob::Entry { id, path });
        }
        Ok(())
    }
}

fn work(jobs: &Receiver<ImageTextJob>, worker: &ClipboardWorker, ui_events: &EventSink) {
    while let Ok(first) = jobs.recv() {
        if let Err(error) = read_images(first, jobs, worker) {
            // The images stay unread, and are tried again when the program starts.
            while jobs.try_recv().is_ok() {}
            ui_events.status(error);
        }
    }
}

/// Read images until there are no more, and let the process that reads them end.
fn read_images(
    first: ImageTextJob,
    jobs: &Receiver<ImageTextJob>,
    worker: &ClipboardWorker,
) -> Result<(), String> {
    let mut reader = TextReader::start()?;
    let mut found = Vec::new();
    let mut next = Some(first);
    while let Some(job) = next {
        match job {
            ImageTextJob::Entry { id, path } => {
                // It may have been deleted while it waited.
                if let Ok(png) = fs::read(path) {
                    found.push((id, reader.read(&png)?.unwrap_or_default()));
                }
            }
            ImageTextJob::Screen(png) => {
                let read = reader.read(&png)?.unwrap_or_default();
                worker.image_text(ImageTextCommand::ScreenText(read));
            }
        }
        next = jobs.try_recv().ok();
        if next.is_none() && !found.is_empty() {
            // Each batch publishes the history again, so one is better than many.
            worker.image_text(ImageTextCommand::Found(std::mem::take(&mut found)));
        }
        next = next.or_else(|| jobs.recv_timeout(IDLE).ok());
    }
    Ok(())
}
