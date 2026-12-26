use crate::config::AppConfig;
use crate::error::{OmenError, Result};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::core::{s, w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, GetLastError, SetLastError, ERROR_NOT_ALL_ASSIGNED, HANDLE, HMODULE,
    LPARAM, LUID, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_TEST, CDS_UPDATEREGISTRY, DEVMODEW,
    DISP_CHANGE, DISP_CHANGE_BADDUALVIEW, DISP_CHANGE_BADFLAGS, DISP_CHANGE_BADMODE,
    DISP_CHANGE_BADPARAM, DISP_CHANGE_FAILED, DISP_CHANGE_NOTUPDATED, DISP_CHANGE_RESTART,
    DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, ENUM_CURRENT_SETTINGS,
    ENUM_DISPLAY_SETTINGS_MODE,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LookupPrivilegeValueW, TokenElevation,
    LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION,
    TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
};
use windows::Win32::System::Shutdown::{
    ExitWindowsEx, EWX_FORCEIFHUNG, EWX_REBOOT, SHTDN_REASON_FLAG_PLANNED,
    SHTDN_REASON_MAJOR_HARDWARE, SHTDN_REASON_MINOR_RECONFIG,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    GetDesktopWindow, GetForegroundWindow, SendMessageTimeoutW, SC_MONITORPOWER, SMTO_ABORTIFHUNG,
    WM_SYSCOMMAND,
};

const MONITOR_POWER_OFF: isize = 2;

/// Short settle delay before issuing `SC_MONITORPOWER(MONITOR_POWER_OFF)` so mouse-up / key-up
/// from triggering the Display Off button finishes without immediately waking the display.
pub const DISPLAY_OFF_SETTLE_DELAY: Duration = Duration::from_millis(300);

static DISPLAY_OFF_KEEP_AWAKE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns `true` while the Win32 display-off Modern Standby keep-awake guard is actively
/// holding `ES_SYSTEM_REQUIRED`.
pub fn is_display_off_keep_awake_active() -> bool {
    DISPLAY_OFF_KEEP_AWAKE_ACTIVE.load(Ordering::Acquire)
}

/// Hardware-abstracted display controller for refresh-rate switching and display standby.
pub trait DisplayController: Send + Sync {
    /// Returns all supported refresh rates (Hz) for the primary display, sorted ascending & deduplicated.
    fn available_refresh_rates(&self) -> Result<Vec<u32>>;

    /// Returns the primary display's current refresh rate in Hz.
    fn current_refresh_rate(&self) -> Result<u32>;

    /// Switches the primary display's refresh rate to `hz`.
    fn set_refresh_rate(&self, hz: u32) -> Result<()>;

    /// Puts the display into standby (`SC_MONITORPOWER`).
    ///
    /// When `keep_awake` is `true`, holds `ES_SYSTEM_REQUIRED` on a background thread
    /// until user input returns so Modern Standby (S0) laptops do not sleep (Issue #103).
    fn set_display_off(&self, keep_awake: bool) -> Result<()>;

    /// Returns `true` while the controller's display-off Modern Standby keep-awake guard is active.
    fn is_display_off_keep_awake_active(&self) -> bool {
        false
    }

    /// Applies the configured high refresh rate preset (or nearest supported rate if listed).
    fn set_refresh_rate_high(&self, cfg: &AppConfig) -> Result<u32> {
        let target = u32::from(cfg.preset_refresh_rate_high);
        let chosen = self
            .available_refresh_rates()
            .ok()
            .and_then(|rates| select_nearest_rate(&rates, target))
            .unwrap_or(target);
        self.set_refresh_rate(chosen)?;
        Ok(chosen)
    }

    /// Applies the configured low refresh rate preset (or nearest supported rate if listed).
    fn set_refresh_rate_low(&self, cfg: &AppConfig) -> Result<u32> {
        let target = u32::from(cfg.preset_refresh_rate_low);
        let chosen = self
            .available_refresh_rates()
            .ok()
            .and_then(|rates| select_nearest_rate(&rates, target))
            .unwrap_or(target);
        self.set_refresh_rate(chosen)?;
        Ok(chosen)
    }

    /// Toggles between `low_hz` and `high_hz` based on the current refresh rate.
    fn toggle_refresh_rate(&self, low_hz: u32, high_hz: u32) -> Result<u32> {
        let current = self.current_refresh_rate()?;
        let available = self.available_refresh_rates().unwrap_or_default();
        let target = choose_toggle_target(current, low_hz, high_hz, &available)
            .ok_or_else(|| OmenError::Platform("No valid target refresh rate available".into()))?;
        self.set_refresh_rate(target)?;
        Ok(target)
    }

    /// Re-applies Windows Color System (WCS) calibration management state (`mscms.dll`)
    /// to restore ICC/color profiles after NVIDIA Advanced Optimus / MUX switches.
    fn reload_color_settings(&self) -> Result<()> {
        Ok(())
    }

    /// Requests a planned Windows system reboot (`SeShutdownPrivilege` + `ExitWindowsEx`),
    /// e.g. after switching GPU MUX mode in BIOS NVRAM.
    fn restart_system(&self) -> Result<()> {
        Err(OmenError::Platform(
            "restart_system is not supported by this DisplayController".into(),
        ))
    }
}

/// Picks the exact target rate if supported, or the nearest non-zero supported rate.
pub fn select_nearest_rate(available: &[u32], target_hz: u32) -> Option<u32> {
    if target_hz == 0 {
        return None;
    }
    let mut best: Option<u32> = None;
    let mut best_diff = u32::MAX;
    for &rate in available {
        if rate == 0 {
            continue;
        }
        if rate == target_hz {
            return Some(rate);
        }
        let diff = rate.abs_diff(target_hz);
        if diff < best_diff || (diff == best_diff && best.map(|b| rate > b).unwrap_or(true)) {
            best = Some(rate);
            best_diff = diff;
        }
    }
    best
}

/// Chooses whether to switch to `high_hz` or `low_hz` given the current refresh rate.
pub fn choose_toggle_target(
    current_hz: u32,
    low_hz: u32,
    high_hz: u32,
    available: &[u32],
) -> Option<u32> {
    let (low, high) = if low_hz <= high_hz {
        (low_hz, high_hz)
    } else {
        (high_hz, low_hz)
    };
    let desired = if current_hz <= low { high } else { low };
    if desired == 0 {
        return None;
    }
    if available.is_empty() {
        Some(desired)
    } else {
        select_nearest_rate(available, desired)
    }
}

/// Concrete Win32 display controller using `EnumDisplaySettingsW`, `ChangeDisplaySettingsExW`,
/// and `WM_SYSCOMMAND` / `SC_MONITORPOWER`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32DisplayController;

impl Win32DisplayController {
    pub const fn new() -> Self {
        Self
    }

    fn current_devmode() -> Result<DEVMODEW> {
        let mut dm = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        let ok = unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm) };
        if !ok.as_bool() {
            return Err(OmenError::Platform(
                "EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS) failed".into(),
            ));
        }
        Ok(dm)
    }
}

impl DisplayController for Win32DisplayController {
    fn available_refresh_rates(&self) -> Result<Vec<u32>> {
        let current = Self::current_devmode().ok();
        let mut matching_res_rates: Vec<u32> = Vec::new();
        let mut all_rates: Vec<u32> = Vec::new();

        let mut mode_num: u32 = 0;
        loop {
            let mut dm = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            let ok = unsafe {
                EnumDisplaySettingsW(
                    PCWSTR::null(),
                    ENUM_DISPLAY_SETTINGS_MODE(mode_num),
                    &mut dm,
                )
            };
            if !ok.as_bool() {
                break;
            }
            mode_num = mode_num.saturating_add(1);

            let freq = dm.dmDisplayFrequency;
            if freq == 0 {
                continue;
            }
            if !all_rates.contains(&freq) {
                all_rates.push(freq);
            }
            if let Some(ref cur) = current
                && dm.dmPelsWidth == cur.dmPelsWidth
                && dm.dmPelsHeight == cur.dmPelsHeight
                && !matching_res_rates.contains(&freq)
            {
                matching_res_rates.push(freq);
            }
        }

        let mut result = if !matching_res_rates.is_empty() {
            matching_res_rates
        } else {
            all_rates
        };
        result.sort_unstable();
        result.dedup();
        Ok(result)
    }

    fn current_refresh_rate(&self) -> Result<u32> {
        let dm = Self::current_devmode()?;
        Ok(dm.dmDisplayFrequency)
    }

    fn set_refresh_rate(&self, hz: u32) -> Result<()> {
        if hz == 0 {
            return Err(OmenError::Platform(
                "Target display refresh rate must be > 0 Hz".into(),
            ));
        }

        let mut dm = Self::current_devmode()?;
        dm.dmDisplayFrequency = hz;
        dm.dmFields |= DM_DISPLAYFREQUENCY;

        let test_res = unsafe {
            ChangeDisplaySettingsExW(PCWSTR::null(), Some(&dm), None, CDS_TEST, None)
        };
        if test_res != DISP_CHANGE_SUCCESSFUL {
            return Err(OmenError::Platform(format!(
                "Display mode test for {} Hz rejected: {}",
                hz,
                describe_disp_change(test_res)
            )));
        }

        let apply_res = unsafe {
            ChangeDisplaySettingsExW(PCWSTR::null(), Some(&dm), None, CDS_UPDATEREGISTRY, None)
        };
        if apply_res != DISP_CHANGE_SUCCESSFUL {
            return Err(OmenError::Platform(format!(
                "Failed to apply {} Hz display mode: {}",
                hz,
                describe_disp_change(apply_res)
            )));
        }

        Ok(())
    }

    fn set_display_off(&self, keep_awake: bool) -> Result<()> {
        if keep_awake {
            if DISPLAY_OFF_KEEP_AWAKE_ACTIVE
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let spawned = std::thread::Builder::new()
                    .name("omenmon-display-keep-awake".into())
                    .spawn(run_display_off_keep_awake);
                if spawned.is_err() {
                    DISPLAY_OFF_KEEP_AWAKE_ACTIVE.store(false, Ordering::Release);
                    send_monitor_power_off();
                }
            } else {
                // Keep-awake thread is already running; still schedule the settled power-off.
                spawn_settled_monitor_power_off();
            }
        } else {
            spawn_settled_monitor_power_off();
        }
        Ok(())
    }

    fn is_display_off_keep_awake_active(&self) -> bool {
        is_display_off_keep_awake_active()
    }

    fn reload_color_settings(&self) -> Result<()> {
        reload_color_settings()
    }

    fn restart_system(&self) -> Result<()> {
        restart_system()
    }
}

/// Evaluates whether a `SetThreadExecutionState` call succeeded per the Win32 contract:
/// returning `0` is only a failure when `GetLastError()` (cleared immediately beforehand)
/// is non-zero; otherwise `0` simply means the thread's previous execution state was `0`.
pub(crate) const fn execution_state_call_succeeded(prev_flags: u32, last_error: u32) -> bool {
    !(prev_flags == 0 && last_error != 0)
}

struct KeepAwakeResetGuard {
    held: bool,
}

impl Drop for KeepAwakeResetGuard {
    fn drop(&mut self) {
        if self.held {
            unsafe {
                let _ = SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
        DISPLAY_OFF_KEEP_AWAKE_ACTIVE.store(false, Ordering::Release);
    }
}

fn send_monitor_power_off() {
    unsafe {
        // Avoid HWND_BROADCAST (which wakes/blocks unrelated top-level windows);
        // target the active foreground window or desktop window per Win32 guidance.
        let fg = GetForegroundWindow();
        let target_hwnd = if !fg.0.is_null() {
            fg
        } else {
            GetDesktopWindow()
        };
        let mut _result = 0usize;
        let _ = SendMessageTimeoutW(
            target_hwnd,
            WM_SYSCOMMAND,
            WPARAM(SC_MONITORPOWER as usize),
            LPARAM(MONITOR_POWER_OFF),
            SMTO_ABORTIFHUNG,
            2000,
            Some(&mut _result),
        );
    }
}

fn spawn_settled_monitor_power_off() {
    let spawned = std::thread::Builder::new()
        .name("omenmon-display-off".into())
        .spawn(|| {
            std::thread::sleep(DISPLAY_OFF_SETTLE_DELAY);
            send_monitor_power_off();
        });
    if spawned.is_err() {
        std::thread::sleep(DISPLAY_OFF_SETTLE_DELAY);
        send_monitor_power_off();
    }
}

fn run_display_off_keep_awake() {
    let mut guard = KeepAwakeResetGuard { held: false };
    unsafe {
        // Clear last-error first so a legitimate previous state of 0 is never misclassified
        // as failure (matching C# Library/Os.cs::SetDisplayOff and guards/mod.rs).
        SetLastError(WIN32_ERROR(0));
        let prev = SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        let last_err = GetLastError().0;
        if execution_state_call_succeeded(prev.0, last_err) {
            guard.held = true;
        }
    }

    // Let button mouse-up / key-up settle before powering off the monitor so the release event
    // never immediately wakes the display back up.
    std::thread::sleep(DISPLAY_OFF_SETTLE_DELAY);
    send_monitor_power_off();

    // Let any trailing cursor micro-movement age out before capturing baseline input tick.
    std::thread::sleep(Duration::from_millis(700));

    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return;
    }
    let baseline = info.dwTime;

    while unsafe { GetLastInputInfo(&mut info) }.as_bool() && info.dwTime == baseline {
        std::thread::sleep(Duration::from_secs(1));
    }
}

struct LibraryGuard(HMODULE);

impl Drop for LibraryGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

type WcsSetCalibrationManagementStateFn = unsafe extern "system" fn(i32) -> i32;

/// Re-applies Windows Color System (WCS) calibration management state via `mscms.dll`
/// (`WcsSetCalibrationManagementState(false)` followed by `WcsSetCalibrationManagementState(true)`),
/// matching C# `External/ColorMgmt.cs` + `Library/Os.cs::ReloadColorSettings`.
pub fn reload_color_settings() -> Result<()> {
    unsafe {
        let module = LoadLibraryExW(w!("mscms.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|e| {
                OmenError::Platform(format!("Failed to load mscms.dll for color reload: {}", e))
            })?;
        let _lib_guard = LibraryGuard(module);

        let sym = GetProcAddress(module, s!("WcsSetCalibrationManagementState")).ok_or_else(
            || {
                OmenError::Platform(
                    "WcsSetCalibrationManagementState export not found in mscms.dll".into(),
                )
            },
        )?;
        let wcs_set: WcsSetCalibrationManagementStateFn = std::mem::transmute(sym);

        // Toggle calibration management off then back on to force Windows to reapply active ICC profile.
        let _ = wcs_set(0);
        let ok = wcs_set(1);
        if ok == 0 {
            return Err(OmenError::Platform(format!(
                "WcsSetCalibrationManagementState(true) failed (win32=0x{:08X})",
                GetLastError().0
            )));
        }
        Ok(())
    }
}

fn enable_token_privilege(privilege_name: PCWSTR) -> Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .map_err(|e| {
            OmenError::Platform(format!("OpenProcessToken failed for privilege adjustment: {}", e))
        })?;
        let _token_guard = HandleGuard(token);

        let mut luid = LUID::default();
        LookupPrivilegeValueW(PCWSTR::null(), privilege_name, &mut luid).map_err(|e| {
            OmenError::Platform(format!("LookupPrivilegeValueW failed: {}", e))
        })?;

        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };

        SetLastError(WIN32_ERROR(0));
        AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None).map_err(|e| {
            OmenError::Platform(format!("AdjustTokenPrivileges failed: {}", e))
        })?;

        if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
            return Err(OmenError::Platform(
                "Process token does not hold SeShutdownPrivilege".into(),
            ));
        }

        Ok(())
    }
}

/// Initiates a planned Windows system reboot (`SeShutdownPrivilege` +
/// `ExitWindowsEx(EWX_REBOOT | EWX_FORCEIFHUNG, SHTDN_REASON_MAJOR_HARDWARE | SHTDN_REASON_MINOR_RECONFIG | SHTDN_REASON_FLAG_PLANNED)`),
/// matching C# `Library/Os.cs::RestartSystem`.
pub fn restart_system() -> Result<()> {
    enable_token_privilege(w!("SeShutdownPrivilege"))?;
    unsafe {
        ExitWindowsEx(
            EWX_REBOOT | EWX_FORCEIFHUNG,
            SHTDN_REASON_MAJOR_HARDWARE
                | SHTDN_REASON_MINOR_RECONFIG
                | SHTDN_REASON_FLAG_PLANNED,
        )
        .map_err(|e| OmenError::Platform(format!("ExitWindowsEx(EWX_REBOOT) failed: {}", e)))?;
    }
    Ok(())
}

fn describe_disp_change(code: DISP_CHANGE) -> &'static str {
    match code {
        DISP_CHANGE_SUCCESSFUL => "DISP_CHANGE_SUCCESSFUL",
        DISP_CHANGE_RESTART => "DISP_CHANGE_RESTART (reboot required)",
        DISP_CHANGE_FAILED => "DISP_CHANGE_FAILED",
        DISP_CHANGE_BADMODE => "DISP_CHANGE_BADMODE (unsupported mode)",
        DISP_CHANGE_NOTUPDATED => "DISP_CHANGE_NOTUPDATED",
        DISP_CHANGE_BADFLAGS => "DISP_CHANGE_BADFLAGS",
        DISP_CHANGE_BADPARAM => "DISP_CHANGE_BADPARAM",
        DISP_CHANGE_BADDUALVIEW => "DISP_CHANGE_BADDUALVIEW",
        _ => "DISP_CHANGE_UNKNOWN",
    }
}

/// Returns `true` if the current Windows process token is elevated (Administrator).
///
/// Uses `OpenProcessToken` + `GetTokenInformation(TokenElevation)`.
pub fn is_process_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut return_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut std::ffi::c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut return_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct MockDisplay {
        available: Vec<u32>,
        current: Mutex<u32>,
        display_off_calls: Mutex<Vec<bool>>,
    }

    impl MockDisplay {
        fn new(available: Vec<u32>, initial: u32) -> Self {
            Self {
                available,
                current: Mutex::new(initial),
                display_off_calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl DisplayController for MockDisplay {
        fn available_refresh_rates(&self) -> Result<Vec<u32>> {
            Ok(self.available.clone())
        }

        fn current_refresh_rate(&self) -> Result<u32> {
            Ok(*self.current.lock().unwrap())
        }

        fn set_refresh_rate(&self, hz: u32) -> Result<()> {
            if !self.available.contains(&hz) {
                return Err(OmenError::Platform(format!("Unsupported rate {}", hz)));
            }
            *self.current.lock().unwrap() = hz;
            Ok(())
        }

        fn set_display_off(&self, keep_awake: bool) -> Result<()> {
            self.display_off_calls.lock().unwrap().push(keep_awake);
            Ok(())
        }
    }

    #[test]
    fn test_display_controller_trait_object_and_high_low_toggle() {
        let mock = Arc::new(MockDisplay::new(vec![60, 120, 165], 60));
        let ctrl: Arc<dyn DisplayController> = mock.clone();

        let cfg = AppConfig {
            preset_refresh_rate_low: 60,
            preset_refresh_rate_high: 165,
            ..Default::default()
        };

        assert_eq!(ctrl.current_refresh_rate().unwrap(), 60);
        assert_eq!(ctrl.set_refresh_rate_high(&cfg).unwrap(), 165);
        assert_eq!(ctrl.current_refresh_rate().unwrap(), 165);

        assert_eq!(ctrl.set_refresh_rate_low(&cfg).unwrap(), 60);
        assert_eq!(ctrl.current_refresh_rate().unwrap(), 60);

        // Toggle from 60 -> 165 -> 60
        assert_eq!(ctrl.toggle_refresh_rate(60, 165).unwrap(), 165);
        assert_eq!(ctrl.toggle_refresh_rate(60, 165).unwrap(), 60);

        // Display off forwards keep_awake flag
        ctrl.set_display_off(true).unwrap();
        ctrl.set_display_off(false).unwrap();
        assert_eq!(*mock.display_off_calls.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn test_select_nearest_rate_and_choose_toggle_target() {
        assert_eq!(select_nearest_rate(&[60, 144, 240], 165), Some(144));
        assert_eq!(select_nearest_rate(&[60, 165], 165), Some(165));
        assert_eq!(select_nearest_rate(&[60, 120], 90), Some(120)); // tie picks higher
        assert_eq!(select_nearest_rate(&[], 60), None);
        assert_eq!(select_nearest_rate(&[60, 120], 0), None);

        // Swapped low/high order still works
        assert_eq!(choose_toggle_target(60, 165, 60, &[60, 165]), Some(165));
        assert_eq!(choose_toggle_target(165, 60, 165, &[60, 165]), Some(60));
        assert_eq!(choose_toggle_target(120, 60, 165, &[]), Some(60));
    }

    #[test]
    fn test_is_process_elevated_executes_safely() {
        // Purely verifies Win32 token query does not panic or leak handles.
        let _elevated: bool = is_process_elevated();
    }

    #[test]
    fn test_execution_state_call_succeeded_handles_zero_previous_state() {
        // First-call success: previous state was 0 and GetLastError() == 0
        assert!(execution_state_call_succeeded(0, 0));
        // Normal success: non-zero previous state
        assert!(execution_state_call_succeeded(0x8000_0000, 0));
        assert!(execution_state_call_succeeded(0x8000_0001, 5));
        // Real Win32 failure: previous state 0 AND non-zero GetLastError()
        assert!(!execution_state_call_succeeded(0, 5));
        assert!(!execution_state_call_succeeded(0, 87));
    }

    #[test]
    fn test_display_controller_default_reload_color_and_restart_methods() {
        let mock = Arc::new(MockDisplay::new(vec![60, 165], 60));
        let ctrl: Arc<dyn DisplayController> = mock;
        // Default reload_color_settings succeeds as safe no-op on mocks
        assert!(ctrl.reload_color_settings().is_ok());
        // Default restart_system returns explicit unsupported error on mocks (never silently pretends to reboot)
        assert!(ctrl.restart_system().is_err());
        // Default keep-awake status reports false unless overridden / active on Win32
        assert!(!ctrl.is_display_off_keep_awake_active());
        assert!(!Win32DisplayController::new().is_display_off_keep_awake_active());
        assert!(DISPLAY_OFF_SETTLE_DELAY >= Duration::from_millis(200));
    }
}
