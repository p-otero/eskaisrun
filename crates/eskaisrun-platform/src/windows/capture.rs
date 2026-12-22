//! Captures a part of the screen, chosen and annotated by the user.
//!
//! The screen is copied once and shown back in a window over everything, so what is selected
//! cannot change meanwhile. Nothing of this exists between captures.

mod canvas;
mod desktop;
mod hdr;
mod highlights;
mod note;
mod paint;
mod session;

use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Instant,
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::{
        Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmFlush, DwmSetWindowAttribute},
        Gdi::{BeginPaint, EndPaint, GetDC, HDC, PAINTSTRUCT, ReleaseDC},
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
            GetMessageW, IDC_ARROW, IDC_CROSS, IDC_IBEAM, IsWindowVisible, KillTimer, LoadCursorW,
            MSG, PostQuitMessage, RegisterClassW, SW_SHOW, SetCursor, SetForegroundWindow,
            SetTimer, SetWindowDisplayAffinity, ShowWindow, TranslateMessage, WA_INACTIVE,
            WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_ACTIVATE, WM_CHAR, WM_DESTROY, WM_ERASEBKGND,
            WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR,
            WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        },
    },
};

pub use self::hdr::{HDR_ARGUMENT, copy_hdr_screens};
use self::{
    canvas::{Point, Rect},
    desktop::{Desktop, Font, monitors, show, windows},
    hdr::HdrCopy,
    paint::Screenshot,
    session::{Pointer, Session, Step},
};
use super::{
    clipboard::{clipboard_text, wait_until},
    last_os_error, pointer, wide,
};

const CLASS_NAME: &str = "EskaisRunCapture";
/// `Ctrl+V` as a character.
const PASTE: char = '\u{16}';
/// Asks now and then whether the HDR screens are copied.
const HDR_TIMER: usize = 1;

/// Only one capture at a time.
static CAPTURING: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The capture of this thread, for its window procedure.
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOptions {
    /// Offer to draw on the selection. Otherwise the capture ends when the button goes up.
    pub annotate: bool,
    /// A window that is closing and must not appear in the capture.
    pub closing: Option<isize>,
    /// The font file of labels and texts: Geist, medium weight.
    pub font: &'static [u8],
}

struct Overlay {
    session: Session,
    desktop: Desktop,
    font: Font,
    hdr: HdrCopy,
    pressed_at: Option<Point>,
    ended: Option<Step>,
    /// When the capture was asked for, until its first frame is on screen.
    asked_at: Option<Instant>,
}

/// Let the user choose a part of the screen, and give `done` a `CF_DIB` block with it.
///
/// `done` gets `None` when the user cancels, and runs in the thread of the capture. Does nothing
/// while another capture is open.
///
/// # Errors
/// Returns an error when the thread cannot start.
pub fn capture_area(
    options: CaptureOptions,
    done: impl FnOnce(Result<Option<Vec<u8>>, String>) + Send + 'static,
) -> Result<(), String> {
    if CAPTURING.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let asked_at = Instant::now();
    let started = thread::Builder::new().name("eskaisrun-capture".to_owned()).spawn(move || {
        let result = run(options, asked_at);
        CAPTURING.store(false, Ordering::Release);
        done(result);
    });
    started.map(|_| ()).map_err(|error| {
        CAPTURING.store(false, Ordering::Release);
        error.to_string()
    })
}

fn run(options: CaptureOptions, asked_at: Instant) -> Result<Option<Vec<u8>>, String> {
    // SAFETY: it takes a constant. Without it, scaled screens would report smaller sizes.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if let Some(closing) = options.closing {
        // SAFETY: it accepts any handle, stale ones included.
        if !wait_until(|| unsafe { IsWindowVisible(pointer(closing)) } == 0) {
            return Err("The launcher did not close in time".to_owned());
        }
        // The window is gone from the screen once Windows has composed it again.
        for _ in 0..2 {
            // SAFETY: it takes no arguments.
            unsafe { DwmFlush() };
        }
    }

    let hdr = HdrCopy::start();
    let desktop = Desktop::copy()?;
    let area = desktop.area();
    let monitors = monitors();
    let windows = windows(&monitors, area);
    let overlay = Overlay {
        session: Session::new(monitors, windows, options.annotate),
        desktop,
        font: Font::load(options.font),
        hdr,
        pressed_at: None,
        ended: None,
        asked_at: Some(asked_at),
    };
    OVERLAY.set(Some(overlay));
    // SAFETY: it takes no arguments.
    let previous = unsafe { GetForegroundWindow() };
    let shown = open_window(area);
    if shown.is_ok() {
        // SAFETY: it accepts any handle and only fails on a stale one.
        unsafe { SetForegroundWindow(previous) };
    }
    let overlay = OVERLAY.take();
    shown?;
    let finished = overlay.filter(|overlay| overlay.ended == Some(Step::Finish));
    Ok(finished.and_then(Overlay::into_picture))
}

/// Show the overlay until the capture ends.
fn open_window(area: Rect) -> Result<(), String> {
    let class_name = wide(CLASS_NAME);
    // SAFETY: null asks for this executable, which is always loaded. The class and its name are
    // live locals, and registering it again after the first capture only fails.
    let instance = unsafe { GetModuleHandleW(null()) };
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_procedure),
        hInstance: instance,
        lpszClassName: class_name.as_ptr(),
        ..WNDCLASSW::default()
    };
    // SAFETY: as above, and every other pointer may be null.
    let window = unsafe {
        RegisterClassW(&raw const class);
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_POPUP,
            area.left,
            area.top,
            area.width(),
            area.height(),
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if window.is_null() {
        return Err(last_os_error("CreateWindowExW"));
    }

    let disabled = 1_i32;
    let mut message = MSG::default();
    // SAFETY: `window` belongs to this thread, and the pointers are to live locals.
    unsafe {
        // Fading in would only delay the selection.
        DwmSetWindowAttribute(
            window,
            DWMWA_TRANSITIONS_FORCEDISABLED.cast_unsigned(),
            (&raw const disabled).cast(),
            4,
        );
        // The copy of the HDR screens may still be on its way, and must not show this window.
        if with_overlay(|overlay| overlay.hdr.is_done()) == Some(false) {
            SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
            SetTimer(window, HDR_TIMER, 30, None);
        }
        ShowWindow(window, SW_SHOW);
        SetForegroundWindow(window);
        while GetMessageW(&raw mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
    }
    Ok(())
}

/// Run `action` on the capture of this thread, unless it already ended.
fn with_overlay<T>(action: impl FnOnce(&mut Overlay) -> T) -> Option<T> {
    OVERLAY.with(|overlay| {
        let mut overlay = overlay.try_borrow_mut().ok()?;
        overlay.as_mut().filter(|overlay| overlay.ended.is_none()).map(action)
    })
}

impl Overlay {
    fn into_picture(mut self) -> Option<Vec<u8>> {
        let selection = self.session.selection()?;
        self.desktop.restore_highlights(selection, &mut self.hdr);
        paint::picture(&self.desktop, &self.font, &self.session)
    }

    fn draw(&self, device: HDC, part: Rect) {
        let canvas = paint::view(&self.desktop, &self.font, &self.session, part);
        show(device, self.desktop.area(), part.intersection(self.desktop.area()), &canvas.pixels);
    }

    /// Change the session, and draw what is different at once.
    fn change(&mut self, window: HWND, action: impl FnOnce(&mut Session) -> Step) -> Step {
        let before = self.session.scene();
        let step = action(&mut self.session);
        if step == Step::Continue {
            // SAFETY: `window` belongs to this thread, and its device is released below.
            let device = unsafe { GetDC(window) };
            for part in before.damage(&self.session.scene()) {
                self.draw(device, part);
            }
            // SAFETY: as above.
            unsafe { ReleaseDC(window, device) };
        } else {
            self.ended = Some(step);
        }
        step
    }
}

/// The signed halves of a mouse position, moved from the window to the desktop.
fn mouse_position(lparam: LPARAM, area: Rect) -> Point {
    let half = |shift: u32| {
        let bits = u16::try_from((lparam >> shift) & 0xffff).unwrap_or(0);
        i32::from(bits.cast_signed())
    };
    Point { x: area.left + half(0), y: area.top + half(16) }
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let step = match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: Windows is asking this window to paint, and `paint` is a live local.
            let device = unsafe { BeginPaint(window, &raw mut paint) };
            let part = paint.rcPaint;
            with_overlay(|overlay| {
                let area = overlay.desktop.area();
                let part = Rect::sized(
                    area.left + part.left,
                    area.top + part.top,
                    part.right - part.left,
                    part.bottom - part.top,
                );
                overlay.draw(device, part);
                if let Some(asked_at) = overlay.asked_at.take() {
                    eprintln!(
                        "[perf] capture_to_first_frame_ms={:.3}",
                        asked_at.elapsed().as_secs_f64() * 1_000.0
                    );
                }
            });
            // SAFETY: it ends the painting started above.
            unsafe { EndPaint(window, &raw const paint) };
            return 0;
        }
        // Every paint covers the background, and every move sets the cursor.
        WM_ERASEBKGND | WM_SETCURSOR => return 1,
        WM_DESTROY => {
            // SAFETY: it takes a plain number.
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => on_mouse(window, message, lparam),
        WM_CHAR => u32::try_from(wparam).ok().and_then(char::from_u32).and_then(|character| {
            with_overlay(|overlay| {
                overlay.change(window, |session| {
                    if character == PASTE {
                        clipboard_text().map_or(Step::Continue, |text| session.paste(&text))
                    } else {
                        session.type_character(character)
                    }
                })
            })
        }),
        WM_TIMER => {
            if with_overlay(|overlay| overlay.hdr.is_done()) == Some(true) {
                // SAFETY: `window` belongs to this thread. From now on, whoever shares the screen
                // shows this window too.
                unsafe {
                    KillTimer(window, HDR_TIMER);
                    SetWindowDisplayAffinity(window, WDA_NONE);
                }
            }
            return 0;
        }
        WM_RBUTTONUP => with_overlay(|overlay| overlay.change(window, |_| Step::Cancel)),
        // Another window came to the front: do not stay over it.
        WM_ACTIVATE if u32::try_from(wparam & 0xffff) == Ok(WA_INACTIVE) => {
            with_overlay(|overlay| overlay.change(window, |_| Step::Cancel))
        }
        // SAFETY: these are the arguments Windows passed.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    };
    if step.is_some_and(|step| step != Step::Continue) {
        // SAFETY: `window` belongs to this thread, and the overlay is not borrowed now.
        unsafe { DestroyWindow(window) };
    }
    0
}

fn on_mouse(window: HWND, message: u32, lparam: LPARAM) -> Option<Step> {
    with_overlay(|overlay| {
        let at = mouse_position(lparam, overlay.desktop.area());
        let step = match message {
            WM_LBUTTONDOWN => {
                overlay.pressed_at = Some(at);
                // SAFETY: `window` belongs to this thread.
                unsafe { SetCapture(window) };
                overlay.change(window, |session| session.press(at))
            }
            WM_LBUTTONUP => {
                let from = overlay.pressed_at.take();
                // SAFETY: it takes no arguments.
                unsafe { ReleaseCapture() };
                overlay.change(window, |session| {
                    if from.is_some() {
                        session.drag(from, at);
                    }
                    session.release()
                })
            }
            _ => {
                let from = overlay.pressed_at;
                overlay.change(window, |session| {
                    session.drag(from, at);
                    Step::Continue
                })
            }
        };
        let cursor = match overlay.session.pointer(at) {
            Pointer::Cross => IDC_CROSS,
            Pointer::Arrow => IDC_ARROW,
            Pointer::Text => IDC_IBEAM,
        };
        // SAFETY: system cursors are shared and never freed.
        unsafe { SetCursor(LoadCursorW(null_mut(), cursor)) };
        step
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_positions_are_signed() {
        let area = Rect::sized(-100, -1080, 3000, 3000);
        assert_eq!(mouse_position(0x0002_0003, area), Point { x: -97, y: -1078 });
        assert_eq!(mouse_position(0xffff_fffe, area), Point { x: -102, y: -1081 });
    }
}
