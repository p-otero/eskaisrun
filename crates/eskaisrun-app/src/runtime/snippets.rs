//! What the clipboard thread does with snippets.

use eskaisrun_platform::windows::clipboard::{
    ClipboardWrite, restore_foreground_and_paste, write_clipboard,
};
use eskaisrun_providers::clipboard::{ClipboardStore, epoch_millis};

use super::{AppEvent, EventSink, clipboard::ClipboardWorker, text};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SnippetCommand {
    /// Without an id, a new one.
    Save {
        id: Option<i64>,
        name: String,
        text: String,
    },
    /// The whole text of a clipboard entry, which the interface may only hold the start of.
    SaveClip {
        clip: i64,
        name: String,
    },
    Delete(i64),
    Copy(i64),
    Paste {
        id: i64,
        launcher: isize,
        target: isize,
    },
}

impl ClipboardWorker {
    pub(crate) fn snippet(&self, command: SnippetCommand) {
        self.send(super::clipboard::WorkerCommand::Snippet(command));
    }
}

pub(super) fn run(
    store: &ClipboardStore,
    ui_events: &EventSink,
    command: SnippetCommand,
) -> Result<(), String> {
    match command {
        SnippetCommand::Save { id, name, text: body } => {
            store.save_snippet(id, &name, &body, epoch_millis()).map_err(text)?;
            ui_events.status(format!("Saved · {name}"));
        }
        SnippetCommand::SaveClip { clip, name } => {
            let body = store.full_text(clip).map_err(text)?;
            let body = body.ok_or("Clipboard item no longer exists")?;
            store.save_snippet(None, &name, &body, epoch_millis()).map_err(text)?;
            ui_events.status(format!("Saved as snippet · {name}"));
        }
        SnippetCommand::Delete(id) => store.delete_snippet(id).map_err(text)?,
        SnippetCommand::Copy(id) => {
            copy(store, id)?;
            ui_events.status("Copied");
        }
        SnippetCommand::Paste { id, launcher, target } => {
            copy(store, id)?;
            restore_foreground_and_paste(launcher, target)
                .map_err(|error| format!("Paste failed: {error}. It is on the clipboard"))?;
        }
    }
    ui_events.send(AppEvent::Snippets(store.snippets().map_err(text)?));
    Ok(())
}

fn copy(store: &ClipboardStore, id: i64) -> Result<(), String> {
    let body = store.use_snippet(id).map_err(text)?.ok_or("Snippet no longer exists")?;
    write_clipboard(ClipboardWrite::Text(&body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::event_channel;

    #[test]
    fn a_long_clip_is_saved_whole() -> Result<(), String> {
        let store = ClipboardStore::open_in_memory().map_err(text)?;
        let (sink, events) = event_channel();
        let long = "é".repeat(5_000);
        let clip = store.ingest_text(&long, None, 1).map_err(text)?.ok_or("missing")?.id;
        run(&store, &sink, SnippetCommand::SaveClip { clip, name: "Long".to_owned() })?;

        assert!(matches!(events.try_recv(), Ok(AppEvent::Status(_))));
        let Ok(AppEvent::Snippets(snippets)) = events.try_recv() else {
            return Err("expected the snippets".to_owned());
        };
        assert_eq!((snippets.len(), &snippets[0].text), (1, &long));

        let gone = SnippetCommand::SaveClip { clip: clip + 1, name: "Gone".to_owned() };
        assert!(run(&store, &sink, gone).is_err());
        Ok(())
    }
}
