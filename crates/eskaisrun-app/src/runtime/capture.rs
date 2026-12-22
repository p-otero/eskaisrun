//! Starts captures of the screen, and sends them to the clipboard history.

use std::sync::Arc;

use eskaisrun_core::CaptureKind;
use eskaisrun_platform::windows::{
    capture::{CaptureOptions, capture_area},
    release_free_heap_memory,
};

use super::{ClipboardWorker, EventSink, ImageTextCommand};

type Start = dyn Fn(CaptureKind, Option<isize>) + Send + Sync;

/// Lets the user capture a part of the screen.
#[derive(Clone)]
pub(crate) struct CaptureStarter(pub(super) Arc<Start>);

impl CaptureStarter {
    pub(crate) fn new(worker: ClipboardWorker, ui_events: EventSink, font: &'static [u8]) -> Self {
        Self(Arc::new(move |kind, closing| {
            let options = CaptureOptions { annotate: kind == CaptureKind::Annotate, closing, font };
            let (worker, answers) = (worker.clone(), ui_events.clone());
            let started = capture_area(options, move |result| {
                match result {
                    Ok(Some(picture)) if kind == CaptureKind::Text => {
                        worker.image_text(ImageTextCommand::ReadScreen(picture));
                    }
                    Ok(Some(picture)) => worker.captured(picture),
                    Ok(None) => {}
                    Err(error) => answers.status(format!("Could not capture the screen: {error}")),
                }
                // A copy of every screen was just freed.
                release_free_heap_memory();
            });
            if let Err(error) = started {
                ui_events.status(format!("Could not capture the screen: {error}"));
            }
        }))
    }

    /// `closing` is a window that is being closed and must not appear in the capture.
    pub(crate) fn start(&self, kind: CaptureKind, closing: Option<isize>) {
        (self.0)(kind, closing);
    }
}
