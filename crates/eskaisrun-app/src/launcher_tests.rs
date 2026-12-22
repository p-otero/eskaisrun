use eskaisrun_core::clipboard::ClipKind;
use eskaisrun_providers::{clipboard::ClipboardImage, files::FileEntry};
use rune::{App, Env, Mods, Pixels, Runtime};

use super::*;
use crate::{
    app_spec,
    runtime::{ApplicationCommand, FileCommand, RecordedCommands, WorkerCommand},
    view::WINDOW_SIZE,
};

const DAY: i64 = 86_400_000;
/// 2026-12-22 12:00 UTC. The clock is stopped, so dates and order never depend on when tests run.
const NOW: i64 = 1_797_940_800_000;

/// The real view and keys, without a window, with workers that only record requests.
struct Harness {
    ui: Runtime<Launcher>,
    commands: RecordedCommands,
}

impl Harness {
    fn new(clips: Vec<ClipboardEntry>) -> Self {
        let (runtime, commands) = UiRuntime::recording();
        let launcher = Launcher::new(LauncherStartup {
            initial_clipboard: clips,
            initial_applications: vec![application("editor", "Code Editor")],
            command_states: Vec::new(),
            runtime,
            native_hwnd: Arc::new(AtomicIsize::new(0)),
            clock: || Clock { now: NOW, offset: 0 },
            search_notify: Arc::new(|| {}),
        });
        let ui = App::new(app_spec())
            .init(move || launcher)
            .on_key_capture(Launcher::on_key)
            .headless_runtime(WINDOW_SIZE, Env::default());
        let mut harness = Self { ui, commands };
        harness.frame();
        harness
    }

    /// The launcher with Clipboard History open, as its global shortcut opens it.
    fn clipboard(clips: Vec<ClipboardEntry>) -> Self {
        let mut harness = Self::new(clips);
        harness.event(AppEvent::ActivateView {
            view: LauncherViewId::ClipboardHistory,
            previous_foreground: Some(7),
        });
        harness
    }

    /// Draw once every search has finished, as the window does when it is notified.
    fn frame(&mut self) {
        self.ui.update(|launcher, _| {
            if launcher.clipboard_search.settle() {
                launcher.collect_clips();
            }
            if launcher.root_search.settle() {
                launcher.collect_root();
            }
        });
        self.ui.frame(1.0 / 60.0);
    }

    fn event(&mut self, event: AppEvent) {
        self.ui.update(|launcher, tx| launcher.apply_event(event, tx));
        self.frame();
    }

    fn press(&mut self, key: Key) {
        self.press_with(key, Mods::default());
    }

    fn press_with(&mut self, key: Key, mods: Mods) {
        self.ui.key(KeyEvent { key, mods });
        self.frame();
    }

    fn ctrl(&mut self, letter: char) {
        self.press_with(Key::Command(letter), Mods { cmd: true, ..Mods::default() });
    }

    fn click(&mut self, key: &str) {
        self.ui.click(key);
        self.frame();
    }

    fn drawn(&self, key: &str) -> bool {
        self.ui.find(key).is_some()
    }

    fn selected(&self) -> Option<i64> {
        self.ui.state.selected_clip().map(|entry| entry.id)
    }

    fn sent(&self) -> Vec<WorkerCommand> {
        self.commands.clipboard.try_iter().collect()
    }
}

fn clip(id: i64, text: &str) -> ClipboardEntry {
    let at = NOW - id;
    ClipboardEntry {
        id,
        text: text.to_owned(),
        kind: ClipKind::of_text(text),
        image: None,
        char_count: i64::try_from(text.chars().count()).unwrap_or(0),
        label: None,
        pin_order: 0,
        content_hash: id.to_string(),
        created_at: at,
        last_used_at: at,
        use_count: 0,
        pinned: false,
        source_app: None,
    }
}

fn pinned(id: i64, text: &str) -> ClipboardEntry {
    ClipboardEntry { pinned: true, pin_order: id, ..clip(id, text) }
}

fn image(id: i64) -> ClipboardEntry {
    ClipboardEntry {
        kind: ClipKind::Image,
        image: Some(ClipboardImage { width: 4, height: 2, byte_size: 90 }),
        ..clip(id, "")
    }
}

fn application(id: &str, name: &str) -> ApplicationEntry {
    ApplicationEntry {
        item_id: id.to_owned(),
        name: name.to_owned(),
        subtitle: None,
        packaging: ApplicationPackaging::ClassicWin32,
        launch_target: format!("C:/{id}.exe"),
        launch_is_aumid: false,
        executable_path: Some(format!("C:/{id}.exe")),
        arguments: None,
        working_directory: None,
        alias: None,
        hotkey: None,
        use_count: 0,
        last_used_at: 0,
    }
}

#[test]
fn root_items_only_contain_applications_and_commands() {
    let items = root_items(&[application("editor", "Code Editor")], &HashMap::new());

    assert_eq!(items.len(), 1 + BUILTIN_COMMANDS.len());
    assert!(items.iter().any(|item| item.key.id == "clipboard-history"));
    assert!(items.iter().any(|item| item.key.id == "editor"));
}

#[test]
fn icon_cache_evicts_the_least_recently_used_entries() {
    let icon = || Pixels::from_rgba(1, 1, vec![0; 4]);
    let mut cache = IconCache::new(2);
    cache.insert("a".to_owned(), icon());
    cache.insert("b".to_owned(), icon());
    assert!(cache.touch("a"));
    cache.insert("c".to_owned(), icon());

    assert!(cache.get("a").is_some());
    assert!(cache.get("b").is_none());
    assert!(cache.get("c").is_some());
}

#[test]
fn the_clipboard_opens_from_root_search_and_escape_goes_back() {
    let mut harness = Harness::new(vec![clip(1, "hello")]);
    assert!(harness.drawn("root-list"));
    // The visible application asked for its icon.
    assert!(matches!(
        harness.commands.applications.try_recv(),
        Ok(ApplicationCommand::RequestIcons(requests)) if requests[0] == "editor"
    ));

    let index = harness
        .ui
        .state
        .root_results
        .iter()
        .position(|item| item.key.id == "clipboard-history")
        .unwrap_or(usize::MAX);
    for _ in 0..index {
        harness.press(Key::Down);
    }
    harness.press(Key::Enter);
    assert!(harness.drawn("clip-list") && harness.drawn("clip-1") && harness.drawn("preview"));

    harness.press(Key::Escape);
    assert!(harness.drawn("root-list"));
    assert!(!harness.drawn("clip-list"));
}

#[test]
fn pins_come_first_under_their_own_heading() {
    let mut old = clip(3, "old");
    old.last_used_at -= 30 * DAY;
    let harness = Harness::clipboard(vec![pinned(1, "kept"), clip(2, "new"), old]);

    let rows = &harness.ui.state.clip_rows;
    assert_eq!(rows[..2], [ClipRow::Section(ClipSection::Pinned), ClipRow::Entry(0)]);
    assert_eq!(rows[rows.len() - 2..], [ClipRow::Section(ClipSection::Earlier), ClipRow::Entry(2)]);
    assert_eq!(harness.selected(), Some(1));
}

#[test]
fn enter_pastes_into_the_window_that_was_in_front() {
    let mut harness = Harness::clipboard(vec![clip(1, "one"), clip(2, "two")]);
    harness.press(Key::Down);
    harness.press(Key::Enter);

    assert!(matches!(harness.sent()[..], [WorkerCommand::Paste { id: 2, target: 7, .. }]));
}

#[test]
fn shortcuts_act_on_the_selected_entry() {
    let mut harness = Harness::clipboard(vec![pinned(1, "one"), pinned(2, "two")]);
    let shifted = Mods { cmd: true, shift: true, ..Mods::default() };
    harness.press(Key::Down);
    harness.ctrl('p');
    harness.ctrl('c');
    harness.press_with(Key::Up, shifted);
    harness.press_with(Key::Down, shifted);
    harness.ctrl('d');

    assert!(matches!(
        harness.sent()[..],
        [
            WorkerCommand::TogglePin(2),
            WorkerCommand::Copy(2),
            WorkerCommand::MovePin { id: 2, up: true },
            WorkerCommand::MovePin { id: 2, up: false },
            WorkerCommand::Delete(2),
        ]
    ));
}

#[test]
fn the_same_entry_stays_selected_when_the_history_changes() {
    let mut harness = Harness::clipboard(vec![clip(1, "one"), clip(2, "two")]);
    harness.press(Key::Down);
    harness.event(AppEvent::ClipboardSnapshot(vec![
        clip(3, "new"),
        clip(1, "one"),
        clip(2, "two"),
    ]));

    assert_eq!(harness.selected(), Some(2));
}

#[test]
fn a_label_is_typed_in_the_search_field() {
    let mut harness = Harness::clipboard(vec![clip(1, "one")]);
    harness.ctrl('l');
    assert_eq!(harness.ui.state.editing, Some(Editing::ClipLabel(1)));

    harness.ui.state.input = TextEdit::new("  Work email ");
    harness.press(Key::Enter);
    assert!(matches!(
        &harness.sent()[..],
        [WorkerCommand::SetLabel { id: 1, label: Some(label) }] if label == "Work email"
    ));
    assert_eq!(harness.ui.state.editing, None);

    // Escape leaves the label alone.
    harness.ctrl('l');
    harness.press(Key::Escape);
    assert_eq!(harness.ui.state.editing, None);
    assert!(harness.sent().is_empty());
}

#[test]
fn filters_keep_one_type_from_keys_and_clicks() {
    let mut harness = Harness::clipboard(vec![
        clip(1, "plain"),
        clip(2, "https://example.com"),
        clip(3, "#ff8800"),
    ]);
    harness.ctrl('3');
    assert_eq!(harness.ui.state.filter, ClipFilter::Only(ClipKind::Link));
    assert_eq!(harness.selected(), Some(2));
    assert!(!harness.drawn("clip-1"));

    harness.click("filter-0");
    assert_eq!(harness.ui.state.filter, ClipFilter::All);
    assert!(harness.drawn("clip-1") && harness.drawn("clip-3"));
}

#[test]
fn deleting_everything_unpinned_needs_a_second_enter() {
    let mut harness = Harness::clipboard(vec![clip(1, "one")]);
    harness.press(Key::Tab);
    assert!(harness.drawn("actions"));
    // The panel wraps around, and this action is its last one.
    harness.press(Key::Up);
    harness.press(Key::Enter);
    assert!(harness.ui.state.confirm_clear);
    assert!(harness.sent().is_empty());

    harness.press(Key::Enter);
    assert!(matches!(harness.sent()[..], [WorkerCommand::ClearUnpinned]));
    assert!(!harness.drawn("actions"));
}

#[test]
fn moving_away_disarms_the_confirmation() {
    let mut harness = Harness::clipboard(vec![clip(1, "one")]);
    harness.press(Key::Tab);
    harness.press(Key::Up);
    harness.press(Key::Enter);
    harness.press(Key::Up);
    harness.press(Key::Down);
    harness.press(Key::Enter);

    assert!(harness.sent().is_empty());
}

#[test]
fn images_load_their_preview_and_drop_late_ones() {
    let mut harness = Harness::clipboard(vec![image(1), image(2)]);
    assert!(matches!(harness.sent()[..], [WorkerCommand::LoadPreview { id: 1, .. }]));
    let preview = || ClipPreview::Image(Pixels::from_rgba(4, 2, vec![0; 32]));
    harness.event(AppEvent::ClipboardPreview { id: 1, preview: preview() });
    assert!(harness.drawn("preview-image"));

    harness.press(Key::Down);
    assert!(matches!(harness.sent()[..], [WorkerCommand::LoadPreview { id: 2, .. }]));
    harness.event(AppEvent::ClipboardPreview { id: 1, preview: preview() });
    assert!(harness.ui.state.preview_of(1).is_none());
    assert!(!harness.drawn("preview-image"));
}

#[test]
fn a_click_selects_and_a_second_one_pastes() {
    let mut harness = Harness::clipboard(vec![clip(1, "one"), clip(2, "two")]);
    harness.click("clip-2");
    assert_eq!(harness.selected(), Some(2));
    assert!(harness.sent().is_empty());

    harness.click("clip-2");
    assert!(matches!(harness.sent()[..], [WorkerCommand::Paste { id: 2, .. }]));
}

#[test]
fn deleting_an_entry_selects_the_one_that_takes_its_place() {
    let mut harness = Harness::clipboard(vec![clip(1, "one"), clip(2, "two"), clip(3, "three")]);
    harness.press(Key::Down);
    harness.event(AppEvent::ClipboardSnapshot(vec![clip(1, "one"), clip(3, "three")]));

    assert_eq!(harness.selected(), Some(3));
}

fn file(name: &str) -> FileEntry {
    FileEntry { path: format!(r"C:\nowhere\{name}"), is_folder: false, modified_at: NOW - DAY }
}

impl Harness {
    /// Search Files open, with an answer to its first request.
    fn files(names: &[&str]) -> Self {
        let mut harness = Self::new(Vec::new());
        harness.event(AppEvent::ActivateView {
            view: LauncherViewId::SearchFiles,
            previous_foreground: Some(7),
        });
        harness.answer("", names);
        harness
    }

    fn answer(&mut self, query: &str, names: &[&str]) {
        let result = Ok(names.iter().map(|name| file(name)).collect());
        self.event(AppEvent::Files { query: query.to_owned(), result });
    }

    fn type_query(&mut self, query: &str) {
        self.ui.update(|launcher, _| {
            launcher.input = TextEdit::new(query);
            launcher.on_query();
        });
        self.frame();
    }

    fn file_requests(&self) -> Vec<FileCommand> {
        self.commands.files.try_iter().collect()
    }
}

#[test]
fn files_are_searched_only_while_their_view_is_open() {
    let mut harness = Harness::files(&["a.txt", "b.txt"]);
    assert!(harness.drawn(r"C:\nowhere\a.txt") && harness.drawn(r"C:\nowhere\b.txt"));
    harness.type_query("b");
    assert_eq!(
        harness.file_requests(),
        [FileCommand::Search(String::new()), FileCommand::Search("b".to_owned())]
    );

    harness.event(AppEvent::Hide);
    harness.event(AppEvent::Hide);
    assert_eq!(harness.file_requests(), [FileCommand::Release]);
    assert_eq!(harness.ui.state.files.entries, Vec::new());

    // An answer that arrives now has nowhere to go.
    harness.answer("b", &["b.txt"]);
    assert_eq!(harness.ui.state.files.entries, Vec::new());
}

#[test]
fn another_view_closes_the_file_index() {
    let mut harness = Harness::files(&["a.txt"]);
    harness.file_requests();
    harness.event(AppEvent::ActivateRoot { previous_foreground: Some(7) });

    assert_eq!(harness.file_requests(), [FileCommand::Release]);
    assert!(harness.drawn("root-list"));
}

#[test]
fn answers_to_older_queries_are_dropped() {
    let mut harness = Harness::files(&["a.txt"]);
    harness.type_query("re");
    harness.type_query("report");
    harness.answer("re", &["red.txt"]);
    // The previous files stay on screen until the right ones arrive.
    assert_eq!(harness.ui.state.files.entries, [file("a.txt")]);

    harness.answer("report", &["report.txt"]);
    assert_eq!(harness.ui.state.selected_file(), Some(&file("report.txt")));
}

#[test]
fn enter_waits_for_the_files_of_the_query() {
    let mut harness = Harness::files(&["old.txt"]);
    harness.type_query("new");
    harness.press(Key::Enter);
    assert_eq!(harness.ui.state.files.search, FileSearch::Running { open: true });

    // The file does not exist, so opening it reports which one was tried.
    harness.answer("new", &["new.txt"]);
    assert!(harness.ui.state.status.starts_with("Could not open new.txt"));

    // Changing the query takes the key back.
    harness.type_query("other");
    harness.press(Key::Enter);
    harness.type_query("others");
    assert_eq!(harness.ui.state.files.search, FileSearch::Running { open: false });
}

#[test]
fn the_path_of_a_file_is_copied() {
    let mut harness = Harness::files(&["a.txt", "b.txt"]);
    harness.press(Key::Down);
    harness.ctrl('c');
    assert!(matches!(
        &harness.sent()[..],
        [WorkerCommand::CopyText(path)] if path == r"C:\nowhere\b.txt"
    ));

    harness.press(Key::Tab);
    assert!(harness.drawn("action-2"));
    harness.click("action-2");
    assert!(matches!(harness.sent()[..], [WorkerCommand::CopyText(_)]));
    assert!(!harness.drawn("actions"));
}

#[test]
fn a_broken_index_says_so() {
    let mut harness = Harness::files(&["a.txt"]);
    harness.type_query("b");
    harness.event(AppEvent::Files { query: "b".to_owned(), result: Err("off".to_owned()) });

    assert_eq!(harness.ui.state.files.entries, Vec::new());
    assert_eq!(harness.ui.state.files.search, FileSearch::Failed("off".to_owned()));
}
