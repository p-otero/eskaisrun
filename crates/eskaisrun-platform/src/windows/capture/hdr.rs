//! Copies HDR screens with Direct3D, in a process of its own.
//!
//! Direct3D and the graphics driver would stay in the memory of the launcher, some 30 MB, long
//! after the capture. The process that loads them ends with its answer.

use std::{
    ffi::{CStr, c_void},
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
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
    highlights::{Frame, has_highlights},
};

/// Tells the program to copy the HDR screens, write them to its output and end.
pub const HDR_ARGUMENT: &str = "--copy-hdr-screens";
/// A capture that is ready does not wait longer than this for the second copy.
const PATIENCE: Duration = Duration::from_millis(800);
const HEADER: usize = 5;

/// The second copy of the screens, on its way.
pub(super) struct HdrCopy {
    answer: Receiver<Vec<Frame>>,
    frames: Option<Vec<Frame>>,
}

impl HdrCopy {
    /// Copy the HDR screens, if any.
    pub(super) fn start() -> Self {
        let (sender, answer) = mpsc::channel();
        if hdr_screens().is_empty() {
            return Self { answer, frames: Some(Vec::new()) };
        }
        let _ = thread::Builder::new().name("eskaisrun-hdr".to_owned()).spawn(move || {
            let frames = copied().unwrap_or_else(|error| {
                eprintln!("[capture] HDR copy unavailable: {error}");
                Vec::new()
            });
            let _ = sender.send(frames);
        });
        Self { answer, frames: None }
    }

    /// Whether the screens are copied, so this program may cover them.
    pub(super) fn is_done(&mut self) -> bool {
        self.wait(Duration::ZERO);
        self.frames.is_some()
    }

    pub(super) fn frames(&mut self) -> &[Frame] {
        self.wait(PATIENCE);
        self.frames.as_deref().unwrap_or_default()
    }

    fn wait(&mut self, patience: Duration) {
        if self.frames.is_none() {
            self.frames = match self.answer.recv_timeout(patience) {
                Ok(frames) => Some(frames),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Vec::new()),
            };
        }
    }
}

fn copied() -> Result<Vec<Frame>, String> {
    let text = |error: io::Error| error.to_string();
    let mut process = Command::new(std::env::current_exe().map_err(text)?)
        .arg(HDR_ARGUMENT)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(text)?;
    let mut answer = Vec::new();
    let read = process.stdout.take().map(|mut output| output.read_to_end(&mut answer));
    process.wait().map_err(text)?;
    read.transpose().map_err(text)?;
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
    let (header, rest) = answer.split_at_checked(HEADER * 4)?;
    let mut fields = header.as_chunks::<4>().0.iter().map(|field| i32::from_le_bytes(*field));
    let area = Rect::sized(fields.next()?, fields.next()?, fields.next()?, fields.next()?);
    let white = u32::try_from(fields.next()?).ok()?;
    let size = usize::try_from(i64::from(area.width()) * i64::from(area.height()) * 8).ok()?;
    let (pixels, rest) = rest.split_at_checked(size)?;
    Some((Frame { area, white, pixels: pixels.to_vec() }, rest))
}

/// Write to `output` the screens that show something brighter than white.
///
/// # Errors
/// Returns an error when Direct3D cannot copy any screen, or nobody reads the answer.
pub fn copy_hdr_screens(mut output: impl Write) -> Result<(), String> {
    // SAFETY: it takes a constant. Without it, scaled screens would report smaller sizes.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let screens = hdr_screens();
    if screens.is_empty() {
        return Ok(());
    }
    let mut result = Ok(());
    for (adapter, screen, area, white) in outputs(&screens).map_err(|error| error.to_string())? {
        match copy_screen(&adapter, &screen, area) {
            Ok(pixels) if has_highlights(&pixels, white) => {
                let white = i32::try_from(white).unwrap_or(1_000);
                for field in [area.left, area.top, area.width(), area.height(), white] {
                    output.write_all(&field.to_le_bytes()).map_err(|error| error.to_string())?;
                }
                output.write_all(&pixels).map_err(|error| error.to_string())?;
            }
            Ok(_) => {}
            Err(error) => result = Err(error.to_string()),
        }
    }
    result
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
