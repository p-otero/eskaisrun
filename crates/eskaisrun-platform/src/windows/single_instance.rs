//! Single-instance ownership and activation signalling.
//!
//! A named mutex elects the primary process for the current session. Follow-up
//! launches do not own the runtime; they open the named activation event, set
//! it, and exit. The primary runs an event-driven wait thread that invokes the
//! activation callback instead of polling.

use std::{
    ptr::null,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0},
    System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
        WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
};

/// Outcome of claiming the resident runtime.
pub enum SingleInstance {
    /// This process owns the runtime and must keep the guard alive.
    Primary(InstanceServer),
    /// Another process already owns the runtime and has been asked to activate.
    Secondary,
}

impl SingleInstance {
    /// Claim the resident runtime, or signal the existing instance.
    ///
    /// # Errors
    ///
    /// Returns an error when the named kernel objects cannot be created or the
    /// existing instance cannot be signalled.
    pub fn claim<F>(activate: F) -> Result<Self, String>
    where
        F: Fn() + Send + 'static,
    {
        claim_named("", activate)
    }
}

/// Keeps the primary-instance kernel objects and activation thread alive.
pub struct InstanceServer {
    mutex: HANDLE,
    event: HANDLE,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for InstanceServer {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        unsafe {
            let _ = SetEvent(self.event);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        unsafe {
            let _ = CloseHandle(self.event);
            let _ = CloseHandle(self.mutex);
        }
    }
}

pub(crate) fn claim_named<F>(suffix: &str, activate: F) -> Result<SingleInstance, String>
where
    F: Fn() + Send + 'static,
{
    let mutex_name = wide(&format!("Local\\EskaisRun.SingleInstance{suffix}.Mutex"));
    let mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if mutex.is_null() {
        return Err(last_os_error("CreateMutexW"));
    }

    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(mutex);
        }
        signal_existing(suffix)?;
        return Ok(SingleInstance::Secondary);
    }

    let event_name = wide(&format!("Local\\EskaisRun.SingleInstance{suffix}.Activate"));
    let event = unsafe { CreateEventW(null(), 0, 0, event_name.as_ptr()) };
    if event.is_null() {
        unsafe {
            let _ = CloseHandle(mutex);
        }
        return Err(last_os_error("CreateEventW"));
    }

    let running = Arc::new(AtomicBool::new(true));
    let thread_running = Arc::clone(&running);
    let event_addr = event as isize;
    let thread =
        match thread::Builder::new().name("eskaisrun-activation".to_owned()).spawn(move || {
            let event = event_addr as HANDLE;
            while thread_running.load(Ordering::Acquire) {
                let result = unsafe { WaitForSingleObject(event, INFINITE) };
                if result != WAIT_OBJECT_0 || !thread_running.load(Ordering::Acquire) {
                    break;
                }
                activate();
            }
        }) {
            Ok(thread) => thread,
            Err(error) => {
                unsafe {
                    let _ = CloseHandle(event);
                    let _ = CloseHandle(mutex);
                }
                return Err(error.to_string());
            }
        };

    Ok(SingleInstance::Primary(InstanceServer { mutex, event, running, thread: Some(thread) }))
}

fn signal_existing(suffix: &str) -> Result<(), String> {
    let event_name = wide(&format!("Local\\EskaisRun.SingleInstance{suffix}.Activate"));
    let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr()) };
    if event.is_null() {
        return Err(last_os_error("OpenEventW"));
    }

    let signalled = unsafe {
        // This process is foreground while the user launches it, so it grants the
        // primary instance permission to foreground its launcher window.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        SetEvent(event)
    };
    unsafe {
        let _ = CloseHandle(event);
    }

    if signalled == 0 { Err(last_os_error("SetEvent")) } else { Ok(()) }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_os_error(operation: &str) -> String {
    format!("{operation} failed: {}", std::io::Error::last_os_error())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    #[test]
    fn second_claim_signals_the_primary_instance() -> Result<(), String> {
        let suffix = format!("Test{}", std::process::id());
        let activations = Arc::new(AtomicUsize::new(0));

        let primary = claim_named(&suffix, {
            let activations = Arc::clone(&activations);
            move || {
                activations.fetch_add(1, Ordering::SeqCst);
            }
        })?;
        assert!(matches!(primary, SingleInstance::Primary(_)));

        let secondary = claim_named(&suffix, || {})?;
        assert!(matches!(secondary, SingleInstance::Secondary));

        let deadline = Instant::now() + Duration::from_secs(5);
        while activations.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(activations.load(Ordering::SeqCst), 1);

        drop(primary);
        Ok(())
    }
}
