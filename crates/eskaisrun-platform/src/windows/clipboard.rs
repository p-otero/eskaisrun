//! Clipboard listener, capture and paste.

use std::{
    ffi::c_void,
    ptr::{null, null_mut},
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};

use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, GlobalFree, HWND, LPARAM},
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::{
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
                GetClipboardOwner, IsClipboardFormatAvailable, OpenClipboard,
                RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL,
                VK_V,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, GetForegroundWindow, GetMessageW,
                GetWindowThreadProcessId, HWND_MESSAGE, IsIconic, IsWindowVisible, MSG,
                PostMessageW, SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CLIPBOARDUPDATE,
            },
        },
    },
    w,
};

use super::{address, last_os_error, pointer, wide};

const LISTENER_SHUTDOWN: LPARAM = 1;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const OPEN_ATTEMPTS: u32 = 15;
const RETRY_DELAY: Duration = Duration::from_millis(10);
/// Bitmaps larger than this are not worth keeping in a history.
const MAX_BITMAP_BYTES: usize = 256 * 1024 * 1024;

/// Marks `EskaisRun`'s own writes so the listener does not record them again.
const OWN_WRITE_FORMAT: &str = "EskaisRunOwnWrite";

/// What was on the clipboard, in the form the source application offered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    Text(String),
    Png(Vec<u8>),
    /// A `CF_DIB` memory block: bitmap header followed by the pixels.
    Dib(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardCapture {
    pub content: ClipboardContent,
    pub source_app: Option<String>,
}

/// Content to put on the clipboard.
#[derive(Debug, Clone, Copy)]
pub enum ClipboardWrite<'a> {
    Text(&'a str),
    Image { png: &'a [u8], dib: &'a [u8] },
}

/// Event-driven Win32 clipboard listener backed by a message-only window.
pub struct ClipboardListener {
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl ClipboardListener {
    /// # Errors
    ///
    /// Returns an error when the listener window or Win32 clipboard listener
    /// cannot be created.
    pub fn start<F>(handler: F) -> Result<Self, String>
    where
        F: Fn(ClipboardCapture) + Send + 'static,
    {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize, String>>(1);

        let thread = thread::Builder::new()
            .name("eskaisrun-clipboard-listener".to_owned())
            .spawn(move || listen(&handler, &ready_tx))
            .map_err(|error| error.to_string())?;

        match ready_rx.recv() {
            Ok(Ok(hwnd)) => Ok(Self { hwnd, thread: Some(thread) }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(error) => {
                let _ = thread.join();
                Err(error.to_string())
            }
        }
    }
}

/// Body of the listener thread: report the window through `ready`, then every copy.
fn listen(handler: &impl Fn(ClipboardCapture), ready: &mpsc::SyncSender<Result<isize, String>>) {
    // SAFETY: the class and title are null-terminated literals; the rest may be null.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            w!("STATIC"),
            w!("EskaisRunClipboardListener"),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        )
    };
    if hwnd.is_null() {
        let _ = ready.send(Err(last_os_error("CreateWindowExW")));
        return;
    }

    // SAFETY: `hwnd` was created above by this thread.
    if unsafe { AddClipboardFormatListener(hwnd) } == 0 {
        let error = last_os_error("AddClipboardFormatListener");
        // SAFETY: as above, and it is not used again.
        let _ = unsafe { DestroyWindow(hwnd) };
        let _ = ready.send(Err(error));
        return;
    }

    let _ = ready.send(Ok(address(hwnd)));

    let mut message = MSG::default();
    loop {
        // SAFETY: `message` is a live local and `hwnd` belongs to this thread.
        let result =
            unsafe { GetMessageW(&raw mut message, hwnd, WM_CLIPBOARDUPDATE, WM_CLIPBOARDUPDATE) };
        if result <= 0 || message.lParam == LISTENER_SHUTDOWN {
            break;
        }

        match capture_clipboard() {
            Ok(Some(capture)) => handler(capture),
            Ok(None) => {}
            Err(error) => eprintln!("[clipboard] {error}"),
        }
    }

    // SAFETY: `hwnd` belongs to this thread and is not used again.
    unsafe {
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = DestroyWindow(hwnd);
    }
}

impl Drop for ClipboardListener {
    fn drop(&mut self) {
        // SAFETY: posting to a window that is already gone only fails.
        unsafe {
            let _ = PostMessageW(pointer(self.hwnd), WM_CLIPBOARDUPDATE, 0, LISTENER_SHUTDOWN);
        }

        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Whether the clipboard owner allows history tools to record its content.
///
/// Password managers mark secrets with these formats; see "Cloud Clipboard and
/// Clipboard History Formats" in the Windows documentation. `format` returns `None`
/// when a format is absent and its `DWORD` value (zero when unreadable) otherwise.
fn may_record(format: impl Fn(&str) -> Option<u32>) -> bool {
    format(OWN_WRITE_FORMAT).is_none()
        && format("ExcludeClipboardContentFromMonitorProcessing").is_none()
        && format("Clipboard Viewer Ignore").is_none()
        && format("CanIncludeInClipboardHistory") != Some(0)
}

/// Read what was just copied, preferring text over images.
///
/// Returns `None` when there is nothing to record or its owner asked not to.
///
/// # Errors
///
/// Returns an error when Windows does not hand over the clipboard data.
fn capture_clipboard() -> Result<Option<ClipboardCapture>, String> {
    let source_app = source_application();
    let _clipboard = ClipboardOpenGuard::open()?;

    let allowed = may_record(|name| {
        let format = register_format(name);
        if !is_available(format) {
            return None;
        }
        let value = read_block(format, 4).ok().and_then(|bytes| <[u8; 4]>::try_from(bytes).ok());
        Some(value.map_or(0, u32::from_le_bytes))
    });
    if !allowed {
        return Ok(None);
    }

    let png = register_format("PNG");
    let content = if is_available(CF_UNICODETEXT) {
        ClipboardContent::Text(read_text()?)
    } else if is_available(png) {
        ClipboardContent::Png(read_block(png, MAX_BITMAP_BYTES)?)
    } else if is_available(CF_DIB) {
        ClipboardContent::Dib(read_block(CF_DIB, MAX_BITMAP_BYTES)?)
    } else {
        return Ok(None);
    };
    Ok(Some(ClipboardCapture { content, source_app }))
}

/// The text of the open clipboard.
fn read_text() -> Result<String, String> {
    let bytes = read_block(CF_UNICODETEXT, usize::MAX)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .collect();
    Ok(String::from_utf16_lossy(&units))
}

/// The text to paste, if there is one.
pub(super) fn clipboard_text() -> Option<String> {
    let _clipboard = ClipboardOpenGuard::open().ok()?;
    is_available(CF_UNICODETEXT).then(read_text)?.ok()
}

fn is_available(format: u32) -> bool {
    // SAFETY: it takes a plain number.
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}

fn register_format(name: &str) -> u32 {
    let name = wide(name);
    // SAFETY: `name` is null-terminated and outlives the call.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// Copy at most `limit` bytes of a clipboard format. The clipboard must be open.
fn read_block(format: u32, limit: usize) -> Result<Vec<u8>, String> {
    // SAFETY: the clipboard is open, so the block stays valid while it is locked,
    // and no more than its own size is read.
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return Err(last_os_error("GetClipboardData"));
        }
        let pointer = GlobalLock(handle);
        if pointer.is_null() {
            return Err(last_os_error("GlobalLock"));
        }
        let length = GlobalSize(handle).min(limit);
        let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), length).to_vec();
        let _ = GlobalUnlock(handle);
        Ok(bytes)
    }
}

/// Replace the clipboard content, marked so the listener ignores it.
///
/// # Errors
///
/// Returns an error when Windows cannot replace the clipboard data.
pub fn write_clipboard(content: ClipboardWrite<'_>) -> Result<(), String> {
    let _clipboard = ClipboardOpenGuard::open()?;
    // SAFETY: the guard above holds the clipboard open.
    if unsafe { EmptyClipboard() } == 0 {
        return Err(last_os_error("EmptyClipboard"));
    }

    set_block(register_format(OWN_WRITE_FORMAT), &[1])?;
    match content {
        ClipboardWrite::Text(text) => {
            let bytes: Vec<u8> =
                text.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
            set_block(CF_UNICODETEXT, &bytes)
        }
        ClipboardWrite::Image { png, dib } => {
            set_block(register_format("PNG"), png)?;
            set_block(CF_DIB, dib)
        }
    }
}

/// Hand a copy of `bytes` to the open clipboard.
fn set_block(format: u32, bytes: &[u8]) -> Result<(), String> {
    // SAFETY: the block is as long as `bytes` and is written while locked. It is
    // freed here only if the clipboard did not take ownership of it.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if memory.is_null() {
            return Err(last_os_error("GlobalAlloc"));
        }
        let pointer = GlobalLock(memory);
        if pointer.is_null() {
            let error = last_os_error("GlobalLock");
            let _ = GlobalFree(memory);
            return Err(error);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(memory);

        if SetClipboardData(format, memory).is_null() {
            let error = last_os_error("SetClipboardData");
            let _ = GlobalFree(memory);
            return Err(error);
        }
    }
    Ok(())
}

struct ClipboardOpenGuard;

impl ClipboardOpenGuard {
    /// Another application may hold the clipboard for a moment, so try a few times.
    fn open() -> Result<Self, String> {
        for attempt in 1.. {
            // SAFETY: a null window means the current task owns the clipboard.
            if unsafe { OpenClipboard(null_mut()) } != 0 {
                break;
            }
            if attempt == OPEN_ATTEMPTS {
                return Err(last_os_error("OpenClipboard"));
            }
            thread::sleep(RETRY_DELAY);
        }
        Ok(Self)
    }
}

impl Drop for ClipboardOpenGuard {
    fn drop(&mut self) {
        // SAFETY: this guard only exists while the clipboard is open.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// Display name of the application that owns the clipboard, else the foreground one.
fn source_application() -> Option<String> {
    // SAFETY: it takes no arguments and null is handled.
    let mut window = unsafe { GetClipboardOwner() };
    if window.is_null() {
        // SAFETY: as above.
        window = unsafe { GetForegroundWindow() };
    }
    let path = process_path(window)?;
    file_description(&wide(&path)).or_else(|| {
        let name = path.rsplit('\\').next()?;
        Some(name.strip_suffix(".exe").unwrap_or(name).to_owned())
    })
}

fn process_path(window: HWND) -> Option<String> {
    if window.is_null() {
        return None;
    }
    // SAFETY: the out pointers are live locals, `length` is the size of `buffer`,
    // and the process handle is closed once.
    unsafe {
        let mut process_id = 0;
        GetWindowThreadProcessId(window, &raw mut process_id);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id);
        if process.is_null() {
            return None;
        }
        let mut buffer = [0_u16; 1024];
        let mut length = u32::try_from(buffer.len()).unwrap_or(0);
        let found =
            QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &raw mut length) != 0;
        let _ = CloseHandle(process);
        let path = buffer.get(..usize::try_from(length).ok()?)?;
        found.then(|| String::from_utf16_lossy(path))
    }
}

/// `FileDescription` from a program's version resource, such as "Google Chrome".
fn file_description(path: &[u16]) -> Option<String> {
    // SAFETY: `path` is null-terminated and `data` is as long as Windows asked for.
    // The values found point into `data`, which outlives them, with the lengths
    // that `VerQueryValueW` reports, and are read without assuming alignment.
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        if size == 0 {
            return None;
        }
        let mut data = vec![0_u8; usize::try_from(size).ok()?];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let query = |name: &str| -> Option<(*const c_void, usize)> {
            let name = wide(name);
            let mut value: *mut c_void = null_mut();
            let mut length = 0_u32;
            let found = VerQueryValueW(
                data.as_ptr().cast(),
                name.as_ptr(),
                &raw mut value,
                &raw mut length,
            ) != 0;
            (found && !value.is_null() && length > 0)
                .then_some((value.cast_const(), usize::try_from(length).unwrap_or(0)))
        };
        let (translation, length) = query("\\VarFileInfo\\Translation")?;
        if length < 4 {
            return None;
        }
        let language = translation.cast::<u16>().read_unaligned();
        let code_page = translation.cast::<u16>().add(1).read_unaligned();
        let (text, length) =
            query(&format!("\\StringFileInfo\\{language:04x}{code_page:04x}\\FileDescription"))?;
        let units: Vec<u16> =
            (0..length).map(|index| text.cast::<u16>().add(index).read_unaligned()).collect();
        let text = String::from_utf16_lossy(&units);
        let text = text.trim_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// Give the previous application its focus back and send it `Ctrl+V`.
///
/// Waits until `launcher` is hidden, otherwise the keys would land in it.
///
/// # Errors
///
/// Returns an error when the application does not come to the front or Windows
/// cannot synthesize the full paste key sequence.
pub fn restore_foreground_and_paste(launcher: isize, target: isize) -> Result<(), String> {
    let (launcher, target): (HWND, HWND) = (pointer(launcher), pointer(target));
    // SAFETY: it accepts any handle, stale ones included.
    if !wait_until(|| unsafe { IsWindowVisible(launcher) } == 0) {
        return Err("The launcher did not close in time".to_owned());
    }
    // SAFETY: these calls accept any handle and only fail on a stale one.
    unsafe {
        // Restoring a maximized window would shrink it, so only undo a minimize.
        if IsIconic(target) != 0 {
            ShowWindow(target, SW_RESTORE);
        }
        let _ = SetForegroundWindow(target);
    }
    // SAFETY: it takes no arguments.
    if !wait_until(|| unsafe { GetForegroundWindow() } == target) {
        return Err("The previous application did not take focus".to_owned());
    }
    // The application still has to move its own keyboard focus.
    thread::sleep(Duration::from_millis(20));
    send_ctrl_v()
}

pub(super) fn wait_until(condition: impl Fn() -> bool) -> bool {
    for _ in 0..50 {
        if condition() {
            return true;
        }
        thread::sleep(RETRY_DELAY);
    }
    condition()
}

fn send_ctrl_v() -> Result<(), String> {
    let inputs = [
        keyboard_input(VK_CONTROL, 0),
        keyboard_input(VK_V, 0),
        keyboard_input(VK_V, KEYEVENTF_KEYUP),
        keyboard_input(VK_CONTROL, KEYEVENTF_KEYUP),
    ];

    // SAFETY: `inputs` is live and the count and size passed are its own.
    let sent = unsafe {
        SendInput(
            u32::try_from(inputs.len()).unwrap_or(u32::MAX),
            inputs.as_ptr(),
            i32::try_from(size_of::<INPUT>()).unwrap_or(i32::MAX),
        )
    };

    if usize::try_from(sent) == Ok(inputs.len()) { Ok(()) } else { Err(last_os_error("SendInput")) }
}

const fn keyboard_input(key: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: key, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recordable(formats: &[(&str, u32)]) -> bool {
        may_record(|name| {
            formats.iter().find(|(format, _)| *format == name).map(|(_, value)| *value)
        })
    }

    #[test]
    fn secrets_marked_by_password_managers_are_not_recorded() {
        assert!(recordable(&[]));
        assert!(!recordable(&[("ExcludeClipboardContentFromMonitorProcessing", 0)]));
        assert!(!recordable(&[("ExcludeClipboardContentFromMonitorProcessing", 1)]));
        assert!(!recordable(&[("Clipboard Viewer Ignore", 1)]));
        assert!(!recordable(&[("CanIncludeInClipboardHistory", 0)]));
        assert!(recordable(&[("CanIncludeInClipboardHistory", 1)]));
        assert!(recordable(&[("CanUploadToCloudClipboard", 0)]));
    }

    #[test]
    fn own_writes_are_not_recorded_again() {
        assert!(!recordable(&[(OWN_WRITE_FORMAT, 1)]));
    }

    #[test]
    fn program_names_come_from_their_version_resource() {
        let path: Vec<u16> =
            "C:\\Windows\\explorer.exe".encode_utf16().chain(std::iter::once(0)).collect();
        assert!(file_description(&path).is_some());
        assert_eq!(file_description(&[0]), None);
    }

    #[test]
    fn clipboard_listener_can_start_and_stop_without_polling() -> Result<(), String> {
        let listener = ClipboardListener::start(|_| {})?;
        drop(listener);
        Ok(())
    }
}
