//! The little `EskaisRun` needs from the web, through the HTTP client Windows already has.

use std::ptr::{null, null_mut};

use windows_sys::{
    Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReceiveResponse, WinHttpSendRequest,
        WinHttpSetOption, WinHttpSetTimeouts,
    },
    w,
};

use super::{apps::shell_execute, last_os_error, wide};

const HTTPS_PORT: u16 = 443;
const TIMEOUT_MILLIS: i32 = 10_000;
/// Longer addresses are not the ones this program asks for.
const LOCATION_UNITS: usize = 1_024;

/// A `WinHTTP` session, connection or request, closed when dropped.
struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(handle: *mut core::ffi::c_void, operation: &str) -> Result<Self, String> {
        if handle.is_null() { Err(last_os_error(operation)) } else { Ok(Self(handle)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is live and this is the only place that closes it.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn check(result: i32, operation: &str) -> Result<(), String> {
    if result == 0 { Err(last_os_error(operation)) } else { Ok(()) }
}

/// Where `https://{host}{path}` redirects to. Downloads nothing and follows nothing.
///
/// # Errors
/// Returns an error when the server cannot be reached or does not answer with a redirect.
pub fn redirect_target(host: &str, path: &str) -> Result<String, String> {
    let host = wide(host);
    let path = wide(path);
    // SAFETY: every string is null-terminated and outlives its call, null means the default,
    // and the handles are closed in reverse order when this function returns.
    unsafe {
        let session = Handle::new(
            WinHttpOpen(w!("EskaisRun"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0),
            "WinHttpOpen",
        )?;
        let timeout = TIMEOUT_MILLIS;
        check(
            WinHttpSetTimeouts(session.0, timeout, timeout, timeout, timeout),
            "WinHttpSetTimeouts",
        )?;
        let connection =
            Handle::new(WinHttpConnect(session.0, host.as_ptr(), HTTPS_PORT, 0), "WinHttpConnect")?;
        let request = Handle::new(
            WinHttpOpenRequest(
                connection.0,
                w!("HEAD"),
                path.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE,
            ),
            "WinHttpOpenRequest",
        )?;
        let disabled = WINHTTP_DISABLE_REDIRECTS;
        check(
            WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&raw const disabled).cast(),
                u32::try_from(size_of_val(&disabled)).unwrap_or(4),
            ),
            "WinHttpSetOption",
        )?;
        check(WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0), "WinHttpSendRequest")?;
        check(WinHttpReceiveResponse(request.0, null_mut()), "WinHttpReceiveResponse")?;
        location(&request)
    }
}

/// The `Location` header of an answered request.
fn location(request: &Handle) -> Result<String, String> {
    let mut status = 0_u32;
    let mut length = u32::try_from(size_of_val(&status)).unwrap_or(4);
    // SAFETY: `status` is a live local and `length` is its size.
    let read = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &raw mut length,
            null_mut(),
        )
    };
    check(read, "WinHttpQueryHeaders")?;
    if !(300..400).contains(&status) {
        return Err(format!("The server answered {status}"));
    }

    let mut buffer = [0_u16; LOCATION_UNITS];
    let mut length = u32::try_from(size_of_val(&buffer)).unwrap_or(0);
    // SAFETY: `buffer` is a live local and `length` is its size in bytes.
    let read = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_LOCATION,
            null(),
            buffer.as_mut_ptr().cast(),
            &raw mut length,
            null_mut(),
        )
    };
    check(read, "WinHttpQueryHeaders")?;
    let units = usize::try_from(length).unwrap_or(0) / size_of::<u16>();
    Ok(String::from_utf16_lossy(buffer.get(..units).unwrap_or_default()))
}

/// Open a web address in the default browser.
///
/// # Errors
/// Returns an error for any other kind of address, or when no browser opens.
pub fn open_url(url: &str) -> Result<(), String> {
    if !["https://", "http://"].iter().any(|scheme| url.starts_with(scheme)) {
        return Err("Only web addresses can be opened".to_owned());
    }
    shell_execute(url, None, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_are_opened() {
        for address in ["", r"C:\Windows\notepad.exe", "file:///C:/a.exe", "javascript:alert(1)"] {
            assert!(open_url(address).is_err(), "{address}");
        }
    }

    #[test]
    #[ignore = "manual: needs the internet"]
    fn redirects_are_read_and_not_followed() -> Result<(), String> {
        let latest = redirect_target("github.com", "/rust-lang/rust/releases/latest")?;
        assert!(latest.starts_with("https://github.com/rust-lang/rust/releases/tag/"), "{latest}");
        let missing = redirect_target("github.com", "/rust-lang/this-does-not-exist");
        assert_eq!(missing, Err("The server answered 404".to_owned()));
        assert!(redirect_target("does-not-exist.invalid", "/").is_err());
        Ok(())
    }
}
