use crate::error::{EcError, EcResult};
use crate::os::security::{OwnedSecurityAttributes, SDDL_EC_MUTEX};
use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::Arc;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows::Win32::System::Threading::{
    CreateMutexW, MUTEX_MODIFY_STATE, OpenMutexW, ReleaseMutex, SYNCHRONIZATION_ACCESS_RIGHTS,
    WaitForSingleObject,
};
use windows::core::w;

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

struct EcMutexInner {
    handle: HANDLE,
}

unsafe impl Send for EcMutexInner {}
unsafe impl Sync for EcMutexInner {}

impl Drop for EcMutexInner {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

pub struct EcMutex {
    inner: Arc<EcMutexInner>,
}

impl EcMutex {
    pub fn open() -> EcResult<Self> {
        let global_name = w!("Global\\Access_EC");
        let sec_attrs = match OwnedSecurityAttributes::from_sddl(SDDL_EC_MUTEX) {
            Ok(sa) => Some(sa),
            Err(e) => {
                tracing::warn!(
                    "Failed to build WorldSid security descriptor for Access_EC mutex ({}); falling back to default DACL",
                    e
                );
                None
            }
        };
        let sa_ptr = sec_attrs.as_ref().map(OwnedSecurityAttributes::as_ptr);

        unsafe {
            // Try Global\Access_EC first (cross-session mutex across elevated and standard processes)
            let mut handle = CreateMutexW(sa_ptr, false, global_name);
            if let Err(ref err) = handle
                && err.code() == ERROR_ACCESS_DENIED.to_hresult()
            {
                // Request BOTH SYNCHRONIZE and MUTEX_MODIFY_STATE (required for ReleaseMutex).
                let rights = SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE.0 | MUTEX_MODIFY_STATE.0);
                handle = OpenMutexW(rights, false, global_name);
            }
            if handle.is_err() || handle.as_ref().map(|h| h.is_invalid()).unwrap_or(true) {
                // Fallback to local Access_EC if Global namespace is restricted
                tracing::warn!(
                    "Failed to open or create Global\\Access_EC mutex ({:?}); falling back to local Access_EC. Cross-process EC synchronization with OMEN Gaming Hub / PawnIO / HWiNFO is unavailable.",
                    handle.as_ref().err()
                );
                handle = CreateMutexW(sa_ptr, false, w!("Access_EC"));
            }

            let handle = handle.map_err(|e| EcError::MutexOpenFailed(e.to_string()))?;
            if handle.is_invalid() {
                return Err(EcError::MutexOpenFailed(
                    "CreateMutexW returned invalid handle".into(),
                ));
            }

            Ok(Self {
                inner: Arc::new(EcMutexInner { handle }),
            })
        }
    }

    fn wait_acquire(inner: &EcMutexInner, timeout_ms: u32) -> EcResult<()> {
        unsafe {
            let res = WaitForSingleObject(inner.handle, timeout_ms);
            match res {
                WAIT_OBJECT_0 => Ok(()),
                WAIT_ABANDONED => {
                    tracing::warn!(
                        "Global\\Access_EC mutex was abandoned by a terminated process; continuing with acquired lock"
                    );
                    Ok(())
                }
                WAIT_TIMEOUT => Err(EcError::MutexTimeout(timeout_ms)),
                other => Err(EcError::MutexOpenFailed(format!(
                    "WaitForSingleObject failed with status 0x{:08X}",
                    other.0
                ))),
            }
        }
    }

    /// Acquires the EC mutex, returning a lifetime-bound [`EcMutexGuard<'_>`] that cannot
    /// outlive `self` (preventing `ReleaseMutex` on a closed handle).
    pub fn lock(&self, timeout_ms: u32) -> EcResult<EcMutexGuard<'_>> {
        Self::wait_acquire(&self.inner, timeout_ms)?;
        Ok(EcMutexGuard {
            mutex: self,
            _not_send_sync: PhantomData,
        })
    }

    /// Acquires the EC mutex with an `Arc`-backed owned guard for `'static` trait objects
    /// (`EcLockBackend`). Keeps the underlying `HANDLE` open until `ReleaseMutex` completes.
    pub(crate) fn lock_owned(&self, timeout_ms: u32) -> EcResult<OwnedEcMutexGuard> {
        Self::wait_acquire(&self.inner, timeout_ms)?;
        Ok(OwnedEcMutexGuard {
            inner: Arc::clone(&self.inner),
            _not_send_sync: PhantomData,
        })
    }
}

/// Lifetime-bound RAII guard for [`EcMutex::lock`]. Marked `!Send`/`!Sync` because Win32
/// `ReleaseMutex` must execute on the thread that acquired ownership.
pub struct EcMutexGuard<'a> {
    mutex: &'a EcMutex,
    _not_send_sync: PhantomData<*mut ()>,
}

impl Drop for EcMutexGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.mutex.inner.handle);
        }
    }
}

/// Internal `Arc`-owned RAII guard keeping `EcMutexInner` alive until `ReleaseMutex` finishes.
pub(crate) struct OwnedEcMutexGuard {
    inner: Arc<EcMutexInner>,
    _not_send_sync: PhantomData<*mut ()>,
}

impl Drop for OwnedEcMutexGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.inner.handle);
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

    #[test]
    fn test_ec_mutex_sddl_allows_open_with_synchronize_and_modify_state() {
        use windows::core::PCWSTR;
        let name = format!("Local\\OmenMon_Test_Access_EC_{}", std::process::id());
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let sa = OwnedSecurityAttributes::from_sddl(SDDL_EC_MUTEX).expect("SDDL_EC_MUTEX");

        let created = unsafe { CreateMutexW(Some(sa.as_ptr()), false, PCWSTR(wide.as_ptr())) }
            .expect("CreateMutexW with SDDL_EC_MUTEX");
        let creator = EcMutex {
            inner: Arc::new(EcMutexInner { handle: created }),
        };

        let rights = SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE.0 | MUTEX_MODIFY_STATE.0);
        assert_eq!(rights.0, 0x0010_0001);
        let opened = unsafe { OpenMutexW(rights, false, PCWSTR(wide.as_ptr())) }
            .expect("OpenMutexW(SYNCHRONIZE | MUTEX_MODIFY_STATE) must succeed");
        let client = EcMutex {
            inner: Arc::new(EcMutexInner { handle: opened }),
        };

        {
            let _guard = client.lock(500).expect("client lock");
        }
        {
            let _guard = creator
                .lock(500)
                .expect("creator lock after client release");
        }
    }
}
