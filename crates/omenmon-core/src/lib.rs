pub mod config;
pub mod diag;
pub mod error;
pub mod guards;
pub mod hw;
pub mod ipc;
pub mod manual;
pub mod os;

pub use config::{
    ConfigPathSource, ResolvedConfigPath, atomic_write_file, resolve_config_path_with,
    resolve_default_config_path, split_windows_args,
};
pub use diag::write_crash_log;
pub use hw::pawnio::{
    PAWNIO_DOWNLOAD_URL, PawnIoDllSource, PawnIoLoadState, inspect_pawnio_installation,
};
pub use os::security::{
    AuthenticodeStatus, OwnedSecurityAttributes, create_private_directory,
    verify_authenticode_signature,
};
pub use os::sha256::{constant_time_eq_hex, sha256_bytes, sha256_hex};
pub use os::task_scheduler::{check_task_path_safety, is_path_user_writable};
pub use os::updater::{
    NetworkPolicy, SemVer, StagedUpdateResult, UpdateCheckOutcome, UpdateError, UpdateProgress,
    UpdateReleaseInfo, UpdateStage, UpdateTransport, UpdaterService, WinHttpUpdateTransport,
    cleanup_old_update_artifacts, current_unix_timestamp, is_cli_binary_path, should_auto_check,
    validate_update_url, verify_authenticode_downgrade_policy,
};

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
        let wmi = hw::wmi_info::WmiInfo::connect().expect("WmiInfo::connect() failed");
        let bb = wmi
            .get_baseboard()
            .expect("WmiInfo::get_baseboard() failed");
        println!(
            "Baseboard: Product={}, Manufacturer={}",
            bb.product, bb.manufacturer
        );
    }

    #[test]
    #[ignore = "requires live HP hardware / WMI / PawnIO"]
    fn test_query_hpqbintm_instance() {
        os::com::ensure_thread_com_mta();
        unsafe {
            let locator: windows::Win32::System::Wmi::IWbemLocator =
                windows::Win32::System::Com::CoCreateInstance(
                    &windows::Win32::System::Wmi::WbemLocator,
                    None,
                    windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
                )
                .expect("CoCreateInstance(WbemLocator) failed");
            let namespace = windows::core::BSTR::from(r"root\wmi");
            let empty = windows::core::BSTR::new();
            let services = locator
                .ConnectServer(&namespace, &empty, &empty, &empty, 0, &empty, None)
                .expect("ConnectServer(root\\wmi) failed");
            if let Err(err) = os::com::set_wmi_proxy_blanket(&services) {
                eprintln!("set_wmi_proxy_blanket(&services) failed: {:?}", err);
            }
            let query_lang = windows::core::BSTR::from("WQL");
            let query = windows::core::BSTR::from("SELECT InstanceName FROM hpqBIntM");
            match services.ExecQuery(
                &query_lang,
                &query,
                windows::Win32::System::Wmi::WBEM_FLAG_FORWARD_ONLY
                    | windows::Win32::System::Wmi::WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            ) {
                Ok(enum_obj) => {
                    if let Err(err) = os::com::set_wmi_proxy_blanket(&enum_obj) {
                        eprintln!("set_wmi_proxy_blanket(&enum_obj) failed: {:?}", err);
                    }
                    let mut objs = [None; 1];
                    let mut count = 0;
                    loop {
                        let hr = enum_obj.Next(
                            windows::Win32::System::Wmi::WBEM_INFINITE,
                            &mut objs,
                            &mut count,
                        );
                        if hr.0 == windows::Win32::System::Wmi::WBEM_E_ACCESS_DENIED.0 {
                            println!(
                                "hpqBIntM requires Administrator privileges (0x80041003 WBEM_E_ACCESS_DENIED); skipping query in standard user context."
                            );
                            break;
                        }
                        if hr.is_err() {
                            panic!("hpqBIntM enumerator Next failed: {:?}", hr);
                        }
                        if count == 0 {
                            break;
                        }
                        if let Some(obj) = objs[0].take() {
                            let prop = windows::core::BSTR::from("InstanceName");
                            let mut var = windows::Win32::System::Variant::VariantInit();
                            if obj.Get(&prop, 0, &mut var, None, None).is_ok() {
                                let raw = &*var.Anonymous.Anonymous;
                                if raw.vt == windows::Win32::System::Variant::VT_BSTR {
                                    println!(
                                        "Found hpqBIntM InstanceName: {}",
                                        *raw.Anonymous.bstrVal
                                    );
                                }
                            }
                            let _ = windows::Win32::System::Variant::VariantClear(&mut var);
                        }
                    }
                }
                Err(err) => {
                    println!(
                        "ExecQuery on root\\wmi failed ({:?}; administrator required for WMI BIOS methods).",
                        err
                    );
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
