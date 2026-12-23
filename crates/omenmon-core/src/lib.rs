pub mod config;
pub mod diag;
pub mod error;
pub mod guards;
pub mod hw;
pub mod ipc;
pub mod manual;
pub mod os;

pub use config::{atomic_write_file, split_windows_args};
pub use diag::write_crash_log;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires live HP hardware / WMI / PawnIO"]
    fn test_wmi_baseboard() {
        println!("Testing WmiInfo...");
        if let Ok(wmi) = hw::wmi_info::WmiInfo::connect()
            && let Ok(bb) = wmi.get_baseboard()
        {
            println!(
                "Baseboard: Product={}, Manufacturer={}",
                bb.product, bb.manufacturer
            );
        }
    }

    #[test]
    #[ignore = "requires live HP hardware / WMI / PawnIO"]
    fn test_query_hpqbintm_instance() {
        unsafe {
            let locator: std::result::Result<windows::Win32::System::Wmi::IWbemLocator, _> =
                windows::Win32::System::Com::CoCreateInstance(
                    &windows::Win32::System::Wmi::WbemLocator,
                    None,
                    windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
                );
            if let Ok(loc) = locator {
                let namespace = windows::core::BSTR::from(r"root\wmi");
                let empty = windows::core::BSTR::new();
                if let Ok(services) =
                    loc.ConnectServer(&namespace, &empty, &empty, &empty, 0, &empty, None)
                {
                    let query_lang = windows::core::BSTR::from("WQL");
                    let query = windows::core::BSTR::from("SELECT InstanceName FROM hpqBIntM");
                    if let Ok(enum_obj) = services.ExecQuery(
                        &query_lang,
                        &query,
                        windows::Win32::System::Wmi::WBEM_FLAG_FORWARD_ONLY,
                        None,
                    ) {
                        let mut objs = [None; 1];
                        let mut count = 0;
                        while enum_obj
                            .Next(
                                windows::Win32::System::Wmi::WBEM_INFINITE,
                                &mut objs,
                                &mut count,
                            )
                            .is_ok()
                            && count > 0
                        {
                            if let Some(obj) = &objs[0] {
                                let prop = windows::core::BSTR::from("InstanceName");
                                let mut var = windows::Win32::System::Variant::VARIANT::default();
                                if obj.Get(&prop, 0, &mut var, None, None).is_ok() {
                                    let raw = &*var.Anonymous.Anonymous;
                                    if raw.vt == windows::Win32::System::Variant::VT_BSTR {
                                        println!(
                                            "Found hpqBIntM InstanceName: {}",
                                            *raw.Anonymous.bstrVal
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        println!("ExecQuery on root\\wmi failed (standard user rights; administrator required for WMI BIOS methods).");
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires live HP hardware / WMI / PawnIO"]
    fn test_pawnio_open() {
        println!("Testing PawnIoDriver...");
        let res = hw::pawnio::PawnIoDriver::open();
        println!("PawnIoDriver open result: {:?}", res.is_ok());
    }
}
