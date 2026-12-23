use crate::error::{EcError, EcResult};
use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use windows::core::{s, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const EMBEDDED_LPC_BLOB: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Resources/LpcACPIEC.bin"));
const FN_READ_IO_PORT: &str = "ioctl_pio_read";
const FN_WRITE_IO_PORT: &str = "ioctl_pio_write";

type PawnioVersionFn = unsafe extern "C" fn(*mut u32) -> i32;
type PawnioOpenFn = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type PawnioLoadFn = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32;
type PawnioExecuteFn = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    *const u64,
    usize,
    *mut u64,
    usize,
    *mut usize,
) -> i32;
type PawnioCloseFn = unsafe extern "C" fn(*mut c_void) -> i32;

pub struct PawnIoDriver {
    module: HMODULE,
    handle: *mut c_void,
    version_fn: Option<PawnioVersionFn>,
    execute_fn: PawnioExecuteFn,
    close_fn: PawnioCloseFn,
    dll_path: PathBuf,
    blob_source: &'static str,
}

unsafe impl Send for PawnIoDriver {}
unsafe impl Sync for PawnIoDriver {}

impl PawnIoDriver {
    pub fn open() -> EcResult<Self> {
        let dll_path = locate_pawnio_dll()
            .ok_or_else(|| EcError::DriverNotFound("PawnIOLib.dll not found in standard paths".into()))?;

        unsafe {
            let path_wide: Vec<u16> = dll_path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let module = LoadLibraryW(PCWSTR(path_wide.as_ptr()))
                .map_err(|e| EcError::DriverNotFound(format!("Failed to load {:?}: {}", dll_path, e)))?;

            let resolve_required = |name: windows::core::PCSTR, label: &str| -> EcResult<_> {
                match GetProcAddress(module, name) {
                    Some(addr) => Ok(addr),
                    None => {
                        let _ = FreeLibrary(module);
                        Err(EcError::DriverNotFound(format!("Symbol {} missing", label)))
                    }
                }
            };

            let open_addr = resolve_required(s!("pawnio_open"), "pawnio_open")?;
            let load_addr = resolve_required(s!("pawnio_load"), "pawnio_load")?;
            let execute_addr = resolve_required(s!("pawnio_execute"), "pawnio_execute")?;
            let close_addr = resolve_required(s!("pawnio_close"), "pawnio_close")?;

            let version_fn: Option<PawnioVersionFn> =
                GetProcAddress(module, s!("pawnio_version")).map(|addr| std::mem::transmute(addr));

            let open_fn: PawnioOpenFn = std::mem::transmute(open_addr);
            let load_fn: PawnioLoadFn = std::mem::transmute(load_addr);
            let execute_fn: PawnioExecuteFn = std::mem::transmute(execute_addr);
            let close_fn: PawnioCloseFn = std::mem::transmute(close_addr);

            let mut handle: *mut c_void = std::ptr::null_mut();
            let hr = open_fn(&mut handle);
            if hr != 0 || handle.is_null() {
                let _ = FreeLibrary(module);
                return Err(EcError::DriverOpenFailed(hr));
            }

            // Prefer the embedded, compile-time verified LpcACPIEC.bin bytecode to prevent
            // untrusted sidecar driver-module hijacking under elevated privileges.
            let (blob_data, blob_source) = load_module_blob();
            let hr_load = load_fn(handle, blob_data.as_ptr(), blob_data.len());
            if hr_load != 0 {
                let _ = close_fn(handle);
                let _ = FreeLibrary(module);
                return Err(EcError::ModuleLoadFailed(format!(
                    "pawnio_load returned 0x{:08X}",
                    hr_load
                )));
            }

            Ok(Self {
                module,
                handle,
                version_fn,
                execute_fn,
                close_fn,
                dll_path,
                blob_source,
            })
        }
    }

    pub fn pawnio_version(&self) -> EcResult<u32> {
        let version_fn = self
            .version_fn
            .ok_or_else(|| EcError::ExecuteFailed("pawnio_version symbol unavailable".into()))?;
        let mut version: u32 = 0;
        unsafe {
            let hr = version_fn(&mut version);
            if hr == 0 {
                Ok(version)
            } else {
                Err(EcError::ExecuteFailed(format!(
                    "pawnio_version failed with 0x{:08X}",
                    hr
                )))
            }
        }
    }

    pub fn dll_path(&self) -> &Path {
        &self.dll_path
    }

    pub fn blob_source(&self) -> &'static str {
        self.blob_source
    }

    pub fn execute(&self, fn_name: &str, in_array: &[u64], out_array: &mut [u64]) -> EcResult<()> {
        if self.handle.is_null() {
            return Err(EcError::NotInitialized);
        }

        let c_fn = CString::new(fn_name)
            .map_err(|_| EcError::ExecuteFailed("Invalid function name".into()))?;

        let mut return_size: usize = 0;
        let in_ptr = if in_array.is_empty() {
            std::ptr::null()
        } else {
            in_array.as_ptr()
        };
        let out_ptr = if out_array.is_empty() {
            std::ptr::null_mut()
        } else {
            out_array.as_mut_ptr()
        };

        unsafe {
            let hr = (self.execute_fn)(
                self.handle,
                c_fn.as_ptr(),
                in_ptr,
                in_array.len(),
                out_ptr,
                out_array.len(),
                &mut return_size,
            );

            if hr == 0 {
                validate_execute_return_size(fn_name, out_array.len(), return_size)?;
                Ok(())
            } else {
                Err(EcError::ExecuteFailed(format!(
                    "{} failed with 0x{:08X}",
                    fn_name, hr
                )))
            }
        }
    }

    pub fn read_io_port(&self, port: u32) -> EcResult<u8> {
        let in_arr = [port as u64];
        let mut out_arr = [0u64; 1];
        self.execute(FN_READ_IO_PORT, &in_arr, &mut out_arr)?;
        Ok((out_arr[0] & 0xFF) as u8)
    }

    pub fn write_io_port(&self, port: u32, value: u8) -> EcResult<()> {
        let in_arr = [port as u64, value as u64];
        self.execute(FN_WRITE_IO_PORT, &in_arr, &mut [])
    }
}

impl Drop for PawnIoDriver {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = (self.close_fn)(self.handle);
                let _ = FreeLibrary(self.module);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

fn locate_pawnio_dll() -> Option<PathBuf> {
    // Search trusted, ACL-protected system installation paths FIRST to prevent elevated DLL
    // planting in a writable working/executable directory.

    // 1. Registry hint HKLM\SOFTWARE\PawnIO\InstallDir (REG_SZ or expanded REG_EXPAND_SZ)
    if let Some(dir) = read_registry_install_dir() {
        let candidate = PathBuf::from(dir).join("PawnIOLib.dll");
        if candidate.exists() {
            return Some(candidate);
        }
    }

    // 2. Standard Program Files installation paths
    let paths = [
        r"C:\Program Files\PawnIO\PawnIOLib.dll",
        r"C:\Program Files (x86)\PawnIO\PawnIOLib.dll",
    ];

    for path_str in paths {
        let path = PathBuf::from(path_str);
        if path.exists() {
            return Some(path);
        }
    }

    // 3. Fallback: side-by-side with current executable (portable deployments)
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(parent) = exe_path.parent()
    {
        let candidate = parent.join("PawnIOLib.dll");
        if candidate.exists() {
            return Some(candidate);
        }
    }

    None
}

fn read_registry_install_dir() -> Option<String> {
    unsafe {
        use windows::Win32::System::Registry::{
            RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
        };

        let subkey: Vec<u16> = "SOFTWARE\\PawnIO\0".encode_utf16().collect();
        let value_name: Vec<u16> = "InstallDir\0".encode_utf16().collect();

        let mut buf = [0u16; 512];
        let mut buf_size = (buf.len() * 2) as u32;

        // `RRF_RT_REG_SZ` (without `RRF_NOEXPAND`) accepts both REG_SZ and REG_EXPAND_SZ
        // and lets Windows expand environment variables and NUL-terminate automatically.
        let status = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut buf_size),
        );

        if status.is_ok() && buf_size >= 2 {
            return decode_reg_sz_utf16(&buf, buf_size);
        }
    }
    None
}

fn validate_execute_return_size(
    fn_name: &str,
    expected_out_len: usize,
    return_size: usize,
) -> EcResult<()> {
    if expected_out_len > 0 && return_size < expected_out_len {
        return Err(EcError::ExecuteFailed(format!(
            "{} returned {} elements, expected at least {}",
            fn_name, return_size, expected_out_len
        )));
    }
    Ok(())
}

#[cfg(test)]
fn is_supported_reg_string_type(raw_type: u32) -> bool {
    use windows::Win32::System::Registry::{REG_EXPAND_SZ, REG_SZ};
    raw_type == REG_SZ.0 || raw_type == REG_EXPAND_SZ.0
}

fn decode_reg_sz_utf16(buf: &[u16], buf_size: u32) -> Option<String> {
    let u16_len = (buf_size as usize / 2).min(buf.len());
    if u16_len == 0 {
        return None;
    }
    let decoded = String::from_utf16_lossy(&buf[..u16_len]);
    let trimmed = decoded.trim_end_matches('\0');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn load_module_blob() -> (Vec<u8>, &'static str) {
    // Always prefer the embedded compile-time verified LpcACPIEC.bin blob over any untrusted
    // sidecar file in the executable directory (prevents elevated kernel-module hijack).
    if !EMBEDDED_LPC_BLOB.is_empty() {
        return (EMBEDDED_LPC_BLOB.to_vec(), "embedded");
    }

    if let Ok(exe_path) = std::env::current_exe()
        && let Some(parent) = exe_path.parent()
    {
        let side_path = parent.join("LpcACPIEC.bin");
        if let Ok(data) = std::fs::read(&side_path) {
            return (data, "sidecar");
        }
    }

    (Vec::new(), "empty")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_embedded_lpc_blob_is_non_empty() {
        assert!(!EMBEDDED_LPC_BLOB.is_empty());
        assert!(EMBEDDED_LPC_BLOB.len() >= 1024);
    }

    #[test]
    fn test_decode_reg_sz_utf16_handles_nul_and_non_nul_termination() {
        let nul_terminated: Vec<u16> = "C:\\Program Files\\PawnIO\0"
            .encode_utf16()
            .collect();
        assert_eq!(
            decode_reg_sz_utf16(&nul_terminated, (nul_terminated.len() * 2) as u32),
            Some("C:\\Program Files\\PawnIO".to_string())
        );

        let no_nul: Vec<u16> = "C:\\PawnIO".encode_utf16().collect();
        assert_eq!(
            decode_reg_sz_utf16(&no_nul, (no_nul.len() * 2) as u32),
            Some("C:\\PawnIO".to_string())
        );

        let only_nuls = [0u16, 0u16];
        assert_eq!(decode_reg_sz_utf16(&only_nuls, 4), None);
    }

    #[test]
    fn test_validate_execute_return_size_and_reg_string_type() {
        use windows::Win32::System::Registry::{REG_BINARY, REG_DWORD, REG_EXPAND_SZ, REG_SZ};

        // Empty output buffer allows return_size == 0
        assert!(validate_execute_return_size("ioctl_pio_write", 0, 0).is_ok());
        // Sufficient return_size succeeds
        assert!(validate_execute_return_size("ioctl_pio_read", 1, 1).is_ok());
        assert!(validate_execute_return_size("ioctl_pio_read", 1, 2).is_ok());
        // Short return_size fails cleanly
        let err = validate_execute_return_size("ioctl_pio_read", 1, 0).unwrap_err();
        assert!(matches!(err, EcError::ExecuteFailed(_)));
        assert!(err.to_string().contains("expected at least 1"));

        // Registry type validation allows REG_SZ and REG_EXPAND_SZ only
        assert!(is_supported_reg_string_type(REG_SZ.0));
        assert!(is_supported_reg_string_type(REG_EXPAND_SZ.0));
        assert!(!is_supported_reg_string_type(REG_DWORD.0));
        assert!(!is_supported_reg_string_type(REG_BINARY.0));
    }
}
