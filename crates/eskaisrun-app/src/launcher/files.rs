//! Search Files: what it shows and what it does with the selected file.

use eskaisrun_core::{LauncherViewId, files::FileAction};
use eskaisrun_providers::files::FileEntry;

use super::Launcher;
use crate::runtime::{open_file, reveal_in_explorer};

/// Results of the current query, or of the previous one while it is still running.
#[derive(Default)]
pub(crate) struct FileResults {
    pub entries: Vec<FileEntry>,
    pub search: FileSearch,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum FileSearch {
    /// The view is closed and the index with it.
    #[default]
    Closed,
    /// `open` when `Enter` came before the results, so the first one opens when it arrives.
    Running {
        open: bool,
    },
    Done,
    Failed(String),
}

impl Launcher {
    pub(super) fn refresh_files(&mut self) {
        self.clock = (self.read_clock)();
        self.files.search = FileSearch::Running { open: false };
        self.runtime.files.search(self.state.query().to_owned());
    }

    /// Forget the results and close the index when another view takes over.
    pub(super) fn release_files(&mut self) {
        if self.files.search != FileSearch::Closed {
            self.files = FileResults::default();
            self.runtime.files.release();
        }
    }

    pub(super) fn on_files(&mut self, query: &str, result: Result<Vec<FileEntry>, String>) {
        // An answer to an older query, or to a view that is gone.
        let FileSearch::Running { open } = self.files.search else {
            return;
        };
        if query != self.state.query() {
            return;
        }
        match result {
            Ok(entries) => {
                self.files = FileResults { entries, search: FileSearch::Done };
                self.state.clamp_result_selection(self.files.entries.len());
                if open {
                    self.run_file_action(FileAction::Open);
                }
            }
            Err(error) => {
                self.files = FileResults { entries: Vec::new(), search: FileSearch::Failed(error) };
            }
        }
    }

    pub(crate) fn selected_file(&self) -> Option<&FileEntry> {
        (self.state.active_view() == LauncherViewId::SearchFiles)
            .then(|| self.files.entries.get(self.state.selected_result()))
            .flatten()
    }

    /// `Enter` in the list. The list may still belong to the previous query: opening what it
    /// shows would open the wrong file.
    pub(super) fn open_selected_file(&mut self) {
        if let FileSearch::Running { open } = &mut self.files.search {
            *open = true;
        } else {
            self.run_file_action(FileAction::Open);
        }
    }

    pub(super) fn run_file_action(&mut self, action: FileAction) {
        let Some(file) = self.selected_file().cloned() else {
            return;
        };
        self.state.close_actions();
        match action {
            FileAction::Open => match open_file(&file.path) {
                Ok(()) => {
                    self.hide();
                    self.status = format!("Opened · {}", file.name());
                }
                Err(error) => self.status = format!("Could not open {}: {error}", file.name()),
            },
            FileAction::ShowInExplorer => match reveal_in_explorer(&file.path) {
                Ok(()) => self.hide(),
                Err(error) => self.status = error,
            },
            FileAction::CopyPath => self.runtime.worker.copy_text(file.path),
        }
    }
}
