use crate::error::{OmenError, Result};
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS,
    ERROR_SUCCESS, HANDLE,
};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex};

/// Named Win32 mutex matching C# `Config.LockPathGui`.
pub const LOCK_NAME_GUI: &str = r"Global\OmenMonGui";

/// Named Win32 mutex matching C# `Config.LockPathCli`.
pub const LOCK_NAME_CLI: &str = r"Global\OmenMonCli";

/// Reboot-scoped lock file base name matching C# `Config.LockNameMux`.
pub const LOCK_NAME_MUX: &str = "OmenMon-Mux";

/// RAII single-instance guard backed by a Win32 named mutex (`CreateMutexW`).
///
/// Mirrors C# `App.cs` mutex exclusivity (`Global\OmenMonGui` / `Global\OmenMonCli`)
/// while automatically releasing and closing the mutex handle on `Drop`.
pub struct SingleInstanceLock {
    handle: HANDLE,
    name: String,
    owned: bool,
}

unsafe impl Send for SingleInstanceLock {}
unsafe impl Sync for SingleInstanceLock {}

impl SingleInstanceLock {
    /// Attempts to acquire a named single-instance mutex.
    ///
    /// - Returns `Ok(Some(lock))` when this process is the primary (first) instance.
    /// - Returns `Ok(None)` when another process already holds the mutex (`ERROR_ALREADY_EXISTS`
    ///   or `ERROR_ACCESS_DENIED` on an existing `Global\` mutex).
    /// - Returns `Err(...)` for invalid names or unexpected Win32 failures.
    pub fn try_acquire(name: &str) -> Result<Option<Self>> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(OmenError::Platform(
                "Single-instance mutex name cannot be empty".into(),
            ));
        }

        let wide: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            SetLastError(ERROR_SUCCESS);
            match CreateMutexW(None, true, PCWSTR(wide.as_ptr())) {
                Ok(handle) => {
                    if handle.is_invalid() {
                        return Err(OmenError::Platform(
                            "CreateMutexW returned an invalid handle".into(),
                        ));
                    }
                    let last_err = GetLastError();
                    if last_err == ERROR_ALREADY_EXISTS {
                        let _ = CloseHandle(handle);
                        return Ok(None);
                    }
                    Ok(Some(Self {
                        handle,
                        name: trimmed.to_string(),
                        owned: true,
                    }))
                }
                Err(err) => {
                    if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                        // Another session or elevated process already owns this Global\ mutex.
                        return Ok(None);
                    }
                    Err(OmenError::Windows(err))
                }
            }
        }
    }

    /// Attempts to acquire the standard GUI single-instance lock (`Global\OmenMonGui`),
    /// falling back to `Local\OmenMonGui` if `Global\` creation fails unexpectedly.
    pub fn try_acquire_gui() -> Result<Option<Self>> {
        Self::try_acquire_with_local_fallback(LOCK_NAME_GUI, r"Local\OmenMonGui")
    }

    /// Attempts to acquire the standard CLI single-instance lock (`Global\OmenMonCli`),
    /// falling back to `Local\OmenMonCli` if `Global\` creation fails unexpectedly.
    pub fn try_acquire_cli() -> Result<Option<Self>> {
        Self::try_acquire_with_local_fallback(LOCK_NAME_CLI, r"Local\OmenMonCli")
    }

    fn try_acquire_with_local_fallback(primary: &str, fallback: &str) -> Result<Option<Self>> {
        match Self::try_acquire(primary) {
            Ok(opt) => Ok(opt),
            Err(_) => Self::try_acquire(fallback),
        }
    }

    /// Returns the mutex name held by this guard.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns `true` if this guard holds initial ownership of the mutex.
    pub fn is_primary(&self) -> bool {
        self.owned
    }
}

impl Drop for SingleInstanceLock {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                if self.owned {
                    let _ = ReleaseMutex(self.handle);
                }
                let _ = CloseHandle(self.handle);
            }
            self.handle = HANDLE::default();
            self.owned = false;
        }
    }
}

/// Reboot-scoped one-shot state marker matching C# `Library/OnlyOnce.cs`.
///
/// Creates a marker file in `%TEMP%` (or a specified directory) and schedules it
/// for deletion on next reboot via `MoveFileExW(..., None, MOVEFILE_DELAY_UNTIL_REBOOT)`.
#[derive(Debug, Clone)]
pub struct RebootOnceLock {
    path: PathBuf,
    is_first_time: bool,
}

impl RebootOnceLock {
    /// Checks whether `name` has not yet been triggered since the last reboot and,
    /// if so, creates `<TEMP>\<name>.txt` and schedules it for removal on reboot.
    pub fn check_and_mark(name: &str) -> Result<Self> {
        let dir = std::env::temp_dir();
        Self::check_and_mark_in_dir(&dir, name, true)
    }

    /// Deterministic directory-scoped variant for tests and custom lock directories.
    ///
    /// When `schedule_delete_on_reboot` is `true`, invokes `MoveFileExW` with
    /// `MOVEFILE_DELAY_UNTIL_REBOOT` (best-effort if running unprivileged).
    pub fn check_and_mark_in_dir(
        dir: &Path,
        name: &str,
        schedule_delete_on_reboot: bool,
    ) -> Result<Self> {
        let sanitized = name.trim();
        if sanitized.is_empty() {
            return Err(OmenError::Platform(
                "RebootOnceLock name cannot be empty".into(),
            ));
        }

        let path = dir.join(format!("{}.txt", sanitized));
        if path.exists() {
            return Ok(Self {
                path,
                is_first_time: false,
            });
        }

        std::fs::File::create(&path)?;
        if schedule_delete_on_reboot {
            let _ = remove_file_on_reboot(&path);
        }

        Ok(Self {
            path,
            is_first_time: true,
        })
    }

    /// Returns `true` if this was the first call since reboot (or marker removal).
    pub fn is_first_time(&self) -> bool {
        self.is_first_time
    }

    /// Returns the marker file path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Marks a file for deletion on the next system reboot (`MoveFileExW`).
pub fn remove_file_on_reboot(path: &Path) -> Result<()> {
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(PCWSTR(wide.as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tempfile::TempDir;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_mutex_name(tag: &str) -> String {
        let pid = std::process::id();
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        format!(r"Local\OmenMonUnitTest-{}-{}-{}", tag, pid, seq)
    }

    #[test]
    fn test_single_instance_lock_detects_already_exists_and_releases_on_drop() {
        let name = unique_mutex_name("reacquire");

        let first = SingleInstanceLock::try_acquire(&name)
            .expect("first acquire should succeed")
            .expect("first instance must acquire lock");
        assert!(first.is_primary());
        assert_eq!(first.name(), name);

        // Second attempt while first is held must observe ERROR_ALREADY_EXISTS -> Ok(None)
        let second = SingleInstanceLock::try_acquire(&name)
            .expect("second acquire should not return Err");
        assert!(
            second.is_none(),
            "second instance must detect existing mutex via ERROR_ALREADY_EXISTS"
        );

        // Dropping the first guard releases and closes the mutex handle
        drop(first);

        let third = SingleInstanceLock::try_acquire(&name)
            .expect("third acquire after drop should succeed")
            .expect("lock must be re-acquirable after drop");
        assert!(third.is_primary());
    }

    #[test]
    fn test_single_instance_lock_rejects_empty_name() {
        assert!(SingleInstanceLock::try_acquire("").is_err());
        assert!(SingleInstanceLock::try_acquire("   ").is_err());
    }

    #[test]
    fn test_reboot_once_lock_marks_first_run_only() {
        let dir = TempDir::new().unwrap();

        let first = RebootOnceLock::check_and_mark_in_dir(dir.path(), LOCK_NAME_MUX, false)
            .expect("first reboot-once check");
        assert!(first.is_first_time());
        assert!(first.path().exists());
        assert_eq!(
            first.path().file_name().and_then(|s| s.to_str()),
            Some("OmenMon-Mux.txt")
        );

        let second = RebootOnceLock::check_and_mark_in_dir(dir.path(), LOCK_NAME_MUX, false)
            .expect("second reboot-once check");
        assert!(!second.is_first_time());

        // Rejects empty name
        assert!(RebootOnceLock::check_and_mark_in_dir(dir.path(), "  ", false).is_err());
    }
}
