//! Shared Win32 COM initialization and WMI security proxy blanket helpers.
//!
//! Ensures balanced `CoInitializeEx` / `CoUninitialize` pairing on the owning thread
//! (never calling `CoUninitialize` when `RPC_E_CHANGED_MODE` or an error was returned)
//! and applies `CoSetProxyBlanket` consistently across `IWbemServices` and `IEnumWbemClassObject`.

use std::marker::PhantomData;
use std::sync::Once;
use windows::core::{IUnknown, Interface, HRESULT};
use windows::Win32::Foundation::{E_POINTER, RPC_E_CHANGED_MODE, RPC_E_TOO_LATE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize, COINIT_MULTITHREADED,
    EOAC_NONE, EOLE_AUTHENTICATION_CAPABILITIES, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
