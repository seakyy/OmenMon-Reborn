pub mod battery;
pub mod policy;
pub mod power;

use crate::hw::bios_types::AdapterStatus;
use crate::hw::traits::{BiosClient, PowerStatus};

pub use battery::{BatteryGlitchConfig, BatteryGlitchEvent, BatteryGlitchGuard};
pub use policy::{
    AcTransition, DisplayOffKeepAwakeGuard, PowerPolicy, PowerPolicyDecision, ThermalPanicAction,
    ThermalPanicGuard, DEFAULT_RESUME_GRACE,
};
pub use power::{AcFlickerConfig, AcFlickerGuard};

/// Win32 `ES_CONTINUOUS` flag for `SetThreadExecutionState`.
pub const ES_CONTINUOUS_FLAG: u32 = 0x8000_0000;
/// Win32 `ES_SYSTEM_REQUIRED` flag for `SetThreadExecutionState`.
pub const ES_SYSTEM_REQUIRED_FLAG: u32 = 0x0000_0001;
/// Win32 `ES_DISPLAY_REQUIRED` flag for `SetThreadExecutionState`.
pub const ES_DISPLAY_REQUIRED_FLAG: u32 = 0x0000_0002;

/// Win32 `SYSTEM_POWER_STATUS.BatteryFlag` charging bit (`BatteryChargeStatus.Charging`).
pub const BATTERY_FLAG_CHARGING: u8 = 0x08;

/// Abstraction over Win32 `SetThreadExecutionState` so power guards can be tested
/// deterministically without mutating process/thread execution state.
pub trait ExecutionStateBackend: Send + Sync {
    /// Applies the given `EXECUTION_STATE` bitmask to the calling thread.
    /// Returns `true` if the OS accepted the request, `false` on failure.
    fn set_thread_execution_state(&self, flags: u32) -> bool;
}

/// Default production backend calling Win32 `SetThreadExecutionState`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32ExecutionStateBackend;

impl ExecutionStateBackend for Win32ExecutionStateBackend {
    fn set_thread_execution_state(&self, flags: u32) -> bool {
        use windows::Win32::Foundation::{GetLastError, SetLastError, WIN32_ERROR};
        use windows::Win32::System::Power::{SetThreadExecutionState, EXECUTION_STATE};

        // Failure detection follows the Win32 contract (matching C# PowerGuard.AssertGuard):
        // SetThreadExecutionState returns the previous ExecutionState on success and 0 on
        // failure. Because 0 is also a valid previous state on first invocation, clear
        // last-error immediately beforehand and treat (prev == 0 && GetLastError() != 0)
        // as the only real failure condition.
        unsafe {
            SetLastError(WIN32_ERROR(0));
            let previous = SetThreadExecutionState(EXECUTION_STATE(flags));
            !(previous.0 == 0 && GetLastError().0 != 0)
        }
    }
}

/// Multi-source AC power confirmation matching C# `Settings.IsFullPowerConfirmed()`.
///
/// Returns `true` as soon as any independent source confirms AC power:
/// 1. Windows `ACLineStatus == 1` (`status.ac_online`).
/// 2. Windows `BatteryFlag` reports active charging (`BATTERY_FLAG_CHARGING`).
/// 3. Optional HP firmware smart-adapter query (`BiosClient::get_adapter`) reports
///    `MeetsRequirement` or `BelowRequirement`.
///
/// The BIOS query is skipped whenever either Windows signal already confirms AC.
pub fn is_full_power_confirmed(status: &PowerStatus, bios: Option<&dyn BiosClient>) -> bool {
    if status.ac_online {
        return true;
    }

    if (status.battery_flag & BATTERY_FLAG_CHARGING) != 0 {
        return true;
    }

    if let Some(bios_client) = bios
        && let Ok(adapter) = bios_client.get_adapter()
        && matches!(
            adapter,
            AdapterStatus::MeetsRequirement | AdapterStatus::BelowRequirement
        )
    {
        return true;
    }

    false
}
