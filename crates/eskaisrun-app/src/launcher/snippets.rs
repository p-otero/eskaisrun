//! Snippets: the list, the editor and what to do with the selected one.

use std::sync::{Arc, atomic::Ordering};

use eskaisrun_core::{LauncherViewId, snippets::SnippetAction};
use eskaisrun_providers::clipboard::{Snippet, search_snippets};
use rune::{Key, KeyEvent, TextEdit, Tx};

use super::{Confirming, Editing, Launcher, QUERY};
use crate::{runtime::SnippetCommand, text::one_line};

/// Element key of the text field in the snippet editor.
pub(crate) const SNIPPET_TEXT: &str = "snippet-text";
/// Long enough to tell snippets apart, short enough for the list.
const NAME_FROM_TEXT_CHARS: usize = 40;

#[derive(Default)]
pub(crate) struct SnippetList {
    all: Vec<Arc<Snippet>>,
    /// Matches of the query.
    pub shown: Vec<Arc<Snippet>>,
    /// Text being written in the editor. Its name goes in the search field.
    pub draft: TextEdit,
}

impl SnippetList {
    pub(super) fn new(snippets: Vec<Snippet>) -> Self {
        Self { all: snippets.into_iter().map(Arc::new).collect(), ..Self::default() }
    }
}

impl Launcher {
    /// Whether a snippet is being written, which must survive hiding the launcher.
    pub(crate) const fn drafting(&self) -> bool {
        matches!(self.editing, Some(Editing::Snippet(_)))
    }

    pub(super) fn refresh_snippets(&mut self) {
        self.snippets.shown = search_snippets(self.state.query(), &self.snippets.all);
        self.state.clamp_result_selection(self.snippets.shown.len());
    }

    pub(super) fn on_snippets(&mut self, snippets: Vec<Snippet>) {
        let selected = self.selected_snippet().map(|snippet| snippet.id);
        self.snippets.all = snippets.into_iter().map(Arc::new).collect();
        if self.state.active_view() != LauncherViewId::Snippets || self.drafting() {
            return;
        }
        self.refresh_snippets();
        if let Some(index) =
            self.snippets.shown.iter().position(|snippet| Some(snippet.id) == selected)
        {
            self.state.select_result(index, self.snippets.shown.len());
        }
    }

    pub(crate) fn selected_snippet(&self) -> Option<&Arc<Snippet>> {
        (self.state.active_view() == LauncherViewId::Snippets)
            .then(|| self.snippets.shown.get(self.state.selected_result()))
            .flatten()
    }

    pub(crate) fn run_snippet_action(&mut self, action: SnippetAction) {
        if action == SnippetAction::New {
            self.write_snippet(None);
            return;
        }
        let Some(snippet) = self.selected_snippet().cloned() else {
            return;
        };
        if action == SnippetAction::Delete && self.confirming != Some(Confirming::DeleteSnippet) {
            self.confirming = Some(Confirming::DeleteSnippet);
            self.status = format!("Press it again to delete {}", snippet.name);
            return;
        }
        self.confirming = None;
        self.state.close_actions();

        let worker = self.runtime.worker.clone();
        match action {
            SnippetAction::Paste => {
                let Some(target) = self.previous_foreground else {
                    worker.snippet(SnippetCommand::Copy(snippet.id));
                    return;
                };
                self.hide();
                let launcher = self.native_hwnd.load(Ordering::Acquire);
                worker.snippet(SnippetCommand::Paste { id: snippet.id, launcher, target });
                "Ready".clone_into(&mut self.status);
            }
            SnippetAction::Copy => worker.snippet(SnippetCommand::Copy(snippet.id)),
            SnippetAction::Edit => self.write_snippet(Some(&snippet)),
            SnippetAction::Delete => {
                worker.snippet(SnippetCommand::Delete(snippet.id));
                "Deleted".clone_into(&mut self.status);
            }
            SnippetAction::New => {}
        }
    }

    /// Open the editor, with a snippet to change or empty for a new one.
    fn write_snippet(&mut self, snippet: Option<&Snippet>) {
        self.state.close_actions();
        self.confirming = None;
        self.edit(
            Editing::Snippet(snippet.map(|snippet| snippet.id)),
            snippet.map_or("", |snippet| &snippet.name),
        );
        self.snippets.draft = TextEdit::new(snippet.map_or("", |snippet| &snippet.text));
        "Tab moves between the name and the text".clone_into(&mut self.status);
    }

    /// Keys of the editor. Returns whether the key was used.
    #[expect(clippy::wildcard_enum_match_arm, reason = "most keys belong to the fields")]
    pub(super) fn on_editor_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let in_text = self.snippets.draft.focused;
        match &ev.key {
            Key::Enter if ev.mods.cmd => self.save_draft(tx),
            Key::Command('s') => self.save_draft(tx),
            Key::Enter if !in_text => tx.focus(SNIPPET_TEXT, false),
            Key::Tab => tx.focus(if in_text { QUERY } else { SNIPPET_TEXT }, false),
            _ => {
                self.confirming = None;
                return false;
            }
        }
        true
    }

    pub(crate) fn save_draft(&mut self, tx: &mut Tx) {
        let Some(Editing::Snippet(id)) = self.editing else {
            return;
        };
        let text = self.snippets.draft.text.clone();
        if text.trim().is_empty() {
            "Write the text of the snippet first".clone_into(&mut self.status);
            tx.focus(SNIPPET_TEXT, false);
            return;
        }
        let name = match self.input.text.trim() {
            "" => one_line(&text).chars().take(NAME_FROM_TEXT_CHARS).collect(),
            name => name.to_owned(),
        };
        self.runtime.worker.snippet(SnippetCommand::Save { id, name, text });
        self.close_editor(tx);
    }

    /// `Escape` in the editor. What was written is only thrown away on purpose.
    pub(super) fn cancel_draft(&mut self, tx: &mut Tx) {
        let Some(Editing::Snippet(id)) = self.editing else {
            return;
        };
        let original = self.snippets.all.iter().find(|snippet| Some(snippet.id) == id);
        let (name, text) = original.map_or(("", ""), |snippet| (&snippet.name, &snippet.text));
        let changed = self.input.text != name || self.snippets.draft.text != text;
        if changed && self.confirming != Some(Confirming::DiscardDraft) {
            self.confirming = Some(Confirming::DiscardDraft);
            "Press Esc again to discard the changes".clone_into(&mut self.status);
            return;
        }
        "Editing cancelled".clone_into(&mut self.status);
        self.close_editor(tx);
    }

    fn close_editor(&mut self, tx: &mut Tx) {
        self.editing = None;
        self.confirming = None;
        self.snippets.draft = TextEdit::default();
        self.sync_input();
        self.refresh_snippets();
        tx.focus(QUERY, false);
    }
}
