//! Windows Shell application discovery, activation and icon extraction.
//!
//! Discovery walks the Shell `AppsFolder` namespace, which is the same source Explorer uses.
//! It covers both classic Win32 registrations and packaged / Microsoft Store applications, and
//! it does not crawl arbitrary executables on disk.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    ptr,
};

use windows::{
    Win32::{
        Foundation::{PROPERTYKEY, SIZE},
        Graphics::{
            Gdi::{HBITMAP, HGDIOBJ, HPALETTE},
            Imaging::{
                CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
                IWICBitmapFrameEncode, IWICBitmapSource, IWICImagingFactory, IWICPalette,
                WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeMedianCut,
                WICBitmapUsePremultipliedAlpha,
            },
        },
        System::Com::StructuredStorage::IPropertyBag2,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, IPersistFile, IStream, STGM_READ, STREAM_SEEK_SET,
        },
        UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName,
        UI::Shell::{
            BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_CommonStartMenu, FOLDERID_StartMenu,
            IEnumShellItems, IShellItem, IShellItem2, IShellItemImageFactory, IShellLinkW,
            KF_FLAG_DEFAULT, SHCreateMemStream, SHELLEXECUTEINFOW, SHGetKnownFolderItem,
            SHGetKnownFolderPath, SIGDN_NORMALDISPLAY, SIIGBF_ICONONLY, ShellExecuteExW, ShellLink,
        },
        UI::WindowsAndMessaging::SW_SHOWNORMAL,
    },
    core::{HSTRING, Interface as _, PCWSTR, PWSTR, Result as WinResult},
};

const ICON_SIZE: i32 = 32;
const SEE_MASK_NOASYNC: u32 = 0x0000_0100;
const SEE_MASK_FLAG_NO_UI: u32 = 0x0000_0400;
const PROPERTY_APP_USER_MODEL_ID: &str = "System.AppUserModel.ID";
const PROPERTY_LINK_TARGET: &str = "System.Link.TargetParsingPath";
const PROPERTY_LINK_ARGUMENTS: &str = "System.Link.Arguments";
const PROPERTY_ITEM_URL: &str = "System.ItemUrl";
const MAX_ENUMERATION_BATCH: usize = 32;

/// How Windows exposes an application in `AppsFolder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationKind {
    /// Classic Win32 registration, optionally with an executable path.
    ClassicWin32,
    /// Packaged / Microsoft Store application.
    Packaged,
}

/// How to activate an application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplicationTarget {
    /// Packaged identity activated through `shell:AppsFolder\{id}`.
    Aumid(String),
    /// Classic executable path.
    Executable(String),
}

/// One application discovered through the Shell applications namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApplication {
    /// Stable identity that survives normal index refreshes.
    pub item_id: String,
    pub name: String,
    pub subtitle: Option<String>,
    pub kind: ApplicationKind,
    pub target: ApplicationTarget,
    pub executable_path: Option<String>,
    /// Command line arguments exposed by the Shell shortcut, when present.
    pub arguments: Option<String>,
    /// Working directory exposed by the Shell shortcut, when present.
    pub working_directory: Option<String>,
}

/// Icon extraction request for one application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconRequest {
    pub item_id: String,
    pub target: ApplicationTarget,
}

/// PNG icon bytes extracted for one application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconResponse {
    pub item_id: String,
    pub png: Vec<u8>,
}

struct ShellApplication {
    item: IShellItem,
    item_id: String,
    name: String,
    subtitle: Option<String>,
    kind: ApplicationKind,
    target: ApplicationTarget,
    executable_path: Option<String>,
    arguments: Option<String>,
    working_directory: Option<String>,
}

impl ShellApplication {
    fn installed(&self) -> InstalledApplication {
        InstalledApplication {
            item_id: self.item_id.clone(),
            name: self.name.clone(),
            subtitle: self.subtitle.clone(),
            kind: self.kind,
            target: self.target.clone(),
            executable_path: self.executable_path.clone(),
            arguments: self.arguments.clone(),
            working_directory: self.working_directory.clone(),
        }
    }
}

/// Enumerate applications from the Shell applications namespace.
///
/// # Errors
/// Returns an error when COM or the Shell applications namespace cannot be enumerated.
pub fn discover_installed_applications() -> Result<Vec<InstalledApplication>, String> {
    let _apartment = ComApartment::enter()?;
    let applications = enumerate_shell_applications()?;
    Ok(applications.iter().map(ShellApplication::installed).collect())
}

/// Extract real Shell icons for the requested applications.
///
/// Convenience wrapper that resolves the namespace once and drops it afterwards;
/// long-running workers should keep an [`ApplicationIconResolver`] instead.
///
/// # Errors
/// Returns an error when COM or the Shell applications namespace cannot be enumerated.
pub fn extract_application_icons(requests: &[IconRequest]) -> Result<Vec<IconResponse>, String> {
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    ApplicationIconResolver::resolve()?.extract_icons(requests)
}

/// Reusable Shell icon resolver.
///
/// Keeps the `AppsFolder` enumeration and the COM apartment alive so successive
/// icon batches do not walk the Shell namespace again. Create and drop it on the
/// same thread; rebuild it when the application index is refreshed.
pub struct ApplicationIconResolver {
    applications: Vec<ShellApplication>,
    by_aumid: HashMap<String, usize>,
    by_path: HashMap<String, usize>,
    _apartment: ComApartment,
}

impl ApplicationIconResolver {
    /// Enumerate the Shell applications namespace once for later icon extraction.
    ///
    /// # Errors
    /// Returns an error when COM or the Shell applications namespace cannot be enumerated.
    pub fn resolve() -> Result<Self, String> {
        let apartment = ComApartment::enter()?;
        let applications = enumerate_shell_applications()?;
        let mut by_aumid = HashMap::new();
        let mut by_path = HashMap::new();
        for (index, application) in applications.iter().enumerate() {
            match &application.target {
                ApplicationTarget::Aumid(aumid) => {
                    let _ = by_aumid.insert(aumid.clone(), index);
                }
                ApplicationTarget::Executable(path) => {
                    let _ = by_path.insert(path.to_lowercase(), index);
                }
            }
        }
        Ok(Self { applications, by_aumid, by_path, _apartment: apartment })
    }

    /// Extract icons from the cached enumeration.
    ///
    /// Requests that Windows cannot resolve are omitted from the result instead of
    /// failing the batch.
    ///
    /// # Errors
    /// Returns an error when an icon stream cannot be encoded.
    pub fn extract_icons(&self, requests: &[IconRequest]) -> Result<Vec<IconResponse>, String> {
        let mut icons = Vec::new();
        for request in requests {
            let index = match &request.target {
                ApplicationTarget::Aumid(aumid) => self.by_aumid.get(aumid),
                ApplicationTarget::Executable(path) => self.by_path.get(&path.to_lowercase()),
            };
            if let Some(application) = index.and_then(|index| self.applications.get(*index))
                && let Ok(png) = extract_icon_png(&application.item)
            {
                icons.push(IconResponse { item_id: request.item_id.clone(), png });
            }
        }
        Ok(icons)
    }
}

/// Activate an application through the native Windows mechanism.
///
/// # Errors
/// Returns an error when Windows refuses to start the application.
pub fn launch_application(
    target: &ApplicationTarget,
    arguments: Option<&str>,
    working_directory: Option<&str>,
) -> Result<(), String> {
    match target {
        ApplicationTarget::Aumid(aumid) => shell_execute(
            &format!("shell:AppsFolder\\{aumid}"),
            arguments,
            Some("open"),
            working_directory,
        ),
        ApplicationTarget::Executable(path) => {
            shell_execute(path, arguments, Some("open"), working_directory)
        }
    }
}

/// Activate a classic application with the UAC elevation prompt.
///
/// # Errors
/// Returns an error when the elevation prompt is dismissed or Windows refuses to start it.
pub fn launch_application_as_administrator(
    executable_path: &str,
    arguments: Option<&str>,
    working_directory: Option<&str>,
) -> Result<(), String> {
    shell_execute(executable_path, arguments, Some("runas"), working_directory)
}

/// Reveal a classic application in File Explorer.
///
/// # Errors
/// Returns an error when Windows cannot open File Explorer.
pub fn reveal_application_in_explorer(executable_path: &str) -> Result<(), String> {
    shell_execute("explorer.exe", Some(&format!("/select,\"{executable_path}\"")), None, None)
}

fn enumerate_shell_applications() -> Result<Vec<ShellApplication>, String> {
    #[cfg(test)]
    ENUMERATIONS.with(|count| count.set(count.get() + 1));
    let keys = PropertyKeys::resolve()?;
    let shortcuts = ShortcutIndex::load();

    // SAFETY: COM is initialized by the caller's apartment and the identifier is a
    // static.
    let folder: IShellItem = unsafe {
        SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            .map_err(|error| format!("AppsFolder is unavailable: {error}"))?
    };
    // SAFETY: `folder` is a live COM object of this apartment.
    let enumerator: IEnumShellItems = unsafe { folder.BindToHandler(None, &BHID_EnumItems) }
        .map_err(|error| format!("Windows applications cannot be enumerated: {error}"))?;

    let mut applications = Vec::new();
    let mut seen = HashSet::new();
    loop {
        let mut batch: Vec<Option<IShellItem>> = (0..MAX_ENUMERATION_BATCH).map(|_| None).collect();
        let mut fetched = 0_u32;
        // SAFETY: `batch` and `fetched` are live locals and the slice carries its length.
        unsafe { enumerator.Next(&mut batch, Some(&raw mut fetched)) }
            .map_err(|error| format!("Windows application enumeration failed: {error}"))?;
        if fetched == 0 {
            break;
        }

        for item in batch.into_iter().take_while(Option::is_some).flatten() {
            let Some(application) = describe_application(&item, &keys, &shortcuts)? else {
                continue;
            };
            if seen.insert(application.item_id.clone()) {
                applications.push(application);
            }
        }
    }

    Ok(applications)
}

fn describe_application(
    item: &IShellItem,
    keys: &PropertyKeys,
    shortcuts: &ShortcutIndex,
) -> Result<Option<ShellApplication>, String> {
    // SAFETY: `item` is a live COM object of this apartment.
    let name = match unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) } {
        Ok(display_name) => pwstr_to_string(display_name).unwrap_or_default(),
        Err(_) => String::new(),
    };
    if name.trim().is_empty() {
        return Ok(None);
    }

    let item2: IShellItem2 =
        item.cast().map_err(|error| format!("Shell item has no property interface: {error}"))?;
    let aumid = string_property(&item2, &keys.aumid);
    let executable_path = string_property(&item2, &keys.target);
    let item_url = string_property(&item2, &keys.url);
    let kind = classify_application(aumid.as_deref(), executable_path.as_deref());
    let shortcut =
        shortcuts.lookup(aumid.as_deref(), executable_path.as_deref(), Some(&name), kind);
    let arguments = keys.arguments.and_then(|key| string_property(&item2, &key)).or_else(|| {
        let shortcut = shortcut?;
        shortcut.arguments.clone()
    });
    let working_directory = shortcut.and_then(|shortcut| shortcut.working_directory.clone());

    let (item_id, target) = match (&aumid, &executable_path) {
        (Some(aumid), _) => (aumid.clone(), ApplicationTarget::Aumid(aumid.clone())),
        (None, Some(path)) => {
            (executable_item_id(path), ApplicationTarget::Executable(path.clone()))
        }
        (None, None) => {
            let Some(url) = item_url else { return Ok(None) };
            (format!("url:{url}"), ApplicationTarget::Executable(url))
        }
    };

    let subtitle = executable_path.as_ref().map(|path| {
        path.rsplit_once('\\').map_or_else(|| path.clone(), |(folder, _)| folder.to_owned())
    });

    Ok(Some(ShellApplication {
        item: item.clone(),
        item_id,
        name,
        subtitle,
        kind,
        target,
        executable_path,
        arguments,
        working_directory,
    }))
}

struct PropertyKeys {
    aumid: PROPERTYKEY,
    target: PROPERTYKEY,
    url: PROPERTYKEY,
    arguments: Option<PROPERTYKEY>,
}

impl PropertyKeys {
    fn resolve() -> Result<Self, String> {
        Ok(Self {
            aumid: property_key(PROPERTY_APP_USER_MODEL_ID)?,
            target: property_key(PROPERTY_LINK_TARGET)?,
            url: property_key(PROPERTY_ITEM_URL)?,
            arguments: property_key_optional(PROPERTY_LINK_ARGUMENTS),
        })
    }
}

/// Launch metadata that only the Start Menu shortcut exposes.
#[derive(Clone, Default)]
struct ShortcutMetadata {
    name: String,
    target: Option<String>,
    arguments: Option<String>,
    working_directory: Option<String>,
}

/// Start Menu shortcut metadata indexed by target path and by shortcut name.
///
/// `AppsFolder` items do not expose an `IShellLink`, and the Shell property system
/// has no working-directory property, so the Start Menu `.lnk` files are the only
/// documented source for `IShellLink::GetWorkingDirectory`. Items are matched by
/// `System.Link.TargetParsingPath`, which the Shell resolves for the same shortcut.
///
/// Several shortcuts can share one executable (for example the same browser with
/// different `--profile-directory` arguments) and several shortcuts can share one
/// name (a user and a machine-wide shortcut with different targets), so both maps
/// keep every shortcut and metadata is only applied for an unambiguous candidate.
#[derive(Default)]
struct ShortcutIndex {
    by_target: HashMap<String, Vec<ShortcutMetadata>>,
    by_name: HashMap<String, Vec<ShortcutMetadata>>,
}

impl ShortcutIndex {
    fn load() -> Self {
        let mut index = Self::default();
        for folder in [&FOLDERID_StartMenu, &FOLDERID_CommonStartMenu] {
            let Some(root) = known_folder_path(folder) else {
                continue;
            };
            for path in shortcut_files(&root) {
                let Some(metadata) = read_shortcut(&path) else {
                    continue;
                };
                if let Some(target) = &metadata.target {
                    index
                        .by_target
                        .entry(target.to_lowercase())
                        .or_default()
                        .push(metadata.clone());
                }
                index.by_name.entry(metadata.name.to_lowercase()).or_default().push(metadata);
            }
        }
        index
    }

    /// Resolve the shortcut that belongs to one `AppsFolder` item.
    ///
    /// A concrete executable target is authoritative: metadata is applied when
    /// exactly one shortcut uses it, when the display name selects one of the
    /// shortcuts sharing it, or when every candidate carries the same arguments and
    /// working directory (user and machine-wide copies of the same shortcut). A name
    /// match alone is only used when the item exposes no target, and only when that
    /// name is unambiguous, so a shortcut can never lend its arguments or working
    /// directory to the wrong executable. Packaged applications never take shortcut
    /// metadata because their launch identity is the AUMID, not the shortcut.
    fn lookup(
        &self,
        aumid: Option<&str>,
        target: Option<&str>,
        name: Option<&str>,
        kind: ApplicationKind,
    ) -> Option<&ShortcutMetadata> {
        if kind == ApplicationKind::Packaged {
            // Packaged applications are activated by AUMID; Start Menu shortcut launch
            // metadata does not apply and cannot be verified against the package identity.
            return None;
        }
        let name_key = name.map(str::to_lowercase);
        let target_key = target.or(aumid).map(str::to_lowercase);

        if let Some(target_key) = target_key.as_deref() {
            if let Some(candidates) = self.by_target.get(target_key) {
                if let [only] = candidates.as_slice() {
                    return Some(only);
                }
                if let Some(matching) = identical_metadata(
                    self.name_candidates_sharing_target(name_key.as_deref(), target_key)
                        .into_iter(),
                ) {
                    return Some(matching);
                }
                return identical_metadata(candidates.iter());
            }
            if target.is_some() {
                return None;
            }
        }

        match name_key.as_deref().and_then(|key| self.by_name.get(key)).map(Vec::as_slice) {
            Some([only]) => Some(only),
            Some(candidates) => identical_metadata(candidates.iter()),
            None => None,
        }
    }

    fn name_candidates_sharing_target<'a>(
        &'a self,
        name_key: Option<&str>,
        target_key: &str,
    ) -> Vec<&'a ShortcutMetadata> {
        let Some(candidates) = name_key.and_then(|key| self.by_name.get(key)) else {
            return Vec::new();
        };
        candidates
            .iter()
            .filter(|candidate| {
                candidate
                    .target
                    .as_deref()
                    .is_some_and(|target| target.eq_ignore_ascii_case(target_key))
            })
            .collect()
    }
}

/// Apply metadata when every candidate is behaviorally identical.
fn identical_metadata<'a>(
    mut candidates: impl Iterator<Item = &'a ShortcutMetadata>,
) -> Option<&'a ShortcutMetadata> {
    let first = candidates.next()?;
    let identical = candidates.all(|candidate| {
        candidate.arguments == first.arguments
            && candidate.working_directory == first.working_directory
    });
    identical.then_some(first)
}

fn known_folder_path(folder: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: `folder` is a valid identifier; the string returned is freed below.
    let path = unsafe { SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None) }.ok()?;
    let path = pwstr_to_string(path)?;
    Some(PathBuf::from(path))
}

fn shortcut_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
            {
                files.push(path);
            }
        }
    }
    files
}

fn read_shortcut(path: &Path) -> Option<ShortcutMetadata> {
    let name = path.file_stem().and_then(|stem| stem.to_str())?.to_owned();
    // SAFETY: COM is initialized by the caller's apartment.
    let link: IShellLinkW = unsafe {
        CoCreateInstance(&ShellLink, None::<&windows::core::IUnknown>, CLSCTX_INPROC_SERVER).ok()?
    };
    let persist: IPersistFile = link.cast().ok()?;
    // SAFETY: `persist` is live and the path outlives the call.
    unsafe { persist.Load(&HSTRING::from(path.as_os_str()), STGM_READ) }.ok()?;

    let mut target = vec![0u16; 1024];
    // SAFETY: the buffer carries its length and the find data may be null.
    let target = unsafe { link.GetPath(&mut target, ptr::null_mut(), 0) }
        .ok()
        .and_then(|()| wide_buffer_to_string(&target));
    let mut arguments = vec![0u16; 1024];
    // SAFETY: the buffer carries its length.
    let arguments = unsafe { link.GetArguments(&mut arguments) }
        .ok()
        .and_then(|()| wide_buffer_to_string(&arguments));
    let mut working_directory = vec![0u16; 1024];
    // SAFETY: the buffer carries its length.
    let working_directory = unsafe { link.GetWorkingDirectory(&mut working_directory) }
        .ok()
        .and_then(|()| wide_buffer_to_string(&working_directory));

    Some(ShortcutMetadata { name, target, arguments, working_directory })
}

fn wide_buffer_to_string(buffer: &[u16]) -> Option<String> {
    let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
    let text = String::from_utf16(buffer.get(..end)?).ok()?;
    (!text.is_empty()).then_some(text)
}

fn extract_icon_png(item: &IShellItem) -> Result<Vec<u8>, String> {
    let factory: IShellItemImageFactory =
        item.cast().map_err(|error| format!("Shell item has no icon factory: {error}"))?;
    let size = SIZE { cx: ICON_SIZE, cy: ICON_SIZE };
    // SAFETY: `factory` is a live COM object of this apartment.
    let bitmap = unsafe { factory.GetImage(size, SIIGBF_ICONONLY) }
        .map_err(|error| format!("Shell icon extraction failed: {error}"))?;
    let png = encode_png(bitmap);
    // SAFETY: `GetImage` gave us the bitmap and nothing uses it any more.
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(bitmap.0));
    }
    png
}

fn encode_png(bitmap: HBITMAP) -> Result<Vec<u8>, String> {
    // SAFETY: COM is initialized by the caller's apartment, every interface used is
    // live, the optional pointers may be null and `bitmap` outlives the call.
    unsafe {
        let stream = SHCreateMemStream(None).ok_or("Windows cannot create an icon stream")?;
        let factory: IWICImagingFactory = CoCreateInstance(
            &CLSID_WICImagingFactory,
            None::<&windows::core::IUnknown>,
            CLSCTX_INPROC_SERVER,
        )
        .map_err(|error| format!("Windows Imaging Component is unavailable: {error}"))?;
        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatPng, ptr::null())
            .map_err(|error| format!("PNG encoder is unavailable: {error}"))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|error| format!("PNG encoder cannot start: {error}"))?;
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        encoder
            .CreateNewFrame(&raw mut frame, ptr::null_mut())
            .map_err(|error| format!("PNG frame is unavailable: {error}"))?;
        let frame = frame.ok_or("PNG frame is unavailable")?;
        frame
            .Initialize(None::<&IPropertyBag2>)
            .map_err(|error| format!("PNG frame cannot start: {error}"))?;
        let bitmap_source = factory
            .CreateBitmapFromHBITMAP(bitmap, HPALETTE::default(), WICBitmapUsePremultipliedAlpha)
            .map_err(|error| format!("Icon bitmap cannot be read: {error}"))?;
        let converter = factory
            .CreateFormatConverter()
            .map_err(|error| format!("Icon format converter is unavailable: {error}"))?;
        converter
            .Initialize(
                &bitmap_source,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .map_err(|error| format!("Icon alpha cannot be preserved: {error}"))?;
        let source = converter
            .cast::<IWICBitmapSource>()
            .map_err(|error| format!("Icon converter is not a source: {error}"))?;
        frame
            .WriteSource(&source, ptr::null())
            .map_err(|error| format!("Icon cannot be written: {error}"))?;
        frame.Commit().map_err(|error| format!("Icon frame cannot be committed: {error}"))?;
        encoder.Commit().map_err(|error| format!("Icon cannot be committed: {error}"))?;
        read_stream(&stream)
    }
}

fn read_stream(stream: &IStream) -> Result<Vec<u8>, String> {
    // SAFETY: `stream` is live and the new position is not requested.
    unsafe {
        stream
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|error| format!("Icon stream cannot be rewound: {error}"))?;
    }

    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let mut read = 0_u32;
        // SAFETY: the length passed is the size of `buffer`, and `read` is a live local.
        let result = unsafe {
            stream.Read(buffer.as_mut_ptr().cast::<core::ffi::c_void>(), 8192, Some(&raw mut read))
        };
        if result.is_err() || read == 0 {
            break;
        }
        let filled = usize::try_from(read).ok().and_then(|count| buffer.get(..count));
        let filled = filled.unwrap_or(&buffer);
        bytes.extend_from_slice(filled);
        if filled.len() < buffer.len() {
            break;
        }
    }

    if bytes.is_empty() { Err("Icon stream is empty".to_owned()) } else { Ok(bytes) }
}

fn shell_execute(
    file: &str,
    parameters: Option<&str>,
    verb: Option<&str>,
    directory: Option<&str>,
) -> Result<(), String> {
    let _apartment = ComApartment::enter()?;
    let file = HSTRING::from(file);
    let parameters = parameters.map(HSTRING::from);
    let verb = verb.map(HSTRING::from);
    let directory = directory.map(HSTRING::from);

    let optional =
        |text: &Option<HSTRING>| text.as_ref().map_or(PCWSTR::null(), |text| PCWSTR(text.as_ptr()));

    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(size_of::<SHELLEXECUTEINFOW>())
            .map_err(|error| format!("Shell execute structure is too large: {error}"))?,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: optional(&verb),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: optional(&parameters),
        lpDirectory: optional(&directory),
        nShow: SW_SHOWNORMAL.0,
        ..SHELLEXECUTEINFOW::default()
    };

    // SAFETY: `cbSize` is set and every string in `info` is alive and null-terminated.
    unsafe { ShellExecuteExW(&raw mut info) }
        .map_err(|error| format!("Application activation failed: {error}"))
}

fn property_key(name: &str) -> Result<PROPERTYKEY, String> {
    property_key_optional(name).ok_or_else(|| format!("Property {name} is unavailable"))
}

fn property_key_optional(name: &str) -> Option<PROPERTYKEY> {
    let wide = HSTRING::from(name);
    let mut key = PROPERTYKEY::default();
    // SAFETY: `wide` is null-terminated and `key` is a live local.
    unsafe { PSGetPropertyKeyFromName(PCWSTR(wide.as_ptr()), &raw mut key) }.ok()?;
    Some(key)
}

fn string_property(item: &IShellItem2, key: &PROPERTYKEY) -> Option<String> {
    // SAFETY: `item` and `key` are live; the string returned is freed below.
    let value: WinResult<PWSTR> = unsafe { item.GetString(key) };
    value.ok().and_then(pwstr_to_string)
}

fn pwstr_to_string(value: PWSTR) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // SAFETY: Windows returned a null-terminated string and null is excluded above.
    let text = unsafe { value.to_string() }.ok();
    // SAFETY: the caller owns the string, and it was copied above.
    unsafe { CoTaskMemFree(Some(value.as_ptr().cast::<core::ffi::c_void>())) };
    text.filter(|text| !text.is_empty())
}

fn classify_application(aumid: Option<&str>, executable_path: Option<&str>) -> ApplicationKind {
    match aumid {
        Some(aumid) if aumid.contains('!') && executable_path.is_none() => {
            ApplicationKind::Packaged
        }
        _ => ApplicationKind::ClassicWin32,
    }
}

// Shortcuts that share an executable collapse under this identity; a Shell
// identity would keep them separate.
fn executable_item_id(executable_path: &str) -> String {
    format!("exe:{}", executable_path.to_lowercase())
}

#[cfg(test)]
thread_local! {
    static ENUMERATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn enumeration_count() -> usize {
    ENUMERATIONS.with(std::cell::Cell::get)
}

struct ComApartment {
    uninitialize: bool,
}

impl ComApartment {
    fn enter() -> Result<Self, String> {
        // SAFETY: it only affects this thread, and a success is balanced on drop.
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result.is_err() {
            if result == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
                return Ok(Self { uninitialize: false });
            }
            return Err(format!("COM could not be initialized: {result:?}"));
        }
        Ok(Self { uninitialize: true })
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.uninitialize {
            // SAFETY: it balances the successful `CoInitializeEx` of this value.
            unsafe { CoUninitialize() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_and_classic_applications_are_classified() {
        assert_eq!(
            classify_application(Some("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"), None),
            ApplicationKind::Packaged
        );
        assert_eq!(
            classify_application(Some("Chrome"), Some("C:\\Chrome\\chrome.exe")),
            ApplicationKind::ClassicWin32
        );
        assert_eq!(classify_application(Some("Chrome"), None), ApplicationKind::ClassicWin32);
        assert_eq!(
            classify_application(None, Some("C:\\Tool\\tool.exe")),
            ApplicationKind::ClassicWin32
        );
    }

    #[test]
    fn executable_identity_is_stable_and_case_insensitive() {
        assert_eq!(
            executable_item_id("C:\\Tool\\Tool.exe"),
            executable_item_id("c:\\tool\\tool.exe")
        );
    }

    #[test]
    fn windows_application_discovery_is_available() -> Result<(), String> {
        let applications = discover_installed_applications()?;
        assert!(!applications.is_empty(), "expected at least one Windows application");
        for application in &applications {
            assert_ne!(application.name.trim(), "");
            assert_ne!(application.item_id, "");
        }
        assert!(
            applications
                .iter()
                .any(|application| application.kind == ApplicationKind::ClassicWin32)
        );
        Ok(())
    }

    #[test]
    fn packaged_applications_are_well_formed_when_present() -> Result<(), String> {
        let applications = discover_installed_applications()?;
        for application in
            applications.iter().filter(|application| application.kind == ApplicationKind::Packaged)
        {
            assert!(application.item_id.contains('!'));
            assert!(matches!(application.target, ApplicationTarget::Aumid(_)));
        }
        Ok(())
    }

    #[test]
    fn application_icons_can_be_extracted_for_installed_applications() -> Result<(), String> {
        let applications = discover_installed_applications()?;
        let requests: Vec<_> = applications
            .iter()
            .take(3)
            .map(|application| IconRequest {
                item_id: application.item_id.clone(),
                target: application.target.clone(),
            })
            .collect();
        let icons = extract_application_icons(&requests)?;
        assert!(!icons.is_empty(), "expected at least one extractable icon");
        for icon in &icons {
            assert!(icon.png.starts_with(&[0x89, b'P', b'N', b'G']));
            let (width, height, color_type) = png_header(&icon.png)?;
            assert_eq!((width, height), (32, 32));
            assert_eq!(color_type, 6, "icons must keep an alpha channel");
        }
        Ok(())
    }

    #[test]
    fn icon_resolver_does_not_reenumerate_the_namespace() -> Result<(), String> {
        let resolver = ApplicationIconResolver::resolve()?;
        let requests: Vec<_> = resolver
            .applications
            .iter()
            .take(2)
            .map(|application| IconRequest {
                item_id: application.item_id.clone(),
                target: application.target.clone(),
            })
            .collect();

        let before = enumeration_count();
        let first = resolver.extract_icons(&requests)?;
        let second = resolver.extract_icons(&requests)?;
        assert_eq!(enumeration_count(), before, "extraction must reuse the enumeration");
        assert_eq!(first.len(), second.len());
        Ok(())
    }

    fn png_header(png: &[u8]) -> Result<(u32, u32, u8), String> {
        let header = png.get(16..26).ok_or("PNG header is truncated")?;
        let width = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let height = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
        Ok((width, height, header[9]))
    }

    #[test]
    fn shortcut_metadata_round_trips_through_ishell_link() -> Result<(), String> {
        let _apartment = ComApartment::enter()?;
        let path = std::env::temp_dir().join(format!(
            "eskaisrun-shortcut-{}-{}.lnk",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|error| error.to_string())?
                .as_nanos()
        ));
        // SAFETY: `_apartment` keeps COM initialized and every string outlives its call.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(
                &ShellLink,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            )
            .map_err(|error| error.to_string())?;
            link.SetPath(&HSTRING::from("C:\\Windows\\notepad.exe"))
                .map_err(|error| error.to_string())?;
            link.SetArguments(&HSTRING::from("--demo")).map_err(|error| error.to_string())?;
            link.SetWorkingDirectory(&HSTRING::from("C:\\Windows"))
                .map_err(|error| error.to_string())?;
            let persist: IPersistFile = link.cast().map_err(|error| error.to_string())?;
            persist
                .Save(&HSTRING::from(path.as_os_str()), true)
                .map_err(|error| error.to_string())?;
        }

        let metadata = read_shortcut(&path).ok_or("shortcut cannot be read back")?;
        let _ = fs::remove_file(&path);
        assert_eq!(metadata.target.as_deref(), Some("C:\\Windows\\notepad.exe"));
        assert_eq!(metadata.arguments.as_deref(), Some("--demo"));
        assert_eq!(metadata.working_directory.as_deref(), Some("C:\\Windows"));
        Ok(())
    }

    #[test]
    fn shortcut_index_matches_targets_and_names() -> Result<(), String> {
        let index = ShortcutIndex {
            by_target: HashMap::from([(
                "c:\\tool\\tool.exe".to_owned(),
                vec![ShortcutMetadata {
                    name: "Tool".to_owned(),
                    target: Some("C:\\Tool\\Tool.exe".to_owned()),
                    arguments: Some("--flag".to_owned()),
                    working_directory: Some("C:\\Tool".to_owned()),
                }],
            )]),
            by_name: HashMap::from([
                (
                    "tool".to_owned(),
                    vec![ShortcutMetadata {
                        name: "Tool".to_owned(),
                        target: Some("C:\\Tool\\Tool.exe".to_owned()),
                        arguments: Some("--flag".to_owned()),
                        working_directory: Some("C:\\Tool".to_owned()),
                    }],
                ),
                (
                    "google chrome".to_owned(),
                    vec![ShortcutMetadata {
                        name: "Google Chrome".to_owned(),
                        target: Some("C:\\Chrome\\chrome.exe".to_owned()),
                        arguments: None,
                        working_directory: Some("C:\\Chrome".to_owned()),
                    }],
                ),
            ]),
        };

        let by_target = index
            .lookup(None, Some("C:\\Tool\\Tool.exe"), None, ApplicationKind::ClassicWin32)
            .ok_or("target match")?;
        assert_eq!(by_target.arguments.as_deref(), Some("--flag"));
        let by_aumid_path = index
            .lookup(Some("C:\\Tool\\Tool.exe"), None, None, ApplicationKind::ClassicWin32)
            .ok_or("aumid carrying a path")?;
        assert_eq!(by_aumid_path.working_directory.as_deref(), Some("C:\\Tool"));
        let by_name = index
            .lookup(Some("Chrome"), None, Some("Google Chrome"), ApplicationKind::ClassicWin32)
            .ok_or("display name match")?;
        assert_eq!(by_name.working_directory.as_deref(), Some("C:\\Chrome"));
        assert!(index.lookup(Some("Unknown"), None, None, ApplicationKind::ClassicWin32).is_none());
        Ok(())
    }

    #[test]
    fn shortcut_index_disambiguates_shared_targets_by_name() -> Result<(), String> {
        let profile = |name: &str, arguments: &str, directory: &str| ShortcutMetadata {
            name: name.to_owned(),
            target: Some("C:\\App\\app.exe".to_owned()),
            arguments: Some(arguments.to_owned()),
            working_directory: Some(directory.to_owned()),
        };
        let index = ShortcutIndex {
            by_target: HashMap::from([(
                "c:\\app\\app.exe".to_owned(),
                vec![
                    profile("Profile A", "--profile A", "C:\\App\\A"),
                    profile("Profile B", "--profile B", "C:\\App\\B"),
                ],
            )]),
            by_name: HashMap::from([
                ("profile a".to_owned(), vec![profile("Profile A", "--profile A", "C:\\App\\A")]),
                ("profile b".to_owned(), vec![profile("Profile B", "--profile B", "C:\\App\\B")]),
            ]),
        };

        let a = index
            .lookup(
                None,
                Some("C:\\App\\app.exe"),
                Some("Profile A"),
                ApplicationKind::ClassicWin32,
            )
            .ok_or("profile A")?;
        assert_eq!(a.arguments.as_deref(), Some("--profile A"));
        let b = index
            .lookup(
                None,
                Some("C:\\App\\app.exe"),
                Some("Profile B"),
                ApplicationKind::ClassicWin32,
            )
            .ok_or("profile B")?;
        assert_eq!(b.working_directory.as_deref(), Some("C:\\App\\B"));
        assert!(
            index
                .lookup(
                    None,
                    Some("C:\\App\\app.exe"),
                    Some("Renamed"),
                    ApplicationKind::ClassicWin32,
                )
                .is_none(),
            "a shared target without a name match must not guess metadata"
        );
        Ok(())
    }

    #[test]
    fn shortcut_index_rejects_name_match_with_other_target() -> Result<(), String> {
        let shortcut = |target: &str, arguments: &str| ShortcutMetadata {
            name: "Tool".to_owned(),
            target: Some(target.to_owned()),
            arguments: Some(arguments.to_owned()),
            working_directory: Some("C:\\Tool".to_owned()),
        };
        let index = ShortcutIndex {
            by_target: HashMap::from([
                ("c:\\tool\\tool.exe".to_owned(), vec![shortcut("C:\\Tool\\Tool.exe", "--right")]),
                (
                    "d:\\other\\other.exe".to_owned(),
                    vec![shortcut("D:\\Other\\Other.exe", "--wrong")],
                ),
            ]),
            by_name: HashMap::from([(
                "tool".to_owned(),
                vec![
                    shortcut("D:\\Other\\Other.exe", "--wrong"),
                    shortcut("C:\\Tool\\Tool.exe", "--right"),
                ],
            )]),
        };

        let found = index
            .lookup(None, Some("C:\\Tool\\Tool.exe"), Some("Tool"), ApplicationKind::ClassicWin32)
            .ok_or("duplicate name resolved by target")?;
        assert_eq!(found.arguments.as_deref(), Some("--right"));
        assert!(
            index
                .lookup(
                    None,
                    Some("E:\\Else\\Else.exe"),
                    Some("Tool"),
                    ApplicationKind::ClassicWin32,
                )
                .is_none(),
            "a name match must not be used when the target belongs to another executable"
        );
        Ok(())
    }

    #[test]
    fn shortcut_index_accepts_duplicate_shortcuts_with_identical_metadata() -> Result<(), String> {
        let shortcut = |arguments: &str| ShortcutMetadata {
            name: "Ollama".to_owned(),
            target: Some("C:\\Ollama\\ollama app.exe".to_owned()),
            arguments: Some(arguments.to_owned()),
            working_directory: Some("C:\\Ollama".to_owned()),
        };
        let duplicates = ShortcutIndex {
            by_target: HashMap::from([(
                "c:\\ollama\\ollama app.exe".to_owned(),
                vec![shortcut("serve"), shortcut("serve")],
            )]),
            by_name: HashMap::from([(
                "ollama".to_owned(),
                vec![shortcut("serve"), shortcut("serve")],
            )]),
        };
        let found = duplicates
            .lookup(
                None,
                Some("C:\\Ollama\\ollama app.exe"),
                Some("Ollama"),
                ApplicationKind::ClassicWin32,
            )
            .ok_or("duplicate copies of the same shortcut")?;
        assert_eq!(found.arguments.as_deref(), Some("serve"));

        let conflicting = ShortcutIndex {
            by_target: HashMap::from([(
                "c:\\ollama\\ollama app.exe".to_owned(),
                vec![shortcut("serve"), shortcut("--tray")],
            )]),
            by_name: HashMap::new(),
        };
        assert!(
            conflicting
                .lookup(
                    None,
                    Some("C:\\Ollama\\ollama app.exe"),
                    Some("Renamed"),
                    ApplicationKind::ClassicWin32,
                )
                .is_none(),
            "duplicates with different arguments must stay ambiguous"
        );
        Ok(())
    }

    #[test]
    fn shortcut_index_never_applies_classic_metadata_to_packaged_apps() -> Result<(), String> {
        let classic = ShortcutMetadata {
            name: "Foo".to_owned(),
            target: Some("C:\\Foo\\foo.exe".to_owned()),
            arguments: Some("--classic".to_owned()),
            working_directory: Some("C:\\Foo".to_owned()),
        };
        let index = ShortcutIndex {
            by_target: HashMap::from([("c:\\foo\\foo.exe".to_owned(), vec![classic.clone()])]),
            by_name: HashMap::from([("foo".to_owned(), vec![classic])]),
        };

        assert!(
            index
                .lookup(Some("Package!App"), None, Some("Foo"), ApplicationKind::Packaged)
                .is_none(),
            "a packaged app must not inherit a classic shortcut with the same name"
        );
        let classic = index
            .lookup(Some("Package!App"), None, Some("Foo"), ApplicationKind::ClassicWin32)
            .ok_or("classic AUMID-only item still resolves by name")?;
        assert_eq!(classic.arguments.as_deref(), Some("--classic"));
        Ok(())
    }

    #[test]
    fn missing_executable_launch_fails_without_panicking() {
        let result = launch_application(
            &ApplicationTarget::Executable("C:\\EskaisRun\\does-not-exist\\missing.exe".to_owned()),
            None,
            None,
        );
        assert!(result.is_err());
    }

    #[test]
    #[ignore = "manual: launches a real application window"]
    fn manual_launch_of_notepad() -> Result<(), String> {
        launch_application(&ApplicationTarget::Executable("notepad.exe".to_owned()), None, None)
    }

    #[test]
    #[ignore = "manual performance evidence for M2b"]
    fn benchmark_application_discovery_and_icons() -> Result<(), String> {
        use std::time::Instant;

        let started = Instant::now();
        let applications = discover_installed_applications()?;
        let discovery_millis = started.elapsed().as_secs_f64() * 1_000.0;

        let requests: Vec<_> = applications
            .iter()
            .take(50)
            .map(|application| IconRequest {
                item_id: application.item_id.clone(),
                target: application.target.clone(),
            })
            .collect();
        let started = Instant::now();
        let icons = extract_application_icons(&requests)?;
        let icons_millis = started.elapsed().as_secs_f64() * 1_000.0;

        eprintln!(
            "[benchmark] application_discovery applications={} discovery_ms={discovery_millis:.3} icons={} icon_ms={icons_millis:.3}",
            applications.len(),
            icons.len()
        );
        eprintln!(
            "[benchmark] launch_metadata arguments={} working_directories={}",
            applications.iter().filter(|application| application.arguments.is_some()).count(),
            applications
                .iter()
                .filter(|application| application.working_directory.is_some())
                .count()
        );
        Ok(())
    }
}
