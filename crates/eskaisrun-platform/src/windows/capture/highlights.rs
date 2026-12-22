//! Brings back what an ordinary copy of the screen loses on HDR screens.
//!
//! That copy is exact up to the white of a window, and turns everything brighter into that same
//! white. A second copy, in light instead of colours, tells how bright those pixels were. The whole
//! picture then gives up a little brightness to make room for them.

use super::canvas::{Color, Point, Rect};

/// The white of a window, as light.
const WHITE: u64 = 1 << 16;
/// Brighter than this many whites is all the same.
const MAX_LIGHT: u64 = WHITE * 25 / 2;
/// Darker than this keeps its light exactly. The rest is compressed.
const KNEE: u64 = WHITE * 3 / 5;
/// How far the two copies may differ, per channel, and still show the same thing.
const TOLERANCE: u32 = 6;

/// A second copy of one screen, as `R16G16B16A16_FLOAT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Frame {
    pub area: Rect,
    /// Light of the white of a window, in thousandths of 80 nits.
    pub white: u32,
    /// Rows without padding, top first.
    pub pixels: Vec<u8>,
}

impl Frame {
    /// The light of the pixel at `at`, when it is brighter than white.
    fn highlight(&self, at: Point) -> Option<[u64; 3]> {
        if !self.area.contains(at) {
            return None;
        }
        let row = usize::try_from(at.y - self.area.top).ok()?;
        let column = usize::try_from(at.x - self.area.left).ok()?;
        let width = usize::try_from(self.area.width()).ok()?;
        let start = (row * width + column) * 8;
        highlight(self.pixels.get(start..start + 8)?, self.white)
    }
}

/// Whether any pixel of a copy is brighter than white.
pub(super) fn has_highlights(pixels: &[u8], white: u32) -> bool {
    pixels.as_chunks::<8>().0.iter().any(|pixel| highlight(pixel, white).is_some())
}

fn highlight(pixel: &[u8], white: u32) -> Option<[u64; 3]> {
    let (channels, _) = pixel.as_chunks::<2>();
    let [red, green, blue, _] = channels else {
        return None;
    };
    let light = [red, green, blue].map(|half| light(u16::from_le_bytes(*half), white));
    // Rounding can leave plain white slightly above itself.
    light.iter().any(|light| *light > WHITE * 21 / 20).then_some(light)
}

/// The light of a 16-bit float, where negative means a colour outside the usual ones.
fn light(half: u16, white: u32) -> u64 {
    if half & 0x8000 != 0 {
        return 0;
    }
    let exponent = u32::from(half >> 10);
    let fraction = u64::from(half & 0x3ff);
    // The value is mantissa × 2^(exponent - 25), and 1.0 is 2^16 here.
    let (mantissa, exponent) =
        if exponent == 0 { (fraction, 1) } else { (fraction | 0x400, exponent) };
    let light = if exponent >= 9 { mantissa << (exponent - 9) } else { mantissa >> (9 - exponent) };
    (light * 1_000 / u64::from(white.max(1))).min(MAX_LIGHT)
}

/// Conversions between the 256 steps of a colour channel and light.
struct Steps {
    light: Vec<u64>,
    /// The step of each light up to white.
    colors: Vec<u8>,
}

impl Steps {
    fn new() -> Self {
        let light_of = |step: f64| {
            let value = step / 255.0;
            let light =
                if value <= 0.040_45 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) };
            light * 65_536.0
        };
        let steps: Vec<f64> = (0..256).map(f64::from).collect();
        let edges: Vec<f64> = steps.iter().skip(1).map(|step| light_of(step - 0.5)).collect();
        let centers: Vec<f64> = steps.iter().map(|step| light_of(*step)).collect();
        let mut light = Vec::with_capacity(centers.len());
        let mut colors = Vec::new();
        for value in 0..=65_536_u32 {
            let value = f64::from(value);
            while centers.get(light.len()).is_some_and(|center| *center <= value + 0.5) {
                light.push(u64::try_from(colors.len()).unwrap_or(0));
            }
            let step = edges.partition_point(|edge| *edge <= value);
            colors.push(u8::try_from(step).unwrap_or(u8::MAX));
        }
        Self { light, colors }
    }

    fn color(&self, light: [u64; 3]) -> Color {
        light.iter().fold(0, |color, light| {
            let step = usize::try_from(*light).ok().and_then(|light| self.colors.get(light));
            color << 8 | step.copied().map_or(0xff, u32::from)
        })
    }

    fn light(&self, color: Color) -> [u64; 3] {
        [16, 8, 0].map(|shift| {
            let step = usize::try_from((color >> shift) & 0xff).unwrap_or(0);
            self.light.get(step).copied().unwrap_or(0)
        })
    }
}

/// Compress light so that `peak` becomes white. It never makes a pixel darker than a dimmer one.
const fn compressed(light: u64, peak: u64) -> u64 {
    if light <= KNEE || peak <= WHITE {
        return light;
    }
    let (room, over, most) = (WHITE - KNEE, light - KNEE, peak - KNEE);
    let base = room * over / (room + over);
    KNEE + base + base * (over * room / most) / most
}

fn same(a: Color, b: Color) -> bool {
    [16, 8, 0].iter().all(|shift| {
        let channel = |color: Color| (color >> shift) & 0xff;
        channel(a).abs_diff(channel(b)) <= TOLERANCE
    })
}

/// Whether so much of `part` is as bright as a channel gets that brightness may be missing.
pub(super) fn may_have_lost(shot: &[Color], area: Rect, part: Rect) -> bool {
    let part = part.intersection(area);
    let (Ok(width), Ok(top), Ok(rows), Ok(left), Ok(columns)) = (
        usize::try_from(area.width()),
        usize::try_from(part.top - area.top),
        usize::try_from(part.height()),
        usize::try_from(part.left - area.left),
        usize::try_from(part.width()),
    ) else {
        return false;
    };
    let lines = shot.chunks_exact(width.max(1)).skip(top).take(rows);
    let full = lines
        .flat_map(|line| line.iter().skip(left).take(columns))
        .filter(|color| [16, 8, 0].iter().any(|shift| (*color >> shift) & 0xff == 0xff))
        .count();
    is_enough(full, rows * columns)
}

/// A handful of bright pixels is not worth changing the whole picture.
const fn is_enough(found: usize, total: usize) -> bool {
    found > 0 && found * 1_000 >= total
}

/// Show in `part` of a copy of the screen the brightness it lost. `pixels` has the rows of `area`.
pub(super) fn restore(pixels: &mut [Color], area: Rect, part: Rect, frames: &[Frame]) {
    let part = part.intersection(area);
    let (Ok(width), Ok(top), Ok(rows), Ok(left), Ok(columns)) = (
        usize::try_from(area.width()),
        usize::try_from(part.top - area.top),
        usize::try_from(part.height()),
        usize::try_from(part.left - area.left),
        usize::try_from(part.width()),
    ) else {
        return;
    };
    if frames.is_empty() || width == 0 {
        return;
    }
    let steps = Steps::new();
    // What moved between the two copies stays as the first one saw it.
    let lost = |at: Point, color: Color| {
        frames
            .iter()
            .find_map(|frame| frame.highlight(at))
            .filter(|light| same(steps.color(light.map(|light| light.min(WHITE))), color))
    };
    let (mut found, mut peak) = (0_usize, WHITE);
    let lines = pixels.chunks_exact(width).skip(top).take(rows);
    for (line, y) in lines.zip(part.top..) {
        for (color, x) in line.iter().skip(left).take(columns).zip(part.left..) {
            if let Some(light) = lost(Point { x, y }, *color) {
                found += 1;
                peak = light.into_iter().fold(peak, u64::max);
            }
        }
    }
    if !is_enough(found, rows * columns) {
        return;
    }
    let lines = pixels.chunks_exact_mut(width).skip(top).take(rows);
    for (line, y) in lines.zip(part.top..) {
        for (color, x) in line.iter_mut().skip(left).take(columns).zip(part.left..) {
            let light = lost(Point { x, y }, *color).unwrap_or_else(|| steps.light(*color));
            let strongest = light.into_iter().fold(1, u64::max);
            let target = compressed(strongest, peak);
            *color = steps.color(light.map(|light| light * target / strongest));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALF_ONE: u16 = 0x3c00;

    /// The 16-bit float of a power of two.
    const fn whites(power: u16) -> u16 {
        HALF_ONE + (power << 10)
    }

    fn frame(area: Rect, colors: &[[u16; 3]]) -> Frame {
        let pixels = colors.iter().flat_map(|[r, g, b]| [*r, *g, *b, HALF_ONE]);
        Frame { area, white: 1_000, pixels: pixels.flat_map(u16::to_le_bytes).collect() }
    }

    #[test]
    fn floats_become_light() {
        assert_eq!(light(HALF_ONE, 1_000), WHITE);
        assert_eq!(light(whites(2), 1_000), WHITE * 4);
        assert_eq!(light(whites(1), 2_000), WHITE);
        assert_eq!(light(0x3800, 1_000), WHITE / 2);
        assert_eq!(light(0, 1_000), 0);
        assert_eq!(light(0xbc00, 1_000), 0);
        assert_eq!(light(0x7bff, 1_000), MAX_LIGHT);
    }

    #[test]
    fn every_color_survives_the_way_to_light_and_back() {
        let steps = Steps::new();
        assert_eq!(steps.light.len(), 256);
        for step in 0..=255_u32 {
            let color = step << 16 | (255 - step) << 8 | step;
            assert_eq!(steps.color(steps.light(color)), color);
        }
    }

    #[test]
    fn compressing_keeps_the_order_and_ends_in_white() {
        for peak in [WHITE * 11 / 10, WHITE * 4, MAX_LIGHT] {
            let values: Vec<u64> =
                (0..=1_000).map(|step| compressed(peak * step / 1_000, peak)).collect();
            assert!(values.is_sorted());
            assert_eq!(compressed(KNEE, peak), KNEE);
            assert!(values[1_000] <= WHITE && values[1_000] > WHITE - 40, "{}", values[1_000]);
        }
        // Windows do not turn grey.
        let white = Steps::new().color([compressed(WHITE, MAX_LIGHT); 3]);
        assert!(white >= 0x00e4_e4e4, "{white:x}");
    }

    #[test]
    fn lost_brightness_comes_back_only_where_both_copies_agree() {
        let area = Rect::sized(-2, 0, 4, 1);
        let mut pixels = vec![0x00ff_ffff, 0x00ff_ffff, 0x0080_4020, 0x0010_1010];
        let second = [[HALF_ONE; 3], [whites(2); 3], [whites(2); 3], [HALF_ONE; 3]];
        restore(&mut pixels, area, area, &[frame(area, &second)]);
        let [white, bright, color, dark] = pixels[..] else { panic!("four pixels") };
        assert_eq!(bright, 0x00ff_ffff);
        assert!((0x00e0_e0e0..0x00f0_f0f0).contains(&white), "{white:x}");
        assert_eq!((color, dark), (0x0080_4020, 0x0010_1010));

        assert!(may_have_lost(&pixels, area, area));
        assert!(!may_have_lost(&pixels, area, Rect::sized(0, 0, 2, 1)));
    }

    #[test]
    fn ordinary_screens_are_left_alone() {
        let area = Rect::sized(0, 0, 2, 1);
        let before = vec![0x00ff_ffff, 0x0012_3456];
        let mut pixels = before.clone();
        let plain = frame(area, &[[HALF_ONE; 3]; 2]);
        assert!(!has_highlights(&plain.pixels, plain.white));
        restore(&mut pixels, area, area, &[plain]);
        assert_eq!(pixels, before);
        // The bright pixel is outside the selection.
        let bright = frame(area, &[[HALF_ONE; 3], [whites(1); 3]]);
        assert!(has_highlights(&bright.pixels, bright.white));
        restore(&mut pixels, area, Rect::sized(0, 0, 1, 1), &[bright]);
        assert_eq!(pixels, before);
    }
}
