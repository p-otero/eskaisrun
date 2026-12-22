//! What the user is selecting and drawing. Knows nothing about windows.

use super::canvas::{Point, Rect};

/// A press that moves less than this is a click, not a selection.
const MIN_SELECTION: i32 = 4;
const BUTTON: i32 = 32;
const TOOLBAR_PADDING: i32 = 4;
const GAP: i32 = 8;
const LABEL_HEIGHT: i32 = 24;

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
    Undo,
    Cancel,
    Copy,
}

impl Button {
    pub(super) const ALL: [Self; 8] = [
        Self::Tool(Tool::Arrow),
        Self::Tool(Tool::Box),
        Self::Tool(Tool::Pen),
        Self::Tool(Tool::Text),
        Self::Tool(Tool::Redact),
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
        if self.floating != next.floating || self.state != next.state {
            damage.extend(self.floating.iter().chain(&next.floating));
        }
        damage.retain(|part| !part.is_empty());
        damage
    }
}

pub(super) struct Session {
    monitors: Vec<Monitor>,
    /// Offer the tools instead of finishing with the selection.
    annotate: bool,
    selection: Option<Rect>,
    selecting_from: Option<Point>,
    tool: Tool,
    shapes: Vec<Shape>,
    /// The shape being drawn, or the text being typed.
    live: Option<Shape>,
    hover: Option<Button>,
}

impl Session {
    pub(super) const fn new(monitors: Vec<Monitor>, annotate: bool) -> Self {
        Self {
            monitors,
            annotate,
            selection: None,
            selecting_from: None,
            tool: Tool::Arrow,
            shapes: Vec::new(),
            live: None,
            hover: None,
        }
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
            let part = monitor.area.intersection(self.selection.unwrap_or_default());
            if part.is_empty() { 0 } else { i64::from(part.width()) * i64::from(part.height()) }
        };
        let fallback = Monitor { area: self.selection.unwrap_or_default(), percent: 100 };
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
        let below = selection.bottom + gap;
        let above = selection.top - gap - height;
        let needed = gap / 2 + label + gap;
        let top = if below + height + needed <= screen.bottom {
            below
        } else if above - needed >= screen.top {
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
        let selection = self.selection.filter(|_| self.selecting_from.is_some())?;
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
        Scene {
            selection: self.selection.unwrap_or_default(),
            floating,
            live: self.live.as_ref().map(|shape| self.reach(shape)).unwrap_or_default(),
            finished_shapes: self.shapes.len(),
            state: toolbar.map(|_| (self.tool, self.hover)),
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
            Some(_) if self.can_undo() => {}
            Some(_) | None => {
                self.selecting_from = Some(at);
                self.selection = None;
            }
        }
        Step::Continue
    }

    /// `drawing_from` is where the button went down.
    pub(super) fn drag(&mut self, drawing_from: Option<Point>, to: Point) {
        self.hover = None;
        if let Some(from) = self.selecting_from {
            self.selection = Some(Rect::between(from, to));
            return;
        }
        let Some(from) = drawing_from else {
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

    pub(super) fn release(&mut self) -> Step {
        if self.selecting_from.take().is_some() {
            self.selection = self.selection.filter(|selection| {
                selection.width() >= MIN_SELECTION && selection.height() >= MIN_SELECTION
            });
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

        if let Some(Shape::Text { text, .. }) = &mut self.live {
            match character {
                ENTER => self.finish_text(),
                ESCAPE => self.live = None,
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
            _ => Step::Continue,
        }
    }

    fn click(&mut self, button: Button) -> Step {
        self.finish_text();
        match button {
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
        Session::new(monitors, annotate)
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
    fn a_click_selects_nothing() {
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
                session.hover = Some(Button::Undo);
                let toolbar = session.toolbar().unwrap();
                for area in [label, toolbar.area, toolbar.hint.unwrap().0] {
                    assert_eq!(area.intersection(screen), area, "{from:?} {to:?}");
                }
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
