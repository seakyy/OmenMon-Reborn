//! Shared Win32 COM initialization and WMI security proxy blanket helpers.
//!
//! Ensures balanced `CoInitializeEx` / `CoUninitialize` pairing on the owning thread
//! (never calling `CoUninitialize` when `RPC_E_CHANGED_MODE` or an error was returned)
//! and applies `CoSetProxyBlanket` consistently across `IWbemServices` and `IEnumWbemClassObject`.

use std::marker::PhantomData;
use windows::core::{IUnknown, Interface, HRESULT};
use windows::Win32::Foundation::{S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoInitializeEx, CoSetProxyBlanket, CoUninitialize, COINIT_MULTITHREADED,
    EOLE_AUTHENTICATION_CAPABILITIES, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};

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
/// `IMPERSONATE`) to any WMI proxy interface (`IWbemServices`, `IEnumWbemClassObject`, etc.).
pub(crate) unsafe fn set_wmi_proxy_blanket<I: Interface>(proxy: &I) -> windows::core::Result<()> {
    let unknown: IUnknown = proxy.cast()?;
    unsafe {
        CoSetProxyBlanket(
            &unknown,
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
        });
        handle.join().expect("COM worker thread must not panic");
    }
}
