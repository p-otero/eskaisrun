//! The thread that asks Windows Search for files.

use std::{sync::mpsc, thread};

use eskaisrun_platform::windows::files::{FileIndex, FoundFile};
use eskaisrun_providers::files::{FileEntry, rank_files};

use super::{AppEvent, EventSink};

/// Newest matches read from the index. The best of them are shown.
const CANDIDATES: usize = 300;
const RESULTS: usize = 100;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileCommand {
    Search(String),
    Release,
}

#[derive(Clone)]
pub(crate) struct FilesWorker {
    pub(super) sender: mpsc::Sender<FileCommand>,
}

impl FilesWorker {
    /// Search for a query. Only the last one asked for is sure to get an answer.
    pub(crate) fn search(&self, query: String) {
        let _ = self.sender.send(FileCommand::Search(query));
    }

    /// Close the index, which frees what Windows Search loaded into this process.
    pub(crate) fn release(&self) {
        let _ = self.sender.send(FileCommand::Release);
    }
}

pub(crate) fn start_files_worker(ui_events: EventSink) -> Result<FilesWorker, String> {
    let (sender, commands) = mpsc::channel();
    thread::Builder::new()
        .name("eskaisrun-files".to_owned())
        .spawn(move || {
            let mut index = None;
            while let Ok(command) = commands.recv() {
                // Typing is faster than searching: skip to the last request.
                match commands.try_iter().last().unwrap_or(command) {
                    FileCommand::Search(query) => {
                        let result = search(&mut index, &query);
                        ui_events.send(AppEvent::Files { query, result });
                    }
                    FileCommand::Release => index = None,
                }
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(FilesWorker { sender })
}

fn search(index: &mut Option<FileIndex>, query: &str) -> Result<Vec<FileEntry>, String> {
    let kept = index.take();
    let reused = kept.is_some();
    let found = kept.map_or_else(FileIndex::open, Ok).and_then(|open| {
        let found = open.search(query, CANDIDATES)?;
        *index = Some(open);
        Ok(found)
    });
    match found {
        Ok(files) => Ok(rank_files(query, files.into_iter().map(entry).collect(), RESULTS)),
        // Windows restarts the service now and then, which breaks an open connection.
        Err(_) if reused => search(index, query),
        Err(error) => Err(error),
    }
}

fn entry(file: FoundFile) -> FileEntry {
    FileEntry { path: file.path, is_folder: file.is_folder, modified_at: file.modified_at }
}
