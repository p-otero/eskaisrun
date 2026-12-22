//! The screen, the letters and the window, through GDI.

use std::ptr::{null, null_mut};

use windows_sys::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Gdi::{
            ANTIALIASED_QUALITY, AddFontMemResourceEx, BI_RGB, BITMAPINFO, BITMAPINFOHEADER,
            BitBlt, CAPTUREBLT, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection,
            CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DeleteDC, DeleteObject,
            EnumDisplayMonitors, GdiFlush, GetDC, GetTextExtentPoint32W, HBITMAP, HDC, HGDIOBJ,
            HMONITOR, OUT_DEFAULT_PRECIS, ReleaseDC, RemoveFontMemResourceEx, SRCCOPY,
            SelectObject, SetBkMode, SetDIBitsToDevice, SetTextColor, TRANSPARENT, TextOutW,
        },
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{
            EnumWindows, GWL_EXSTYLE, GetClassNameW, GetSystemMetrics, GetWindowLongW, IsIconic,
            IsWindowVisible, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN, WS_EX_TRANSPARENT,
        },
    },
};
use windows_sys::core::BOOL;

use super::{
    super::{address, last_os_error, pointer, wide},
    canvas::{Color, Mask, Rect},
    hdr::HdrCopy,
    highlights::{may_have_lost, restore},
    paint::{Screenshot, Typeface},
    session::Monitor,
};

/// The name Windows gives to the medium weight of Geist, which it takes for another family.
const FONT_FAMILY: &str = "Geist Medium";
/// Longer than anyone writes on a capture.
const MAX_TEXT_WIDTH: i32 = 8_192;

/// The bitmap header of `width` by `height` pixels, top row first.
fn header(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).unwrap_or(40),
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    }
}

/// A bitmap GDI can draw on and this program can read.
struct Bitmap {
    device: HDC,
    handle: HBITMAP,
    original: HGDIOBJ,
    pixels: *mut Color,
    length: usize,
}

impl Bitmap {
    fn new(width: i32, height: i32) -> Result<Self, String> {
        let length = usize::try_from(i64::from(width) * i64::from(height))
            .map_err(|error| error.to_string())?;
        let info = header(width, height);
        let mut pixels = null_mut();
        // SAFETY: `info` and `pixels` are live locals, and null handles mean the defaults.
        unsafe {
            let device = CreateCompatibleDC(null_mut());
            if device.is_null() {
                return Err(last_os_error("CreateCompatibleDC"));
            }
            let bitmap = CreateDIBSection(
                device,
                &raw const info,
                DIB_RGB_COLORS,
                &raw mut pixels,
                null_mut(),
                0,
            );
            if bitmap.is_null() || pixels.is_null() {
                let error = last_os_error("CreateDIBSection");
                DeleteDC(device);
                return Err(error);
            }
            let original = SelectObject(device, bitmap);
            Ok(Self { device, handle: bitmap, original, pixels: pixels.cast(), length })
        }
    }

    fn pixels_mut(&mut self) -> &mut [Color] {
        // SAFETY: as in `pixels`, and nothing else reads them while `self` is borrowed.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.pixels, self.length)
        }
    }

    fn pixels(&self) -> &[Color] {
        // SAFETY: the bitmap has `length` pixels of four bytes and lives as long as `self`. GDI
        // finishes what it was drawing before they are read, and nothing draws on it later while
        // the slice is borrowed.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts(self.pixels, self.length)
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: both were created by `new` and are not used again.
        unsafe {
            SelectObject(self.device, self.original);
            DeleteObject(self.handle);
            DeleteDC(self.device);
        }
    }
}

/// A copy of every screen.
pub(super) struct Desktop {
    area: Rect,
    bitmap: Bitmap,
}

impl Desktop {
    pub(super) fn copy() -> Result<Self, String> {
        // SAFETY: these take a constant.
        let area = unsafe {
            Rect::sized(
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        let bitmap = Bitmap::new(area.width(), area.height())?;
        // SAFETY: null means the whole desktop, and its device is released right after the copy.
        let copied = unsafe {
            let screen = GetDC(null_mut());
            let copied = BitBlt(
                bitmap.device,
                0,
                0,
                area.width(),
                area.height(),
                screen,
                area.left,
                area.top,
                SRCCOPY | CAPTUREBLT,
            );
            ReleaseDC(null_mut(), screen);
            copied
        };
        // Windows refuses while the screen is locked or asks for an administrator.
        if copied == 0 { Err(last_os_error("BitBlt")) } else { Ok(Self { area, bitmap }) }
    }

    /// Show in `part` what is brighter than white, as the second copies of the screens saw it.
    pub(super) fn restore_highlights(&mut self, part: Rect, hdr: &mut HdrCopy) {
        if may_have_lost(self.bitmap.pixels(), self.area, part) {
            restore(self.bitmap.pixels_mut(), self.area, part, hdr.frames());
        }
    }
}

impl Screenshot for Desktop {
    fn area(&self) -> Rect {
        self.area
    }

    fn pixels(&self) -> &[Color] {
        self.bitmap.pixels()
    }
}

/// Put the pixels of `part` on a window that covers `area`.
pub(super) fn show(device: HDC, area: Rect, part: Rect, pixels: &[Color]) {
    let (Ok(width), Ok(height)) = (u32::try_from(part.width()), u32::try_from(part.height()))
    else {
        return;
    };
    if u64::try_from(pixels.len()) != Ok(u64::from(width) * u64::from(height)) {
        return;
    }
    let info = header(part.width(), part.height());
    // SAFETY: `pixels` holds as many pixels as `info` says, checked above.
    unsafe {
        SetDIBitsToDevice(
            device,
            part.left - area.left,
            part.top - area.top,
            width,
            height,
            0,
            0,
            0,
            height,
            pixels.as_ptr().cast(),
            &raw const info,
            DIB_RGB_COLORS,
        );
    }
}

pub(super) fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(
        monitor: HMONITOR,
        _: HDC,
        area: *mut RECT,
        found: LPARAM,
    ) -> BOOL {
        let (mut horizontal, mut vertical) = (96, 96);
        // SAFETY: Windows passes a valid monitor and rectangle, and `found` is the list below,
        // which nothing else uses until the enumeration ends.
        unsafe {
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut horizontal, &raw mut vertical);
            let area = *area;
            (*pointer::<Vec<Monitor>>(found)).push(Monitor {
                area: Rect {
                    left: area.left,
                    top: area.top,
                    right: area.right,
                    bottom: area.bottom,
                },
                percent: i32::try_from(horizontal * 100 / 96).unwrap_or(100),
            });
        }
        1
    }

    let mut found: Vec<Monitor> = Vec::new();
    // SAFETY: `add` runs only during this call, while `found` is alive.
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(add), address(&raw mut found)) };
    found
}

/// The areas a click can select: the windows, those in front first, and then whole screens.
pub(super) fn windows(monitors: &[Monitor], area: Rect) -> Vec<Rect> {
    unsafe extern "system" fn add(window: HWND, found: LPARAM) -> BOOL {
        if let Some(area) = window_area(window) {
            // SAFETY: `found` is the list below, which nothing else uses until the end.
            unsafe { (*pointer::<Vec<Rect>>(found)).push(area) };
        }
        1
    }

    let mut found: Vec<Rect> = Vec::new();
    // SAFETY: `add` runs only during this call, while `found` is alive.
    unsafe { EnumWindows(Some(add), address(&raw mut found)) };
    found
        .into_iter()
        .chain(monitors.iter().map(|monitor| monitor.area))
        .map(|window| window.intersection(area))
        .filter(|window| !window.is_empty())
        .collect()
}

/// What a window covers without its shadow, or `None` when there is nothing to see.
fn window_area(window: HWND) -> Option<Rect> {
    let (mut hidden, mut area) = (0_u32, RECT::default());
    let mut class = [0_u16; 32];
    // SAFETY: Windows accepts any handle, and the pointers are to live locals of the given sizes.
    unsafe {
        let style = GetWindowLongW(window, GWL_EXSTYLE).cast_unsigned();
        if IsWindowVisible(window) == 0
            || IsIconic(window) != 0
            // Clicks go through it: it decorates what is behind.
            || style & WS_EX_TRANSPARENT != 0
        {
            return None;
        }
        let cloaked = DWMWA_CLOAKED.cast_unsigned();
        let bounds = DWMWA_EXTENDED_FRAME_BOUNDS.cast_unsigned();
        DwmGetWindowAttribute(window, cloaked, (&raw mut hidden).cast(), 4);
        if hidden != 0 || DwmGetWindowAttribute(window, bounds, (&raw mut area).cast(), 16) != 0 {
            return None;
        }
        GetClassNameW(window, class.as_mut_ptr(), 32);
    }
    // The desktop covers every screen. One of them is more useful.
    let is_desktop = ["Progman", "WorkerW"].iter().any(|name| class.starts_with(&wide(name)));
    let area = Rect { left: area.left, top: area.top, right: area.right, bottom: area.bottom };
    (!is_desktop && !area.is_empty()).then_some(area)
}

/// The interface font, available to this program while it lives.
pub(super) struct Font(HANDLE);

impl Font {
    pub(super) fn load(file: &'static [u8]) -> Self {
        let mut fonts = 0;
        let size = u32::try_from(file.len()).unwrap_or(0);
        // SAFETY: `file` is `size` bytes long. Without the font, Windows picks another one.
        Self(unsafe { AddFontMemResourceEx(file.as_ptr().cast(), size, null(), &raw mut fonts) })
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle comes from `load` and is not used again.
            unsafe { RemoveFontMemResourceEx(self.0) };
        }
    }
}

impl Typeface for Font {
    fn mask(&self, text: &str, size: i32) -> Mask {
        let units: Vec<u16> = text.encode_utf16().collect();
        let (family, Ok(length)) = (wide(FONT_FAMILY), i32::try_from(units.len())) else {
            return Mask::default();
        };
        if length == 0 {
            return Mask::default();
        }
        // SAFETY: the strings outlive their calls, `length` is the real one, and the font is
        // deselected and deleted before the bitmaps that used it.
        unsafe {
            let font = CreateFontW(
                -size,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                u32::from(DEFAULT_CHARSET),
                u32::from(OUT_DEFAULT_PRECIS),
                u32::from(CLIP_DEFAULT_PRECIS),
                u32::from(ANTIALIASED_QUALITY),
                0,
                family.as_ptr(),
            );
            let mask = draw_text(font, &units, length);
            DeleteObject(font);
            mask.unwrap_or_default()
        }
    }
}

/// # Safety
/// `font` must be a live font and `length` the number of `units`.
unsafe fn draw_text(font: HGDIOBJ, units: &[u16], length: i32) -> Result<Mask, String> {
    let measure = Bitmap::new(1, 1)?;
    let mut size = windows_sys::Win32::Foundation::SIZE::default();
    // SAFETY: as this function requires.
    unsafe {
        let previous = SelectObject(measure.device, font);
        GetTextExtentPoint32W(measure.device, units.as_ptr(), length, &raw mut size);
        SelectObject(measure.device, previous);
    }
    if size.cx <= 0 || size.cy <= 0 {
        return Err("The text has no size".to_owned());
    }
    let width = size.cx.min(MAX_TEXT_WIDTH);
    let bitmap = Bitmap::new(width, size.cy)?;
    // SAFETY: as this function requires.
    unsafe {
        let previous = SelectObject(bitmap.device, font);
        SetBkMode(bitmap.device, i32::try_from(TRANSPARENT).unwrap_or(1));
        SetTextColor(bitmap.device, 0x00ff_ffff);
        TextOutW(bitmap.device, 0, 0, units.as_ptr(), length);
        SelectObject(bitmap.device, previous);
    }
    // White on black: any channel says how much of the pixel the letter covers.
    let strength =
        bitmap.pixels().iter().map(|pixel| u8::try_from(pixel & 0xff).unwrap_or(0)).collect();
    Ok(Mask { width: usize::try_from(width).unwrap_or(0), strength })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_are_measured_and_drawn() {
        let font = Font::load(&[]);
        let mask = font.mask("Añadir ✓", 24);
        assert!(mask.width > 40);
        assert!(mask.strength.contains(&255));
        assert!(mask.strength.iter().any(|strength| (1..255).contains(strength)));
        assert_eq!(font.mask("", 24), Mask::default());
    }

    #[test]
    #[ignore = "manual performance evidence for captures"]
    fn benchmark_first_frame() {
        use std::time::Instant;

        use crate::windows::capture::{Session, paint};

        let session = Session::new(monitors(), Vec::new(), false);
        let font = Font::load(&[]);
        for _ in 0..5 {
            let started = Instant::now();
            let desktop = Desktop::copy().unwrap();
            let copied = started.elapsed();
            let drawing = Instant::now();
            let canvas = paint::view(&desktop, &font, &session, desktop.area());
            eprintln!(
                "[benchmark] capture pixels={} copy={copied:?} draw={:?}",
                canvas.pixels.len(),
                drawing.elapsed()
            );
        }
    }

    #[test]
    fn a_click_on_any_screen_selects_something_inside_it() {
        let monitors = monitors();
        let area = monitors.iter().fold(Rect::default(), |area, monitor| area.union(monitor.area));
        let windows = windows(&monitors, area);
        assert!(windows.iter().all(|window| window.intersection(area) == *window));
        assert!(monitors.iter().all(|monitor| windows.contains(&monitor.area)));
    }

    #[test]
    fn there_is_a_screen_and_it_has_a_scale() {
        let monitors = monitors();
        assert!(monitors.iter().any(|monitor| !monitor.area.is_empty()));
        assert!(monitors.iter().all(|monitor| (100..=500).contains(&monitor.percent)));
    }
}
