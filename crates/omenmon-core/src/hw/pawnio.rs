use crate::error::{EcError, EcResult};
use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;
use windows::core::{s, PCWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

unsafe extern "system" {
    fn FreeLibrary(hLibModule: HMODULE) -> i32;
}

const EMBEDDED_LPC_BLOB: &[u8] = include_bytes!("../../../../resources/LpcACPIEC.bin");
const FN_READ_IO_PORT: &str = "ioctl_pio_read";
const FN_WRITE_IO_PORT: &str = "ioctl_pio_write";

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
    execute_fn: PawnioExecuteFn,
    close_fn: PawnioCloseFn,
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

            let open_addr = GetProcAddress(module, s!("pawnio_open"))
                .ok_or_else(|| EcError::DriverNotFound("Symbol pawnio_open missing".into()))?;
            let load_addr = GetProcAddress(module, s!("pawnio_load"))
                .ok_or_else(|| EcError::DriverNotFound("Symbol pawnio_load missing".into()))?;
            let execute_addr = GetProcAddress(module, s!("pawnio_execute"))
                .ok_or_else(|| EcError::DriverNotFound("Symbol pawnio_execute missing".into()))?;
            let close_addr = GetProcAddress(module, s!("pawnio_close"))
                .ok_or_else(|| EcError::DriverNotFound("Symbol pawnio_close missing".into()))?;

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

            // Load module blob: check side-by-side LpcACPIEC.bin first, fallback to embedded blob
            let blob_data = load_module_blob();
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
                execute_fn,
                close_fn,
            })
        }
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
    // 1. Check side-by-side with current executable
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            let candidate = parent.join("PawnIOLib.dll");
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }

    // 2. Check registry hint HKLM\SOFTWARE\PawnIO\InstallDir
    if let Some(dir) = read_registry_install_dir() {
        let candidate = PathBuf::from(dir).join("PawnIOLib.dll");
        if candidate.exists() {
            return Some(candidate);
        }
    }

    // 3. Check Program Files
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

    None
}

fn read_registry_install_dir() -> Option<String> {
    unsafe {
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
        };

        let subkey: Vec<u16> = "SOFTWARE\\PawnIO\0".encode_utf16().collect();
        let value_name: Vec<u16> = "InstallDir\0".encode_utf16().collect();

        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_ok()
        {
            let mut buf = [0u16; 512];
            let mut buf_size = (buf.len() * 2) as u32;
            let mut val_type = REG_SZ;

            let query_res = RegQueryValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut val_type),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut buf_size),
            );

            let _ = RegCloseKey(hkey);

            if query_res.is_ok() && buf_size > 2 {
                let len = (buf_size as usize / 2).saturating_sub(1);
                return Some(String::from_utf16_lossy(&buf[..len]));
            }
        }
    }
    None
}

fn load_module_blob() -> Vec<u8> {
    // 1. Check side-by-side LpcACPIEC.bin
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            let side_path = parent.join("LpcACPIEC.bin");
            if let Ok(data) = std::fs::read(&side_path) {
                return data;
            }
        }
    }

    // 2. Return embedded blob
    EMBEDDED_LPC_BLOB.to_vec()
}
