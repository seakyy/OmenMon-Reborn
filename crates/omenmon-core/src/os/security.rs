use crate::error::{OmenError, Result};
use crate::os::display::is_process_elevated;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, IsValidSecurityDescriptor, TokenAppContainerSid, TokenUser,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// SDDL for `Global\Access_EC` mutex: Administrators & SYSTEM full control,
/// Everyone (`WD`) `MUTEX_ALL_ACCESS` (`0x001F0001`) for cross-process EC lock parity
/// with C# `Hardware/EcMutex.cs` (`WorldSid` + `MutexRights.FullControl`) and HWiNFO.
pub const SDDL_EC_MUTEX: &str = "D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;0x001F0001;;;WD)";

/// SDDL for `\\.\pipe\OmenMon_FanData` outbound telemetry stream: Administrators & SYSTEM
/// full control, Authenticated Users (`AU`) `GENERIC_READ` so non-elevated overlays/DeltaT
/// clients can read fan RPMs without creating competing server instances.
pub const SDDL_FAN_DATA_PIPE: &str = "D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;GR;;;AU)";

/// SDDL for `\\.\pipe\OmenMonGuiIpc` command pipe: strictly Administrators & SYSTEM only
/// to prevent non-elevated processes from invoking privileged hardware/exec commands.
pub const SDDL_ADMIN_ONLY_PIPE: &str = "D:(A;;GA;;;BA)(A;;GA;;;SY)";

/// RAII wrapper owning a `LocalAlloc`-backed Win32 `PSECURITY_DESCRIPTOR` parsed from SDDL
/// together with a `SECURITY_ATTRIBUTES` pointing at it.
///
/// Moving `OwnedSecurityAttributes` is safe because `sa.lpSecurityDescriptor` points to the
/// heap buffer allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`, not into
/// `Self`. The buffer is freed automatically via `LocalFree` on `Drop`.
pub struct OwnedSecurityAttributes {
    sd: PSECURITY_DESCRIPTOR,
    sa: SECURITY_ATTRIBUTES,
}

// SAFETY: The owned security descriptor is an immutable kernel-compatible heap buffer
// freed exclusively when this struct drops.
unsafe impl Send for OwnedSecurityAttributes {}
unsafe impl Sync for OwnedSecurityAttributes {}

impl OwnedSecurityAttributes {
    /// Parses a Windows SDDL string into an owned `SECURITY_ATTRIBUTES`.
    pub fn from_sddl(sddl: &str) -> Result<Self> {
        let trimmed = sddl.trim();
        if trimmed.is_empty() {
            return Err(OmenError::Platform(
                "SDDL security descriptor string cannot be empty".into(),
            ));
        }

        let wide: Vec<u16> = OsStr::new(trimmed)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(wide.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .map_err(|e| {
                OmenError::Platform(format!(
                    "ConvertStringSecurityDescriptorToSecurityDescriptorW failed for '{}': {}",
                    trimmed, e
                ))
            })?;
        }

        if sd.0.is_null() {
            return Err(OmenError::Platform(format!(
                "SDDL conversion returned null security descriptor for '{}'",
                trimmed
            )));
        }

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: BOOL(0),
        };

        Ok(Self { sd, sa })
    }

    /// Builds an `OwnedSecurityAttributes` from `base_sddl` for a kernel object owned by
    /// the current process (such as a multi-instance named pipe server).
    ///
    /// - When elevated (`is_process_elevated() == true`), uses `base_sddl` verbatim so
    ///   production least-privilege DACLs (`BA`/`SY` + intended client ACEs) are never widened.
    /// - When non-elevated (e.g. unit tests or unprivileged runs, where `BA` is deny-only)
    ///   or inside a Windows AppContainer, appends `(A;;GA;;;<current_user_sid>)` (and
    ///   `(A;;GA;;;<appcontainer_sid>)` if present) so the owning process can create
    ///   additional pipe instances and connect to its own test pipes cleanly.
    pub fn from_sddl_for_current_owner(base_sddl: &str) -> Result<Self> {
        if is_process_elevated() {
            return Self::from_sddl(base_sddl);
        }

        let mut effective = base_sddl.trim().to_string();
        if effective.is_empty() {
            return Err(OmenError::Platform(
                "SDDL security descriptor string cannot be empty".into(),
            ));
        }
        if let Some(user_sid) = current_token_user_sid_string() {
            effective.push_str(&format!("(A;;GA;;;{})", user_sid));
        }
        if let Some(ac_sid) = current_token_appcontainer_sid_string() {
            effective.push_str(&format!("(A;;GA;;;{})", ac_sid));
        }
        Self::from_sddl(&effective)
    }

    /// Returns a pointer suitable for passing to Win32 `CreateMutexW` / `CreateNamedPipeW`.
    pub fn as_ptr(&self) -> *const SECURITY_ATTRIBUTES {
        &self.sa as *const SECURITY_ATTRIBUTES
    }

    /// Returns `true` if Win32 `IsValidSecurityDescriptor` validates the underlying descriptor.
    pub fn is_valid(&self) -> bool {
        !self.sd.0.is_null() && unsafe { IsValidSecurityDescriptor(self.sd).as_bool() }
    }
}

impl Drop for OwnedSecurityAttributes {
    fn drop(&mut self) {
        if !self.sd.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.sd.0)));
            }
            self.sd = PSECURITY_DESCRIPTOR::default();
            self.sa.lpSecurityDescriptor = std::ptr::null_mut();
        }
    }
}

unsafe fn sid_to_string(sid: PSID) -> Option<String> {
    if sid.is_invalid() {
        return None;
    }
    let mut wide_ptr = PWSTR::null();
    if unsafe { ConvertSidToStringSidW(sid, &mut wide_ptr) }.is_err() || wide_ptr.is_null() {
        return None;
    }
    let result = unsafe { wide_ptr.to_string() }.ok();
    unsafe {
        let _ = LocalFree(Some(HLOCAL(wide_ptr.0 as *mut std::ffi::c_void)));
    }
    result
}

fn current_token_user_sid_string() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;

        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        let result = if needed > 0 {
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
                needed,
                &mut needed,
            )
            .is_ok()
            {
                let user = &*(buf.as_ptr() as *const TOKEN_USER);
                sid_to_string(user.User.Sid)
            } else {
                None
            }
        } else {
            None
        };

        let _ = CloseHandle(token);
        result
    }
}

fn current_token_appcontainer_sid_string() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;

        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenAppContainerSid, None, 0, &mut needed);
        let result = if needed > 0 {
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenAppContainerSid,
                Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
                needed,
                &mut needed,
            )
            .is_ok()
            {
                let ac = &*(buf.as_ptr() as *const TOKEN_APPCONTAINER_INFORMATION);
                sid_to_string(ac.TokenAppContainer)
            } else {
                None
            }
        } else {
            None
        };

        let _ = CloseHandle(token);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::{GetSecurityDescriptorDacl, ACL};

    #[test]
    fn test_sddl_constants_produce_valid_descriptors_with_present_dacl() {
        for sddl in [SDDL_EC_MUTEX, SDDL_FAN_DATA_PIPE, SDDL_ADMIN_ONLY_PIPE] {
            let owned = OwnedSecurityAttributes::from_sddl(sddl)
                .unwrap_or_else(|e| panic!("SDDL '{}' should parse cleanly: {}", sddl, e));
            assert!(owned.is_valid(), "SDDL '{}' must be valid", sddl);
            assert!(!owned.as_ptr().is_null());

            let mut dacl_present = BOOL(0);
            let mut dacl_ptr: *mut ACL = std::ptr::null_mut();
            let mut dacl_defaulted = BOOL(0);
            unsafe {
                GetSecurityDescriptorDacl(
                    owned.sd,
                    &mut dacl_present,
                    &mut dacl_ptr,
                    &mut dacl_defaulted,
                )
                .expect("GetSecurityDescriptorDacl should succeed");
            }
            assert!(
                dacl_present.as_bool(),
                "SDDL '{}' must have explicit DACL present",
                sddl
            );
            assert!(
                !dacl_ptr.is_null(),
                "SDDL '{}' must not have a null (unrestricted) DACL",
                sddl
            );
        }
    }

    #[test]
    fn test_invalid_and_empty_sddl_rejected() {
        assert!(OwnedSecurityAttributes::from_sddl("").is_err());
        assert!(OwnedSecurityAttributes::from_sddl("   ").is_err());
        assert!(OwnedSecurityAttributes::from_sddl("NOT_VALID_SDDL!!!").is_err());
        assert!(OwnedSecurityAttributes::from_sddl_for_current_owner("").is_err());
    }

    #[test]
    fn test_from_sddl_for_current_owner_builds_valid_descriptors() {
        for sddl in [SDDL_EC_MUTEX, SDDL_FAN_DATA_PIPE, SDDL_ADMIN_ONLY_PIPE] {
            let owned = OwnedSecurityAttributes::from_sddl_for_current_owner(sddl)
                .unwrap_or_else(|e| panic!("owner SDDL for '{}' failed: {}", sddl, e));
            assert!(owned.is_valid());
        }
    }
}
