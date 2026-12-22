//! Copies HDR screens with Direct3D, in a process of its own.
//!
//! Direct3D and the graphics driver would stay in the memory of the launcher, some 30 MB, long
//! after the capture. The process that loads them copies the screens, says so, waits to know which
//! part was selected, answers with it and ends. It also ends when nobody asks.

use std::{
    ffi::{CStr, c_void},
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL},
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext,
                ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_MODE_ROTATION_IDENTITY},
                DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput5,
                IDXGIOutputDuplication, IDXGIResource,
            },
        },
    },
    core::{GUID, HRESULT, Interface},
};
use windows_sys::Win32::{
    Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
        DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    },
    System::{
        LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        Threading::CREATE_NO_WINDOW,
    },
    UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
};

use super::{
    super::{last_os_error, wide},
    canvas::Rect,
    highlights::Frame,
};

/// Tells the program to copy the HDR screens and answer about them through its input and output.
pub const HDR_ARGUMENT: &str = "--copy-hdr-screens";
/// A capture that is ready does not wait longer than this for the second copy.
const PATIENCE: Duration = Duration::from_millis(800);
/// What the process says once the screens are copied.
const READY: u8 = 1;

/// The second copy of the screens, on its way.
pub(super) struct HdrCopy {
    /// Closed when there is nothing to wait for.
    ready: Receiver<()>,
    is_ready: bool,
    selection: Sender<Rect>,
    answer: Receiver<Vec<Frame>>,
}

impl HdrCopy {
    /// Copy the HDR screens, if any.
    pub(super) fn start() -> Self {
        let (say_ready, ready) = mpsc::channel();
        let (selection, selected) = mpsc::channel();
        let (send, answer) = mpsc::channel();
        if !hdr_screens().is_empty() {
            let _ = thread::Builder::new().name("eskaisrun-hdr".to_owned()).spawn(move || {
                match ask(say_ready, &selected) {
                    // The capture may not be waiting any more.
                    Ok(frames) => drop(send.send(frames)),
                    Err(error) => eprintln!("[capture] HDR copy unavailable: {error}"),
                }
            });
        }
        Self { ready, is_ready: false, selection, answer }
    }

    /// Whether the screens are copied, so this program may cover them.
    pub(super) fn is_done(&mut self) -> bool {
        self.is_ready |= self.ready.try_recv() != Err(TryRecvError::Empty);
        self.is_ready
    }

    /// What the HDR screens showed in `part`.
    pub(super) fn frames(&self, part: Rect) -> Vec<Frame> {
        // Both fail at once without HDR screens.
        let _ = self.selection.send(part);
        self.answer.recv_timeout(PATIENCE).unwrap_or_default()
    }
}

/// Start the process, tell when it has copied the screens, and get the selected part from it.
fn ask(say_ready: Sender<()>, selected: &Receiver<Rect>) -> Result<Vec<Frame>, String> {
    let text = |error: io::Error| error.to_string();
    let mut process = Command::new(std::env::current_exe().map_err(text)?)
        .arg(HDR_ARGUMENT)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(text)?;
    let mut answer = Vec::new();
    if let (Some(mut input), Some(mut output)) = (process.stdin.take(), process.stdout.take()) {
        let copied = output.read_exact(&mut [0]);
        drop(say_ready);
        // Closing the input without a selection tells the process that the capture was cancelled.
        if copied.is_ok()
            && let Ok(part) = selected.recv()
        {
            for field in [part.left, part.top, part.width(), part.height()] {
                input.write_all(&field.to_le_bytes()).map_err(text)?;
            }
            drop(input);
            output.read_to_end(&mut answer).map_err(text)?;
        }
    }
    process.wait().map_err(text)?;
    Ok(parsed(&answer))
}

fn parsed(mut answer: &[u8]) -> Vec<Frame> {
    let mut frames = Vec::new();
    while let Some((frame, rest)) = first_frame(answer) {
        frames.push(frame);
        answer = rest;
    }
    frames
}

fn first_frame(answer: &[u8]) -> Option<(Frame, &[u8])> {
    let (area, rest) = rect(answer).filter(|(area, _)| !area.is_empty())?;
    let (white, rest) = rest.split_first_chunk::<4>()?;
    let white = u32::from_le_bytes(*white);
    let size = usize::try_from(i64::from(area.width()) * i64::from(area.height()) * 8).ok()?;
    let (pixels, rest) = rest.split_at_checked(size)?;
    Some((Frame { area, white, pixels: pixels.to_vec() }, rest))
}

fn rect(bytes: &[u8]) -> Option<(Rect, &[u8])> {
    let (fields, rest) = bytes.split_first_chunk::<16>()?;
    let mut fields = fields.as_chunks::<4>().0.iter().map(|field| i32::from_le_bytes(*field));
    let area = Rect::sized(fields.next()?, fields.next()?, fields.next()?, fields.next()?);
    Some((area, rest))
}

/// The other side of [`HdrCopy`]: copy the HDR screens, read which part is wanted, and write it.
///
/// # Errors
/// Returns an error when Direct3D cannot copy a screen, or the capture ended without asking.
pub fn copy_hdr_screens(mut input: impl Read, mut output: impl Write) -> Result<(), String> {
    let text = |error: io::Error| error.to_string();
    // SAFETY: it takes a constant. Without it, scaled screens would report smaller sizes.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mut frames = Vec::new();
    for (adapter, screen, area, white) in
        outputs(&hdr_screens()).map_err(|error| error.to_string())?
    {
        let pixels = copy_screen(&adapter, &screen, area).map_err(|error| error.to_string())?;
        frames.push(Frame { area, white, pixels });
    }
    output.write_all(&[READY]).and_then(|()| output.flush()).map_err(text)?;

    let mut request = [0; 16];
    input.read_exact(&mut request).map_err(text)?;
    let (part, _) = rect(&request).ok_or("There is no selection")?;
    for frame in &frames {
        write_part(frame, part, &mut output).map_err(text)?;
    }
    output.flush().map_err(text)
}

fn write_part(frame: &Frame, part: Rect, output: &mut impl Write) -> io::Result<()> {
    let part = part.intersection(frame.area);
    let (Ok(width), Ok(top), Ok(rows), Ok(left), Ok(columns)) = (
        usize::try_from(frame.area.width()),
        usize::try_from(part.top - frame.area.top),
        usize::try_from(part.height()),
        usize::try_from(part.left - frame.area.left),
        usize::try_from(part.width()),
    ) else {
        return Ok(());
    };
    if part.is_empty() {
        return Ok(());
    }
    for field in [part.left, part.top, part.width(), part.height()] {
        output.write_all(&field.to_le_bytes())?;
    }
    output.write_all(&frame.white.to_le_bytes())?;
    for line in frame.pixels.chunks_exact(width * 8).skip(top).take(rows) {
        output.write_all(line.get(left * 8..(left + columns) * 8).unwrap_or_default())?;
    }
    Ok(())
}

/// A screen that is showing HDR now.
struct HdrScreen {
    /// Its name for Windows, with zeros at the end.
    device: [u16; 32],
    white: u32,
}

fn hdr_screens() -> Vec<HdrScreen> {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: both are live locals.
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &raw mut paths, &raw mut modes) }
        != 0
    {
        return Vec::new();
    }
    let sized = |size: u32| usize::try_from(size).unwrap_or(0);
    let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); sized(paths)];
    let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); sized(modes)];
    // SAFETY: the lists are as long as their counts say.
    let queried = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &raw mut paths,
            path_list.as_mut_ptr(),
            &raw mut modes,
            mode_list.as_mut_ptr(),
            null_mut(),
        )
    };
    if queried != 0 {
        return Vec::new();
    }
    path_list.truncate(sized(paths));
    path_list.iter().filter_map(hdr_screen).collect()
}

fn hdr_screen(path: &DISPLAYCONFIG_PATH_INFO) -> Option<HdrScreen> {
    const ENABLED: u32 = 2;
    /// Automatic colour management: the screen itself ends in white, so nothing is lost.
    const ONLY_MANAGED: u32 = 4;
    let header = |kind, size: usize, of_source: bool| DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: u32::try_from(size).unwrap_or(0),
        adapterId: if of_source { path.sourceInfo.adapterId } else { path.targetInfo.adapterId },
        id: if of_source { path.sourceInfo.id } else { path.targetInfo.id },
    };
    let mut colors = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(),
            false,
        ),
        ..Default::default()
    };
    let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(),
            false,
        ),
        ..Default::default()
    };
    let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
            true,
        ),
        ..Default::default()
    };
    // SAFETY: each header says which structure it starts and how long it is, and every field of
    // them is a plain number.
    unsafe {
        if DisplayConfigGetDeviceInfo(&raw mut colors.header) != 0
            || colors.Anonymous.value & (ENABLED | ONLY_MANAGED) != ENABLED
            || DisplayConfigGetDeviceInfo(&raw mut name.header) != 0
        {
            return None;
        }
        let known = DisplayConfigGetDeviceInfo(&raw mut white.header) == 0;
        let white = if known && white.SDRWhiteLevel > 0 { white.SDRWhiteLevel } else { 1_000 };
        Some(HdrScreen { device: name.viewGdiDeviceName, white })
    }
}

type Output = (IDXGIAdapter1, IDXGIOutput5, Rect, u32);

/// The Direct3D side of the `screens`. Rotated ones are left out: their copies come unrotated.
fn outputs(screens: &[HdrScreen]) -> windows::core::Result<Vec<Output>> {
    type CreateFactory = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
    let mut found = Vec::new();
    // SAFETY: the function has this signature since Windows 7, and the interface asked for is the
    // one the pointer is read as. Everything else is a call on a live interface.
    unsafe {
        let create: CreateFactory =
            std::mem::transmute(system_function("dxgi.dll", c"CreateDXGIFactory1")?);
        let mut factory = null_mut();
        create(&IDXGIFactory1::IID, &raw mut factory).ok()?;
        let factory = IDXGIFactory1::from_raw(factory);
        for adapter in (0..).map_while(|index| factory.EnumAdapters1(index).ok()) {
            for output in (0..).map_while(|index| adapter.EnumOutputs(index).ok()) {
                let about = output.GetDesc()?;
                let area = about.DesktopCoordinates;
                let area =
                    Rect { left: area.left, top: area.top, right: area.right, bottom: area.bottom };
                let screen = screens.iter().find(|screen| screen.device == about.DeviceName);
                if let Some(screen) = screen
                    && about.Rotation == DXGI_MODE_ROTATION_IDENTITY
                {
                    found.push((adapter.clone(), output.cast()?, area, screen.white));
                }
            }
        }
    }
    Ok(found)
}

/// A function of a system library, loaded now so the launcher never carries it.
fn system_function(
    library: &str,
    name: &CStr,
) -> windows::core::Result<unsafe extern "system" fn() -> isize> {
    let failed = |operation| windows::core::Error::new(E_FAIL, last_os_error(operation));
    // SAFETY: the names end in zero, and only the system folder is searched.
    unsafe {
        let library =
            LoadLibraryExW(wide(library).as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if library.is_null() {
            return Err(failed("LoadLibraryExW"));
        }
        GetProcAddress(library, name.as_ptr().cast()).ok_or_else(|| failed("GetProcAddress"))
    }
}

/// The light of every pixel of a screen, as `R16G16B16A16_FLOAT`.
fn copy_screen(
    adapter: &IDXGIAdapter1,
    screen: &IDXGIOutput5,
    area: Rect,
) -> windows::core::Result<Vec<u8>> {
    /// `D3D11CreateDevice`, whose last arguments are the device, its level and its context.
    type CreateDevice = unsafe extern "system" fn(
        *mut c_void,
        D3D_DRIVER_TYPE,
        HMODULE,
        u32,
        *const D3D_FEATURE_LEVEL,
        u32,
        u32,
        *mut Option<ID3D11Device>,
        *mut D3D_FEATURE_LEVEL,
        *mut Option<ID3D11DeviceContext>,
    ) -> HRESULT;

    let (mut device, mut context) = (None::<ID3D11Device>, None::<ID3D11DeviceContext>);
    // SAFETY: the function has the signature of the headers, and every pointer is to a live local
    // or a live interface.
    unsafe {
        let create: CreateDevice =
            std::mem::transmute(system_function("d3d11.dll", c"D3D11CreateDevice")?);
        create(
            Interface::as_raw(adapter),
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            0,
            null(),
            0,
            D3D11_SDK_VERSION,
            &raw mut device,
            null_mut(),
            &raw mut context,
        )
        .ok()?;
    }
    let (device, context) = (device.ok_or(E_FAIL)?, context.ok_or(E_FAIL)?);
    // SAFETY: calls on live interfaces with live locals. The mapped rows stay valid until they are
    // unmapped, and each is at least as long as eight bytes per pixel.
    unsafe {
        let copies = screen.DuplicateOutput1(&device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT])?;
        let frame: ID3D11Texture2D = first_image(&copies)?.cast()?;
        let mut about = D3D11_TEXTURE2D_DESC::default();
        frame.GetDesc(&raw mut about);
        let (Ok(width), Ok(height)) = (u32::try_from(area.width()), u32::try_from(area.height()))
        else {
            return Err(E_FAIL.into());
        };
        if (about.Width, about.Height, about.Format)
            != (width, height, DXGI_FORMAT_R16G16B16A16_FLOAT)
        {
            return Err(E_FAIL.into());
        }
        about.Usage = D3D11_USAGE_STAGING;
        about.BindFlags = 0;
        about.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0.cast_unsigned();
        about.MiscFlags = 0;
        let mut readable = None;
        device.CreateTexture2D(&raw const about, None, Some(&raw mut readable))?;
        let readable = readable.ok_or(E_FAIL)?;
        context.CopyResource(&readable, &frame);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&readable, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))?;
        let size = |value: u32| usize::try_from(value).unwrap_or(0);
        let mut pixels = Vec::with_capacity(size(width) * size(height) * 8);
        for row in 0..size(height) {
            let start = mapped.pData.cast::<u8>().add(row * size(mapped.RowPitch));
            pixels.extend_from_slice(std::slice::from_raw_parts(start, size(width) * 8));
        }
        context.Unmap(&readable, 0);
        Ok(pixels)
    }
}

/// The first answers can come before there is an image.
fn first_image(copies: &IDXGIOutputDuplication) -> windows::core::Result<IDXGIResource> {
    let mut last = windows::core::Error::from(E_FAIL);
    for _ in 0..5 {
        let mut about = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut image = None;
        // SAFETY: both are live locals, and each image is released before asking for another.
        unsafe {
            match copies.AcquireNextFrame(100, &raw mut about, &raw mut image) {
                Ok(()) if about.LastPresentTime != 0 => return image.ok_or_else(|| E_FAIL.into()),
                Ok(()) => copies.ReleaseFrame()?,
                Err(error) => last = error,
            }
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_selected_part_is_sent() {
        let area = Rect::sized(-2, 0, 4, 3);
        let pixels = (0..12_u8).flat_map(|pixel| [pixel; 8]).collect();
        let frame = Frame { area, white: 2_000, pixels };
        let mut answer = Vec::new();
        write_part(&frame, Rect::sized(0, 1, 50, 50), &mut answer).unwrap();
        write_part(&frame, Rect::sized(2, 0, 50, 50), &mut answer).unwrap();
        let pixels = [6_u8, 7, 10, 11].iter().flat_map(|pixel| [*pixel; 8]).collect();
        assert_eq!(
            parsed(&answer),
            [Frame { area: Rect::sized(0, 1, 2, 2), white: 2_000, pixels }]
        );
    }

    #[test]
    fn answers_are_read_back_and_broken_ones_ignored() {
        let mut answer = Vec::new();
        for (left, fill) in [(-3_i32, 1_u8), (7, 2)] {
            for field in [left, -1, 2, 1, 1_500] {
                answer.extend(field.to_le_bytes());
            }
            answer.extend([fill; 16]);
        }
        let frames = parsed(&answer);
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[0],
            Frame { area: Rect::sized(-3, -1, 2, 1), white: 1_500, pixels: vec![1; 16] }
        );
        assert_eq!(parsed(&answer[..answer.len() - 1]).len(), 1);
        assert_eq!(parsed(&[]), Vec::new());
        assert_eq!(parsed(&[0xff; 40]), Vec::new());
    }

    #[test]
    fn asking_which_screens_are_hdr_is_safe_anywhere() {
        for screen in hdr_screens() {
            assert!(screen.white >= 1_000);
            assert!(screen.device.contains(&0));
        }
    }
}
