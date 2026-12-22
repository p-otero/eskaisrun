//! File search through the index that Windows Search already keeps.

use std::{fmt::Write as _, mem::offset_of, path::Path, ptr::null_mut};

use windows::{
    Win32::{
        Foundation::FILETIME,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            Search::{
                DBBINDING, HACCESSOR, IAccessor, ICommandText, IDBCreateCommand, IDBCreateSession,
                IDBInitialize, IRowset,
            },
        },
    },
    core::{GUID, HSTRING, IUnknown, Interface as _},
};

use super::{apps::shell_execute, com::ComApartment};

/// `Search.CollatorDSO`, the OLE DB provider of the index.
const COLLATOR: GUID = GUID::from_u128(0x9e17_5b8b_f52a_11d8_b9a5_5050_5450_3030);
const DBGUID_DEFAULT: GUID = GUID::from_u128(0xc8b5_21fb_5cf3_11ce_ade5_00aa_0044_773d);

// Values of oledb.h, in the types its structures use.
const DBACCESSOR_ROWDATA: u32 = 2;
const DBPART_VALUE_AND_STATUS: u32 = 1 | 4;
const DBTYPE_UI4: u16 = 19;
const DBTYPE_FILETIME: u16 = 64;
const DBTYPE_WSTR: u16 = 130;
const DBSTATUS_S_OK: u32 = 0;

const ROWS_PER_READ: usize = 64;
/// Longer paths are left out: most programs cannot open them either.
const PATH_UNITS: usize = 1024;

/// A file or folder found in the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFile {
    pub path: String,
    pub is_folder: bool,
    /// Milliseconds since 1970, or 0 when unknown.
    pub modified_at: i64,
}

/// One result row, as the provider fills it in.
#[repr(C)]
struct Row {
    url_status: u32,
    attributes_status: u32,
    modified_status: u32,
    attributes: u32,
    modified: FILETIME,
    url: [u16; PATH_UNITS],
}

/// An open connection to the index. It stays on the thread that opened it.
pub struct FileIndex {
    // Dropped before the apartment it lives in.
    session: IDBCreateCommand,
    _apartment: ComApartment,
}

impl FileIndex {
    /// # Errors
    /// Returns an error when Windows Search is missing or turned off.
    pub fn open() -> Result<Self, String> {
        let apartment = ComApartment::enter()?;
        // SAFETY: COM is initialized on this thread and the interface ids match their types.
        let session = unsafe {
            let source: IDBInitialize = CoCreateInstance(&COLLATOR, None, CLSCTX_INPROC_SERVER)
                .map_err(|error| unavailable(&error))?;
            source.Initialize().map_err(|error| unavailable(&error))?;
            source
                .cast::<IDBCreateSession>()
                .and_then(|source| source.CreateSession(None::<&IUnknown>, &IDBCreateCommand::IID))
                .and_then(|session| session.cast::<IDBCreateCommand>())
                .map_err(|error| unavailable(&error))?
        };
        Ok(Self { session, _apartment: apartment })
    }

    /// Files and folders whose name contains every word of `query`, last changed first.
    /// Without words, the files changed most recently.
    ///
    /// # Errors
    /// Returns an error when the index cannot answer.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<FoundFile>, String> {
        self.rows(&statement(query, limit)).map_err(|error| unavailable(&error))
    }

    fn rows(&self, statement: &str) -> windows::core::Result<Vec<FoundFile>> {
        let mut rowset = None;
        // SAFETY: the strings and `rowset` outlive the calls, and the ids match their types.
        unsafe {
            let command: ICommandText = self
                .session
                .CreateCommand(None::<&IUnknown>, &ICommandText::IID)
                .and_then(|command| command.cast())?;
            command.SetCommandText(&DBGUID_DEFAULT, &HSTRING::from(statement))?;
            command.Execute(None::<&IUnknown>, &IRowset::IID, None, None, Some(&raw mut rowset))?;
        }
        rowset.map_or_else(|| Ok(Vec::new()), |rowset| read_rows(&rowset.cast()?))
    }
}

fn unavailable(error: &windows::core::Error) -> String {
    format!("Windows Search is not available: {error}")
}

fn read_rows(rowset: &IRowset) -> windows::core::Result<Vec<FoundFile>> {
    let accessor: IAccessor = rowset.cast()?;
    let bindings = [
        binding(1, offset_of!(Row, url), offset_of!(Row, url_status), DBTYPE_WSTR),
        binding(2, offset_of!(Row, attributes), offset_of!(Row, attributes_status), DBTYPE_UI4),
        binding(3, offset_of!(Row, modified), offset_of!(Row, modified_status), DBTYPE_FILETIME),
    ];
    let mut handle = HACCESSOR::default();
    // SAFETY: every binding points inside `Row`, whose size is passed with them.
    unsafe {
        accessor.CreateAccessor(
            DBACCESSOR_ROWDATA,
            bindings.len(),
            bindings.as_ptr(),
            size_of::<Row>(),
            &raw mut handle,
            None,
        )?;
    }
    let files = read_all(rowset, handle);
    // SAFETY: the accessor was created above and is not used again.
    unsafe {
        let _ = accessor.ReleaseAccessor(handle, None);
    }
    files
}

fn read_all(rowset: &IRowset, accessor: HACCESSOR) -> windows::core::Result<Vec<FoundFile>> {
    let mut files = Vec::new();
    loop {
        let mut handles = [0_usize; ROWS_PER_READ];
        // The call takes its row count from this slice and only reads the first pointer.
        let mut buffers = [null_mut(); ROWS_PER_READ];
        if let Some(first) = buffers.first_mut() {
            *first = handles.as_mut_ptr();
        }
        let mut obtained = 0;
        // SAFETY: `handles` has room for as many rows as `buffers` asks for.
        unsafe { rowset.GetNextRows(0, 0, &raw mut obtained, &mut buffers)? };
        let rows = handles.get(..obtained).unwrap_or_default();
        if rows.is_empty() {
            return Ok(files);
        }

        let read: windows::core::Result<()> = rows.iter().try_for_each(|handle| {
            files.extend(read_row(rowset, *handle, accessor)?);
            Ok(())
        });
        // SAFETY: these are the `obtained` rows above, released once. The rest is optional.
        unsafe {
            let _ = rowset.ReleaseRows(
                rows.len(),
                rows.as_ptr(),
                std::ptr::null(),
                null_mut(),
                null_mut(),
            );
        }
        read?;
    }
}

fn read_row(
    rowset: &IRowset,
    handle: usize,
    accessor: HACCESSOR,
) -> windows::core::Result<Option<FoundFile>> {
    let mut row = Row {
        url_status: 1,
        attributes_status: 1,
        modified_status: 1,
        attributes: 0,
        modified: FILETIME::default(),
        url: [0; PATH_UNITS],
    };
    // SAFETY: the bindings of `accessor` were made for `Row`.
    unsafe { rowset.GetData(handle, accessor, (&raw mut row).cast())? };
    Ok(found_file(&row))
}

const fn binding(column: usize, value: usize, status: usize, kind: u16) -> DBBINDING {
    DBBINDING {
        iOrdinal: column,
        obValue: value,
        obLength: 0,
        obStatus: status,
        pTypeInfo: std::mem::ManuallyDrop::new(None),
        pObject: null_mut(),
        pBindExt: null_mut(),
        dwPart: DBPART_VALUE_AND_STATUS,
        dwMemOwner: 0,
        eParamIO: 0,
        // Only the text has a variable size; other types ignore this.
        cbMaxLen: PATH_UNITS * size_of::<u16>(),
        dwFlags: 0,
        wType: kind,
        bPrecision: 0,
        bScale: 0,
    }
}

/// The file of a row, unless it is hidden or its path did not fit.
fn found_file(row: &Row) -> Option<FoundFile> {
    let known = |status: u32| status == DBSTATUS_S_OK;
    let attributes = if known(row.attributes_status) { row.attributes } else { 0 };
    if !known(row.url_status)
        || attributes & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0
    {
        return None;
    }
    let url = String::from_utf16_lossy(row.url.split(|unit| *unit == 0).next()?);
    Some(FoundFile {
        path: url.strip_prefix("file:")?.trim_start_matches('/').replace('/', "\\"),
        is_folder: attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        modified_at: if known(row.modified_status) { unix_millis(row.modified) } else { 0 },
    })
}

fn unix_millis(time: FILETIME) -> i64 {
    /// Milliseconds from 1601, where file times start, to 1970.
    const EPOCH_MILLIS: i64 = 11_644_473_600_000;
    let ticks = (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime);
    ticks / 10_000 - EPOCH_MILLIS
}

fn statement(query: &str, limit: usize) -> String {
    let mut statement = format!(
        "SELECT TOP {limit} System.ItemUrl, System.FileAttributes, System.DateModified \
         FROM SystemIndex WHERE SCOPE='file:'"
    );
    if query.trim().is_empty() {
        statement.push_str(" AND System.ItemType <> 'Directory'");
    }
    for word in query.split_whitespace() {
        let _ = write!(statement, " AND System.FileName LIKE '%{}%'", escape(word));
    }
    statement.push_str(" ORDER BY System.DateModified DESC");
    statement
}

/// Text for a quoted `LIKE` pattern, matched as it is.
fn escape(word: &str) -> String {
    let mut escaped = String::with_capacity(word.len());
    for letter in word.chars() {
        match letter {
            '\'' => escaped.push_str("''"),
            '%' | '_' | '[' => escaped.extend(['[', letter, ']']),
            _ => escaped.push(letter),
        }
    }
    escaped
}

/// Open a file or folder with its default application.
///
/// # Errors
/// Returns an error when it no longer exists or nothing can open it.
pub fn open_file(path: &str) -> Result<(), String> {
    let folder = Path::new(path).parent().and_then(Path::to_str);
    shell_execute(path, None, None, folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(url: &str) -> Row {
        let mut row = Row {
            url_status: DBSTATUS_S_OK,
            attributes_status: DBSTATUS_S_OK,
            modified_status: DBSTATUS_S_OK,
            attributes: 0,
            modified: FILETIME::default(),
            url: [0; PATH_UNITS],
        };
        for (unit, value) in row.url.iter_mut().zip(url.encode_utf16()) {
            *unit = value;
        }
        row
    }

    #[test]
    fn words_cannot_leave_their_pattern() {
        assert_eq!(escape("it's 100%_[a]"), "it''s 100[%][_][[]a]");
        let statement = statement("a' OR 'b", 5);
        assert!(statement.contains("LIKE '%a''%' AND System.FileName LIKE '%OR%'"));
        assert!(statement.ends_with("LIKE '%''b%' ORDER BY System.DateModified DESC"));
    }

    #[test]
    fn rows_become_windows_paths_and_dates() {
        let mut found = row("file:C:/Users/me/Año 100%/notes.txt");
        // 2026-12-22 12:00 UTC.
        let ticks = (1_797_940_800_000_i64 + 11_644_473_600_000) * 10_000;
        found.modified = FILETIME {
            dwLowDateTime: u32::try_from(ticks & 0xffff_ffff).unwrap_or(0),
            dwHighDateTime: u32::try_from(ticks >> 32).unwrap_or(0),
        };
        assert_eq!(
            found_file(&found),
            Some(FoundFile {
                path: r"C:\Users\me\Año 100%\notes.txt".to_owned(),
                is_folder: false,
                modified_at: 1_797_940_800_000,
            })
        );

        found.attributes = FILE_ATTRIBUTE_DIRECTORY.0;
        assert_eq!(found_file(&found).map(|file| file.is_folder), Some(true));
        found.attributes |= FILE_ATTRIBUTE_HIDDEN.0;
        assert_eq!(found_file(&found), None);
    }

    #[test]
    fn rows_without_a_complete_path_are_skipped() {
        let mut truncated = row("file:C:/a");
        truncated.url_status = 4;
        assert_eq!(found_file(&truncated), None);
    }

    /// Needs the Windows Search service, which CI machines do not run.
    #[test]
    #[ignore = "manual: reads the index of this computer"]
    fn the_index_answers() -> Result<(), String> {
        let index = FileIndex::open()?;
        for query in ["", "a", "it's", "100%", "zzqqxx"] {
            let started = std::time::Instant::now();
            let files = index.search(query, 200)?;
            eprintln!("{query:?}: {} files in {:?}", files.len(), started.elapsed());
            for file in &files {
                assert!(Path::new(&file.path).is_absolute(), "{file:?}");
                assert!(query.split(' ').all(|word| file.path.to_lowercase().contains(word)));
            }
        }
        Ok(())
    }
}
