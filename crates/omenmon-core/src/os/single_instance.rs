use crate::error::{OmenError, Result};
use crate::os::security::OwnedSecurityAttributes;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE,
    SetLastError,
};
use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_CREATE_KEY_DISPOSITION, REG_CREATED_NEW_KEY,
    REG_OPTION_NON_VOLATILE, REG_OPTION_VOLATILE, RegCloseKey, RegCreateKeyExW,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId, ReleaseMutex};
use windows::core::PCWSTR;

/// Named Win32 mutex matching C# `Config.LockPathGui`.
pub const LOCK_NAME_GUI: &str = r"Global\OmenMonGui";

/// Named Win32 mutex matching C# `Config.LockPathCli`.
pub const LOCK_NAME_CLI: &str = r"Global\OmenMonCli";

/// Reboot-scoped lock file base name matching C# `Config.LockNameMux`.
pub const LOCK_NAME_MUX: &str = "OmenMon-Mux";

/// RAII single-instance guard backed by a Win32 named mutex (`CreateMutexW`).
///
/// Mirrors C# `App.cs` mutex exclusivity (`Global\OmenMonGui` / `Global\OmenMonCli`)
/// while automatically releasing (only on the owning thread) and closing the mutex handle on `Drop`.
pub struct SingleInstanceLock {
    handle: HANDLE,
    name: String,
    owned: bool,
    owner_thread_id: u32,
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

        let sec_attrs = match OwnedSecurityAttributes::owner_and_system_only() {
            Ok(sa) => Some(sa),
            Err(err) => {
                tracing::warn!(
                    "Failed to build owner+SYSTEM DACL for single-instance mutex '{}': {}; falling back to default DACL",
                    trimmed,
                    err
                );
                None
            }
        };
        let sa_ptr = sec_attrs.as_ref().map(OwnedSecurityAttributes::as_ptr);

        let wide: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            SetLastError(ERROR_SUCCESS);
            match CreateMutexW(sa_ptr, true, PCWSTR(wide.as_ptr())) {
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
                        owner_thread_id: GetCurrentThreadId(),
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
                // Win32 mutex ownership is thread-affine: only call ReleaseMutex on the owning thread.
                if self.owned && GetCurrentThreadId() == self.owner_thread_id {
                    let _ = ReleaseMutex(self.handle);
                }
                let _ = CloseHandle(self.handle);
            }
            self.handle = HANDLE::default();
            self.owned = false;
        }
    }
}

/// Validates a `RebootOnceLock` identifier: non-empty ASCII `[A-Za-z0-9_-]` only
/// (blocks path separators, traversal sequences, and registry subkey escapes).
fn validate_reboot_lock_name(name: &str) -> Result<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(OmenError::Platform(
            "RebootOnceLock name cannot be empty".into(),
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(OmenError::Platform(format!(
            "RebootOnceLock name '{}' contains invalid characters (allowed: [A-Za-z0-9_-])",
            trimmed
        )));
    }
    Ok(trimmed)
}

/// Reboot-scoped one-shot state marker matching C# `Library/OnlyOnce.cs`.
///
/// Uses a volatile per-user registry key (`HKCU\Software\OmenMon\BootLocks\<name>`,
/// `REG_OPTION_VOLATILE`) for [`RebootOnceLock::check_and_mark`] so the kernel
/// automatically discards markers on reboot without world-writable `%TEMP%` races,
/// and atomic `create_new(true)` files for [`RebootOnceLock::check_and_mark_in_dir`].
#[derive(Debug, Clone)]
pub struct RebootOnceLock {
    path: PathBuf,
    is_first_time: bool,
}

impl RebootOnceLock {
    /// Atomically checks whether `name` has not yet been triggered since the last reboot
    /// using a volatile registry key (`HKCU\Software\OmenMon\BootLocks\<name>`).
    ///
    /// If HKCU registry writes are blocked by policy or sandbox (`ERROR_ACCESS_DENIED`),
    /// falls back cleanly to an atomic `create_new(true)` marker in `%LOCALAPPDATA%\OmenMon\BootLocks`
    /// (or `%TEMP%\OmenMon-BootLocks`) scheduled for deletion on reboot.
    pub fn check_and_mark(name: &str) -> Result<Self> {
        let sanitized = validate_reboot_lock_name(name)?;
        match Self::check_and_mark_volatile_registry(sanitized) {
            Ok(lock) => Ok(lock),
            Err(VolatileRegError::AccessDenied) => {
                let fallback_dir = fallback_boot_lock_dir();
                std::fs::create_dir_all(&fallback_dir)?;
                Self::check_and_mark_in_dir(&fallback_dir, sanitized, true)
            }
            Err(VolatileRegError::Other(err)) => Err(err),
        }
    }

    fn check_and_mark_volatile_registry(
        sanitized: &str,
    ) -> std::result::Result<Self, VolatileRegError> {
        let parent_path = r"Software\OmenMon";
        let volatile_root = r"Software\OmenMon\BootLocks";
        let full_subkey = format!(r"{}\{}", volatile_root, sanitized);

        let parent_w: Vec<u16> = parent_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let root_w: Vec<u16> = volatile_root
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let subkey_w: Vec<u16> = full_subkey
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            // Ensure persistent parent exists so volatile `BootLocks` can be anchored under it.
            let mut parent_key = HKEY::default();
            let mut parent_disp = REG_CREATE_KEY_DISPOSITION(0);
            let res_parent = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(parent_w.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut parent_key,
                Some(&mut parent_disp),
            );
            if res_parent.is_ok() {
                let _ = RegCloseKey(parent_key);
            } else if res_parent == ERROR_ACCESS_DENIED {
                return Err(VolatileRegError::AccessDenied);
            }

            // Ensure volatile container exists (cleared automatically by kernel on reboot).
            let mut root_key = HKEY::default();
            let mut root_disp = REG_CREATE_KEY_DISPOSITION(0);
            let res_root = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(root_w.as_ptr()),
                Some(0),
                None,
                REG_OPTION_VOLATILE,
                KEY_WRITE,
                None,
                &mut root_key,
                Some(&mut root_disp),
            );
            if res_root.is_ok() {
                let _ = RegCloseKey(root_key);
            } else if res_root == ERROR_ACCESS_DENIED {
                return Err(VolatileRegError::AccessDenied);
            }

            // Atomically create or open the named volatile boot-lock key.
            let mut hkey = HKEY::default();
            let mut disposition = REG_CREATE_KEY_DISPOSITION(0);
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                Some(0),
                None,
                REG_OPTION_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                Some(&mut disposition),
            );
            if status == ERROR_ACCESS_DENIED {
                return Err(VolatileRegError::AccessDenied);
            }
            if status.is_err() {
                return Err(VolatileRegError::Other(OmenError::Platform(format!(
                    "Failed to create volatile boot lock key HKCU\\{}: {:?}",
                    full_subkey, status
                ))));
            }
            let _ = RegCloseKey(hkey);

            Ok(Self {
                path: PathBuf::from(format!(r"HKCU\{}", full_subkey)),
                is_first_time: disposition == REG_CREATED_NEW_KEY,
            })
        }
    }

    /// Deterministic directory-scoped variant for tests and custom lock directories.
    ///
    /// Uses atomic `OpenOptions::create_new(true)` (no TOCTOU race). When
    /// `schedule_delete_on_reboot` is `true`, invokes `MoveFileExW` with
    /// `MOVEFILE_DELAY_UNTIL_REBOOT` (best-effort if running unprivileged).
    pub fn check_and_mark_in_dir(
        dir: &Path,
        name: &str,
        schedule_delete_on_reboot: bool,
    ) -> Result<Self> {
        let sanitized = validate_reboot_lock_name(name)?;
        let path = dir.join(format!("{}.txt", sanitized));

        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_file) => {
                if schedule_delete_on_reboot {
                    let _ = remove_file_on_reboot(&path);
                }
                Ok(Self {
                    path,
                    is_first_time: true,
                })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(Self {
                path,
                is_first_time: false,
            }),
            Err(e) => Err(e.into()),
        }
    }

    /// Returns `true` if this was the first call since reboot (or marker removal).
    pub fn is_first_time(&self) -> bool {
        self.is_first_time
    }

    /// Returns the marker file or volatile registry key path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

enum VolatileRegError {
    AccessDenied,
    Other(OmenError),
}

fn fallback_boot_lock_dir() -> PathBuf {
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
        && !local_app_data.trim().is_empty()
    {
        let candidate = PathBuf::from(local_app_data)
            .join("OmenMon")
            .join("BootLocks");
        if std::fs::create_dir_all(&candidate).is_ok() {
            return candidate;
        }
    }
    std::env::temp_dir().join("OmenMon-BootLocks")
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
        let second =
            SingleInstanceLock::try_acquire(&name).expect("second acquire should not return Err");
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

        // Rejects empty and path-traversal names
        assert!(RebootOnceLock::check_and_mark_in_dir(dir.path(), "  ", false).is_err());
        assert!(RebootOnceLock::check_and_mark_in_dir(dir.path(), "../escape", false).is_err());
        assert!(RebootOnceLock::check_and_mark_in_dir(dir.path(), r"sub\key", false).is_err());
        assert!(RebootOnceLock::check_and_mark_in_dir(dir.path(), "has space", false).is_err());
    }

    #[test]
    fn test_reboot_once_lock_volatile_registry_first_then_repeat() {
        let pid = std::process::id();
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let key_name = format!("OmenMonUnitBootLock-{}-{}", pid, seq);

        let first = RebootOnceLock::check_and_mark(&key_name).expect("first volatile check");
        assert!(first.is_first_time());
        assert!(first.path().to_string_lossy().contains(&key_name));

        let second = RebootOnceLock::check_and_mark(&key_name).expect("repeat volatile check");
        assert!(!second.is_first_time());

        // Clean up fallback file if registry writes were sandboxed to filesystem fallback.
        if first.path().exists() {
            let _ = std::fs::remove_file(first.path());
        }

        // Path traversal rejected on volatile path too
        assert!(RebootOnceLock::check_and_mark(r"..\BadKey").is_err());
    }
}
