//! Draws antialiased shapes on plain pixels.
//!
//! A capture needs a handful of lines and rounded boxes. Measuring the distance from each pixel to
//! the shape gives smooth edges without loading a graphics library, and works on whole numbers:
//! sixteenths of a pixel.

/// Steps in a pixel.
pub(super) const FINE: i64 = 16;

/// A colour as `0x00RRGGBB`, the layout of a 32-bit Windows bitmap.
pub(super) type Color = u32;

/// A pixel of the desktop. Screens left of or above the main one have negative coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Point {
    pub x: i32,
    pub y: i32,
}

/// Pixels from `left` and `top` up to, but without, `right` and `bottom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub(super) fn between(a: Point, b: Point) -> Self {
        Self { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
    }

    pub(super) const fn sized(left: i32, top: i32, width: i32, height: i32) -> Self {
        Self { left, top, right: left + width, bottom: top + height }
    }

    pub(super) const fn width(self) -> i32 {
        self.right - self.left
    }

    pub(super) const fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub(super) const fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    pub(super) const fn contains(self, point: Point) -> bool {
        point.x >= self.left && point.x < self.right && point.y >= self.top && point.y < self.bottom
    }

    pub(super) const fn grown(self, by: i32) -> Self {
        Self {
            left: self.left - by,
            top: self.top - by,
            right: self.right + by,
            bottom: self.bottom + by,
        }
    }

    pub(super) fn intersection(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub(super) fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// The parts of this rectangle that `other` does not cover.
    pub(super) fn without(self, other: Self) -> Vec<Self> {
        let shared = self.intersection(other);
        if shared.is_empty() {
            return vec![self];
        }
        let mut parts = vec![
            Self { bottom: shared.top, ..self },
            Self { top: shared.bottom, ..self },
            Self { right: shared.left, top: shared.top, bottom: shared.bottom, ..self },
            Self { left: shared.right, top: shared.top, bottom: shared.bottom, ..self },
        ];
        parts.retain(|part| !part.is_empty());
        parts
    }

    /// Its four sides, `thickness` pixels deep.
    pub(super) const fn sides(self, thickness: i32) -> [Self; 4] {
        [
            Self { bottom: self.top + thickness, ..self },
            Self { top: self.bottom - thickness, ..self },
            Self { right: self.left + thickness, ..self },
            Self { left: self.right - thickness, ..self },
        ]
    }
}

/// A position in sixteenths of a pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FinePoint {
    pub x: i64,
    pub y: i64,
}

impl From<Point> for FinePoint {
    /// The centre of the pixel.
    fn from(point: Point) -> Self {
        Self { x: i64::from(point.x) * FINE + FINE / 2, y: i64::from(point.y) * FINE + FINE / 2 }
    }
}

/// How strongly each pixel of a text is painted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Mask {
    pub width: usize,
    pub strength: Vec<u8>,
}

/// The pixels of one part of the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Canvas {
    area: Rect,
    /// Nothing is painted outside it.
    pub clip: Rect,
    pub pixels: Vec<Color>,
}

impl Canvas {
    /// `pixels` holds the rows of `area`, top first.
    pub(super) const fn new(area: Rect, pixels: Vec<Color>) -> Self {
        Self { area, clip: area, pixels }
    }

    /// Paint `color` where `strength` is above zero, up to 255 for a solid pixel.
    fn paint(&mut self, bounds: Rect, color: Color, strength: impl Fn(Point) -> u32) {
        let bounds = bounds.intersection(self.clip).intersection(self.area);
        let (Ok(width), Ok(skipped_rows), Ok(rows), Ok(skipped), Ok(columns)) = (
            usize::try_from(self.area.width()),
            usize::try_from(bounds.top - self.area.top),
            usize::try_from(bounds.height()),
            usize::try_from(bounds.left - self.area.left),
            usize::try_from(bounds.width()),
        ) else {
            return;
        };
        if width == 0 {
            return;
        }
        let lines = self.pixels.chunks_exact_mut(width).skip(skipped_rows).take(rows);
        for (line, y) in lines.zip(bounds.top..) {
            for (pixel, x) in line.iter_mut().skip(skipped).take(columns).zip(bounds.left..) {
                *pixel = mix(*pixel, color, strength(Point { x, y }));
            }
        }
    }

    pub(super) fn fill(&mut self, rect: Rect, color: Color) {
        self.paint(rect, color, |_| 255);
    }

    /// A line with round ends, `width` sixteenths of a pixel wide.
    pub(super) fn line(&mut self, from: FinePoint, to: FinePoint, width: i64, color: Color) {
        let pixel = |fine: i64| i32::try_from(fine.div_euclid(FINE)).unwrap_or(0);
        let reach = pixel(width / 2) + 2;
        let bounds = Rect {
            left: pixel(from.x.min(to.x)),
            top: pixel(from.y.min(to.y)),
            right: pixel(from.x.max(to.x)) + 1,
            bottom: pixel(from.y.max(to.y)) + 1,
        };
        self.paint(bounds.grown(reach), color, |point| {
            coverage(distance_to_line(point.into(), from, to) - width / 2)
        });
    }

    pub(super) fn round_box(&mut self, rect: Rect, radius: i32, color: Color) {
        self.paint(rect, color, |point| coverage(distance_to_box(point, rect, radius)));
    }

    /// The outline of a rounded box, `width` pixels deep and inside `rect`.
    pub(super) fn ring(&mut self, rect: Rect, radius: i32, width: i32, color: Color) {
        let half = i64::from(width) * FINE / 2;
        let depth = radius + width + 1;
        let strength = |point| coverage((distance_to_box(point, rect, radius) + half).abs() - half);
        if rect.width() <= depth * 2 || rect.height() <= depth * 2 {
            self.paint(rect, color, strength);
            return;
        }
        // The middle of a large box holds nothing to paint.
        for part in rect.without(rect.grown(-depth)) {
            self.paint(part, color, strength);
        }
    }

    /// Paint a text whose top left corner is `at`.
    pub(super) fn text(&mut self, mask: &Mask, at: Point, color: Color) {
        if mask.width == 0 {
            return;
        }
        let height = mask.strength.len() / mask.width;
        let (Ok(width), Ok(rows)) = (i32::try_from(mask.width), i32::try_from(height)) else {
            return;
        };
        self.paint(Rect::sized(at.x, at.y, width, rows), color, |point| {
            let (Ok(x), Ok(y)) = (usize::try_from(point.x - at.x), usize::try_from(point.y - at.y))
            else {
                return 0;
            };
            mask.strength.get(y * mask.width + x).copied().map_or(0, u32::from)
        });
    }
}

/// How much of a pixel a shape covers, from how far its edge is. Inside is negative.
fn coverage(distance: i64) -> u32 {
    let inside = (FINE / 2 - distance).clamp(0, FINE);
    u32::try_from(inside * 255 / FINE).unwrap_or(0)
}

const fn length(x: i64, y: i64) -> i64 {
    (x * x + y * y).isqrt()
}

const fn distance_to_line(point: FinePoint, from: FinePoint, to: FinePoint) -> i64 {
    let (line_x, line_y) = (to.x - from.x, to.y - from.y);
    let (x, y) = (point.x - from.x, point.y - from.y);
    let along = x * line_x + y * line_y;
    if along <= 0 {
        return length(x, y);
    }
    if along >= line_x * line_x + line_y * line_y {
        return length(point.x - to.x, point.y - to.y);
    }
    (x * line_y - y * line_x).abs() / length(line_x, line_y)
}

fn distance_to_box(point: Point, rect: Rect, radius: i32) -> i64 {
    let radius = i64::from(radius) * FINE;
    let point = FinePoint::from(point);
    let axis = |at: i64, low: i32, high: i32| {
        let (low, high) = (i64::from(low) * FINE, i64::from(high) * FINE);
        (low - at).max(at - high) + radius
    };
    let x = axis(point.x, rect.left, rect.right);
    let y = axis(point.y, rect.top, rect.bottom);
    length(x.max(0), y.max(0)) + x.max(y).min(0) - radius
}

/// `over` on top of `under`; a `strength` of 255 hides it completely.
fn mix(under: Color, over: Color, strength: u32) -> Color {
    if strength == 0 {
        return under;
    }
    if strength >= 255 {
        return over;
    }
    let channel = |shift: u32| {
        let (under, over) = ((under >> shift) & 0xff, (over >> shift) & 0xff);
        ((under * (255 - strength) + over * strength + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// What is outside the selection: the screen at a bit less than half its light.
pub(super) const fn dimmed(color: Color) -> Color {
    ((color >> 1) & 0x007f_7f7f) - ((color >> 4) & 0x000f_0f0f)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Color = 0x00ff_ffff;

    fn canvas(width: i32, height: i32) -> Canvas {
        let area = Rect::sized(-5, -5, width, height);
        Canvas::new(area, vec![0; usize::try_from(width * height).unwrap()])
    }

    fn at(canvas: &Canvas, x: i32, y: i32) -> Color {
        let area = canvas.area;
        let index = (y - area.top) * area.width() + x - area.left;
        canvas.pixels[usize::try_from(index).unwrap()]
    }

    #[test]
    fn shapes_are_solid_inside_and_smooth_at_the_edge() {
        let mut canvas = canvas(40, 40);
        let ends = [Point { x: 0, y: 0 }, Point { x: 20, y: 13 }].map(FinePoint::from);
        canvas.line(ends[0], ends[1], 4 * FINE, WHITE);
        assert_eq!(at(&canvas, 0, 0), WHITE);
        assert_eq!(at(&canvas, 20, 13), WHITE);
        assert_eq!(at(&canvas, 20, 0), 0);
        assert!(canvas.pixels.iter().any(|pixel| *pixel != 0 && *pixel != WHITE));
    }

    #[test]
    fn a_ring_leaves_its_middle_alone() {
        for size in [12, 34] {
            let mut canvas = canvas(40, 40);
            canvas.ring(Rect::sized(-5, -5, size, size), 2, 2, WHITE);
            assert_eq!(at(&canvas, size / 2 - 5, -5), WHITE, "{size}");
            assert_eq!(at(&canvas, size / 2 - 5, size / 2 - 5), 0, "{size}");
            assert_eq!(at(&canvas, size - 6, size / 2 - 5), WHITE, "{size}");
            // The corner is rounded away.
            assert_ne!(at(&canvas, -5, -5), WHITE, "{size}");
        }
    }

    #[test]
    fn nothing_is_painted_outside_the_clip_or_the_canvas() {
        let mut canvas = canvas(10, 10);
        canvas.clip = Rect::sized(0, 0, 2, 2);
        canvas.fill(Rect::sized(-100, -100, 300, 300), WHITE);
        assert_eq!(canvas.pixels.iter().filter(|pixel| **pixel == WHITE).count(), 4);
        canvas.clip = Rect::sized(50, 50, 5, 5);
        canvas.fill(Rect::sized(-100, -100, 300, 300), 1);
        assert!(!canvas.pixels.contains(&1));
    }

    #[test]
    fn what_changed_between_two_rectangles_adds_up() {
        let size = |rect: Rect| rect.width() * rect.height();
        let (old, new) = (Rect::sized(0, 0, 10, 10), Rect::sized(4, 4, 10, 3));
        let parts = old.without(new);
        assert_eq!(parts.iter().copied().map(size).sum::<i32>(), 100 - 6 * 3);
        assert_eq!(old.without(Rect::sized(50, 0, 1, 1)), vec![old]);
        assert_eq!(new.without(new.grown(1)), Vec::new());
    }

    #[test]
    fn colours_mix_per_channel() {
        assert_eq!(mix(0, WHITE, 0), 0);
        assert_eq!(mix(0, WHITE, 255), WHITE);
        assert_eq!(mix(0x0010_2030, 0x0010_2030, 99), 0x0010_2030);
        assert_eq!(dimmed(0), 0);
        assert_eq!(dimmed(WHITE), 0x0070_7070);
    }

    #[test]
    fn a_text_is_painted_through_its_mask() {
        let mut canvas = canvas(10, 10);
        let mask = Mask { width: 2, strength: vec![255, 0, 0, 255] };
        canvas.text(&mask, Point { x: 1, y: 1 }, WHITE);
        let painted = [(1, 1), (2, 1), (1, 2), (2, 2)].map(|(x, y)| at(&canvas, x, y));
        assert_eq!(painted, [WHITE, 0, 0, WHITE]);
        canvas.text(&Mask::default(), Point { x: 0, y: 0 }, WHITE);
    }
}
