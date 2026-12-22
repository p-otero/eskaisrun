//! Per-user "Start with Windows" registration.
//!
//! The product avoids services and elevation: startup is a value under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, which Windows resolves
//! for the current user only.

use std::ptr::null_mut;

use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
            RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
            RegSetValueExW,
        },
    },
    w,
};

use super::wide;

pub const STARTUP_VALUE_NAME: &str = "EskaisRun";
pub const STARTUP_ARGUMENT: &str = "--startup";

const MAX_VALUE_BYTES: usize = 32_768;

struct RegKey(HKEY);

impl RegKey {
    /// Returns `None` when the Run key itself is absent, which means no
    /// startup entry can exist yet.
    fn open(sam_desired: u32) -> Result<Option<Self>, String> {
        let mut key: HKEY = null_mut();
        // SAFETY: the path is a null-terminated literal and `key` is a live local.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                0,
                sam_desired,
                &raw mut key,
            )
        };
        match status {
            ERROR_SUCCESS if !key.is_null() => Ok(Some(Self(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            other => Err(registry_error("RegOpenKeyExW", other)),
        }
    }

    fn create(sam_desired: u32) -> Result<Self, String> {
        let mut key: HKEY = null_mut();
        let mut disposition = 0_u32;
        // SAFETY: the path is a null-terminated literal, the out pointers are live
        // locals, and the optional class and security attributes may be null.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                sam_desired,
                std::ptr::null(),
                &raw mut key,
                &raw mut disposition,
            )
        };
        if status == ERROR_SUCCESS && !key.is_null() {
            Ok(Self(key))
        } else {
            Err(registry_error("RegCreateKeyExW", status))
        }
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: this value owns the key and never uses it again.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// Whether `EskaisRun` is currently registered to start with Windows.
///
/// # Errors
///
/// Returns an error when the per-user Run key cannot be read.
pub fn is_startup_enabled() -> Result<bool, String> {
    Ok(read_startup_value(STARTUP_VALUE_NAME)?.is_some())
}

/// Enable or disable the per-user startup registration.
///
/// # Errors
///
/// Returns an error when the executable path cannot be resolved or the Run key
/// cannot be written.
pub fn set_startup_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        write_startup_value(STARTUP_VALUE_NAME, Some(&startup_command()?))
    } else {
        write_startup_value(STARTUP_VALUE_NAME, None)
    }
}

/// Command line Windows should run at sign-in, marked so the launch stays hidden.
///
/// # Errors
///
/// Returns an error when the current executable path is unavailable.
pub fn startup_command() -> Result<String, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    Ok(format!("\"{}\" {STARTUP_ARGUMENT}", executable.display()))
}

fn read_startup_value(name: &str) -> Result<Option<String>, String> {
    let Some(key) = RegKey::open(KEY_READ)? else {
        return Ok(None);
    };

    let name = wide(name);
    let mut value_type = 0_u32;
    let mut bytes = vec![0_u8; MAX_VALUE_BYTES];
    let mut byte_len = u32::try_from(bytes.len()).map_err(|error| error.to_string())?;

    // SAFETY: `name` is null-terminated, and `byte_len` is the size of `bytes`, so
    // Windows cannot write past the buffer.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &raw mut value_type,
            bytes.as_mut_ptr(),
            &raw mut byte_len,
        )
    };

    match status {
        ERROR_SUCCESS if value_type == REG_SZ => {
            bytes.truncate(usize::try_from(byte_len).map_err(|error| error.to_string())?);
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|chunk| u16::from_ne_bytes(*chunk))
                .take_while(|unit| *unit != 0)
                .collect();
            Ok(Some(String::from_utf16_lossy(&units)))
        }
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(None),
        other => Err(registry_error("RegQueryValueExW", other)),
    }
}

fn write_startup_value(name: &str, command: Option<&str>) -> Result<(), String> {
    let key = RegKey::create(KEY_SET_VALUE)?;
    let name = wide(name);

    let status = match command {
        Some(command) => {
            let data: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
            let byte_len = u32::try_from(data.len() * size_of::<u16>())
                .map_err(|error| format!("startup command is too long: {error}"))?;
            // SAFETY: `name` is null-terminated and `byte_len` is the size of `data`.
            unsafe {
                RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, data.as_ptr().cast(), byte_len)
            }
        }
        // SAFETY: `name` is null-terminated and the key is open.
        None => unsafe { RegDeleteValueW(key.0, name.as_ptr()) },
    };

    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        other => Err(registry_error("startup registration update", other)),
    }
}

fn registry_error(operation: &str, status: WIN32_ERROR) -> String {
    format!("{operation} failed with Windows error {status}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_command_quotes_the_executable_and_marks_hidden_launch() -> Result<(), String> {
        let command = startup_command()?;
        assert!(command.starts_with('"'));
        assert!(command.ends_with(STARTUP_ARGUMENT));
        Ok(())
    }

    #[test]
    fn startup_registration_round_trips() -> Result<(), String> {
        let value_name = format!("{STARTUP_VALUE_NAME}Test{}", std::process::id());
        let previous = read_startup_value(&value_name)?;

        write_startup_value(&value_name, Some("\"C:\\Test\\eskaisrun.exe\" --startup"))?;
        assert_eq!(
            read_startup_value(&value_name)?.as_deref(),
            Some("\"C:\\Test\\eskaisrun.exe\" --startup")
        );

        write_startup_value(&value_name, None)?;
        assert_eq!(read_startup_value(&value_name)?, None);

        if let Some(previous) = previous {
            write_startup_value(&value_name, Some(&previous))?;
        }
        Ok(())
    }
}
