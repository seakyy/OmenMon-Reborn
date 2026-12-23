use omenmon_core::config::{AppConfig, FanProgramConfig};
use omenmon_core::hw::battery_care::BatteryCareLimit;
use omenmon_core::hw::bios_types::{ColorTable, FanMode, RgbColor};
use omenmon_core::hw::ec_trace::EcTraceEntry;
use omenmon_core::hw::fan_curve::LEVEL_MAX_DEFAULT;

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

/// Maps UI / IPC fan mode strings (`"Auto"`, `"Default"`, `"Performance"`, `"Cool"`, `"Quiet"`, ...)
/// into canonical `FanMode`.
pub fn parse_ui_fan_mode(mode_str: &str) -> Option<FanMode> {
    match mode_str.trim().to_ascii_lowercase().as_str() {
        "auto" | "default" | "balanced" => Some(FanMode::Default),
        "quiet" | "cool" => Some(FanMode::Cool),
        "eco" => Some(FanMode::Quiet),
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

/// Windows power broadcast events forwarded from the hidden message-only Win32 listener
/// into `HardwareActor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    Suspend,
    Resume,
    AcChange,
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
    pub gui_close_window_exit: bool,
    pub gui_dynamic_icon: bool,
    pub gui_dynamic_icon_has_background: bool,
    pub gui_stay_on_top: bool,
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
            gui_close_window_exit: cfg.gui_close_window_exit,
            gui_dynamic_icon: cfg.gui_dynamic_icon,
            gui_dynamic_icon_has_background: cfg.gui_dynamic_icon_has_background,
            gui_stay_on_top: cfg.gui_stay_on_top,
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
        cfg.gui_close_window_exit = self.gui_close_window_exit;
        cfg.gui_dynamic_icon = self.gui_dynamic_icon;
        cfg.gui_dynamic_icon_has_background = self.gui_dynamic_icon_has_background;
        cfg.gui_stay_on_top = self.gui_stay_on_top;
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
    pub unknown_model: bool,
    pub is_admin: bool,
    pub ec_available: bool,
    pub bios_available: bool,
    pub has_max_fan_freeze: bool,
    pub is_transcend_14: bool,
    pub fan_writable_ceiling: u8,

    pub cpu_temp_c: u8,
    pub gpu_temp_c: u8,
    pub max_temp_c: u8,
    pub gpu_temp_observed: bool,
    pub gpu_parked: bool,
    pub sensors: Vec<SensorReading>,

    pub cpu_rpm: u16,
    pub gpu_rpm: u16,
    pub fan_levels: (u8, u8),
    pub manual_fan_percent: u8,
    pub fan_mode: String,
    pub is_fan_max: bool,
    pub is_fan_off: bool,
    pub active_fan_program: Option<String>,
    pub fan_program_names: Vec<String>,
    pub fan_programs: Vec<FanProgramConfig>,

    pub power_source: String,
    pub gpu_mode: String,
    pub gpu_power: String,
    pub pl1_limit: u8,
    pub pl4_limit: u8,
    pub memory_xmp_enabled: bool,
    pub idle_enabled: bool,
    pub display_refresh_rate_hz: u32,
    pub available_refresh_rates: Vec<u32>,
    pub battery_care_limit: Option<BatteryCareLimit>,
    pub battery_care_available: bool,

    pub backlight_enabled: bool,
    pub backlight_brightness: u8,
    pub kbd_anim_mode: u8,
    pub kbd_anim_speed: u8,
    pub color_table: ColorTable,
    pub color_preset_names: Vec<String>,

    pub ec_dump: [u8; 256],
    pub ec_diff: [bool; 256],
    pub ec_trace: Vec<EcTraceEntry>,
    pub ec_last_read: Option<(u8, u8)>,

    pub guards: GuardStatus,
    pub tasks: TaskStatuses,
    pub config: AppConfig,
    pub last_warning: Option<String>,
    pub status_message: String,
    pub autocal: AutoCalProgress,
    pub diag_markdown: String,
    pub diag_title: String,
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
            unknown_model: false,
            is_admin: false,
            ec_available: false,
            bios_available: false,
            has_max_fan_freeze: false,
            is_transcend_14: false,
            fan_writable_ceiling: LEVEL_MAX_DEFAULT,
            cpu_temp_c: 0,
            gpu_temp_c: 0,
            max_temp_c: 0,
            gpu_temp_observed: false,
            gpu_parked: true,
            sensors: Vec::new(),
            cpu_rpm: 0,
            gpu_rpm: 0,
            fan_levels: (0, 0),
            manual_fan_percent: 0,
            fan_mode: "Default".into(),
            is_fan_max: false,
            is_fan_off: false,
            active_fan_program: None,
            fan_program_names,
            fan_programs,
            power_source: "AC Adapter".into(),
            gpu_mode: "Hybrid".into(),
            gpu_power: "Maximum".into(),
            pl1_limit: 65,
            pl4_limit: 115,
            memory_xmp_enabled: false,
            idle_enabled: false,
            display_refresh_rate_hz: 60,
            available_refresh_rates: vec![60],
            battery_care_limit: None,
            battery_care_available: false,
            backlight_enabled: true,
            backlight_brightness: 100,
            kbd_anim_mode: 0,
            kbd_anim_speed: 50,
            color_table,
            color_preset_names,
            ec_dump: [0u8; 256],
            ec_diff: [false; 256],
            ec_trace: Vec::new(),
            ec_last_read: None,
            guards: GuardStatus::default(),
            tasks: TaskStatuses::default(),
            config: cfg,
            last_warning: None,
            status_message: "Initializing hardware interface...".into(),
            autocal: AutoCalProgress::default(),
            diag_markdown: String::new(),
            diag_title: String::new(),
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
    fn test_parse_color_preset_hp_zone_order() {
        let parsed = parse_color_preset("0F84FA:710FFA:F9350F:FAAC0F").expect("valid preset");
        assert_eq!(parsed[0], RgbColor::new(0x0F, 0x84, 0xFA)); // Right
        assert_eq!(parsed[1], RgbColor::new(0x71, 0x0F, 0xFA)); // Mid
        assert_eq!(parsed[2], RgbColor::new(0xF9, 0x35, 0x0F)); // Left
        assert_eq!(parsed[3], RgbColor::new(0xFA, 0xAC, 0x0F)); // WASD
        assert!(parse_color_preset("0F84FA:710FFA").is_none());
    }
}
