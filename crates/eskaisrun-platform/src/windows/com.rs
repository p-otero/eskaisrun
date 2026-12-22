//! COM lifetime of a thread.

use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
};

/// Keeps COM initialized on this thread. Drop it after every COM object it covers.
pub(super) struct ComApartment {
    uninitialize: bool,
}

impl ComApartment {
    pub(super) fn enter() -> Result<Self, String> {
        // SAFETY: it only affects this thread, and a success is balanced on drop.
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result.is_err() {
            if result == RPC_E_CHANGED_MODE {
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
