//! Turns a session into pixels: what the user sees, and the picture that is copied.

use super::{
    canvas::{Canvas, Color, FINE, FinePoint, Mask, Point, Rect, dimmed},
    session::{Button, Note, Session, Shape, Tool, Toolbar},
};

/// The red of eskais-ui's `destructive`: it stands out on light and dark screens.
const INK: Color = 0x00ff_4d52;
const REDACTED: Color = 0x0017_1717;

// The dark theme of eskais-ui, as in the launcher.
const POPOVER: Color = 0x0017_1717;
const FOREGROUND: Color = 0x00fa_fafa;
const MUTED_FOREGROUND: Color = 0x00b1_b1b1;
const HOVER: Color = 0x0026_2626;
const BORDER: Color = 0x003c_3c3c;
const PRIMARY: Color = 0x00e5_e5e5;
const PRIMARY_FOREGROUND: Color = 0x0017_1717;

/// The desktop as it was when the capture started.
pub(super) trait Screenshot {
    fn area(&self) -> Rect;
    /// Rows of the whole area, top first.
    fn pixels(&self) -> &[Color];
}

/// Draws a line of text, `size` pixels high.
pub(super) trait Typeface {
    fn mask(&self, text: &str, size: i32) -> Mask;
}

/// Copy a part of the screenshot, changing each pixel with `change`.
fn cut(shot: &impl Screenshot, part: Rect, change: impl Fn(Point, Color) -> Color) -> Canvas {
    let area = shot.area();
    let part = part.intersection(area);
    let mut pixels = Vec::new();
    if let (Ok(width), Ok(rows), Ok(top), Ok(left), Ok(columns)) = (
        usize::try_from(area.width()),
        usize::try_from(part.height()),
        usize::try_from(part.top - area.top),
        usize::try_from(part.left - area.left),
        usize::try_from(part.width()),
    ) && width > 0
    {
        pixels.reserve_exact(columns * rows);
        let lines = shot.pixels().chunks_exact(width).skip(top).take(rows);
        for (line, y) in lines.zip(part.top..) {
            let line = line.iter().skip(left).take(columns).zip(part.left..);
            pixels.extend(line.map(|(pixel, x)| change(Point { x, y }, *pixel)));
        }
    }
    Canvas::new(part, pixels)
}

/// What `part` of the screen shows during the capture.
pub(super) fn view(
    shot: &impl Screenshot,
    typeface: &impl Typeface,
    session: &Session,
    part: Rect,
) -> Canvas {
    let selection = session.highlighted().unwrap_or_default();
    let mut canvas = cut(
        shot,
        part,
        |point, color| {
            if selection.contains(point) { color } else { dimmed(color) }
        },
    );
    let everywhere = canvas.clip;
    if session.highlighted().is_some() {
        canvas.clip = everywhere.intersection(selection);
        shapes(&mut canvas, typeface, session);
        canvas.clip = everywhere;
        for side in selection.grown(1).sides(1) {
            canvas.fill(side, PRIMARY);
        }
    }
    if let (Some(area), Some(note)) = (session.note_area(), session.note()) {
        let radius = note.padding;
        canvas.round_box(area, radius, POPOVER);
        canvas.ring(area, radius, 1, BORDER);
        write_note(&mut canvas, typeface, &note, area, session.is_writing_note());
    }
    if let Some((area, text)) = session.size_label() {
        label(&mut canvas, typeface, area, &text);
    }
    if let Some(toolbar) = session.toolbar() {
        draw_toolbar(&mut canvas, session, toolbar);
        if let Some((area, text)) = toolbar.hint {
            label(&mut canvas, typeface, area, text);
        }
    }
    canvas
}

/// The selected part with its shapes and its note, as a 32-bit `CF_DIB` block.
pub(super) fn picture(
    shot: &impl Screenshot,
    typeface: &impl Typeface,
    session: &Session,
) -> Option<Vec<u8>> {
    const HEADER: usize = 40;
    let selection = session.selection()?.intersection(shot.area());
    let mut canvas = cut(shot, selection, |_, color| color & 0x00ff_ffff);
    shapes(&mut canvas, typeface, session);
    let mut area = selection;
    if let Some(note) = session.note() {
        area = Rect::sized(area.left, area.top, note.width, area.height() + note.height());
        canvas = with_room(&canvas, selection, area)?;
        let below = Rect { top: selection.bottom, ..area };
        write_note(&mut canvas, typeface, &note, below, false);
    }

    let width = u32::try_from(area.width()).ok()?;
    let height = u32::try_from(area.height()).ok()?;
    let size = canvas.pixels.len() * size_of::<Color>();
    let mut dib = Vec::with_capacity(HEADER + size);
    let bytes = u32::try_from(size).ok()?;
    for field in [40, width, height, (32 << 16) | 1, 0, bytes, 0, 0, 0, 0] {
        dib.extend_from_slice(&u32::to_le_bytes(field));
    }
    // Rows go bottom first: some applications do not read the other order.
    for row in canvas.pixels.chunks_exact(usize::try_from(width).ok()?.max(1)).rev() {
        dib.extend(row.iter().flat_map(|pixel| pixel.to_le_bytes()));
    }
    Some(dib)
}

/// The same picture in the corner of a larger one.
fn with_room(canvas: &Canvas, from: Rect, to: Rect) -> Option<Canvas> {
    let width = usize::try_from(to.width()).ok()?;
    let height = usize::try_from(to.height()).ok()?;
    let mut pixels = Vec::with_capacity(width * height);
    for row in canvas.pixels.chunks_exact(usize::try_from(from.width()).ok()?.max(1)) {
        pixels.extend_from_slice(row);
        pixels.resize(pixels.len() + width - row.len().min(width), POPOVER);
    }
    pixels.resize(width * height, POPOVER);
    Some(Canvas::new(to, pixels))
}

fn write_note(
    canvas: &mut Canvas,
    typeface: &impl Typeface,
    note: &Note,
    area: Rect,
    writing: bool,
) {
    let left = area.left + note.padding;
    let mut end = Point { x: left, y: area.top + note.padding };
    for (line, index) in note.lines.iter().zip(0..) {
        let at = Point { x: left, y: area.top + note.padding + note.line_height() * index };
        let mask = typeface.mask(line, note.size);
        canvas.text(&mask, at, FOREGROUND);
        end = Point { x: left + i32::try_from(mask.width).unwrap_or(0) + 1, y: at.y };
    }
    if writing {
        let caret = Rect::sized(end.x, end.y, (note.size / 8).max(1), note.size * 5 / 4);
        canvas.fill(caret, FOREGROUND);
    }
}

fn shapes(canvas: &mut Canvas, typeface: &impl Typeface, session: &Session) {
    let stroke = session.stroke();
    let width = i64::from(stroke) * FINE;
    for shape in session.shapes() {
        match shape {
            Shape::Arrow { from, to } => {
                arrow(canvas, (*from).into(), (*to).into(), width);
            }
            Shape::Box(rect) => canvas.ring(*rect, stroke * 2, stroke, INK),
            Shape::Pen(points) => {
                for (from, to) in points.iter().zip(points.iter().skip(1)) {
                    canvas.line((*from).into(), (*to).into(), width, INK);
                }
            }
            Shape::Text { at, text } => {
                let mask = typeface.mask(text, session.text_size());
                canvas.text(&mask, *at, INK);
                // Only a text that is still being written has a caret.
                if session.is_writing(shape) {
                    let end = at.x + i32::try_from(mask.width).unwrap_or(0) + 1;
                    let caret = Rect::sized(end, at.y, stroke / 2, session.text_size() * 5 / 4);
                    canvas.fill(caret, INK);
                }
            }
            Shape::Redact(rect) => canvas.fill(*rect, REDACTED),
        }
    }
}

fn arrow(canvas: &mut Canvas, from: FinePoint, to: FinePoint, width: i64) {
    canvas.line(from, to, width, INK);
    let (x, y) = (from.x - to.x, from.y - to.y);
    let length = (x * x + y * y).isqrt().max(1);
    let head = (width * 5).min(length);
    // The head opens 35 degrees to each side: its cosine and sine, in thousandths.
    for side in [574, -574] {
        let barb = FinePoint {
            x: to.x + (x * 819 - y * side) * head / length / 1_000,
            y: to.y + (y * 819 + x * side) * head / length / 1_000,
        };
        canvas.line(to, barb, width, INK);
    }
}

/// A short text in a pill, centred.
fn label(canvas: &mut Canvas, typeface: &impl Typeface, area: Rect, text: &str) {
    canvas.round_box(area, area.height() / 2, POPOVER);
    canvas.ring(area, area.height() / 2, 1, BORDER);
    let mask = typeface.mask(text, area.height() / 2);
    let width = i32::try_from(mask.width).unwrap_or(0);
    let height = i32::try_from(mask.strength.len() / mask.width.max(1)).unwrap_or(0);
    let at = Point {
        x: area.left + (area.width() - width) / 2,
        y: area.top + (area.height() - height) / 2,
    };
    canvas.text(&mask, at, FOREGROUND);
}

fn draw_toolbar(canvas: &mut Canvas, session: &Session, toolbar: Toolbar) {
    let radius = toolbar.area.height() / 2;
    canvas.round_box(toolbar.area, radius, POPOVER);
    canvas.ring(toolbar.area, radius, 1, BORDER);
    for (button, area) in toolbar.buttons() {
        let selected = match button {
            Button::Tool(tool) => tool == session.tool() && !session.is_writing_note(),
            Button::Note => session.is_writing_note(),
            Button::Undo | Button::Cancel | Button::Copy => false,
        };
        let hovered = session.hover() == Some(button);
        let ink = match button {
            _ if selected => PRIMARY_FOREGROUND,
            Button::Undo if !session.can_undo() => BORDER,
            Button::Copy => FOREGROUND,
            _ if hovered => FOREGROUND,
            Button::Tool(_) | Button::Note | Button::Undo | Button::Cancel => MUTED_FOREGROUND,
        };
        if selected {
            canvas.round_box(area.grown(-1), area.height() / 2 - 1, PRIMARY);
        } else if hovered {
            canvas.round_box(area.grown(-1), area.height() / 2 - 1, HOVER);
        }
        icon(canvas, button, area, ink);
    }
}

/// Lucide icons, as the lines that join these points of a 24 unit square.
const fn strokes(button: Button) -> &'static [&'static [(i64, i64)]] {
    match button {
        Button::Tool(Tool::Arrow) => &[&[(7, 17), (17, 7)], &[(8, 7), (17, 7), (17, 16)]],
        Button::Tool(Tool::Box) => &[&[(4, 5), (20, 5), (20, 19), (4, 19), (4, 5)]],
        Button::Tool(Tool::Pen) => {
            &[&[(3, 21), (4, 16), (17, 3), (21, 7), (8, 20), (3, 21)], &[(14, 6), (18, 10)]]
        }
        Button::Tool(Tool::Text) => {
            &[&[(5, 7), (5, 4), (19, 4), (19, 7)], &[(12, 4), (12, 20)], &[(9, 20), (15, 20)]]
        }
        Button::Tool(Tool::Redact) => &[
            &[(4, 6), (20, 6), (20, 18), (4, 18), (4, 6)],
            &[(4, 18), (16, 6)],
            &[(8, 18), (20, 6)],
        ],
        Button::Note => &[
            &[(4, 5), (20, 5), (20, 17), (9, 17), (4, 21), (4, 5)],
            &[(8, 9), (16, 9)],
            &[(8, 13), (13, 13)],
        ],
        Button::Undo => &[
            &[(9, 14), (4, 9), (9, 4)],
            &[(4, 9), (15, 9), (18, 10), (20, 13), (20, 16), (18, 19), (15, 20), (11, 20)],
        ],
        Button::Cancel => &[&[(6, 6), (18, 18)], &[(18, 6), (6, 18)]],
        Button::Copy => &[&[(4, 12), (9, 17), (20, 6)]],
    }
}

fn icon(canvas: &mut Canvas, button: Button, area: Rect, color: Color) {
    // Half the button, centred.
    let unit = i64::from(area.width()) * FINE / 2;
    let place = |(x, y): (i64, i64)| FinePoint {
        x: i64::from(area.left) * FINE + unit / 2 + x * unit / 24,
        y: i64::from(area.top) * FINE + unit / 2 + y * unit / 24,
    };
    for stroke in strokes(button) {
        for (from, to) in stroke.iter().zip(stroke.iter().skip(1)) {
            canvas.line(place(*from), place(*to), unit / 12, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::session::Monitor, *};

    const PAPER: Color = 0x0080_4020;

    struct Desktop(Rect, Vec<Color>);

    impl Desktop {
        fn new(area: Rect) -> Self {
            let size = usize::try_from(area.width() * area.height()).unwrap();
            Self(area, vec![PAPER; size])
        }
    }

    impl Screenshot for Desktop {
        fn area(&self) -> Rect {
            self.0
        }

        fn pixels(&self) -> &[Color] {
            &self.1
        }
    }

    /// Every letter is a solid square.
    struct Blocks;

    impl Typeface for Blocks {
        fn mask(&self, text: &str, size: i32) -> Mask {
            let size = usize::try_from(size).unwrap();
            let width = text.chars().count() * size;
            Mask { width, strength: vec![255; width * size] }
        }
    }

    const SCREEN: Rect = Rect { left: -100, top: -50, right: 500, bottom: 350 };

    fn selected(from: Point, to: Point) -> (Desktop, Session) {
        let mut session =
            Session::new(vec![Monitor { area: SCREEN, percent: 100 }], Vec::new(), true);
        session.press(from);
        session.drag(Some(from), to);
        session.release();
        (Desktop::new(SCREEN), session)
    }

    fn pixel(dib: &[u8], width: usize, x: usize, y_from_bottom: usize) -> Color {
        let start = 40 + (y_from_bottom * width + x) * 4;
        u32::from_le_bytes(dib[start..start + 4].try_into().unwrap())
    }

    #[test]
    fn the_picture_is_the_selection_without_the_interface() {
        let (desktop, session) = selected(Point { x: -10, y: -10 }, Point { x: 20, y: 10 });
        let dib = picture(&desktop, &Blocks, &session).unwrap();
        assert_eq!(dib.len(), 40 + 30 * 20 * 4);
        assert_eq!(dib[4..12], [30, 0, 0, 0, 20, 0, 0, 0]);
        assert!((0..600).all(|index| pixel(&dib, 30, index % 30, index / 30) == PAPER));
    }

    #[test]
    fn the_note_goes_below_the_picture_and_covers_nothing() {
        let (desktop, mut session) = selected(Point { x: 0, y: 0 }, Point { x: 40, y: 30 });
        for character in "nab\r".chars() {
            session.type_character(character);
        }
        let dib = picture(&desktop, &Blocks, &session).unwrap();
        let (width, height) = (320, 30 + 24 + 24);
        assert_eq!(dib.len(), 40 + width * height * 4);
        let row = |y: usize| -> Vec<Color> {
            (0..width).map(|x| pixel(&dib, width, x, height - 1 - y)).collect()
        };
        assert!((0..30).all(|y| row(y)[..40] == [PAPER; 40] && row(y)[40..] == [POPOVER; 280]));
        assert_eq!(row(30), vec![POPOVER; width]);
        assert_eq!(row(45)[12..44], [FOREGROUND; 32]);
        assert_eq!(row(45)[44..], [POPOVER; 276]);
    }

    #[test]
    fn hidden_parts_are_gone_from_the_picture() {
        let (desktop, mut session) = selected(Point { x: 0, y: 0 }, Point { x: 40, y: 40 });
        session.type_character('x');
        let (from, to) = (Point { x: 0, y: 20 }, Point { x: 40, y: 60 });
        session.press(from);
        session.drag(Some(from), to);
        session.release();
        let dib = picture(&desktop, &Blocks, &session).unwrap();
        assert_eq!(pixel(&dib, 40, 5, 0), REDACTED);
        assert_eq!(pixel(&dib, 40, 5, 19), REDACTED);
        assert_eq!(pixel(&dib, 40, 5, 20), PAPER);
    }

    #[test]
    fn drawing_by_parts_gives_the_same_screen() {
        let (desktop, mut session) = selected(Point { x: 10, y: 10 }, Point { x: 300, y: 200 });
        for (tool, from, to) in [
            ('a', (20, 20), (200, 120)),
            ('r', (50, 60), (280, 180)),
            ('p', (30, 150), (90, 70)),
            ('t', (100, 100), (100, 100)),
        ] {
            session.type_character(tool);
            let [from, to] = [from, to].map(|(x, y)| Point { x, y });
            session.press(from);
            session.drag(Some(from), to);
            session.release();
        }
        session.type_character('H');
        session.type_character('\r');
        session.type_character('n');
        session.type_character('H');
        let whole = view(&desktop, &Blocks, &session, SCREEN);
        let copied = Desktop(SCREEN, whole.pixels);
        for part in [
            Rect::sized(-100, -50, 77, 33),
            Rect::sized(40, 50, 101, 99),
            Rect::sized(200, 150, 300, 200),
        ] {
            let expected = cut(&copied, part, |_, color| color);
            assert_eq!(view(&desktop, &Blocks, &session, part), expected);
        }
    }

    #[test]
    fn outside_the_selection_is_dimmed() {
        let (desktop, session) = selected(Point { x: 10, y: 10 }, Point { x: 60, y: 60 });
        let first = |x, y| view(&desktop, &Blocks, &session, Rect::sized(x, y, 1, 1)).pixels;
        assert_eq!(first(-100, -50), vec![dimmed(PAPER)]);
        assert_eq!(first(30, 30), vec![PAPER]);
        assert_eq!(first(9, 30), vec![PRIMARY]);
    }
}
