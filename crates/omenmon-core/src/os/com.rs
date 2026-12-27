//! Shared Win32 COM initialization and WMI security proxy blanket helpers.
//!
//! Ensures balanced `CoInitializeEx` / `CoUninitialize` pairing on the owning thread
//! (never calling `CoUninitialize` when `RPC_E_CHANGED_MODE` or an error was returned)
//! and applies `CoSetProxyBlanket` consistently across `IWbemServices` and `IEnumWbemClassObject`.

use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::sync::Once;
use windows::Win32::Foundation::{
    E_POINTER, RPC_E_CHANGED_MODE, RPC_E_TOO_LATE, S_FALSE, S_OK, SysAllocStringLen,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize,
    EOAC_NONE, EOLE_AUTHENTICATION_CAPABILITIES, RPC_C_AUTHN_LEVEL_CALL, RPC_C_AUTHN_LEVEL_DEFAULT,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VariantInit};
use windows::core::{HRESULT, IUnknown, Interface};

static COM_SECURITY_INIT: Once = Once::new();

/// Ensures process-wide COM security defaults are initialized once.
///
/// Ignores `RPC_E_TOO_LATE` when COM security has already been configured by the
/// host process (for example, Slint/UI initialization).
pub(crate) fn ensure_com_security() {
    COM_SECURITY_INIT.call_once(|| {
        let res = unsafe {
            CoInitializeSecurity(
                None,
                -1,
                None,
                None,
                RPC_C_AUTHN_LEVEL_DEFAULT,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
                None,
            )
        };
        if let Err(err) = res
            && err.code() != RPC_E_TOO_LATE
        {
            tracing::warn!("CoInitializeSecurity failed: {}", err);
        }
    });
}

/// RAII guard for per-thread COM MTA initialization.
///
/// Marked `!Send` + `!Sync` (via `PhantomData<*mut ()>`) so `CoUninitialize()` is
/// guaranteed to execute on the exact thread that called `CoInitializeEx()`.
pub(crate) struct ComInitGuard {
    hr: HRESULT,
    should_uninit: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl ComInitGuard {
    /// Initializes COM in MTA mode (`COINIT_MULTITHREADED`) on the current thread.
    ///
    /// Only balances with `CoUninitialize()` on drop when `CoInitializeEx` returned
    /// `S_OK` or `S_FALSE`. If the thread is already initialized as STA
    /// (`RPC_E_CHANGED_MODE`), `should_uninit` is `false` so the caller's apartment
    /// is never torn down prematurely.
    pub(crate) fn init_mta() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let should_uninit = hr == S_OK || hr == S_FALSE;
        if should_uninit || hr == RPC_E_CHANGED_MODE {
            ensure_com_security();
        }
        Self {
            hr,
            should_uninit,
            _not_send_sync: PhantomData,
        }
    }

    pub(crate) fn hresult(&self) -> HRESULT {
        self.hr
    }
}

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Ensures COM is initialized once per thread via a thread-local `ComInitGuard`.
///
/// Ideal for persistent `Send + Sync` WMI objects (`WmiBiosTransport`, `WmiInfo`,
/// `WmiBatteryCareTransport`) that may be constructed or invoked repeatedly on a thread
/// without leaking `CoInitializeEx` reference counts or uninitializing on the wrong thread.
pub(crate) fn ensure_thread_com_mta() {
    thread_local! {
        static THREAD_COM: ComInitGuard = ComInitGuard::init_mta();
    }
    let _ = THREAD_COM.try_with(|guard| guard.hresult());
}

/// Applies the standard WMI security proxy blanket (`RPC_C_AUTHN_WINNT`, `CALL`,
/// `IMPERSONATE`) directly to the given WMI proxy interface (`IWbemServices`,
/// `IEnumWbemClassObject`, etc.) without `QueryInterface(IID_IUnknown)`.
pub(crate) unsafe fn set_wmi_proxy_blanket<I: Interface>(proxy: &I) -> windows::core::Result<()> {
    let raw = proxy.as_raw();
    let unknown = unsafe { IUnknown::from_raw_borrowed(&raw) }
        .ok_or_else(|| windows::core::Error::from(E_POINTER))?;
    unsafe {
        CoSetProxyBlanket(
            unknown,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOLE_AUTHENTICATION_CAPABILITIES(0),
        )
    }
}

/// Builds an owning `VT_BSTR` `VARIANT` with an allocated `BSTR` (never NULL).
///
/// Unlike `windows::core::BSTR::from("")` (which wraps a NULL pointer), calling
/// `SysAllocStringLen` with an empty UTF-16 slice allocates a valid zero-length
/// `BSTR` (`[len=0, 0x0000]`) so WMI `IWbemClassObject::Put` accepts empty string
/// properties such as `Password = ""` without returning `WBEM_E_OUT_OF_MEMORY` (`0x80041006`).
/// Callers must free the returned `VARIANT` via `VariantClear`.
pub(crate) unsafe fn create_bstr_variant(val: &str) -> VARIANT {
    let mut var = unsafe { VariantInit() };
    let utf16: Vec<u16> = val.encode_utf16().collect();
    let bstr = unsafe { SysAllocStringLen(Some(&utf16)) };
    unsafe {
        let anon = &mut *var.Anonymous.Anonymous;
        anon.vt = VT_BSTR;
        anon.Anonymous.bstrVal = ManuallyDrop::new(bstr);
    }
    var
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::SysStringLen;
    use windows::Win32::System::Variant::VariantClear;

    #[test]
    fn test_com_init_guard_balanced_on_worker_thread() {
        let handle = std::thread::spawn(|| {
            let g1 = ComInitGuard::init_mta();
            assert!(g1.should_uninit);
            let g2 = ComInitGuard::init_mta();
            assert!(g2.should_uninit);
            assert_eq!(g2.hresult(), S_FALSE);
            drop(g2);
            drop(g1);
            ensure_thread_com_mta();
            ensure_thread_com_mta();
            ensure_com_security();
        });
        handle.join().expect("COM worker thread must not panic");
    }

    #[test]
    fn test_create_bstr_variant_empty_and_non_empty_are_non_null() {
        unsafe {
            let mut empty_var = create_bstr_variant("");
            {
                let raw = &*empty_var.Anonymous.Anonymous;
                assert_eq!(raw.vt, VT_BSTR);
                let raw_ptr: *const u16 = std::mem::transmute_copy(&raw.Anonymous.bstrVal);
                assert!(!raw_ptr.is_null(), "empty BSTR pointer must be non-null");
                assert_eq!(SysStringLen(&raw.Anonymous.bstrVal), 0);
                assert_eq!(raw.Anonymous.bstrVal.to_string(), "");
            }
            VariantClear(&mut empty_var).expect("VariantClear empty BSTR");

            let mut text_var = create_bstr_variant("test123");
            {
                let raw = &*text_var.Anonymous.Anonymous;
                assert_eq!(raw.vt, VT_BSTR);
                let raw_ptr: *const u16 = std::mem::transmute_copy(&raw.Anonymous.bstrVal);
                assert!(
                    !raw_ptr.is_null(),
                    "non-empty BSTR pointer must be non-null"
                );
                assert_eq!(SysStringLen(&raw.Anonymous.bstrVal), 7);
                assert_eq!(raw.Anonymous.bstrVal.to_string(), "test123");
            }
            VariantClear(&mut text_var).expect("VariantClear text BSTR");
        }
    }
}
