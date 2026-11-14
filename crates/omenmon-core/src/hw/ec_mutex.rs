use crate::error::{EcError, EcResult};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

pub struct EcMutex {
    handle: HANDLE,
}

unsafe impl Send for EcMutex {}
unsafe impl Sync for EcMutex {}

impl EcMutex {
    pub fn open() -> EcResult<Self> {
        let name_global: Vec<u16> = "Global\\Access_EC\0".encode_utf16().collect();
        unsafe {
            // Try Global\Access_EC first (cross-session mutex across elevated processes)
            let mut handle = CreateMutexW(None, false, PCWSTR(name_global.as_ptr()));
            if handle.is_err() || handle.as_ref().unwrap().is_invalid() {
                // Fallback to local Access_EC if Global namespace is restricted
                let name_local: Vec<u16> = "Access_EC\0".encode_utf16().collect();
                handle = CreateMutexW(None, false, PCWSTR(name_local.as_ptr()));
            }

            let handle = handle.map_err(|_e| {
                EcError::MutexTimeout(0)
            })?;

            Ok(Self { handle })
        }
    }

    pub fn lock(&self, timeout_ms: u32) -> EcResult<EcMutexGuard> {
        unsafe {
            let res = WaitForSingleObject(self.handle, timeout_ms);
            match res {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(EcMutexGuard {
                    handle: self.handle,
                }),
                WAIT_TIMEOUT => Err(EcError::MutexTimeout(timeout_ms)),
                _ => Err(EcError::MutexTimeout(timeout_ms)),
            }
        }
    }
}

impl Drop for EcMutex {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

pub struct EcMutexGuard {
    handle: HANDLE,
}

impl Drop for EcMutexGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.handle);
        }
    }
}
