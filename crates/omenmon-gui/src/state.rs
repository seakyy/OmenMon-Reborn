use omenmon_core::config::{AppConfig, FanProgramConfig};
use omenmon_core::hw::battery_care::BatteryCareLimit;
use omenmon_core::hw::bios_types::{AdapterStatus, ColorTable, FanMode, RgbColor, Throttling};
use omenmon_core::hw::ec_trace::EcTraceEntry;
use omenmon_core::hw::fan_curve::LEVEL_MAX_DEFAULT;
use omenmon_core::hw::pawnio::{PawnIoDllSource, PawnIoLoadState};
use std::path::PathBuf;
use std::sync::Arc;

/// Looks up a localized message override from `<Messages><String Key="...">` in `OmenMon.xml`,
/// falling back to `omenmon_core`'s built-in English string when known, or `fallback` otherwise.
pub fn localized_msg<'a>(cfg: &'a AppConfig, key: &str, fallback: &'a str) -> &'a str {
    if let Some(val) = cfg.messages.get(key)
        && !val.trim().is_empty()
    {
        return val.as_str();
    }
    if let Some(builtin) = omenmon_core::config::default_message(key)
        && !builtin.trim().is_empty()
    {
        return builtin;
    }
    fallback
}

/// Structured PawnIO driver onboarding state surfaced to the GUI banner & setup modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PawnIoDriverStatus {
    pub state_code: String,
    pub summary: String,
    pub detail: String,
    pub dll_path: String,
    pub version_str: String,
    pub can_download: bool,
}

impl Default for PawnIoDriverStatus {
    fn default() -> Self {
        Self {
            state_code: "unknown".into(),
            summary: "Checking PawnIO EC driver...".into(),
            detail: "Inspecting signed PawnIO kernel driver status.".into(),
            dll_path: String::new(),
            version_str: String::new(),
            can_download: true,
        }
    }
}

impl PawnIoDriverStatus {
    pub fn from_load_state(state: &PawnIoLoadState) -> Self {
        let source_label = |src: PawnIoDllSource| match src {
            PawnIoDllSource::Registry => "Installed (HKLM Registry)",
            PawnIoDllSource::ProgramFiles => "Installed (Program Files)",
            PawnIoDllSource::Sidecar => "Sidecar (Signed)",
        };
        match state {
            PawnIoLoadState::Ready {
                dll_path,
                source,
                version,
            } => {
                let ver = version
                    .map(|v| format!("0x{:08X}", v))
                    .unwrap_or_else(|| "Detected".into());
                Self {
                    state_code: "ready".into(),
                    summary: format!("PawnIO Ready ({})", source_label(*source)),
                    detail: "Microsoft-signed PawnIO kernel driver is active and communicating with the HP Embedded Controller.".into(),
                    dll_path: dll_path.display().to_string(),
                    version_str: ver,
                    can_download: false,
                }
            }
            PawnIoLoadState::NotInstalled => Self {
                state_code: "not_installed".into(),
                summary: "PawnIO Driver Not Installed".into(),
                detail: "PawnIOLib.dll was not found in Program Files or the Windows Registry. Install the official Microsoft-signed PawnIO driver from pawnio.eu to unlock live EC fan & sensor telemetry.".into(),
                dll_path: String::new(),
                version_str: "Missing".into(),
                can_download: true,
            },
            PawnIoLoadState::UnsignedSidecarBlocked { dll_path } => Self {
                state_code: "sidecar_blocked".into(),
                summary: "Unsigned Sidecar PawnIOLib.dll Blocked".into(),
                detail: "Security guard refused to load an unsigned sidecar PawnIOLib.dll in an elevated process. Remove the sidecar DLL and install the official signed PawnIO driver from pawnio.eu.".into(),
                dll_path: dll_path.display().to_string(),
                version_str: "Blocked".into(),
                can_download: true,
            },
            PawnIoLoadState::AccessDeniedOrUnprivileged { dll_path, source } => Self {
                state_code: "access_denied".into(),
                summary: "Administrator Privileges Required".into(),
                detail: format!(
                    "PawnIO was found ({}), but opening the kernel driver was denied. Run OmenMon Reborn as Administrator.",
                    source_label(*source)
                ),
                dll_path: dll_path.display().to_string(),
                version_str: "Elevation Required".into(),
                can_download: false,
            },
            PawnIoLoadState::LoadFailed {
                dll_path,
                source,
                reason,
            } => {
                let src_note = source
                    .map(|s| format!(" ({})", source_label(s)))
                    .unwrap_or_default();
                Self {
                    state_code: "load_failed".into(),
                    summary: format!("PawnIO Load Failed{}", src_note),
                    detail: format!(
                        "Could not open the PawnIO kernel driver ({}). Reinstall the latest signed PawnIO release from pawnio.eu and click Re-check Driver.",
                        reason
                    ),
                    dll_path: dll_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    version_str: "Error".into(),
                    can_download: true,
                }
            }
        }
    }

    pub fn from_ec_availability(ec_available: bool, ec_init_error: Option<&str>) -> Self {
        if ec_available {
            Self {
                state_code: "ready".into(),
                summary: "PawnIO Ready".into(),
                detail: "Embedded Controller interface is connected.".into(),
                dll_path: String::new(),
                version_str: "Active".into(),
                can_download: false,
            }
        } else {
            Self {
                state_code: "not_installed".into(),
                summary: "PawnIO Driver Unavailable".into(),
                detail: ec_init_error
                    .map(|e| format!("EC driver unavailable: {}. Install PawnIO from pawnio.eu.", e))
                    .unwrap_or_else(|| {
                        "EC driver unavailable. Install PawnIO from pawnio.eu and run as Administrator."
                            .into()
                    }),
                dll_path: String::new(),
                version_str: "Missing".into(),
                can_download: true,
            }
        }
    }
}

/// Canonical HP 4-zone RGB keyboard ordering matching `INSTRUCTION.md` / HP WMI `KbdZone`.
/// Zone 0 = Right, Zone 1 = Mid, Zone 2 = Left, Zone 3 = WASD.
pub const HP_ZONE_LABELS: [&str; 4] = [
    "Zone 0 (Right)",
    "Zone 1 (Mid)",
    "Zone 2 (Left)",
    "Zone 3 (WASD)",
];

/// Scales a UI manual fan slider percentage (`0..=100`) to a freeze-safe hardware level
/// bounded by `0..=ceiling` (where `ceiling` is `54` on all 23 `MAX_FAN_FREEZE_BOARDS` and
/// at most `55` otherwise). NEVER pass raw `0..=100` directly to `Platform::set_fan_levels`.
pub fn scale_fan_percent_to_level(percent: u8, ceiling: u8) -> u8 {
    let clamped_pct = percent.min(100) as u32;
    let clamped_ceil = ceiling.min(LEVEL_MAX_DEFAULT) as u32;
    if clamped_ceil == 0 {
        return 0;
    }
    ((clamped_pct * clamped_ceil + 50) / 100).min(clamped_ceil) as u8
}

/// Converts a hardware fan level (`0..=ceiling`) back to an approximate `0..=100` percentage.
pub fn fan_level_to_percent(level: u8, ceiling: u8) -> u8 {
    let clamped_ceil = ceiling.min(LEVEL_MAX_DEFAULT) as u32;
    if clamped_ceil == 0 {
        return 0;
    }
    let clamped_lvl = (level as u32).min(clamped_ceil);
    ((clamped_lvl * 100 + clamped_ceil / 2) / clamped_ceil).min(100) as u8
}

/// Parses a colon-separated 4-zone preset string `"RRGGBB:RRGGBB:RRGGBB:RRGGBB"` into `[RgbColor; 4]`
/// ordered by HP `KbdZone` (`[Right, Mid, Left, WASD]`).
pub fn parse_color_preset(spec: &str) -> Option<[RgbColor; 4]> {
    let parts: Vec<&str> = spec.split(':').map(str::trim).collect();
    if parts.len() != 4 {
        return None;
    }
    let z0 = RgbColor::from_hex(parts[0])?;
    let z1 = RgbColor::from_hex(parts[1])?;
    let z2 = RgbColor::from_hex(parts[2])?;
    let z3 = RgbColor::from_hex(parts[3])?;
    Some([z0, z1, z2, z3])
}

/// Formats a 4-zone `ColorTable` as canonical `"RRGGBB:RRGGBB:RRGGBB:RRGGBB"` (`Right:Mid:Left:WASD`).
pub fn format_color_table_hex(table: &ColorTable) -> String {
    format!(
        "{}:{}:{}:{}",
        table.zones[0].to_hex(),
        table.zones[1].to_hex(),
        table.zones[2].to_hex(),
        table.zones[3].to_hex()
    )
}

/// Maps UI / IPC fan mode strings (`"Auto"`, `"Default"`, `"Performance"`, `"Cool"`, `"Quiet"`, ...)
/// into canonical `FanMode`.
pub fn parse_ui_fan_mode(mode_str: &str) -> Option<FanMode> {
    match mode_str.trim().to_ascii_lowercase().as_str() {
        "auto" | "default" | "balanced" => Some(FanMode::Default),
        "cool" => Some(FanMode::Cool),
        "quiet" | "eco" => Some(FanMode::Quiet),
        other => FanMode::parse_str(other),
    }
}

/// Canonical display label for a `FanMode`.
pub fn fan_mode_display_name(mode: FanMode) -> String {
    match mode {
        FanMode::Default => "Default".into(),
        FanMode::Performance => "Performance".into(),
        FanMode::Cool => "Cool".into(),
        FanMode::Quiet => "Quiet".into(),
        FanMode::Custom => "Custom".into(),
        other => format!("{:?}", other),
    }
}

/// Plain-language sensor display label for everyday users alongside canonical EC/BIOS code.
pub fn friendly_sensor_label(raw_name: &str) -> &'static str {
    match raw_name.trim().to_ascii_uppercase().as_str() {
        "CPUT" => "CPU",
        "GPTM" => "GPU",
        "BIOS" => "Package",
        "RTMP" => "Board",
        "TMP1" => "Chassis",
        "TNT2" => "Aux 2",
        "TNT3" => "Aux 3",
        "TNT4" => "Aux 4",
        "TNT5" => "Aux 5",
        _ => "Sensor",
    }
}

/// Windows power broadcast events forwarded from the hidden Win32 listener into `HardwareActor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    Suspend,
    Resume,
    AcChange,
}

/// Window-level action requested by the background `HardwareActor` (e.g. OMEN Key toggle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    ToggleWindow,
    ShowWindow,
}

/// Live reading for one of the 9 configured temperature sensors (`CPUT`, `GPTM`, `BIOS`,
/// `RTMP`, `TMP1`, `TNT2`–`TNT5`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorReading {
    pub name: String,
    pub source: String,
    pub reg: u8,
    pub use_flag: bool,
    pub temp_c: Option<u8>,
}

/// Live state of the 4-step Auto-Calibration wizard.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutoCalProgress {
    pub running: bool,
    pub phase: String,
    pub detail: String,
    pub percent: u8,
    pub completed: bool,
    pub report_markdown: String,
    pub error: Option<String>,
}

/// Live state of the opt-in GitHub Releases updater and SHA-256 staging flow.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateUiState {
    pub checking: bool,
    pub downloading: bool,
    pub download_percent: u8,
    pub status_text: String,
    pub error: Option<String>,
    pub available_tag: String,
    pub available_version: String,
    pub available_prerelease: bool,
    pub release_notes: String,
    pub release_html_url: String,
    pub ready_to_restart: bool,
    pub relaunch_exe: Option<PathBuf>,
}

/// Windows Task Scheduler status for `Gui`, `Key`, and `Mux` tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaskStatuses {
    pub gui_enabled: bool,
    pub key_enabled: bool,
    pub mux_enabled: bool,
}

/// Snapshot of runtime safety guards and power policy status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardStatus {
    pub ac_online: bool,
    pub battery_percent: Option<u8>,
    pub battery_glitch_held: bool,
    pub thermal_panic_active: bool,
    pub display_off_keep_awake_active: bool,
    pub in_resume_grace: bool,
    pub bios_heartbeat_allowed: bool,
}

impl Default for GuardStatus {
    fn default() -> Self {
        Self {
            ac_online: true,
            battery_percent: None,
            battery_glitch_held: false,
            thermal_panic_active: false,
            display_off_keep_awake_active: false,
            in_resume_grace: false,
            bios_heartbeat_allowed: true,
        }
    }
}

/// Settings patch emitted from the Settings & Guards UI or tray menu and persisted to `OmenMon.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsUpdate {
    pub auto_config: bool,
    pub bios_heartbeat_pause_on_battery: bool,
    pub ac_flicker_guard: bool,
    pub ac_flicker_hold_ms: u32,
    pub battery_glitch_guard: bool,
    pub battery_glitch_drop_percent: u8,
    pub battery_glitch_hold_ms: u32,
    pub display_off_keep_awake: bool,
    pub fan_data_pipe_server: bool,
    pub temperature_use_fahrenheit: bool,
    pub thermal_panic_enabled: bool,
    pub thermal_panic_temperature: u8,
    pub thermal_panic_hysteresis: u8,
    pub fan_program_shared_temperature: bool,
    pub fan_program_default: String,
    pub fan_program_default_alt: String,
    pub preset_refresh_rate_high: u16,
    pub preset_refresh_rate_low: u16,
    pub key_toggle_color_preset: bool,
    pub key_toggle_color_preset_silent: bool,
    pub key_toggle_fan_program: bool,
    pub key_toggle_fan_program_cycle_all: bool,
    pub key_toggle_fan_program_show_gui_first: bool,
    pub key_toggle_fan_program_silent: bool,
    pub key_custom_action_enabled: bool,
    pub key_custom_action_exec_cmd: String,
    pub key_custom_action_exec_args: String,
    pub key_custom_action_minimized: bool,
    pub gui_close_window_exit: bool,
    pub gui_dynamic_icon: bool,
    pub gui_dynamic_icon_has_background: bool,
    pub gui_stay_on_top: bool,
    pub update_monitor_interval_ms: u32,
    pub advanced_mode: bool,
    pub network_offline_mode: bool,
    pub auto_update_enabled: bool,
    pub auto_update_interval_hours: u32,
    pub auto_update_include_prerelease: bool,
}

impl SettingsUpdate {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            auto_config: cfg.auto_config,
            bios_heartbeat_pause_on_battery: cfg.bios_heartbeat_pause_on_battery,
            ac_flicker_guard: cfg.ac_flicker_guard,
            ac_flicker_hold_ms: cfg.ac_flicker_hold_ms,
            battery_glitch_guard: cfg.battery_glitch_guard,
            battery_glitch_drop_percent: cfg.battery_glitch_drop_percent,
            battery_glitch_hold_ms: cfg.battery_glitch_hold_ms,
            display_off_keep_awake: cfg.display_off_keep_awake,
            fan_data_pipe_server: cfg.fan_data_pipe_server,
            temperature_use_fahrenheit: cfg.temperature_use_fahrenheit,
            thermal_panic_enabled: cfg.thermal_panic_enabled,
            thermal_panic_temperature: cfg.thermal_panic_temperature,
            thermal_panic_hysteresis: cfg.thermal_panic_hysteresis,
            fan_program_shared_temperature: cfg.fan_program_shared_temperature,
            fan_program_default: cfg.fan_program_default.clone(),
            fan_program_default_alt: cfg.fan_program_default_alt.clone(),
            preset_refresh_rate_high: cfg.preset_refresh_rate_high,
            preset_refresh_rate_low: cfg.preset_refresh_rate_low,
            key_toggle_color_preset: cfg.key_toggle_color_preset,
            key_toggle_color_preset_silent: cfg.key_toggle_color_preset_silent,
            key_toggle_fan_program: cfg.key_toggle_fan_program,
            key_toggle_fan_program_cycle_all: cfg.key_toggle_fan_program_cycle_all,
            key_toggle_fan_program_show_gui_first: cfg.key_toggle_fan_program_show_gui_first,
            key_toggle_fan_program_silent: cfg.key_toggle_fan_program_silent,
            key_custom_action_enabled: cfg.key_custom_action.enabled,
            key_custom_action_exec_cmd: cfg.key_custom_action.exec_cmd.clone(),
            key_custom_action_exec_args: cfg.key_custom_action.exec_args.clone(),
            key_custom_action_minimized: cfg.key_custom_action.minimized,
            gui_close_window_exit: cfg.gui_close_window_exit,
            gui_dynamic_icon: cfg.gui_dynamic_icon,
            gui_dynamic_icon_has_background: cfg.gui_dynamic_icon_has_background,
            gui_stay_on_top: cfg.gui_stay_on_top,
            update_monitor_interval_ms: cfg.update_monitor_interval_ms,
            advanced_mode: cfg.advanced_mode,
            network_offline_mode: cfg.network_offline_mode,
            auto_update_enabled: cfg.auto_update_enabled,
            auto_update_interval_hours: cfg.auto_update_interval_hours,
            auto_update_include_prerelease: cfg.auto_update_include_prerelease,
        }
    }

    pub fn apply_to(&self, cfg: &mut AppConfig) {
        cfg.auto_config = self.auto_config;
        cfg.bios_heartbeat_pause_on_battery = self.bios_heartbeat_pause_on_battery;
        cfg.ac_flicker_guard = self.ac_flicker_guard;
        cfg.ac_flicker_hold_ms = self.ac_flicker_hold_ms;
        cfg.battery_glitch_guard = self.battery_glitch_guard;
        cfg.battery_glitch_drop_percent = self.battery_glitch_drop_percent;
        cfg.battery_glitch_hold_ms = self.battery_glitch_hold_ms;
        cfg.display_off_keep_awake = self.display_off_keep_awake;
        cfg.fan_data_pipe_server = self.fan_data_pipe_server;
        cfg.temperature_use_fahrenheit = self.temperature_use_fahrenheit;
        cfg.thermal_panic_enabled = self.thermal_panic_enabled;
        cfg.thermal_panic_temperature = self.thermal_panic_temperature;
        cfg.thermal_panic_hysteresis = self.thermal_panic_hysteresis;
        cfg.fan_program_shared_temperature = self.fan_program_shared_temperature;
        cfg.fan_program_default = self.fan_program_default.clone();
        cfg.fan_program_default_alt = self.fan_program_default_alt.clone();
        cfg.preset_refresh_rate_high = self.preset_refresh_rate_high.clamp(30, 500);
        cfg.preset_refresh_rate_low = self.preset_refresh_rate_low.clamp(24, 500);
        cfg.key_toggle_color_preset = self.key_toggle_color_preset;
        cfg.key_toggle_color_preset_silent = self.key_toggle_color_preset_silent;
        cfg.key_toggle_fan_program = self.key_toggle_fan_program;
        cfg.key_toggle_fan_program_cycle_all = self.key_toggle_fan_program_cycle_all;
        cfg.key_toggle_fan_program_show_gui_first = self.key_toggle_fan_program_show_gui_first;
        cfg.key_toggle_fan_program_silent = self.key_toggle_fan_program_silent;
        cfg.key_custom_action.enabled = self.key_custom_action_enabled;
        cfg.key_custom_action.exec_cmd = self.key_custom_action_exec_cmd.clone();
        cfg.key_custom_action.exec_args = self.key_custom_action_exec_args.clone();
        cfg.key_custom_action.minimized = self.key_custom_action_minimized;
        cfg.gui_close_window_exit = self.gui_close_window_exit;
        cfg.gui_dynamic_icon = self.gui_dynamic_icon;
        cfg.gui_dynamic_icon_has_background = self.gui_dynamic_icon_has_background;
        cfg.gui_stay_on_top = self.gui_stay_on_top;
        cfg.update_monitor_interval_ms = self.update_monitor_interval_ms;
        cfg.advanced_mode = self.advanced_mode;
        cfg.network_offline_mode = self.network_offline_mode;
        cfg.auto_update_enabled = self.auto_update_enabled;
        cfg.auto_update_interval_hours = self.auto_update_interval_hours;
        cfg.auto_update_include_prerelease = self.auto_update_include_prerelease;
        cfg.sanitize_bounds();
    }
}

/// Immutable hardware and application snapshot pushed from the MTA `HardwareActor`
/// onto the Slint UI event loop and tray synchronizer.
#[derive(Debug, Clone)]
pub struct MonitorSnapshot {
    pub product_name: String,
    pub board_id: String,
    pub preset_display_name: String,
    pub temp_policy_label: String,
    pub unknown_model: bool,
    pub is_admin: bool,
    pub ec_available: bool,
    pub bios_available: bool,
    pub ec_init_error: Option<String>,
    pub bios_init_error: Option<String>,
    pub pawnio_status: PawnIoDriverStatus,
    pub config_path_display: String,
    pub has_max_fan_freeze: bool,
    pub is_transcend_14: bool,
    pub fan_writable_ceiling: u8,

    pub cpu_temp_c: u8,
    pub gpu_temp_c: u8,
    pub max_temp_c: u8,
    pub gpu_temp_observed: bool,
    pub gpu_parked: bool,
    pub sensors: Vec<SensorReading>,
    pub history_seq: u64,
    pub cpu_temp_history: Vec<u8>,
    pub gpu_temp_history: Vec<u8>,
    pub cpu_rpm_history: Vec<u16>,
    pub gpu_rpm_history: Vec<u16>,

    pub cpu_rpm: u16,
    pub gpu_rpm: u16,
    pub fan_levels: (u8, u8),
    pub fan_countdown_secs: Option<u8>,
    pub manual_fan_percent: u8,
    pub manual_cpu_percent: u8,
    pub manual_gpu_percent: u8,
    pub manual_override_active: bool,
    pub fan_mode: String,
    pub is_fan_max: bool,
    pub is_fan_off: bool,
    pub active_fan_program: Option<String>,
    pub fan_program_names: Vec<String>,
    pub fan_programs: Vec<FanProgramConfig>,

    pub power_source: String,
    pub adapter_status: AdapterStatus,
    pub throttling: Throttling,
    pub gpu_mode: String,
    pub gpu_mode_supported: bool,
    pub gpu_power: String,
    pub pl1_limit: u8,
    pub pl4_limit: u8,
    pub plgpu_limit: u8,
    pub memory_xmp_enabled: bool,
    pub memory_xmp_supported: bool,
    pub idle_enabled: bool,
    pub display_refresh_rate_hz: u32,
    pub available_refresh_rates: Vec<u32>,
    pub battery_care_limit: Option<BatteryCareLimit>,
    pub battery_care_available: bool,
    pub battery_care_setting_name: Option<String>,
    pub adaptive_battery_extender: Option<bool>,

    pub backlight_enabled: bool,
    pub backlight_brightness: u8,
    pub kbd_anim_mode: u8,
    pub kbd_anim_speed: u8,
    pub kbd_anim_supported: bool,
    pub kbd_color_supported: bool,
    pub kbd_backlight_supported: bool,
    pub kbd_unsupported_reason: Option<String>,
    pub color_table: ColorTable,
    pub color_preset_names: Vec<String>,
    pub rgb_sync_seq: u64,

    pub ec_dump: [u8; 256],
    pub ec_diff: [bool; 256],
    pub ec_dump_seq: u64,
    pub ec_dump_paused: bool,
    pub ec_trace: Vec<EcTraceEntry>,
    pub ec_last_read: Option<(u8, u8)>,

    pub guards: GuardStatus,
    pub tasks: TaskStatuses,
    /// Shared immutable `AppConfig` wrapped in `Arc` so high-frequency 100–250ms snapshots
    /// never deep-clone the 69-board hardware model table on every tick.
    pub config: Arc<AppConfig>,
    pub settings_sync_seq: u64,
    pub last_warning: Option<String>,
    pub status_message: String,
    pub autocal: AutoCalProgress,
    pub diag_markdown: String,
    pub diag_title: String,
    pub diag_is_probe: bool,

    pub notification_seq: u64,
    pub notification_title: String,
    pub notification_body: String,
    pub notification_is_warning: bool,

    pub ui_action_seq: u64,
    pub pending_ui_action: Option<UiAction>,

    pub update: UpdateUiState,
    pub update_seq: u64,
}

impl Default for MonitorSnapshot {
    fn default() -> Self {
        let cfg = AppConfig::code_defaults();
        let color_preset_names = cfg.color_presets.keys().cloned().collect();
        let fan_program_names = cfg.fan_programs.keys().cloned().collect();
        let fan_programs = cfg.fan_programs.values().cloned().collect();
        let mut color_table = ColorTable::default();
        if let Some(default_spec) = cfg.color_presets.get("DefaultApp")
            && let Some(zones) = parse_color_preset(default_spec)
        {
            color_table.zones = zones;
        }
        Self {
            product_name: "HP Omen / Victus".into(),
            board_id: "Detecting...".into(),
            preset_display_name: "Default".into(),
            temp_policy_label: "CPU Package (EC + BIOS Peak)".into(),
            unknown_model: false,
            is_admin: false,
            ec_available: false,
            bios_available: false,
            ec_init_error: None,
            bios_init_error: None,
            pawnio_status: PawnIoDriverStatus::default(),
            config_path_display: String::new(),
            has_max_fan_freeze: false,
            is_transcend_14: false,
            fan_writable_ceiling: LEVEL_MAX_DEFAULT,
            cpu_temp_c: 0,
            gpu_temp_c: 0,
            max_temp_c: 0,
            gpu_temp_observed: false,
            gpu_parked: true,
            sensors: Vec::new(),
            history_seq: 0,
            cpu_temp_history: Vec::new(),
            gpu_temp_history: Vec::new(),
            cpu_rpm_history: Vec::new(),
            gpu_rpm_history: Vec::new(),
            cpu_rpm: 0,
            gpu_rpm: 0,
            fan_levels: (0, 0),
            fan_countdown_secs: None,
            manual_fan_percent: 0,
            manual_cpu_percent: 0,
            manual_gpu_percent: 0,
            manual_override_active: false,
            fan_mode: "Default".into(),
            is_fan_max: false,
            is_fan_off: false,
            active_fan_program: None,
            fan_program_names,
            fan_programs,
            power_source: "AC Adapter".into(),
            adapter_status: AdapterStatus::NotSupported,
            throttling: Throttling::Unknown,
            gpu_mode: "Hybrid".into(),
            gpu_mode_supported: true,
            gpu_power: "Maximum".into(),
            pl1_limit: 65,
            pl4_limit: 115,
            plgpu_limit: 45,
            memory_xmp_enabled: false,
            memory_xmp_supported: false,
            idle_enabled: false,
            display_refresh_rate_hz: 60,
            available_refresh_rates: vec![60],
            battery_care_limit: None,
            battery_care_available: false,
            battery_care_setting_name: None,
            adaptive_battery_extender: None,
            backlight_enabled: true,
            backlight_brightness: 100,
            kbd_anim_mode: 0,
            kbd_anim_speed: 50,
            kbd_anim_supported: false,
            kbd_color_supported: true,
            kbd_backlight_supported: true,
            kbd_unsupported_reason: None,
            color_table,
            color_preset_names,
            rgb_sync_seq: 0,
            ec_dump: [0u8; 256],
            ec_diff: [false; 256],
            ec_dump_seq: 0,
            ec_dump_paused: false,
            ec_trace: Vec::new(),
            ec_last_read: None,
            guards: GuardStatus::default(),
            tasks: TaskStatuses::default(),
            config: Arc::new(cfg),
            settings_sync_seq: 0,
            last_warning: None,
            status_message: "Initializing hardware interface...".into(),
            autocal: AutoCalProgress::default(),
            diag_markdown: String::new(),
            diag_title: String::new(),
            diag_is_probe: false,
            notification_seq: 0,
            notification_title: String::new(),
            notification_body: String::new(),
            notification_is_warning: false,
            ui_action_seq: 0,
            pending_ui_action: None,
            update: UpdateUiState::default(),
            update_seq: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scale_fan_percent_to_level_freeze_and_normal() {
        assert_eq!(scale_fan_percent_to_level(0, 55), 0);
        assert_eq!(scale_fan_percent_to_level(100, 55), 55);
        assert_eq!(scale_fan_percent_to_level(100, 54), 54);
        assert_eq!(scale_fan_percent_to_level(150, 54), 54);
        assert_eq!(scale_fan_percent_to_level(50, 54), 27);
        assert_eq!(scale_fan_percent_to_level(50, 55), 28);
        assert_eq!(scale_fan_percent_to_level(100, 99), 55); // Hard cap at 55
        assert_eq!(fan_level_to_percent(54, 54), 100);
        assert_eq!(fan_level_to_percent(0, 55), 0);
    }

    #[test]
    fn test_parse_ui_fan_mode_distinguishes_quiet_and_cool() {
        assert_eq!(parse_ui_fan_mode("Quiet"), Some(FanMode::Quiet));
        assert_eq!(parse_ui_fan_mode("quiet"), Some(FanMode::Quiet));
        assert_eq!(parse_ui_fan_mode("eco"), Some(FanMode::Quiet));
        assert_eq!(parse_ui_fan_mode("Cool"), Some(FanMode::Cool));
        assert_eq!(parse_ui_fan_mode("cool"), Some(FanMode::Cool));
        assert_eq!(parse_ui_fan_mode("Default"), Some(FanMode::Default));
        assert_eq!(parse_ui_fan_mode("Auto"), Some(FanMode::Default));
        assert_eq!(parse_ui_fan_mode("Performance"), Some(FanMode::Performance));
    }

    #[test]
    fn test_parse_and_format_color_preset_hp_zone_order() {
        let parsed = parse_color_preset("0F84FA:710FFA:F9350F:FAAC0F").expect("valid preset");
        assert_eq!(parsed[0], RgbColor::new(0x0F, 0x84, 0xFA)); // Right
        assert_eq!(parsed[1], RgbColor::new(0x71, 0x0F, 0xFA)); // Mid
        assert_eq!(parsed[2], RgbColor::new(0xF9, 0x35, 0x0F)); // Left
        assert_eq!(parsed[3], RgbColor::new(0xFA, 0xAC, 0x0F)); // WASD
        assert!(parse_color_preset("0F84FA:710FFA").is_none());

        let tbl = ColorTable {
            zone_count: 3,
            zones: parsed,
        };
        assert_eq!(format_color_table_hex(&tbl), "0F84FA:710FFA:F9350F:FAAC0F");
    }

    #[test]
    fn test_settings_update_roundtrips_extended_fields() {
        let mut cfg = AppConfig::default();
        let mut patch = SettingsUpdate::from_config(&cfg);
        patch.fan_program_default = "Power".into();
        patch.fan_program_default_alt = "Silent".into();
        patch.preset_refresh_rate_high = 240;
        patch.preset_refresh_rate_low = 60;
        patch.key_toggle_color_preset = true;
        patch.key_toggle_fan_program = false;
        patch.key_custom_action_enabled = true;
        patch.key_custom_action_exec_cmd = "notepad.exe".into();
        patch.key_custom_action_exec_args = "/a".into();
        patch.key_custom_action_minimized = true;
        patch.update_monitor_interval_ms = 100;
        patch.advanced_mode = true;
        patch.network_offline_mode = true;
        patch.auto_update_enabled = true;
        patch.auto_update_interval_hours = 168;
        patch.auto_update_include_prerelease = true;
        patch.apply_to(&mut cfg);

        assert_eq!(cfg.fan_program_default, "Power");
        assert_eq!(cfg.fan_program_default_alt, "Silent");
        assert_eq!(cfg.preset_refresh_rate_high, 240);
        assert_eq!(cfg.preset_refresh_rate_low, 60);
        assert!(cfg.key_toggle_color_preset);
        assert!(cfg.key_custom_action.enabled);
        assert_eq!(cfg.key_custom_action.exec_cmd, "notepad.exe");
        assert_eq!(cfg.key_custom_action.exec_args, "/a");
        assert!(cfg.key_custom_action.minimized);
        assert_eq!(cfg.update_monitor_interval_ms, 100);
        assert!(cfg.advanced_mode);
        assert!(cfg.network_offline_mode);
        assert!(cfg.auto_update_enabled);
        assert_eq!(cfg.auto_update_interval_hours, 168);
        assert!(cfg.auto_update_include_prerelease);
    }
}
