use crate::error::{BiosError, OmenError, Result};
use crate::hw::traits::WmiSysInfo;
use crate::os::com::{ensure_thread_com_mta, set_wmi_proxy_blanket};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::{VT_BSTR, VariantClear, VariantInit};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_S_TIMEDOUT, WbemLocator,
};
use windows::core::BSTR;

const WMI_QUERY_TIMEOUT_MS: i32 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BaseboardInfo {
    pub manufacturer: String,
    pub product: String,
    pub serial_number: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SystemMetaInfo {
    pub bios_version: String,
    pub bios_manufacturer: String,
    pub bios_release_date: String,
    pub os_caption: String,
    pub os_version: String,
    pub os_build: String,
    pub os_architecture: String,
    pub system_manufacturer: String,
    pub system_model: String,
    pub system_sku: String,
}

pub struct WmiInfo {
    services: Mutex<IWbemServices>,
}

unsafe impl Send for WmiInfo {}
unsafe impl Sync for WmiInfo {}

impl WmiInfo {
    pub fn connect() -> Result<Self> {
        ensure_thread_com_mta();
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(BiosError::ComInit)?;

            let namespace = BSTR::from(r"root\cimv2");
            let empty = BSTR::new();
            let services = locator
                .ConnectServer(&namespace, &empty, &empty, &empty, 0, &empty, None)
                .map_err(|e| BiosError::WmiConnect("root\\cimv2".to_string(), e))?;

            let _ = set_wmi_proxy_blanket(&services);

            Ok(Self {
                services: Mutex::new(services),
            })
        }
    }

    pub fn get_baseboard(&self) -> Result<BaseboardInfo> {
        // Prefer Tag='Base Board', fall back to any Win32_BaseBoard row
        let tagged = self.query_first(
            "SELECT Manufacturer, Product, SerialNumber, Version FROM Win32_BaseBoard WHERE Tag='Base Board'",
        )?;
        let obj = match tagged {
            Some(o) => Some(o),
            None => self.query_first(
                "SELECT Manufacturer, Product, SerialNumber, Version FROM Win32_BaseBoard",
            )?,
        };

        let mut info = BaseboardInfo::default();
        if let Some(obj) = obj {
            unsafe {
                info.manufacturer = get_string_property(&obj, "Manufacturer").unwrap_or_default();
                info.product = get_string_property(&obj, "Product").unwrap_or_default();
                info.serial_number = get_string_property(&obj, "SerialNumber").unwrap_or_default();
                info.version = get_string_property(&obj, "Version").unwrap_or_default();
            }
        }
        Ok(info)
    }

    pub fn get_system_info(&self) -> Result<SystemMetaInfo> {
        let mut info = SystemMetaInfo::default();

        if let Some(obj) =
            self.query_first("SELECT SMBIOSBIOSVersion, Manufacturer, ReleaseDate FROM Win32_BIOS")?
        {
            unsafe {
                info.bios_version =
                    get_string_property(&obj, "SMBIOSBIOSVersion").unwrap_or_default();
                info.bios_manufacturer =
                    get_string_property(&obj, "Manufacturer").unwrap_or_default();
                info.bios_release_date =
                    get_string_property(&obj, "ReleaseDate").unwrap_or_default();
            }
        }

        if let Some(obj) = self.query_first(
            "SELECT Caption, Version, BuildNumber, OSArchitecture FROM Win32_OperatingSystem",
        )? {
            unsafe {
                info.os_caption = get_string_property(&obj, "Caption").unwrap_or_default();
                info.os_version = get_string_property(&obj, "Version").unwrap_or_default();
                info.os_build = get_string_property(&obj, "BuildNumber").unwrap_or_default();
                info.os_architecture =
                    get_string_property(&obj, "OSArchitecture").unwrap_or_default();
            }
        }

        if let Some(obj) = self
            .query_first("SELECT Manufacturer, Model, SystemSKUNumber FROM Win32_ComputerSystem")?
        {
            unsafe {
                info.system_manufacturer =
                    get_string_property(&obj, "Manufacturer").unwrap_or_default();
                info.system_model = get_string_property(&obj, "Model").unwrap_or_default();
                info.system_sku = get_string_property(&obj, "SystemSKUNumber").unwrap_or_default();
            }
        }

        Ok(info)
    }

    fn query_first(&self, wql: &str) -> Result<Option<IWbemClassObject>> {
        ensure_thread_com_mta();
        let services = self.services.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let query_lang = BSTR::from("WQL");
            let query = BSTR::from(wql);

            let enumerator = services
                .ExecQuery(
                    &query_lang,
                    &query,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .map_err(|e| OmenError::Wmi(format!("WMI query failed ({}): {}", wql, e)))?;
            let _ = set_wmi_proxy_blanket(&enumerator);

            let mut objects = [None; 1];
            let mut return_count = 0;

            let hr = enumerator.Next(WMI_QUERY_TIMEOUT_MS, &mut objects, &mut return_count);
            if hr.0 == WBEM_S_TIMEDOUT.0 {
                return Err(OmenError::Wmi(format!(
                    "WMI query timed out after {} ms ({})",
                    WMI_QUERY_TIMEOUT_MS, wql
                )));
            }
            if hr.is_err() {
                return Err(OmenError::Wmi(format!(
                    "WMI enumerator Next failed ({}): {:?}",
                    wql, hr
                )));
            }
            if return_count > 0 {
                return Ok(objects[0].take());
            }
            Ok(None)
        }
    }
}

impl WmiSysInfo for WmiInfo {
    fn get_baseboard(&self) -> Result<BaseboardInfo> {
        WmiInfo::get_baseboard(self)
    }

    fn get_system_info(&self) -> Result<SystemMetaInfo> {
        WmiInfo::get_system_info(self)
    }
}

unsafe fn get_string_property(obj: &IWbemClassObject, name: &str) -> Option<String> {
    unsafe {
        let prop_name = BSTR::from(name);
        let mut var = VariantInit();
        let mut result = None;
        if obj.Get(&prop_name, 0, &mut var, None, None).is_ok() {
            let raw = &*var.Anonymous.Anonymous;
            if raw.vt == VT_BSTR {
                let bstr = &raw.Anonymous.bstrVal;
                result = Some(bstr.to_string());
            }
        }
        let _ = VariantClear(&mut var);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct MockWmiSysInfo {
        baseboard: BaseboardInfo,
        sys_info: SystemMetaInfo,
    }

    impl WmiSysInfo for MockWmiSysInfo {
        fn get_baseboard(&self) -> Result<BaseboardInfo> {
            Ok(self.baseboard.clone())
        }
        fn get_system_info(&self) -> Result<SystemMetaInfo> {
            Ok(self.sys_info.clone())
        }
    }

    #[test]
    fn test_mock_wmi_sys_info() {
        let mock: Arc<dyn WmiSysInfo> = Arc::new(MockWmiSysInfo {
            baseboard: BaseboardInfo {
                manufacturer: "HP".into(),
                product: "8E41".into(),
                serial_number: "SN12345".into(),
                version: "1.0".into(),
            },
            sys_info: SystemMetaInfo {
                bios_version: "F.12".into(),
                bios_manufacturer: "AMI".into(),
                bios_release_date: "20250101".into(),
                os_caption: "Windows 11 Pro".into(),
                os_version: "10.0.26100".into(),
                os_build: "26100".into(),
                os_architecture: "64-bit".into(),
                system_manufacturer: "HP".into(),
                system_model: "OMEN Transcend 14".into(),
                system_sku: "9X000EA".into(),
            },
        });

        let bb = mock.get_baseboard().unwrap();
        assert_eq!(bb.product, "8E41");
        assert_eq!(bb.manufacturer, "HP");

        let sys = mock.get_system_info().unwrap();
        assert_eq!(sys.bios_version, "F.12");
        assert_eq!(sys.os_build, "26100");
        assert_eq!(sys.system_model, "OMEN Transcend 14");
    }
}
