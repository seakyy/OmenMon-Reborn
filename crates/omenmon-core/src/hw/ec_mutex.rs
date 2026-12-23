use crate::error::{EcError, EcResult};
use std::cell::Cell;
use windows::core::w;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, ReleaseMutex, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
};

thread_local! {
    static EC_LOCK_QUIET: Cell<bool> = const { Cell::new(false) };
}

pub fn set_ec_lock_quiet(quiet: bool) {
    EC_LOCK_QUIET.with(|c| c.set(quiet));
}

pub fn is_ec_lock_quiet() -> bool {
    EC_LOCK_QUIET.with(|c| c.get())
}

pub struct EcQuietGuard {
    prev: bool,
}

impl EcQuietGuard {
    pub fn new(quiet: bool) -> Self {
        let prev = is_ec_lock_quiet();
        set_ec_lock_quiet(quiet);
        Self { prev }
    }
}

impl Drop for EcQuietGuard {
    fn drop(&mut self) {
        set_ec_lock_quiet(self.prev);
    }
}

pub struct EcMutex {
    handle: HANDLE,
}

unsafe impl Send for EcMutex {}
unsafe impl Sync for EcMutex {}

impl EcMutex {
    pub fn open() -> EcResult<Self> {
        let global_name = w!("Global\\Access_EC");
        unsafe {
            // Try Global\Access_EC first (cross-session mutex across elevated processes)
            let mut handle = CreateMutexW(None, false, global_name);
            if let Err(ref err) = handle
                && err.code() == ERROR_ACCESS_DENIED.to_hresult()
            {
                handle = OpenMutexW(
                    SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE.0),
                    false,
                    global_name,
                );
            }
            if handle.is_err() || handle.as_ref().map(|h| h.is_invalid()).unwrap_or(true) {
                // Fallback to local Access_EC if Global namespace is restricted
                tracing::warn!(
                    "Failed to open or create Global\\Access_EC mutex ({:?}); falling back to local Access_EC. Cross-process EC synchronization with OMEN Gaming Hub / PawnIO / HWiNFO is unavailable.",
                    handle.as_ref().err()
                );
                handle = CreateMutexW(None, false, w!("Access_EC"));
            }

            let handle = handle.map_err(|e| EcError::MutexOpenFailed(e.to_string()))?;
            if handle.is_invalid() {
                return Err(EcError::MutexOpenFailed("CreateMutexW returned invalid handle".into()));
            }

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
                other => Err(EcError::MutexOpenFailed(format!(
                    "WaitForSingleObject failed with status 0x{:08X}",
                    other.0
                ))),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ec_lock_quiet_guard_restores_state() {
        assert!(!is_ec_lock_quiet());
        {
            let _g1 = EcQuietGuard::new(true);
            assert!(is_ec_lock_quiet());
            {
                let _g2 = EcQuietGuard::new(false);
                assert!(!is_ec_lock_quiet());
            }
            assert!(is_ec_lock_quiet());
        }
        assert!(!is_ec_lock_quiet());
    }
}
