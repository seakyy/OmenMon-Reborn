use crate::error::{BiosError, BiosResult};
use crate::hw::bios_types::*;
use std::sync::Mutex;
use windows::core::{BSTR, Interface};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOLE_AUTHENTICATION_CAPABILITIES, RPC_C_AUTHN_LEVEL_CALL,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayUnaccessData,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{
    VariantClear, VariantInit, VARIANT, VARENUM, VT_ARRAY, VT_I4, VT_UI1, VT_UI4, VT_UNKNOWN,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_GENERIC_FLAG_TYPE,
};

pub struct BiosSession {
    services: IWbemServices,
    instance_path: BSTR,
}

unsafe impl Send for BiosSession {}
unsafe impl Sync for BiosSession {}

// Global synchronization lock across threads to prevent ACPI/SMI mailbox collision
static BIOS_LOCK: Mutex<()> = Mutex::new(());

impl BiosSession {
    pub fn connect() -> BiosResult<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(BiosError::ComInit)?;

            let namespace = BSTR::from(r"root\wmi");
            let empty = BSTR::new();
            let services = locator
                .ConnectServer(&namespace, &empty, &empty, &empty, 0, &empty, None)
                .map_err(|e| BiosError::WmiConnect("root\\wmi".to_string(), e))?;

            let _ = CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                windows::Win32::System::Com::RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOLE_AUTHENTICATION_CAPABILITIES(0),
            );

            let instance_path = BSTR::from(r#"hpqBIntM.InstanceName="ACPI\PNP0C14\0_0""#);

            Ok(Self {
                services,
                instance_path,
            })
        }
    }

    /// Low-level BIOS command execution via WMI method `hpqBIOSInt{out_size}`
    pub fn send(
        &self,
        command: BiosCmd,
        command_type: u32,
        in_data: Option<&[u8]>,
        out_data_size: usize,
    ) -> BiosResult<(i32, Vec<u8>)> {
        let _guard = BIOS_LOCK.lock().unwrap();

        unsafe {
            // Get class definition for hpqBIntM to retrieve method signature
            let class_name = BSTR::from("hpqBIntM");
            let mut class_obj: Option<IWbemClassObject> = None;
            self.services
                .GetObject(&class_name, WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut class_obj), None)
                .map_err(BiosError::WmiQuery)?;
            let class_obj = class_obj.ok_or_else(|| BiosError::WmiNotFound("hpqBIntM".into()))?;

            let method_name = BSTR::from(format!("hpqBIOSInt{}", out_data_size));
            let mut in_param_def: Option<IWbemClassObject> = None;
            class_obj
                .GetMethod(&method_name, 0, &mut in_param_def, std::ptr::null_mut())
                .map_err(|e| BiosError::MethodInvoke(method_name.to_string(), e))?;
            let in_param_def = in_param_def
                .ok_or_else(|| BiosError::WmiNotFound(format!("{}:InParamDef", method_name)))?;

            let in_params = in_param_def.SpawnInstance(0).map_err(BiosError::WmiQuery)?;

            // Spawn hpqBDataIn instance for the InData parameter
            let data_in_class_name = BSTR::from("hpqBDataIn");
            let mut data_in_class: Option<IWbemClassObject> = None;
            self.services
                .GetObject(&data_in_class_name, WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut data_in_class), None)
                .map_err(BiosError::WmiQuery)?;
            let data_in_class = data_in_class
                .ok_or_else(|| BiosError::WmiNotFound("hpqBDataIn".into()))?;

            let data_in_instance = data_in_class.SpawnInstance(0).map_err(BiosError::WmiQuery)?;

            // Set Sign: 4 bytes SECU [0x53, 0x45, 0x43, 0x55]
            let mut sign_var = create_byte_array_variant(&[0x53, 0x45, 0x43, 0x55])?;
            let sign_prop = BSTR::from("Sign");
            let _ = data_in_instance.Put(&sign_prop, 0, &sign_var, 0);
            let _ = VariantClear(&mut sign_var);

            // Set Command
            let mut cmd_var = create_u32_variant(command as u32);
            let cmd_prop = BSTR::from("Command");
            let _ = data_in_instance.Put(&cmd_prop, 0, &cmd_var, 0);
            let _ = VariantClear(&mut cmd_var);

            // Set CommandType
            let mut type_var = create_u32_variant(command_type);
            let type_prop = BSTR::from("CommandType");
            let _ = data_in_instance.Put(&type_prop, 0, &type_var, 0);
            let _ = VariantClear(&mut type_var);

            // Set Size and hpqBData
            let size = in_data.map(|d| d.len()).unwrap_or(0) as u32;
            let mut size_var = create_u32_variant(size);
            let size_prop = BSTR::from("Size");
            let _ = data_in_instance.Put(&size_prop, 0, &size_var, 0);
            let _ = VariantClear(&mut size_var);

            if let Some(data) = in_data {
                let mut data_var = create_byte_array_variant(data)?;
                let data_prop = BSTR::from("hpqBData");
                let _ = data_in_instance.Put(&data_prop, 0, &data_var, 0);
                let _ = VariantClear(&mut data_var);
            }

            // Put InData into in_params
            let in_data_prop = BSTR::from("InData");
            let mut in_data_var = create_object_variant(&data_in_instance);
            let _ = in_params.Put(&in_data_prop, 0, &in_data_var, 0);
            let _ = VariantClear(&mut in_data_var);

            // Invoke Method
            let mut out_params: Option<IWbemClassObject> = None;
            self.services
                .ExecMethod(
                    &self.instance_path,
                    &method_name,
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    &in_params,
                    Some(&mut out_params),
                    None,
                )
                .map_err(|e| BiosError::MethodInvoke(method_name.to_string(), e))?;

            let out_params = out_params
                .ok_or_else(|| BiosError::WmiNotFound(format!("{}:OutParams", method_name)))?;

            // Retrieve OutData
            let out_data_prop = BSTR::from("OutData");
            let mut out_data_var = VariantInit();
            out_params
                .Get(&out_data_prop, 0, &mut out_data_var, None, None)
                .map_err(BiosError::WmiQuery)?;

            let out_instance = get_object_from_variant(&out_data_var)
                .ok_or_else(|| BiosError::WmiNotFound("OutData instance".into()))?;

            // Read return code
            let ret_code_prop = BSTR::from("rwReturnCode");
            let mut ret_code_var = VariantInit();
            out_instance
                .Get(&ret_code_prop, 0, &mut ret_code_var, None, None)
                .map_err(BiosError::WmiQuery)?;
            let code = get_i32_from_variant(&ret_code_var);
            let _ = VariantClear(&mut ret_code_var);

            // Read output Data buffer if expected
            let mut out_buffer = Vec::new();
            if out_data_size > 0 {
                let data_prop = BSTR::from("Data");
                let mut data_var = VariantInit();
                if out_instance.Get(&data_prop, 0, &mut data_var, None, None).is_ok() {
                    out_buffer = get_bytes_from_variant(&data_var);
                }
                let _ = VariantClear(&mut data_var);
            }

            let _ = VariantClear(&mut out_data_var);

            Ok((code, out_buffer))
        }
    }

    /// Validates the BIOS return code with soft-failure for known benign codes (1, 4, 6, 46)
    pub fn check(&self, code: i32, force: bool) -> BiosResult<()> {
        match code {
            0 => Ok(()),
            1 | 4 | 6 | 46 => {
                // Soft-failure: feature not supported on this platform/firmware (observed on Transcend 14)
                Ok(())
            }
            3 => {
                if force {
                    Err(BiosError::CommandUnavailable)
                } else {
                    Ok(())
                }
            }
            5 => {
                if force {
                    Err(BiosError::BufferSizeInsufficient)
                } else {
                    Ok(())
                }
            }
            -1 => Err(BiosError::ClientException),
            other => {
                if force {
                    Err(BiosError::ErrorCode(other))
                } else {
                    Ok(())
                }
            }
        }
    }

    // ---------------- High-Level BIOS Operations ----------------

    pub fn get_backlight(&self) -> BiosResult<Backlight> {
        let (rc, data) = self.send(BiosCmd::Keyboard, 0x04, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if data.is_empty() || data[0] == 0x64 {
            Ok(Backlight::Off)
        } else {
            Ok(Backlight::On)
        }
    }

    pub fn set_backlight(&self, val: Backlight) -> BiosResult<()> {
        let (rc, _) = self.send(BiosCmd::Keyboard, 0x05, Some(&[val as u8, 0, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn get_color_table(&self) -> BiosResult<ColorTable> {
        let (rc, data) = self.send(BiosCmd::Keyboard, 0x02, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        Ok(ColorTable::from_bytes(&data))
    }

    pub fn set_color_table(&self, table: &ColorTable) -> BiosResult<()> {
        let bytes = table.to_bytes();
        let (rc, _) = self.send(BiosCmd::Keyboard, 0x03, Some(&bytes), 0)?;
        self.check(rc, true)
    }

    pub fn get_fan_count(&self) -> BiosResult<u8> {
        let (rc, data) = self.send(BiosCmd::Default, 0x10, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        Ok(data.first().copied().unwrap_or(2))
    }

    pub fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
        let (rc, data) = self.send(BiosCmd::Default, 0x2D, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        if data.len() >= 2 {
            Ok((data[0], data[1]))
        } else {
            Ok((0, 0))
        }
    }

    pub fn set_fan_level(&self, fan1: u8, fan2: u8) -> BiosResult<()> {
        // Ping fan count query first (Linux hp-wmi & 8BAC BIOS requirement)
        let _ = self.send(BiosCmd::Default, 0x10, Some(&[0]), 4);
        let (rc, _) = self.send(BiosCmd::Default, 0x2E, Some(&[fan1, fan2, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
        let (rc, _) = self.send(BiosCmd::Default, 0x1A, Some(&[0xFF, mode as u8, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn get_max_fan(&self) -> BiosResult<bool> {
        let (rc, data) = self.send(BiosCmd::Default, 0x26, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        Ok(data.first().map(|b| (b & 1) != 0).unwrap_or(false))
    }

    pub fn set_max_fan(&self, enable: bool) -> BiosResult<()> {
        let val = if enable { 1u8 } else { 0u8 };
        let (rc, _) = self.send(BiosCmd::Default, 0x27, Some(&[val, 0, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
        let (rc, data) = self.send(BiosCmd::GpuMode, 0x52, None, 4)?;
        if rc == 0 && !data.is_empty() {
            return Ok(match data[0] {
                1 => GpuMode::Discrete,
                2 => GpuMode::Optimus,
                _ => GpuMode::Hybrid,
            });
        }
        // Fallback to Cmd::Legacy
        let (_, fallback) = self.send(BiosCmd::Legacy, 0x52, None, 4)?;
        Ok(match fallback.first().copied().unwrap_or(0) {
            1 => GpuMode::Discrete,
            2 => GpuMode::Optimus,
            _ => GpuMode::Hybrid,
        })
    }

    pub fn set_gpu_mode(&self, mode: GpuMode) -> BiosResult<()> {
        let (rc, _) = self.send(BiosCmd::GpuMode, 0x52, Some(&[mode as u8, 0, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
        let (rc, data) = self.send(BiosCmd::Default, 0x21, Some(&[0, 0, 0, 0]), 4)?;
        if rc != 0 || data.is_empty() {
            return Ok(GpuPowerData::default());
        }
        Ok(GpuPowerData::from_bytes(&data))
    }

    pub fn set_gpu_power(&self, power: &GpuPowerData) -> BiosResult<()> {
        let bytes = power.to_bytes();
        let (rc, _) = self.send(BiosCmd::Default, 0x22, Some(&bytes), 0)?;
        self.check(rc, true)
    }

    pub fn set_cpu_power(&self, power: &CpuPowerData) -> BiosResult<()> {
        let bytes = power.to_bytes();
        let (rc, _) = self.send(BiosCmd::Default, 0x29, Some(&bytes), 0)?;
        self.check(rc, true)
    }

    pub fn set_cpu_power1(&self, pl1: u8) -> BiosResult<()> {
        let mut power = CpuPowerData::default();
        power.limit1 = pl1;
        power.limit2 = pl1;
        self.set_cpu_power(&power)
    }

    pub fn set_cpu_power4(&self, pl4: u8) -> BiosResult<()> {
        let mut power = CpuPowerData::default();
        power.limit4 = pl4;
        self.set_cpu_power(&power)
    }

    pub fn set_cpu_power_with_gpu(&self, limit: u8) -> BiosResult<()> {
        let mut power = CpuPowerData::default();
        power.limit_with_gpu = limit;
        self.set_cpu_power(&power)
    }

    pub fn get_temperature(&self) -> BiosResult<u8> {
        let (rc, data) = self.send(BiosCmd::Default, 0x23, Some(&[1, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        Ok(data.first().copied().unwrap_or(0))
    }

    pub fn get_throttling(&self) -> BiosResult<Throttling> {
        let (rc, data) = self.send(BiosCmd::Default, 0x35, Some(&[0, 4, 0, 0]), 128)?;
        if rc != 0 || data.len() < 2 {
            return Ok(Throttling::Unknown);
        }
        Ok(match data[1] {
            1 => Throttling::On,
            4 => Throttling::Default,
            _ => Throttling::Unknown,
        })
    }

    pub fn get_born_date(&self) -> BiosResult<String> {
        let (rc, data) = self.send(BiosCmd::Legacy, 0x10, None, 128)?;
        self.check(rc, false)?;
        if data.len() >= 8 {
            Ok(String::from_utf8_lossy(&data[0..8]).to_string())
        } else {
            Ok(String::new())
        }
    }

    pub fn get_system(&self) -> BiosResult<SystemData> {
        let (rc, data) = self.send(BiosCmd::Default, 0x28, None, 128)?;
        self.check(rc, false)?;
        Ok(SystemData::from_bytes(&data))
    }

    pub fn has_backlight(&self) -> BiosResult<bool> {
        let (_, data) = self.send(BiosCmd::Keyboard, 0x01, Some(&[0, 0, 0, 0]), 4)?;
        Ok(data.first().map(|b| (b & 1) != 0).unwrap_or(false))
    }

    pub fn has_overclock(&self) -> BiosResult<u8> {
        let (_, data) = self.send(BiosCmd::Default, 0x35, Some(&[0, 0, 0, 0]), 128)?;
        Ok(data.get(2).copied().unwrap_or(0))
    }

    pub fn has_memory_overclock(&self) -> BiosResult<u8> {
        let (_, data) = self.send(BiosCmd::Default, 0x18, Some(&[0, 0, 0, 0]), 128)?;
        Ok(data.get(2).copied().unwrap_or(0))
    }

    pub fn has_undervolt_bios(&self) -> BiosResult<u8> {
        let (_, data) = self.send(BiosCmd::Default, 0x35, Some(&[0, 0, 0, 0]), 128)?;
        Ok(data.get(2).copied().unwrap_or(0))
    }

    pub fn set_idle(&self, on: bool) -> BiosResult<()> {
        let val = if on { 1u8 } else { 0u8 };
        let (rc, _) = self.send(BiosCmd::Default, 0x31, Some(&[val, 0, 0, 0]), 4)?;
        self.check(rc, true)
    }

    pub fn set_memory_xmp(&self, enable: bool) -> BiosResult<()> {
        let val = if enable { 1u8 } else { 0u8 };
        let (rc, _) = self.send(BiosCmd::Default, 0x19, Some(&[val, 0, 0, 0]), 0)?;
        self.check(rc, true)
    }
}

// ---------------- COM Variant / SafeArray Helpers ----------------

unsafe fn create_u32_variant(val: u32) -> VARIANT {
    let mut var = unsafe { VariantInit() };
    unsafe {
        let anon = &mut *var.Anonymous.Anonymous;
        anon.vt = VT_UI4;
        anon.Anonymous.ulVal = val;
    }
    var
}

unsafe fn create_object_variant(obj: &IWbemClassObject) -> VARIANT {
    let mut var = unsafe { VariantInit() };
    unsafe {
        let anon = &mut *var.Anonymous.Anonymous;
        anon.vt = VT_UNKNOWN;
        let unk: windows::core::IUnknown = obj.cast().unwrap();
        anon.Anonymous.punkVal = std::mem::ManuallyDrop::new(Some(unk));
    }
    var
}

unsafe fn create_byte_array_variant(bytes: &[u8]) -> BiosResult<VARIANT> {
    unsafe {
        let psa = SafeArrayCreateVector(VT_UI1, 0, bytes.len() as u32);
        if psa.is_null() {
            return Err(BiosError::ClientException);
        }

        let mut p_data: *mut std::ffi::c_void = std::ptr::null_mut();
        if SafeArrayAccessData(psa, &mut p_data).is_err() {
            let _ = SafeArrayDestroy(psa);
            return Err(BiosError::ClientException);
        }

        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p_data as *mut u8, bytes.len());
        let _ = SafeArrayUnaccessData(psa);

        let mut var = VariantInit();
        let anon = &mut *var.Anonymous.Anonymous;
        anon.vt = VARENUM(VT_ARRAY.0 | VT_UI1.0);
        anon.Anonymous.parray = psa;

        Ok(var)
    }
}

unsafe fn get_i32_from_variant(var: &VARIANT) -> i32 {
    unsafe {
        let raw = &*var.Anonymous.Anonymous;
        match raw.vt {
            VT_I4 => raw.Anonymous.lVal,
            VT_UI4 => raw.Anonymous.ulVal as i32,
            VT_UI1 => raw.Anonymous.bVal as i32,
            _ => 0,
        }
    }
}

unsafe fn get_object_from_variant(var: &VARIANT) -> Option<IWbemClassObject> {
    unsafe {
        let raw = &*var.Anonymous.Anonymous;
        if raw.vt == VT_UNKNOWN {
            if let Some(ref unk) = *raw.Anonymous.punkVal {
                return unk.cast::<IWbemClassObject>().ok();
            }
        }
        None
    }
}

unsafe fn get_bytes_from_variant(var: &VARIANT) -> Vec<u8> {
    unsafe {
        let raw = &*var.Anonymous.Anonymous;
        if (raw.vt.0 & VT_ARRAY.0) != 0 {
            let psa = raw.Anonymous.parray;
            if !psa.is_null() {
                let mut p_data: *mut std::ffi::c_void = std::ptr::null_mut();
                if SafeArrayAccessData(psa, &mut p_data).is_ok() {
                    let bound = (*psa).rgsabound[0];
                    let count = bound.cElements as usize;
                    let slice = std::slice::from_raw_parts(p_data as *const u8, count);
                    let result = slice.to_vec();
                    let _ = SafeArrayUnaccessData(psa);
                    return result;
                }
            }
        }
        Vec::new()
    }
}
