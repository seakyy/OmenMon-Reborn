use crate::error::{BiosError, BiosResult};
use windows::core::BSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOLE_AUTHENTICATION_CAPABILITIES, RPC_C_AUTHN_LEVEL_CALL,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::Wmi::{
    IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY,
};

#[derive(Debug, Clone, Default)]
pub struct BaseboardInfo {
    pub manufacturer: String,
    pub product: String,
    pub serial_number: String,
    pub version: String,
}

pub struct WmiInfo {
    services: IWbemServices,
}

impl WmiInfo {
    pub fn connect() -> BiosResult<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(BiosError::ComInit)?;

            let namespace = BSTR::from(r"root\cimv2");
            let empty = BSTR::new();
            let services = locator
                .ConnectServer(&namespace, &empty, &empty, &empty, 0, &empty, None)
                .map_err(|e| BiosError::WmiConnect("root\\cimv2".to_string(), e))?;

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

            Ok(Self { services })
        }
    }

    pub fn get_baseboard(&self) -> BiosResult<BaseboardInfo> {
        unsafe {
            let query_lang = BSTR::from("WQL");
            let query = BSTR::from("SELECT Manufacturer, Product, SerialNumber, Version FROM Win32_BaseBoard");

            let enumerator = self
                .services
                .ExecQuery(
                    &query_lang,
                    &query,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .map_err(BiosError::WmiQuery)?;

            let mut info = BaseboardInfo::default();
            let mut objects = [None; 1];
            let mut return_count = 0;

            if enumerator.Next(windows::Win32::System::Wmi::WBEM_INFINITE, &mut objects, &mut return_count).is_ok()
                && return_count > 0
                && let Some(obj) = &objects[0]
            {
                info.manufacturer = get_string_property(obj, "Manufacturer").unwrap_or_default();
                info.product = get_string_property(obj, "Product").unwrap_or_default();
                info.serial_number = get_string_property(obj, "SerialNumber").unwrap_or_default();
                info.version = get_string_property(obj, "Version").unwrap_or_default();
            }

            Ok(info)
        }
    }
}

unsafe fn get_string_property(obj: &windows::Win32::System::Wmi::IWbemClassObject, name: &str) -> Option<String> {
    unsafe {
        let prop_name = BSTR::from(name);
        let mut var = VARIANT::default();
        if obj.Get(&prop_name, 0, &mut var, None, None).is_ok() {
            let raw = &var.Anonymous.Anonymous;
            if raw.vt == windows::Win32::System::Variant::VT_BSTR {
                let bstr = &raw.Anonymous.bstrVal;
                return Some(bstr.to_string());
            }
        }
        None
    }
}
