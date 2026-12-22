//! What the user is selecting and drawing. Knows nothing about windows.

use super::{
    canvas::{Point, Rect},
    note::wrapped,
};

/// A press that moves less than this is a click, not a selection.
const MIN_SELECTION: i32 = 4;
const BUTTON: i32 = 32;
const TOOLBAR_PADDING: i32 = 4;
const GAP: i32 = 8;
const LABEL_HEIGHT: i32 = 24;
const NOTE_SIZE: i32 = 16;
const NOTE_PADDING: i32 = 12;
/// Narrower captures get a wider note, so it stays readable.
const MIN_NOTE_WIDTH: i32 = 320;

/// One screen, and how much larger than normal it shows things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Monitor {
    pub area: Rect,
    pub percent: i32,
}

impl Monitor {
    pub(super) const fn scaled(self, size: i32) -> i32 {
        size * self.percent / 100
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Arrow,
    Box,
    Pen,
    Text,
    Redact,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shape {
    Arrow {
        from: Point,
        to: Point,
    },
    Box(Rect),
    Pen(Vec<Point>),
    Text {
        at: Point,
        text: String,
    },
    /// Solid, because blurred text can be read back.
    Redact(Rect),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Button {
    Tool(Tool),
    Note,
    Undo,
    Cancel,
    Copy,
}

impl Button {
    pub(super) const ALL: [Self; 9] = [
        Self::Tool(Tool::Arrow),
        Self::Tool(Tool::Box),
        Self::Tool(Tool::Pen),
        Self::Tool(Tool::Text),
        Self::Tool(Tool::Redact),
        Self::Note,
        Self::Undo,
        Self::Cancel,
        Self::Copy,
    ];

    pub(super) const fn hint(self) -> &'static str {
        match self {
            Self::Tool(Tool::Arrow) => "Arrow · A",
            Self::Tool(Tool::Box) => "Box · R",
            Self::Tool(Tool::Pen) => "Pen · P",
            Self::Tool(Tool::Text) => "Text · T",
            Self::Tool(Tool::Redact) => "Hide · X",
            Self::Note => "Note below the picture · N",
            Self::Undo => "Undo · Ctrl+Z",
            Self::Cancel => "Cancel · Esc",
            Self::Copy => "Copy · Enter",
        }
    }
}

/// What to do after an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Continue,
    Cancel,
    Finish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pointer {
    Cross,
    Arrow,
    Text,
}

/// Where the toolbar goes, and the text next to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Toolbar {
    pub area: Rect,
    pub hint: Option<(Rect, &'static str)>,
    pub monitor: Monitor,
}

impl Toolbar {
    const fn button(self, index: i32) -> Rect {
        let (size, padding) = (self.monitor.scaled(BUTTON), self.monitor.scaled(TOOLBAR_PADDING));
        Rect::sized(self.area.left + padding + size * index, self.area.top + padding, size, size)
    }

    pub(super) fn buttons(self) -> impl Iterator<Item = (Button, Rect)> {
        Button::ALL.into_iter().zip(0..).map(move |(button, index)| (button, self.button(index)))
    }
}

/// The note in lines, and the size of what it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    pub lines: Vec<String>,
    /// Height of the letters.
    pub size: i32,
    pub padding: i32,
    pub width: i32,
}

impl Note {
    pub(super) const fn line_height(&self) -> i32 {
        self.size * 3 / 2
    }

    pub(super) fn height(&self) -> i32 {
        let lines = i32::try_from(self.lines.len()).unwrap_or(1);
        self.line_height() * lines + self.padding * 2
    }
}

/// Everything on screen that can change, to redraw only what did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Scene {
    selection: Rect,
    /// The toolbar and labels.
    floating: Vec<Rect>,
    /// The shape being drawn.
    live: Rect,
    finished_shapes: usize,
    state: Option<(Tool, Option<Button>)>,
    note: Option<(String, bool)>,
}

impl Scene {
    /// What has to be drawn again to go from this scene to `next`.
    pub(super) fn damage(&self, next: &Self) -> Vec<Rect> {
        let mut damage = Vec::new();
        if self.selection != next.selection {
            damage.extend(self.selection.without(next.selection));
            damage.extend(next.selection.without(self.selection));
            for selection in [self.selection, next.selection] {
                damage.extend(selection.grown(1).sides(3));
            }
        }
        if self.finished_shapes != next.finished_shapes {
            damage.push(next.selection);
        } else if self.live != next.live || !next.live.is_empty() {
            damage.push(self.live.union(next.live));
        }
        if self.floating != next.floating || self.state != next.state || self.note != next.note {
            damage.extend(self.floating.iter().chain(&next.floating));
        }
        damage.retain(|part| !part.is_empty());
        damage
    }
}

pub(super) struct Session {
    monitors: Vec<Monitor>,
    /// What a click selects: the areas of the windows, those in front first.
    windows: Vec<Rect>,
    /// The window under the pointer, while nothing is selected.
    pointed: Option<Rect>,
    /// Offer the tools instead of finishing with the selection.
    annotate: bool,
    selection: Option<Rect>,
    selecting_from: Option<Point>,
    tool: Tool,
    shapes: Vec<Shape>,
    /// The shape being drawn, or the text being typed.
    live: Option<Shape>,
    hover: Option<Button>,
    note: String,
    /// While writing the note, what it said before.
    note_before: Option<String>,
}

impl Session {
    pub(super) const fn new(monitors: Vec<Monitor>, windows: Vec<Rect>, annotate: bool) -> Self {
        Self {
            monitors,
            windows,
            pointed: None,
            annotate,
            selection: None,
            selecting_from: None,
            tool: Tool::Arrow,
            shapes: Vec::new(),
            live: None,
            hover: None,
            note: String::new(),
            note_before: None,
        }
    }

    /// The selection, or the window a click would select.
    pub(super) fn highlighted(&self) -> Option<Rect> {
        self.selection.or(self.pointed)
    }

    pub(super) const fn selection(&self) -> Option<Rect> {
        self.selection
    }

    pub(super) const fn tool(&self) -> Tool {
        self.tool
    }

    pub(super) const fn hover(&self) -> Option<Button> {
        self.hover
    }

    pub(super) const fn can_undo(&self) -> bool {
        !self.shapes.is_empty()
    }

    /// Finished shapes first, then the one being drawn.
    pub(super) fn shapes(&self) -> impl Iterator<Item = &Shape> {
        self.shapes.iter().chain(&self.live)
    }

    /// Whether `shape` is the text being typed.
    pub(super) fn is_writing(&self, shape: &Shape) -> bool {
        self.is_typing() && self.live.as_ref().is_some_and(|live| std::ptr::eq(live, shape))
    }

    const fn is_typing(&self) -> bool {
        matches!(self.live, Some(Shape::Text { .. }))
    }

    /// The screen that shows most of the selection.
    pub(super) fn monitor(&self) -> Monitor {
        let shown = |monitor: &Monitor| {
            let part = monitor.area.intersection(self.highlighted().unwrap_or_default());
            if part.is_empty() { 0 } else { i64::from(part.width()) * i64::from(part.height()) }
        };
        let fallback = Monitor { area: self.highlighted().unwrap_or_default(), percent: 100 };
        self.monitors.iter().copied().max_by_key(shown).unwrap_or(fallback)
    }

    /// Thickness of the lines drawn on the capture.
    pub(super) fn stroke(&self) -> i32 {
        self.monitor().scaled(4)
    }

    /// Height of the letters written on the capture.
    pub(super) fn text_size(&self) -> i32 {
        self.monitor().scaled(24)
    }

    pub(super) const fn is_writing_note(&self) -> bool {
        self.note_before.is_some()
    }

    /// The note as it goes under the picture.
    pub(super) fn note(&self) -> Option<Note> {
        let selection = self.selection.filter(|_| self.selecting_from.is_none())?;
        if self.note.trim().is_empty() && !self.is_writing_note() {
            return None;
        }
        let monitor = self.monitor();
        let (size, padding) = (monitor.scaled(NOTE_SIZE), monitor.scaled(NOTE_PADDING));
        let width = selection.width().max(monitor.scaled(MIN_NOTE_WIDTH));
        let text = if self.is_writing_note() { &self.note } else { self.note.trim() };
        Some(Note { lines: wrapped(text, width - padding * 2, size), size, padding, width })
    }

    /// Where the note is while annotating: below the selection, or over its end without room.
    pub(super) fn note_area(&self) -> Option<Rect> {
        let (note, selection, monitor) = (self.note()?, self.selection?, self.monitor());
        let (screen, gap) = (monitor.area, monitor.scaled(GAP));
        let tools = monitor.scaled(BUTTON) + monitor.scaled(TOOLBAR_PADDING) * 2;
        let below = selection.bottom + gap;
        let needed = gap * 3 + tools + monitor.scaled(LABEL_HEIGHT);
        let top = if below + note.height() + needed <= screen.bottom {
            below
        } else {
            selection.bottom.min(screen.bottom) - gap * 2 - tools - note.height()
        };
        let left = selection.left.min(screen.right - note.width).max(screen.left);
        Some(Rect::sized(left, top, note.width.min(screen.width()), note.height()))
    }

    pub(super) fn toolbar(&self) -> Option<Toolbar> {
        let selection = self.selection?;
        if !self.annotate || self.selecting_from.is_some() {
            return None;
        }
        let monitor = self.monitor();
        let (gap, padding) = (monitor.scaled(GAP), monitor.scaled(TOOLBAR_PADDING));
        let count = i32::try_from(Button::ALL.len()).unwrap_or(0);
        let width = monitor.scaled(BUTTON) * count + padding * 2;
        let height = monitor.scaled(BUTTON) + padding * 2;
        let label = monitor.scaled(LABEL_HEIGHT);

        let screen = monitor.area;
        let left = (selection.right - width).min(screen.right - gap - width).max(screen.left + gap);
        // Below the selection, else above it, else inside it.
        let note = self.note_area();
        // A note over the picture leaves room for the tools under it.
        let inside = note.is_some_and(|note| note.top < selection.bottom);
        let end = note.map_or(selection.bottom, |note| selection.bottom.max(note.bottom));
        let below = end + gap;
        let above = selection.top - gap - height;
        let needed = gap / 2 + label + gap;
        let top = if !inside && below + height + needed <= screen.bottom {
            below
        } else if !inside && above - needed >= screen.top {
            above
        } else {
            selection.bottom.min(screen.bottom) - gap - height
        };
        let area = Rect::sized(left, top, width, height);
        let hint = self.hover.map(|button| {
            let text = button.hint();
            let hint_width = label_width(text, monitor);
            let hint_top =
                if top == below { top + height + gap / 2 } else { top - gap / 2 - label };
            (Rect::sized(left + (width - hint_width) / 2, hint_top, hint_width, label), text)
        });
        Some(Toolbar { area, hint, monitor })
    }

    /// The size of the selection, written over its corner while it is made.
    pub(super) fn size_label(&self) -> Option<(Rect, String)> {
        let chosen = self.selection.is_some() && self.selecting_from.is_none();
        let selection = self.highlighted().filter(|_| !chosen)?;
        let monitor = self.monitor();
        let text = format!("{} × {}", selection.width(), selection.height());
        let height = monitor.scaled(LABEL_HEIGHT);
        let above = selection.top - height - monitor.scaled(GAP) / 2;
        let top = above.max(monitor.area.top);
        let width = label_width(&text, monitor);
        let left = selection.left.min(monitor.area.right - width).max(monitor.area.left);
        Some((Rect::sized(left, top, width, height), text))
    }

    pub(super) fn scene(&self) -> Scene {
        let toolbar = self.toolbar();
        let mut floating: Vec<Rect> = toolbar.iter().map(|toolbar| toolbar.area).collect();
        floating.extend(toolbar.and_then(|toolbar| toolbar.hint).map(|(area, _)| area));
        floating.extend(self.size_label().map(|(area, _)| area));
        floating.extend(self.note_area());
        Scene {
            selection: self.highlighted().unwrap_or_default(),
            floating,
            live: self.live.as_ref().map(|shape| self.reach(shape)).unwrap_or_default(),
            finished_shapes: self.shapes.len(),
            state: toolbar.map(|_| (self.tool, self.hover)),
            note: self.note().map(|_| (self.note.clone(), self.is_writing_note())),
        }
    }

    /// The part of the selection a shape can touch.
    fn reach(&self, shape: &Shape) -> Rect {
        let margin = self.stroke() * 6;
        let area = match shape {
            Shape::Arrow { from, to } => Rect::between(*from, *to).grown(margin),
            Shape::Box(rect) | Shape::Redact(rect) => rect.grown(margin),
            Shape::Pen(points) => points
                .iter()
                .map(|point| Rect::sized(point.x, point.y, 1, 1))
                .fold(Rect::default(), Rect::union)
                .grown(margin),
            // As wide as the selection: the width of a text is only known once it is drawn.
            Shape::Text { at, .. } => {
                let right = self.selection.unwrap_or_default().right;
                Rect { left: at.x, top: at.y, right, bottom: at.y + self.text_size() * 2 }
            }
        };
        area.intersection(self.selection.unwrap_or_default())
    }

    pub(super) fn press(&mut self, at: Point) -> Step {
        if let Some(toolbar) = self.toolbar()
            && toolbar.area.contains(at)
        {
            let button = toolbar.buttons().find(|(_, area)| area.contains(at));
            return button.map_or(Step::Continue, |(button, _)| self.click(button));
        }
        self.finish_text();
        match self.selection {
            Some(selection) if selection.contains(at) => {
                self.live = Some(match self.tool {
                    Tool::Arrow => Shape::Arrow { from: at, to: at },
                    Tool::Box => Shape::Box(Rect::between(at, at)),
                    Tool::Pen => Shape::Pen(vec![at]),
                    Tool::Text => Shape::Text { at, text: String::new() },
                    Tool::Redact => Shape::Redact(Rect::between(at, at)),
                });
            }
            // Starting over would lose what is drawn.
            Some(_) if self.can_undo() || !self.note.is_empty() => {}
            Some(_) | None => {
                self.selecting_from = Some(at);
                self.selection = None;
                self.point(at);
            }
        }
        Step::Continue
    }

    /// `drawing_from` is where the button went down.
    pub(super) fn drag(&mut self, drawing_from: Option<Point>, to: Point) {
        self.hover = None;
        if let Some(from) = self.selecting_from {
            // Until the pointer moves it can still be a click on a window.
            let area = Rect::between(from, to);
            let moved = area.width() >= MIN_SELECTION || area.height() >= MIN_SELECTION;
            self.selection = moved.then_some(area);
            return;
        }
        let Some(from) = drawing_from else {
            if self.selection.is_none() {
                self.point(to);
            }
            self.hover = self.toolbar().and_then(|toolbar| {
                toolbar.buttons().find(|(_, area)| area.contains(to)).map(|(button, _)| button)
            });
            return;
        };
        match &mut self.live {
            Some(Shape::Arrow { to: end, .. }) => *end = to,
            Some(Shape::Box(rect) | Shape::Redact(rect)) => *rect = Rect::between(from, to),
            Some(Shape::Pen(points)) => {
                if points.last() != Some(&to) {
                    points.push(to);
                }
            }
            Some(Shape::Text { .. }) | None => {}
        }
    }

    /// Offer the window at a position.
    fn point(&mut self, at: Point) {
        self.pointed = self.windows.iter().copied().find(|window| window.contains(at));
    }

    pub(super) fn release(&mut self) -> Step {
        if self.selecting_from.take().is_some() {
            self.selection = self.highlighted().filter(|selection| {
                selection.width() >= MIN_SELECTION && selection.height() >= MIN_SELECTION
            });
            self.pointed = None;
            return if self.selection.is_some() && !self.annotate {
                Step::Finish
            } else {
                Step::Continue
            };
        }
        if !self.is_typing()
            && let Some(shape) = self.live.take()
            && !is_a_click(&shape)
        {
            self.shapes.push(shape);
        }
        Step::Continue
    }

    /// A character from the keyboard, control characters included.
    pub(super) fn type_character(&mut self, character: char) -> Step {
        const COPY: char = '\u{3}';
        const BACKSPACE: char = '\u{8}';
        const ENTER: char = '\r';
        const UNDO: char = '\u{1a}';
        const ESCAPE: char = '\u{1b}';

        if let Some(text) = self.written() {
            match character {
                ENTER => self.finish_text(),
                ESCAPE => self.discard_text(),
                BACKSPACE => {
                    text.pop();
                }
                COPY => return self.copy(),
                _ if character.is_control() => {}
                _ => text.push(character),
            }
            return Step::Continue;
        }
        match character.to_ascii_lowercase() {
            ESCAPE => Step::Cancel,
            ENTER | COPY => self.copy(),
            UNDO => self.click(Button::Undo),
            'a' => self.click(Button::Tool(Tool::Arrow)),
            'r' => self.click(Button::Tool(Tool::Box)),
            'p' => self.click(Button::Tool(Tool::Pen)),
            't' => self.click(Button::Tool(Tool::Text)),
            'x' => self.click(Button::Tool(Tool::Redact)),
            'n' => self.click(Button::Note),
            _ => Step::Continue,
        }
    }

    /// The text the keyboard goes to.
    const fn written(&mut self) -> Option<&mut String> {
        if self.note_before.is_some() {
            return Some(&mut self.note);
        }
        match &mut self.live {
            Some(Shape::Text { text, .. }) => Some(text),
            _ => None,
        }
    }

    /// Add a pasted or dictated text to the one being written.
    pub(super) fn paste(&mut self, pasted: &str) -> Step {
        if let Some(text) = self.written() {
            let words: Vec<&str> = pasted.split_whitespace().collect();
            text.push_str(&words.join(" "));
        }
        Step::Continue
    }

    fn discard_text(&mut self) {
        if let Some(before) = self.note_before.take() {
            self.note = before;
        } else {
            self.live = None;
        }
    }

    fn click(&mut self, button: Button) -> Step {
        self.finish_text();
        match button {
            Button::Note if self.selection.is_some() && self.annotate => {
                self.note_before = Some(self.note.clone());
            }
            Button::Note => {}
            Button::Tool(tool) => self.tool = tool,
            Button::Undo => {
                self.shapes.pop();
            }
            Button::Cancel => return Step::Cancel,
            Button::Copy => return self.copy(),
        }
        Step::Continue
    }

    fn copy(&mut self) -> Step {
        self.finish_text();
        if self.selection.is_some() && self.selecting_from.is_none() {
            Step::Finish
        } else {
            Step::Continue
        }
    }

    fn finish_text(&mut self) {
        self.note_before = None;
        if self.is_typing()
            && let Some(shape) = self.live.take()
            && !is_a_click(&shape)
        {
            self.shapes.push(shape);
        }
    }

    pub(super) fn pointer(&self, at: Point) -> Pointer {
        if self.toolbar().is_some_and(|toolbar| toolbar.area.contains(at)) {
            Pointer::Arrow
        } else if self.tool == Tool::Text && self.selection.is_some_and(|area| area.contains(at)) {
            Pointer::Text
        } else {
            Pointer::Cross
        }
    }
}

/// Wide enough for the text in the interface font.
fn label_width(text: &str, monitor: Monitor) -> i32 {
    let characters = i32::try_from(text.chars().count()).unwrap_or(0);
    monitor.scaled(characters * 7 + 20)
}

/// Whether a shape has nothing to show because the pointer did not move, or nothing was written.
fn is_a_click(shape: &Shape) -> bool {
    match shape {
        Shape::Arrow { from, to } => from == to,
        Shape::Box(rect) | Shape::Redact(rect) => rect.is_empty(),
        Shape::Pen(points) => points.len() < 2,
        Shape::Text { text, .. } => text.trim().is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    /// The main screen, and another one above it at 150 %.
    fn session(annotate: bool) -> Session {
        let monitors = vec![
            Monitor { area: Rect::sized(0, 0, 2560, 1440), percent: 100 },
            Monitor { area: Rect::sized(313, -1080, 1920, 1080), percent: 150 },
        ];
        let windows = vec![Rect::sized(50, 50, 300, 200), Rect::sized(0, 0, 2560, 1440)];
        Session::new(monitors, windows, annotate)
    }

    fn drag(session: &mut Session, from: Point, to: Point) -> Step {
        assert_eq!(session.press(from), Step::Continue);
        session.drag(Some(from), to);
        session.release()
    }

    /// Annotating a selection from (100, 100) to (500, 400).
    fn selected() -> Session {
        let mut session = session(true);
        assert_eq!(drag(&mut session, at(500, 400), at(100, 100)), Step::Continue);
        session
    }

    fn write(session: &mut Session, text: &str) {
        for character in text.chars() {
            assert_eq!(session.type_character(character), Step::Continue);
        }
    }

    #[test]
    fn a_plain_capture_finishes_when_the_button_goes_up() {
        let mut session = session(false);
        assert_eq!(drag(&mut session, at(10, 10), at(110, 60)), Step::Finish);
        assert_eq!(session.selection(), Some(Rect::sized(10, 10, 100, 50)));
        assert_eq!(session.toolbar(), None);
    }

    #[test]
    fn a_click_selects_the_window_in_front() {
        let mut session = session(false);
        session.drag(None, at(100, 100));
        assert_eq!(session.highlighted(), Some(Rect::sized(50, 50, 300, 200)));
        assert_eq!(session.selection(), None);
        assert_eq!(session.size_label().unwrap().1, "300 × 200");
        session.drag(None, at(1_000, 100));
        assert_eq!(session.highlighted(), Some(Rect::sized(0, 0, 2560, 1440)));
        assert_eq!(drag(&mut session, at(100, 100), at(102, 101)), Step::Finish);
        assert_eq!(session.selection(), Some(Rect::sized(50, 50, 300, 200)));
        // Nothing is there.
        assert_eq!(drag(&mut self::session(false), at(-50, 0), at(-50, 0)), Step::Continue);
    }

    #[test]
    fn a_note_is_written_pasted_and_kept() {
        let mut session = selected();
        write(&mut session, "nSee ");
        assert!(session.is_writing_note());
        session.paste("the  red\r\nbutton");
        write(&mut session, "!\r");
        assert_eq!(session.note().unwrap().lines, ["See the red button!"]);

        // Escape goes back to what it said, and another selection would lose it.
        write(&mut session, "n more\u{1b}");
        assert_eq!(session.note().unwrap().lines, ["See the red button!"]);
        drag(&mut session, at(600, 600), at(700, 700));
        assert_eq!(session.selection(), Some(Rect::sized(100, 100, 400, 300)));
        assert_eq!(session.type_character('\r'), Step::Finish);
    }

    #[test]
    fn without_a_text_to_write_nothing_is_pasted() {
        let mut session = selected();
        session.paste("x");
        assert_eq!(session.scene(), selected().scene());
        let mut session = self::session(false);
        write(&mut session, "n");
        assert!(!session.is_writing_note());
    }

    #[test]
    fn a_thin_selection_is_nothing() {
        let mut session = session(false);
        assert_eq!(drag(&mut session, at(10, 10), at(12, 300)), Step::Continue);
        assert_eq!(session.selection(), None);
        assert_eq!(session.type_character('\r'), Step::Continue);
        assert_eq!(session.type_character('\u{1b}'), Step::Cancel);
    }

    #[test]
    fn annotating_waits_for_enter() {
        let mut session = selected();
        assert!(session.toolbar().is_some());
        assert_eq!(session.type_character('\r'), Step::Finish);
        assert_eq!(selected().type_character('\u{3}'), Step::Finish);
    }

    #[test]
    fn each_tool_draws_its_shape_and_undo_removes_the_last() {
        let mut session = selected();
        let (from, to) = (at(200, 200), at(300, 250));
        for tool in ['a', 'R', 'p', 'x'] {
            session.type_character(tool);
            drag(&mut session, from, to);
        }
        let area = Rect::between(from, to);
        let expected = [
            Shape::Arrow { from, to },
            Shape::Box(area),
            Shape::Pen(vec![from, to]),
            Shape::Redact(area),
        ];
        assert!(session.shapes().eq(&expected));
        session.type_character('\u{1a}');
        assert!(session.shapes().eq(&expected[..3]));
    }

    #[test]
    fn clicks_do_not_leave_invisible_shapes() {
        let mut session = selected();
        for tool in ['a', 'r', 'p', 'x', 't'] {
            session.type_character(tool);
            drag(&mut session, at(200, 200), at(200, 200));
        }
        session.type_character('\u{1b}');
        assert!(!session.can_undo());
    }

    #[test]
    fn letters_are_text_while_writing_and_tools_otherwise() {
        let mut session = selected();
        write(&mut session, "t");
        drag(&mut session, at(200, 200), at(200, 200));
        write(&mut session, "Añadir par\u{8}x\r");
        let written = Shape::Text { at: at(200, 200), text: "Añadir pax".to_owned() };
        assert!(session.shapes().eq([&written]));

        // Escape drops only the text being written.
        drag(&mut session, at(200, 300), at(200, 300));
        write(&mut session, "no\u{1b}");
        assert!(session.shapes().eq([&written]));

        // Copying keeps it.
        drag(&mut session, at(200, 300), at(200, 300));
        write(&mut session, "yes");
        assert_eq!(session.type_character('\u{3}'), Step::Finish);
        assert_eq!(session.shapes().count(), 2);
    }

    #[test]
    fn a_new_selection_starts_outside_only_while_nothing_is_drawn() {
        let mut session = selected();
        drag(&mut session, at(600, 600), at(700, 700));
        assert_eq!(session.selection(), Some(Rect::sized(600, 600, 100, 100)));
        drag(&mut session, at(610, 610), at(650, 650));
        drag(&mut session, at(100, 100), at(200, 200));
        assert_eq!(session.selection(), Some(Rect::sized(600, 600, 100, 100)));
    }

    #[test]
    fn toolbar_buttons_are_clicked_not_drawn_on() {
        let mut session = selected();
        let toolbar = session.toolbar().unwrap();
        let center = |button| {
            let (_, area) = toolbar.buttons().find(|(found, _)| *found == button).unwrap();
            at(area.left + area.width() / 2, area.top + area.height() / 2)
        };
        session.drag(None, center(Button::Tool(Tool::Pen)));
        assert_eq!(session.hover(), Some(Button::Tool(Tool::Pen)));
        assert_eq!(session.pointer(center(Button::Copy)), Pointer::Arrow);
        drag(&mut session, center(Button::Tool(Tool::Pen)), center(Button::Tool(Tool::Pen)));
        assert_eq!(session.tool(), Tool::Pen);
        assert!(!session.can_undo());
        assert_eq!(session.press(center(Button::Copy)), Step::Finish);
        assert_eq!(session.press(center(Button::Cancel)), Step::Cancel);
    }

    #[test]
    fn the_toolbar_and_labels_stay_on_the_screen() {
        let screens = [Rect::sized(0, 0, 2560, 1440), Rect::sized(313, -1080, 1920, 1080)];
        for screen in screens {
            let (left, top) = (screen.left, screen.top);
            let (right, bottom) = (screen.right - 1, screen.bottom - 1);
            for (from, to) in [
                (at(left, top), at(left + 20, top + 20)),
                (at(right - 20, bottom - 20), at(right, bottom)),
                (at(left, bottom - 20), at(left + 20, bottom)),
                (at(left, top), at(right, bottom)),
            ] {
                let mut session = session(true);
                session.press(from);
                session.drag(Some(from), to);
                let (label, _) = session.size_label().unwrap();
                session.release();
                session.note = "a note ".repeat(20);
                session.hover = Some(Button::Undo);
                let toolbar = session.toolbar().unwrap();
                let note = session.note_area().unwrap();
                for area in [label, toolbar.area, toolbar.hint.unwrap().0, note] {
                    assert_eq!(area.intersection(screen), area, "{from:?} {to:?}");
                }
                assert!(note.intersection(toolbar.area).is_empty(), "{from:?} {to:?}");
            }
        }
    }

    #[test]
    fn only_what_changed_is_drawn_again() {
        let mut session = selected();
        let before = session.scene();
        assert_eq!(before.damage(&session.scene()), Vec::new());

        session.press(at(200, 200));
        session.drag(Some(at(200, 200)), at(220, 220));
        let damage = before.damage(&session.scene());
        assert!(damage.iter().all(|part| part.width() < 100), "{damage:?}");
        assert!(damage.iter().any(|part| part.contains(at(210, 210))));

        session.release();
        let drawn = session.scene();
        session.type_character('\u{1a}');
        assert!(drawn.damage(&session.scene()).contains(&Rect::sized(100, 100, 400, 300)));
    }
}
