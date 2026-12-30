use crate::error::{OmenError, Result};
use crate::os::display::is_process_elevated;
use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, FreeLibrary, GetLastError, HANDLE, HLOCAL, HMODULE, HWND,
    LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, IsValidSecurityDescriptor, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY, TOKEN_USER,
    TokenAppContainerSid, TokenUser,
};
use windows::Win32::Storage::FileSystem::CreateDirectoryW;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{BOOL, GUID, PCWSTR, PWSTR, s, w};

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

/// Protected DACL granting full access strictly to Built-in Administrators (`BA`) and
/// `SYSTEM` (`SY`), blocking inherited ACEs (`D:P`).
pub const SDDL_PROTECTED_ADMIN_SYSTEM: &str = "D:P(A;;GA;;;BA)(A;;GA;;;SY)";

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

    /// Builds a protected owner + `SYSTEM` DACL (`D:P...`) suitable for private staging
    /// directories and single-instance mutexes.
    ///
    /// - When elevated (`is_process_elevated() == true`), grants access strictly to Built-in
    ///   Administrators (`BA`) and `SYSTEM` (`SY`), blocking ACE inheritance (`D:P`).
    /// - When non-elevated (unprivileged CLI/tests), grants access strictly to the current
    ///   user SID, `SYSTEM` (`SY`), and Administrators (`BA`) (plus AppContainer SID if present).
    pub fn owner_and_system_only() -> Result<Self> {
        Self::from_sddl_for_current_owner(SDDL_PROTECTED_ADMIN_SYSTEM)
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
        let result = if needed as usize >= std::mem::size_of::<TOKEN_USER>() {
            // Use 8-byte aligned backing (`Vec<u64>`) to satisfy `TOKEN_USER` alignment on x64.
            let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
            let mut buf = vec![0u64; words];
            if GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut c_void),
                (buf.len() * std::mem::size_of::<u64>()) as u32,
                &mut needed,
            )
            .is_ok()
            {
                let user = std::ptr::read_unaligned(buf.as_ptr() as *const TOKEN_USER);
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
        let result = if needed as usize >= std::mem::size_of::<TOKEN_APPCONTAINER_INFORMATION>() {
            // Use 8-byte aligned backing (`Vec<u64>`) to satisfy `TOKEN_APPCONTAINER_INFORMATION` alignment on x64.
            let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
            let mut buf = vec![0u64; words];
            if GetTokenInformation(
                token,
                TokenAppContainerSid,
                Some(buf.as_mut_ptr() as *mut c_void),
                (buf.len() * std::mem::size_of::<u64>()) as u32,
                &mut needed,
            )
            .is_ok()
            {
                let ac =
                    std::ptr::read_unaligned(buf.as_ptr() as *const TOKEN_APPCONTAINER_INFORMATION);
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

/// Atomically creates a new directory at `path` protected by [`OwnedSecurityAttributes::owner_and_system_only`].
///
/// Fails with an `AlreadyExists` `std::io::Error` if `path` already exists (eliminating TOCTOU
/// races and symlink pre-planting in shared/user-writable directories).
pub fn create_private_directory(path: &Path) -> std::io::Result<()> {
    let sa = OwnedSecurityAttributes::owner_and_system_only()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?;
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        match CreateDirectoryW(PCWSTR(wide.as_ptr()), Some(sa.as_ptr())) {
            Ok(()) => Ok(()),
            Err(err) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!("Directory '{}' already exists", path.display()),
                    ))
                } else {
                    Err(std::io::Error::other(format!(
                        "CreateDirectoryW('{}') failed: {}",
                        path.display(),
                        err
                    )))
                }
            }
        }
    }
}

/// Result of offline Windows Authenticode signature verification (`WinVerifyTrust`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthenticodeStatus {
    /// File carries a valid, trusted Authenticode signature.
    ValidSigned,
    /// File has no embedded Authenticode signature (`TRUST_E_NOSIGNATURE`).
    Unsigned,
    /// File signature is invalid, tampered, untrusted, or verification failed (`HRESULT`/`LONG`).
    InvalidOrUntrusted(u32),
}

// WinTrust ABI definitions (from Windows SDK `WinTrust.h` / `SoftPub.h`).
const WTD_UI_NONE: u32 = 2;
const WTD_REVOKE_NONE: u32 = 0;
const WTD_CHOICE_FILE: u32 = 1;
const WTD_STATEACTION_VERIFY: u32 = 1;
const WTD_STATEACTION_CLOSE: u32 = 2;
const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x0000_0004;
const TRUST_E_NOSIGNATURE: u32 = 0x800B_0100;
const WINTRUST_ACTION_GENERIC_VERIFY_V2: GUID =
    GUID::from_u128(0x00aa_c56b_cd44_11d0_8cc2_00c0_4fc2_95ee);

#[repr(C)]
struct WinTrustFileInfo {
    cb_struct: u32,
    pcwsz_file_path: *const u16,
    h_file: HANDLE,
    pg_known_subject: *mut GUID,
}

#[repr(C)]
struct WinTrustData {
    cb_struct: u32,
    p_policy_callback_data: *mut c_void,
    p_sip_client_data: *mut c_void,
    dw_ui_choice: u32,
    fdw_revocation_checks: u32,
    dw_union_choice: u32,
    p_file: *mut WinTrustFileInfo,
    dw_state_action: u32,
    h_wvt_state_data: HANDLE,
    pwsz_url_reference: *mut u16,
    dw_prov_flags: u32,
    dw_ui_context: u32,
    p_signature_settings: *mut c_void,
}

type WinVerifyTrustFn = unsafe extern "system" fn(HWND, *mut GUID, *mut c_void) -> i32;

struct WinTrustLibGuard(HMODULE);

impl Drop for WinTrustLibGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }
}

/// Verifies a PE executable or DLL's Authenticode signature using `wintrust.dll!WinVerifyTrust`
/// strictly offline (`WTD_REVOKE_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL`, zero network calls).
pub fn verify_authenticode_signature(path: &Path) -> AuthenticodeStatus {
    if !path.is_file() {
        return AuthenticodeStatus::InvalidOrUntrusted(0x8007_0002);
    }

    let wide_path: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let Ok(module) = LoadLibraryExW(w!("wintrust.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
        else {
            return AuthenticodeStatus::InvalidOrUntrusted(GetLastError().0);
        };
        let _lib = WinTrustLibGuard(module);

        let Some(sym) = GetProcAddress(module, s!("WinVerifyTrust")) else {
            return AuthenticodeStatus::InvalidOrUntrusted(GetLastError().0);
        };
        let win_verify_trust: WinVerifyTrustFn = std::mem::transmute(sym);

        let mut file_info = WinTrustFileInfo {
            cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
            pcwsz_file_path: wide_path.as_ptr(),
            h_file: HANDLE::default(),
            pg_known_subject: std::ptr::null_mut(),
        };

        let mut trust_data = WinTrustData {
            cb_struct: std::mem::size_of::<WinTrustData>() as u32,
            p_policy_callback_data: std::ptr::null_mut(),
            p_sip_client_data: std::ptr::null_mut(),
            dw_ui_choice: WTD_UI_NONE,
            fdw_revocation_checks: WTD_REVOKE_NONE,
            dw_union_choice: WTD_CHOICE_FILE,
            p_file: &mut file_info,
            dw_state_action: WTD_STATEACTION_VERIFY,
            h_wvt_state_data: HANDLE::default(),
            pwsz_url_reference: std::ptr::null_mut(),
            dw_prov_flags: WTD_CACHE_ONLY_URL_RETRIEVAL,
            dw_ui_context: 0,
            p_signature_settings: std::ptr::null_mut(),
        };

        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = win_verify_trust(
            HWND::default(),
            &mut action,
            (&mut trust_data as *mut WinTrustData).cast(),
        ) as u32;

        // Always close the WinTrust state handle to avoid leaking verification state.
        trust_data.dw_state_action = WTD_STATEACTION_CLOSE;
        let _ = win_verify_trust(
            HWND::default(),
            &mut action,
            (&mut trust_data as *mut WinTrustData).cast(),
        );

        match status {
            0 => AuthenticodeStatus::ValidSigned,
            TRUST_E_NOSIGNATURE => AuthenticodeStatus::Unsigned,
            other => AuthenticodeStatus::InvalidOrUntrusted(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::{ACL, GetSecurityDescriptorDacl};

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
        for sddl in [
            SDDL_EC_MUTEX,
            SDDL_FAN_DATA_PIPE,
            SDDL_ADMIN_ONLY_PIPE,
            SDDL_PROTECTED_ADMIN_SYSTEM,
        ] {
            let owned = OwnedSecurityAttributes::from_sddl_for_current_owner(sddl)
                .unwrap_or_else(|e| panic!("owner SDDL for '{}' failed: {}", sddl, e));
            assert!(owned.is_valid());
        }
        let owner_only = OwnedSecurityAttributes::owner_and_system_only()
            .expect("owner_and_system_only should build a valid descriptor");
        assert!(owner_only.is_valid());
    }

    #[test]
    fn test_create_private_directory_and_authenticode_unsigned_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let private = dir.path().join("stage-private");
        create_private_directory(&private).expect("first create_private_directory should succeed");
        assert!(private.is_dir());

        let dup = create_private_directory(&private).unwrap_err();
        assert_eq!(dup.kind(), std::io::ErrorKind::AlreadyExists);

        let unsigned = private.join("dummy.exe");
        std::fs::write(&unsigned, b"MZdummy-unsigned-payload").unwrap();
        let status = verify_authenticode_signature(&unsigned);
        assert_ne!(
            status,
            AuthenticodeStatus::ValidSigned,
            "synthetic unsigned file must never verify as ValidSigned"
        );
    }
}
