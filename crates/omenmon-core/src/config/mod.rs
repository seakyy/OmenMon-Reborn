pub mod models;
pub mod xml_schema;

use crate::config::models::find_model_case_insensitive;
use crate::error::{ConfigError, Result};
use crate::hw::bios_types::{FanMode, GpuPowerLevel};
use crate::hw::preset::PlatformPreset;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Minimum allowed live GUI/telemetry monitor polling interval in milliseconds.
pub const MIN_UPDATE_MONITOR_INTERVAL_MS: u32 = 100;

/// Maximum allowed live GUI/telemetry monitor polling interval in milliseconds.
pub const MAX_UPDATE_MONITOR_INTERVAL_MS: u32 = 5_000;

/// Default live GUI/telemetry monitor polling interval in milliseconds (4 Hz).
pub const DEFAULT_UPDATE_MONITOR_INTERVAL_MS: u32 = 250;

/// Default automatic GitHub Release check cadence in hours (24h = daily).
pub const DEFAULT_AUTO_UPDATE_INTERVAL_HOURS: u32 = 24;

/// Maximum configurable automatic update check cadence in hours (720h = 30 days).
pub const MAX_AUTO_UPDATE_INTERVAL_HOURS: u32 = 720;

/// Maximum allowed XML configuration or fan profile file size (4 MiB).
pub const MAX_CONFIG_XML_BYTES: usize = 4 * 1024 * 1024;

/// Indicates which tier resolved the default `OmenMon.xml` configuration path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigPathSource {
    /// Explicitly overridden via `OMENMON_CONFIG` environment variable.
    EnvVar,
    /// Portable deployment: `<exe_dir>\OmenMon.xml` (directory is writable).
    PortableExeDir,
    /// Machine-wide enterprise path `%PROGRAMDATA%\OmenMon\OmenMon.xml` (when `<exe_dir>` is read-only).
    ProgramData,
    /// Per-user fallback `%APPDATA%\OmenMon\OmenMon.xml`.
    AppData,
}

/// Resolved default configuration path along with the tier that selected it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfigPath {
    pub path: PathBuf,
    pub source: ConfigPathSource,
}

fn is_transient_windows_rename_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        return true;
    }
    matches!(err.raw_os_error(), Some(5) | Some(32))
}

fn is_directory_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(
        ".omenmon-writable.{}.{}.tmp",
        std::process::id(),
        seq
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Resolves the default `OmenMon.xml` path using the enterprise priority order:
/// 1. `OMENMON_CONFIG` environment variable (if set and non-empty).
/// 2. Portable `<exe_dir>\OmenMon.xml` if `<exe_dir>` is writable.
/// 3. `%PROGRAMDATA%\OmenMon\OmenMon.xml` (for read-only installs such as `Program Files`).
/// 4. `%APPDATA%\OmenMon\OmenMon.xml` fallback.
pub fn resolve_default_config_path() -> Option<ResolvedConfigPath> {
    let env_override = std::env::var("OMENMON_CONFIG").ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let program_data = std::env::var("PROGRAMDATA").ok();
    let app_data = std::env::var("APPDATA").ok();

    resolve_config_path_with(
        env_override.as_deref(),
        exe_dir.as_deref(),
        program_data.as_deref(),
        app_data.as_deref(),
        is_directory_writable,
    )
}

/// Deterministic, dependency-injected implementation of [`resolve_default_config_path`].
pub fn resolve_config_path_with<F>(
    env_override: Option<&str>,
    exe_dir: Option<&Path>,
    program_data: Option<&str>,
    app_data: Option<&str>,
    dir_writable: F,
) -> Option<ResolvedConfigPath>
where
    F: Fn(&Path) -> bool,
{
    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(ResolvedConfigPath {
            path: PathBuf::from(raw),
            source: ConfigPathSource::EnvVar,
        });
    }

    if let Some(dir) = exe_dir
        && !dir.as_os_str().is_empty()
        && dir_writable(dir)
    {
        return Some(ResolvedConfigPath {
            path: dir.join("OmenMon.xml"),
            source: ConfigPathSource::PortableExeDir,
        });
    }

    if let Some(pd) = program_data.map(str::trim).filter(|s| !s.is_empty()) {
        let pd_dir = PathBuf::from(pd).join("OmenMon");
        let pd_parent = PathBuf::from(pd);
        let pd_writable = if pd_dir.exists() {
            dir_writable(&pd_dir)
        } else {
            dir_writable(&pd_parent)
        };
        if pd_writable || app_data.map(str::trim).unwrap_or("").is_empty() {
            return Some(ResolvedConfigPath {
                path: pd_dir.join("OmenMon.xml"),
                source: ConfigPathSource::ProgramData,
            });
        }
    }

    if let Some(ad) = app_data.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(ResolvedConfigPath {
            path: PathBuf::from(ad).join("OmenMon").join("OmenMon.xml"),
            source: ConfigPathSource::AppData,
        });
    }

    exe_dir
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| ResolvedConfigPath {
            path: d.join("OmenMon.xml"),
            source: ConfigPathSource::PortableExeDir,
        })
}

/// Atomically writes `content` to `path` by writing to a unique sibling temporary file
/// (`create_new(true)`), syncing to disk, and replacing `path` via `std::fs::rename`
/// (with brief exponential retry backoff on transient Windows AV/sharing `ERROR_ACCESS_DENIED`).
///
/// Suitable for config files, calibration sidecars, CLI `--save` reports, and GUI exports.
pub fn atomic_write_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let parent_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("omenmon");

    let mut tmp_path = None;
    for _ in 0..16 {
        let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate =
            parent_dir.join(format!(".{}.{}.{}.tmp", file_name, std::process::id(), seq));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                let write_res = (|| -> std::io::Result<()> {
                    file.write_all(content)?;
                    let _ = file.sync_all();
                    Ok(())
                })();
                drop(file);
                if let Err(err) = write_res {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(err);
                }
                tmp_path = Some(candidate);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    let tmp_path = tmp_path.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "Failed to allocate unique temporary file for atomic write",
        )
    })?;

    // Retry briefly on transient Windows Defender / concurrent reader sharing locks.
    const RENAME_BACKOFF_MS: [u64; 4] = [15, 30, 60, 120];
    let mut last_err = None;
    for delay_ms in RENAME_BACKOFF_MS
        .iter()
        .copied()
        .map(Some)
        .chain(std::iter::once(None))
    {
        match std::fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if let Some(ms) = delay_ms
                    && is_transient_windows_rename_error(&err)
                {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    last_err = Some(err);
                    continue;
                }
                last_err = Some(err);
                break;
            }
        }
    }

    let _ = std::fs::remove_file(&tmp_path);
    Err(last_err
        .unwrap_or_else(|| std::io::Error::other("Atomic rename failed without an OS error")))
}

/// Internal `Result<()>` adapter around [`atomic_write_file`].
pub(crate) fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<()> {
    atomic_write_file(path, data)?;
    Ok(())
}

/// Splits a Windows command-line argument string into individual arguments following
/// Win32 `CommandLineToArgvW` / MSVC CRT quoting and backslash-escaping rules.
///
/// Properly preserves spaces inside double quotes (e.g. `"/c" "C:\Program Files\App\tool.exe"`)
/// and handles escaped quotes (`\"`) and preceding backslashes without invoking a shell.
pub fn split_windows_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let chars: Vec<char> = raw.chars().collect();
    let len = chars.len();
    let mut i = 0usize;

    while i < len {
        while i < len && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        let mut arg = String::new();
        let mut in_quotes = false;

        while i < len {
            let ch = chars[i];
            if !in_quotes && ch.is_whitespace() {
                break;
            }
            if ch == '\\' {
                let mut slashes = 0usize;
                while i < len && chars[i] == '\\' {
                    slashes += 1;
                    i += 1;
                }
                if i < len && chars[i] == '"' {
                    // 2n backslashes + '"' -> n backslashes + toggle quote;
                    // 2n+1 backslashes + '"' -> n backslashes + literal '"'.
                    for _ in 0..(slashes / 2) {
                        arg.push('\\');
                    }
                    if slashes % 2 == 1 {
                        arg.push('"');
                        i += 1;
                    }
                } else {
                    for _ in 0..slashes {
                        arg.push('\\');
                    }
                }
            } else if ch == '"' {
                if in_quotes && i + 1 < len && chars[i + 1] == '"' {
                    // Doubled quote inside quoted string -> literal '"' (MSVC CRT rule).
                    arg.push('"');
                    i += 2;
                } else {
                    in_quotes = !in_quotes;
                    i += 1;
                }
            } else {
                arg.push(ch);
                i += 1;
            }
        }

        args.push(arg);
    }

    args
}

/// Returns the default English localization string for a canonical OmenMon message key.
pub fn default_message(key: &str) -> Option<&'static str> {
    match key {
        // CLI general
        "CliHeader" => Some("Hardware Monitoring & Control Utility"),
        "CliHeaderVersion" => Some("Version"),
        "CliStateOn" => Some("Yes"),
        "CliStateOff" => Some("No"),
        "CliTranslated" => Some(""),

        // CLI sections & fields
        "CliBios" => Some("BIOS"),
        "CliBiosAdapter" => Some("Smart Power Adapter Status"),
        "CliBiosAnim" => Some("LED Animation Table"),
        "CliBiosBacklight" => Some("Keyboard Backlight"),
        "CliBiosBornDate" => Some("Born-On Date"),
        "CliBiosColor" => Some("Keyboard Backlight Color Table"),
        "CliBiosCpuPowerLimit1" => Some("CPU Power Limit 1"),
        "CliBiosCpuPowerLimit4" => Some("CPU Power Limit 4"),
        "CliBiosCpuPowerLimitWithGpu" => Some("CPU Power Limit Concurrent with GPU"),
        "CliBiosFanCount" => Some("Fan Count"),
        "CliBiosFanMax" => Some("Maximum Fan Speed"),
        "CliBiosFanMode" => Some("Fan Mode"),
        "CliBiosFanTable" => Some("Fan Speed Level Table"),
        "CliBiosFanType" => Some("Fan Type"),
        "CliBiosGpuMode" => Some("Graphics Mode (Legacy)"),
        "CliBiosGpuPower" => Some("GPU Power Settings"),
        "CliBiosHasBacklight" => Some("Keyboard Backlight Support"),
        "CliBiosHasMemoryOverclock" => Some("Memory Overclocking Support"),
        "CliBiosHasOverclock" => Some("Overclocking Support"),
        "CliBiosHasUndervolt" => Some("BIOS Undervolt Support"),
        "CliBiosIdle" => Some("Idle Mode"),
        "CliBiosKbdType" => Some("Keyboard Type"),
        "CliBiosSystem" => Some("System Design Data"),
        "CliBiosTemp" => Some("Temperature"),
        "CliBiosThrottling" => Some("Thermal Throttling Status"),
        "CliBiosXmp" => Some("Memory XMP Profile"),
        "CliEc" => Some("Embedded Controller"),
        "CliEcMon" => Some("Embedded Controller Monitor"),

        // GUI / Tray menu & features (including v1.2.0+ additions)
        "GuiTranslated" => Some(""),
        "TempUnit" => Some("Temperature Unit (°C / °F)"),
        "FanImport" => Some("Import Fan Profile..."),
        "FanExport" => Some("Export Fan Profile..."),
        "ThermalPanicTitle" => Some("OmenMon: Thermal Panic"),
        "ThermalPanicEngaged" => Some("Critical temperature reached; forcing maximum fan speed."),
        "ThermalPanicCleared" => Some("Temperature normalized; releasing maximum fan override."),

        // Error messages
        "ErrArgUnknown" => Some("Unknown argument"),
        "ErrBiosCall" => Some("BIOS call failed"),
        "ErrBiosInit" => Some(
            "Failed to initialize the BIOS controls. Please make sure you have a compatible HP system, and that the ACPI\\PNP0C14 driver is installed.",
        ),
        "ErrBiosNull" => Some("Failed to instantiate the BIOS controls"),
        "ErrBiosSend" => Some("Failed to make the BIOS call"),
        "ErrBiosSendCommand" => Some("Command not available"),
        "ErrBiosSendSize" => Some("Input or output size too small"),
        "ErrConfigLoad" => Some("Failed to load configuration data"),
        "ErrConfigSave" => Some("Failed to save configuration data"),
        "ErrEcInit" => Some("Failed to initialize the embedded controller"),
        "ErrEcLock" => Some("Failed to acquire embedded controller exclusive lock"),
        "ErrEcNull" => Some("Failed to instantiate the embedded controller"),
        "ErrFileSave" => Some("Failed to save the file"),
        "ErrLocaleNull" => Some("Failed to instantiate the localizable message system"),
        "ErrLocaleLoad" => Some("Failed to load localizable messages from the external file"),
        "ErrNotImplemented" => Some("Not implemented"),
        "ErrProgName" => Some("No such program"),
        "ErrProgNone" => Some("No programs configured"),
        "ErrUnexpected" => Some("Exception"),
        "ErrUnexpectedReally" => Some("No details available"),

        // Program & Units
        "Prog" => Some("Program"),
        "ProgAlt" => Some("[Alt]"),
        "ProgEnd" => Some("Program Ended"),
        "ProgFans" => Some("Fans"),
        "ProgLvl" => Some("Lvl"),
        "ProgT" => Some("T"),
        "ProgSubMax" => Some("max"),
        "UnitFrequency" => Some("Hz"),
        "UnitPercent" => Some("%"),
        "UnitPower" => Some("W"),
        "UnitRotationRate" => Some("rpm"),
        "UnitTemperature" => Some("°C"),
        _ => None,
    }
}

pub const TEMPERATURE_SENSOR_MAX: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SensorSource {
    Ec,
    Bios,
}

impl SensorSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ec => "EC",
            Self::Bios => "BIOS",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemperatureSensorConfig {
    pub name: String,
    pub source: SensorSource,
    pub reg: u8,
    pub use_flag: bool,
}

pub fn default_temperature_sensors() -> Vec<TemperatureSensorConfig> {
    vec![
        TemperatureSensorConfig {
            name: "CPUT".into(),
            source: SensorSource::Ec,
            reg: 0x57,
            use_flag: true,
        },
        TemperatureSensorConfig {
            name: "GPTM".into(),
            source: SensorSource::Ec,
            reg: 0xB7,
            use_flag: true,
        },
        TemperatureSensorConfig {
            name: "BIOS".into(),
            source: SensorSource::Bios,
            reg: 0,
            use_flag: true,
        },
        TemperatureSensorConfig {
            name: "RTMP".into(),
            source: SensorSource::Ec,
            reg: 0x58,
            use_flag: true,
        },
        TemperatureSensorConfig {
            name: "TMP1".into(),
            source: SensorSource::Ec,
            reg: 0x59,
            use_flag: true,
        },
        TemperatureSensorConfig {
            name: "TNT2".into(),
            source: SensorSource::Ec,
            reg: 0x47,
            use_flag: false,
        },
        TemperatureSensorConfig {
            name: "TNT3".into(),
            source: SensorSource::Ec,
            reg: 0x48,
            use_flag: false,
        },
        TemperatureSensorConfig {
            name: "TNT4".into(),
            source: SensorSource::Ec,
            reg: 0x49,
            use_flag: false,
        },
        TemperatureSensorConfig {
            name: "TNT5".into(),
            source: SensorSource::Ec,
            reg: 0x4B,
            use_flag: false,
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanProgramLevelConfig {
    pub temperature: u8,
    pub cpu_level: u8,
    pub gpu_level: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanProgramConfig {
    pub name: String,
    pub fan_mode: FanMode,
    pub gpu_power: GpuPowerLevel,
    pub levels: Vec<FanProgramLevelConfig>,
}

impl Default for FanProgramConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            fan_mode: FanMode::Default,
            gpu_power: GpuPowerLevel::Minimum,
            levels: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyCustomActionConfig {
    pub enabled: bool,
    pub exec_cmd: String,
    pub exec_args: String,
    pub minimized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomPresetConfig {
    pub mode: FanMode,
    pub gpu_power: GpuPowerLevel,
    pub max_rpm: bool,
    pub fan0_level: u8,
    pub fan1_level: u8,
}

impl Default for CustomPresetConfig {
    fn default() -> Self {
        Self {
            mode: FanMode::Default,
            gpu_power: GpuPowerLevel::Medium,
            max_rpm: false,
            fan0_level: 0,
            fan1_level: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub auto_config: bool,
    pub auto_startup: bool,
    pub bios_error_reporting: bool,
    pub bios_heartbeat_interval_ms: u32,
    pub bios_heartbeat_pause_on_battery: bool,

    pub ac_flicker_guard: bool,
    pub ac_flicker_hold_ms: u32,
    pub ac_flicker_confirm_samples: u16,
    pub ac_flicker_confirm_interval_ms: u16,
    pub ac_flicker_max_deferral_ms: u32,
    pub ac_flicker_passive_poll: bool,

    pub battery_glitch_guard: bool,
    pub battery_glitch_drop_percent: u8,
    pub battery_glitch_window_ms: u32,
    pub battery_glitch_hold_ms: u32,
    pub battery_glitch_guard_on_battery: bool,
    pub battery_glitch_guard_disable_timeout: bool,
    pub battery_glitch_guard_hold_always: bool,

    pub display_off_keep_awake: bool,
    pub fan_data_pipe_server: bool,
    pub temperature_use_fahrenheit: bool,
    pub thermal_panic_enabled: bool,
    pub thermal_panic_temperature: u8,
    pub thermal_panic_hysteresis: u8,

    pub ec_fail_limit: u16,
    pub ec_mon_interval: u16,
    pub ec_mutex_timeout: u16,
    pub ec_retry_limit: u16,
    pub ec_wait_limit: u16,
    pub ec_wait_spin_count: u16,
    pub ec_wait_yield_count: u16,

    pub fan_countdown_extend_always: bool,
    pub fan_countdown_extend_interval: u16,
    pub fan_countdown_extend_threshold: u16,
    pub fan_level_max: u16,
    pub fan_level_min: u16,
    pub fan_level_need_manual: bool,
    pub fan_level_use_ec: bool,
    pub fan_program_default: String,
    pub fan_program_default_alt: String,
    pub fan_program_mode_check_first: bool,
    pub fan_program_shared_temperature: bool,
    pub fan_program_suspend: bool,

    pub gpu_power_default: String,
    pub gpu_power_set_interval: u16,

    pub gui_close_window_exit: bool,
    pub gui_dpi_change_resize: bool,
    pub gui_dynamic_icon: bool,
    pub gui_dynamic_icon_has_background: bool,
    pub gui_stay_on_top: bool,
    pub gui_sys_info_font_size: u16,
    pub gui_tip_duration: u16,

    pub key_custom_action: KeyCustomActionConfig,
    pub key_toggle_color_preset: bool,
    pub key_toggle_color_preset_silent: bool,
    pub key_toggle_fan_program: bool,
    pub key_toggle_fan_program_cycle_all: bool,
    pub key_toggle_fan_program_show_gui_first: bool,
    pub key_toggle_fan_program_silent: bool,

    pub preset_refresh_rate_high: u16,
    pub preset_refresh_rate_low: u16,

    pub update_icon_interval: u16,
    pub update_monitor_interval: u16,
    pub update_monitor_interval_ms: u32,
    pub update_program_interval: u16,
    pub advanced_mode: bool,

    /// Master privacy kill-switch: when true, ALL outbound network calls (automatic and manual
    /// update checks, release notes fetching, and binary downloads) are hard-blocked before
    /// WinHTTP is ever initialized.
    pub network_offline_mode: bool,
    /// Opt-in automatic GitHub Releases update checks (default: false — zero silent calls).
    pub auto_update_enabled: bool,
    /// Minimum hours between automatic update checks (0 = every startup, 24 = daily, 168 = weekly).
    pub auto_update_interval_hours: u32,
    /// When true, automatic and manual update checks also evaluate GitHub pre-releases (RC/beta).
    pub auto_update_include_prerelease: bool,
    /// Unix timestamp (seconds) of the last completed update check (prevents API spam on restarts).
    pub auto_update_last_check_unix: u64,
    /// Release tag explicitly dismissed via "Skip This Version" (suppresses automatic reminders).
    pub auto_update_skipped_tag: String,

    pub color_presets: BTreeMap<String, String>,
    pub fan_programs: BTreeMap<String, FanProgramConfig>,
    pub temperature_sensors: Vec<TemperatureSensorConfig>,
    pub models: HashMap<String, PlatformPreset>,
    pub custom_preset: CustomPresetConfig,
    pub messages: BTreeMap<String, String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::from_xml_str(models::EMBEDDED_XML).unwrap_or_else(|_| Self::code_defaults())
    }
}

#[derive(Debug, Deserialize)]
struct LegacyTomlConfig {
    auto_config: Option<bool>,
    auto_startup: Option<bool>,
    bios_error_reporting: Option<bool>,
    bios_heartbeat_interval_ms: Option<u32>,
    bios_heartbeat_pause_on_battery: Option<bool>,
    ac_flicker_guard: Option<bool>,
    ac_flicker_hold_ms: Option<u32>,
    battery_glitch_guard: Option<bool>,
    battery_glitch_drop_percent: Option<u8>,
    battery_glitch_window_ms: Option<u32>,
    battery_glitch_hold_ms: Option<u32>,
    fan_data_pipe_server: Option<bool>,
    color_presets: Option<HashMap<String, String>>,
    models: Option<HashMap<String, PlatformPreset>>,
}

impl AppConfig {
    pub fn code_defaults() -> Self {
        let mut color_presets = BTreeMap::new();
        color_presets.insert("DefaultApp".into(), "0080FF:00FF00:00FF00:FFFFFF".into());
        color_presets.insert("DefaultOem".into(), "0F84FA:710FFA:F9350F:FAAC0F".into());

        Self {
            auto_config: false,
            auto_startup: false,
            bios_error_reporting: true,
            bios_heartbeat_interval_ms: 30000,
            bios_heartbeat_pause_on_battery: true,

            ac_flicker_guard: true,
            ac_flicker_hold_ms: 10000,
            ac_flicker_confirm_samples: 3,
            ac_flicker_confirm_interval_ms: 250,
            ac_flicker_max_deferral_ms: 60000,
            ac_flicker_passive_poll: true,

            battery_glitch_guard: true,
            battery_glitch_drop_percent: 30,
            battery_glitch_window_ms: 5000,
            battery_glitch_hold_ms: 30000,
            battery_glitch_guard_on_battery: false,
            battery_glitch_guard_disable_timeout: false,
            battery_glitch_guard_hold_always: false,

            display_off_keep_awake: true,
            fan_data_pipe_server: true,
            temperature_use_fahrenheit: false,
            thermal_panic_enabled: false,
            thermal_panic_temperature: 90,
            thermal_panic_hysteresis: 5,

            ec_fail_limit: 15,
            ec_mon_interval: 1000,
            ec_mutex_timeout: 200,
            ec_retry_limit: 3,
            ec_wait_limit: 30,
            ec_wait_spin_count: 5,
            ec_wait_yield_count: 10,

            fan_countdown_extend_always: false,
            fan_countdown_extend_interval: 120,
            fan_countdown_extend_threshold: 5,
            fan_level_max: 55,
            fan_level_min: 20,
            fan_level_need_manual: false,
            fan_level_use_ec: false,
            fan_program_default: String::new(),
            fan_program_default_alt: String::new(),
            fan_program_mode_check_first: false,
            fan_program_shared_temperature: false,
            fan_program_suspend: true,

            gpu_power_default: "Maximum".into(),
            gpu_power_set_interval: 200,

            gui_close_window_exit: false,
            gui_dpi_change_resize: false,
            gui_dynamic_icon: false,
            gui_dynamic_icon_has_background: false,
            gui_stay_on_top: false,
            gui_sys_info_font_size: 0,
            gui_tip_duration: 30000,

            key_custom_action: KeyCustomActionConfig::default(),
            key_toggle_color_preset: false,
            key_toggle_color_preset_silent: false,
            key_toggle_fan_program: false,
            key_toggle_fan_program_cycle_all: true,
            key_toggle_fan_program_show_gui_first: true,
            key_toggle_fan_program_silent: false,

            preset_refresh_rate_high: 165,
            preset_refresh_rate_low: 60,

            update_icon_interval: 3,
            update_monitor_interval: 3,
            update_monitor_interval_ms: DEFAULT_UPDATE_MONITOR_INTERVAL_MS,
            update_program_interval: 15,
            advanced_mode: false,

            network_offline_mode: false,
            auto_update_enabled: false,
            auto_update_interval_hours: DEFAULT_AUTO_UPDATE_INTERVAL_HOURS,
            auto_update_include_prerelease: false,
            auto_update_last_check_unix: 0,
            auto_update_skipped_tag: String::new(),

            color_presets,
            fan_programs: BTreeMap::new(),
            temperature_sensors: default_temperature_sensors(),
            models: models::load_builtin_models(),
            custom_preset: CustomPresetConfig::default(),
            messages: BTreeMap::new(),
        }
    }

    pub fn sanitize_bounds(&mut self) {
        self.ac_flicker_hold_ms = self.ac_flicker_hold_ms.min(60_000);
        self.ac_flicker_confirm_samples = self.ac_flicker_confirm_samples.clamp(1, 20);
        self.ac_flicker_confirm_interval_ms = self.ac_flicker_confirm_interval_ms.clamp(10, 2000);
        self.ac_flicker_max_deferral_ms = self.ac_flicker_max_deferral_ms.clamp(1, 60_000);

        self.battery_glitch_drop_percent = self.battery_glitch_drop_percent.clamp(1, 100);
        self.battery_glitch_window_ms = self.battery_glitch_window_ms.clamp(1, 60_000);
        self.battery_glitch_hold_ms = self.battery_glitch_hold_ms.clamp(1, 60_000);

        // Guard EC and polling/fan-level bounds against 0-interval busy loops or >55 ceiling.
        self.ec_wait_limit = self.ec_wait_limit.max(1);
        self.ec_retry_limit = self.ec_retry_limit.max(1);
        self.ec_mon_interval = self.ec_mon_interval.max(1);
        self.fan_level_max = self.fan_level_max.min(55);
        self.fan_level_min = self.fan_level_min.min(self.fan_level_max);
        self.update_icon_interval = self.update_icon_interval.max(1);
        self.update_monitor_interval = self.update_monitor_interval.max(1);
        self.update_monitor_interval_ms = self.update_monitor_interval_ms.clamp(
            MIN_UPDATE_MONITOR_INTERVAL_MS,
            MAX_UPDATE_MONITOR_INTERVAL_MS,
        );
        self.update_program_interval = self.update_program_interval.max(1);
        self.auto_update_interval_hours = self
            .auto_update_interval_hours
            .min(MAX_AUTO_UPDATE_INTERVAL_HOURS);
        let trimmed_skip = self.auto_update_skipped_tag.trim().to_string();
        if trimmed_skip.len() > 64 || trimmed_skip.chars().any(|c| c.is_control()) {
            self.auto_update_skipped_tag.clear();
        } else {
            self.auto_update_skipped_tag = trimmed_skip;
        }

        // Nonsensical thermal panic thresholds force disable
        if self.thermal_panic_temperature < 1
            || self.thermal_panic_hysteresis >= self.thermal_panic_temperature
        {
            self.thermal_panic_enabled = false;
        }
    }

    /// Resets all user settings, safety guards, fan programs, color presets, sensors,
    /// custom presets, and key actions back to shipped safe defaults while preserving
    /// the loaded `<Models>` hardware database.
    pub fn reset_safe_defaults(&mut self) {
        let preserved_models = std::mem::take(&mut self.models);
        *self = Self::default();
        if !preserved_models.is_empty() {
            self.models = preserved_models;
        }
    }

    pub fn load_or_default() -> Self {
        Self::load_from_paths(
            Self::default_xml_path().as_deref(),
            Self::legacy_toml_path().as_deref(),
        )
    }

    pub fn load_from_paths(xml_path: Option<&Path>, legacy_toml_path: Option<&Path>) -> Self {
        if let Some(xp) = xml_path
            && xp.exists()
        {
            match Self::load_from_path(xp) {
                Ok(cfg) => return cfg,
                Err(e) => {
                    tracing::warn!(
                        "Failed to parse side-by-side OmenMon.xml at {}: {}; falling back to embedded DB",
                        xp.display(),
                        e
                    );
                }
            }
        }

        let mut cfg = Self::default();

        // Optional legacy <exe_dir>/omenmon.toml migration when OmenMon.xml is absent on disk
        let xml_absent = xml_path.map(|p| !p.exists()).unwrap_or(true);
        if xml_absent
            && let Some(tp) = legacy_toml_path
            && tp.exists()
            && let Ok(content) = std::fs::read_to_string(tp)
        {
            if let Err(e) = cfg.apply_legacy_toml_str(&content) {
                tracing::warn!(
                    "Failed to migrate legacy omenmon.toml at {}: {}",
                    tp.display(),
                    e
                );
            } else {
                tracing::info!(
                    "Migrated legacy settings from {} into OmenMon XML configuration",
                    tp.display()
                );
            }
        }

        cfg
    }

    pub fn apply_legacy_toml_str(&mut self, toml_str: &str) -> Result<()> {
        let legacy: LegacyTomlConfig =
            toml::from_str(toml_str).map_err(|e| ConfigError::Parse(e.to_string()))?;

        if let Some(v) = legacy.auto_config {
            self.auto_config = v;
        }
        if let Some(v) = legacy.auto_startup {
            self.auto_startup = v;
        }
        if let Some(v) = legacy.bios_error_reporting {
            self.bios_error_reporting = v;
        }
        if let Some(v) = legacy.bios_heartbeat_interval_ms {
            self.bios_heartbeat_interval_ms = v;
        }
        if let Some(v) = legacy.bios_heartbeat_pause_on_battery {
            self.bios_heartbeat_pause_on_battery = v;
        }
        if let Some(v) = legacy.ac_flicker_guard {
            self.ac_flicker_guard = v;
        }
        if let Some(v) = legacy.ac_flicker_hold_ms {
            self.ac_flicker_hold_ms = v;
        }
        if let Some(v) = legacy.battery_glitch_guard {
            self.battery_glitch_guard = v;
        }
        if let Some(v) = legacy.battery_glitch_drop_percent {
            self.battery_glitch_drop_percent = v;
        }
        if let Some(v) = legacy.battery_glitch_window_ms {
            self.battery_glitch_window_ms = v;
        }
        if let Some(v) = legacy.battery_glitch_hold_ms {
            self.battery_glitch_hold_ms = v;
        }
        if let Some(v) = legacy.fan_data_pipe_server {
            self.fan_data_pipe_server = v;
        }
        if let Some(presets) = legacy.color_presets {
            for (k, v) in presets {
                self.color_presets.insert(k, v);
            }
        }
        if let Some(models) = legacy.models {
            for (_, m) in models {
                self.upsert_model(m);
            }
        }
        self.sanitize_bounds();
        Ok(())
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        let meta = std::fs::metadata(path)?;
        if meta.len() > MAX_CONFIG_XML_BYTES as u64 {
            return Err(ConfigError::Parse(format!(
                "Configuration XML '{}' exceeds maximum size of {} bytes ({} bytes)",
                path.display(),
                MAX_CONFIG_XML_BYTES,
                meta.len()
            ))
            .into());
        }
        let xml = std::fs::read_to_string(path)?;
        Self::from_xml_str(&xml)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        let xml = self.to_xml_string()?;
        atomic_write_bytes(path, xml.as_bytes())
    }

    pub fn save(&self) -> Result<()> {
        if let Some(path) = Self::default_xml_path() {
            self.save_to_path(&path)?;
        }
        Ok(())
    }

    /// Looks up a localized message override from `<Messages><String Key="...">`,
    /// falling back to the built-in English string, or returning `key` itself if unknown.
    pub fn message<'a>(&'a self, key: &'a str) -> &'a str {
        if let Some(val) = self.messages.get(key) {
            return val.as_str();
        }
        default_message(key).unwrap_or(key)
    }

    pub fn from_xml_str(xml: &str) -> Result<Self> {
        xml_schema::parse_omenmon_xml(xml)
    }

    pub fn to_xml_string(&self) -> Result<String> {
        xml_schema::serialize_omenmon_xml(self)
    }

    pub fn export_fan_program(&self, name: &str, path: &Path) -> Result<()> {
        let prog = self
            .fan_programs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name.trim()))
            .map(|(_, v)| v)
            .ok_or_else(|| ConfigError::NotFound(format!("Fan program '{}' not found", name)))?;
        let xml = xml_schema::serialize_fan_profile_xml(prog)?;
        atomic_write_bytes(path, xml.as_bytes())
    }

    pub fn import_fan_program(&mut self, path: &Path) -> Result<String> {
        let meta = std::fs::metadata(path)?;
        if meta.len() > MAX_CONFIG_XML_BYTES as u64 {
            return Err(ConfigError::Parse(format!(
                "Fan profile XML '{}' exceeds maximum size of {} bytes ({} bytes)",
                path.display(),
                MAX_CONFIG_XML_BYTES,
                meta.len()
            ))
            .into());
        }
        let xml = std::fs::read_to_string(path)?;
        self.import_fan_program_from_str(&xml)
    }

    pub fn import_fan_program_from_str(&mut self, xml: &str) -> Result<String> {
        let mut prog = xml_schema::parse_fan_profile_xml(xml)?;
        let base_name = prog.name.trim().to_string();
        let mut final_name = base_name.clone();
        let mut suffix = 1usize;
        while self
            .fan_programs
            .keys()
            .any(|k| k.eq_ignore_ascii_case(&final_name))
        {
            final_name = format!("{} ({})", base_name, suffix);
            suffix += 1;
        }
        prog.name = final_name.clone();
        self.fan_programs.insert(final_name.clone(), prog);
        Ok(final_name)
    }

    pub fn find_model(&self, product: &str) -> Option<&PlatformPreset> {
        find_model_case_insensitive(&self.models, product)
    }

    pub fn upsert_model(&mut self, preset: PlatformPreset) {
        let existing_keys: Vec<String> = self
            .models
            .keys()
            .filter(|k| k.trim().eq_ignore_ascii_case(preset.product_id.trim()))
            .cloned()
            .collect();
        for key in existing_keys {
            self.models.remove(&key);
        }
        self.models.insert(preset.product_id.clone(), preset);
    }

    pub fn get_preset_for_product(&self, product: &str) -> PlatformPreset {
        if let Some(preset) = self.find_model(product) {
            preset.clone()
        } else {
            PlatformPreset::default_2022()
        }
    }

    pub fn default_xml_path() -> Option<PathBuf> {
        resolve_default_config_path().map(|resolved| resolved.path)
    }

    pub fn legacy_toml_path() -> Option<PathBuf> {
        let exe_path = std::env::current_exe().ok()?;
        let parent = exe_path.parent()?;
        Some(parent.join("omenmon.toml"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::preset::{RpmEncoding, TempPolicy};
    use tempfile::TempDir;

    #[test]
    fn test_default_config_values_and_69_models() {
        let cfg = AppConfig::default();
        assert!(cfg.auto_startup);
        assert!(cfg.ac_flicker_guard);
        assert_eq!(cfg.ac_flicker_hold_ms, 10000);
        assert_eq!(cfg.ac_flicker_confirm_samples, 3);
        assert_eq!(cfg.ac_flicker_confirm_interval_ms, 250);
        assert_eq!(cfg.ac_flicker_max_deferral_ms, 60000);
        assert!(cfg.ac_flicker_passive_poll);
        assert!(cfg.battery_glitch_guard);
        assert_eq!(cfg.battery_glitch_drop_percent, 30);
        assert_eq!(cfg.battery_glitch_window_ms, 5000);
        assert_eq!(cfg.battery_glitch_hold_ms, 30000);
        assert!(cfg.display_off_keep_awake);
        assert!(cfg.fan_data_pipe_server);
        assert!(!cfg.thermal_panic_enabled);
        assert_eq!(cfg.thermal_panic_temperature, 90);
        assert_eq!(cfg.thermal_panic_hysteresis, 5);
        assert_eq!(cfg.fan_program_default, "Power");
        assert_eq!(cfg.fan_program_default_alt, "Silent");
        assert!(cfg.fan_programs.contains_key("Power"));
        assert!(cfg.fan_programs.contains_key("Silent"));
        assert_eq!(cfg.models.len(), 69);
    }

    #[test]
    fn test_temperature_sensors_tnt2_through_tnt5_default_false() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.temperature_sensors.len(), 9);
        for name in ["CPUT", "GPTM", "BIOS", "RTMP", "TMP1"] {
            let s = cfg
                .temperature_sensors
                .iter()
                .find(|s| s.name == name)
                .expect(name);
            assert!(
                s.use_flag,
                "Sensor {} should be enabled in shipped XML",
                name
            );
        }
        for name in ["TNT2", "TNT3", "TNT4", "TNT5"] {
            let s = cfg
                .temperature_sensors
                .iter()
                .find(|s| s.name == name)
                .expect(name);
            assert!(!s.use_flag, "Sensor {} MUST default to Use=false", name);
        }
    }

    #[test]
    fn test_xml_roundtrip_and_side_by_side_override() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");

        let mut cfg = AppConfig {
            battery_glitch_drop_percent: 25,
            ac_flicker_hold_ms: 8000,
            thermal_panic_enabled: true,
            thermal_panic_temperature: 92,
            thermal_panic_hysteresis: 4,
            ..Default::default()
        };

        let mut custom_model = PlatformPreset::default_2023();
        custom_model.product_id = "99ZZ".into();
        custom_model.display_name = "Test DeviceProfile".into();
        custom_model.rpm_encoding = Some(RpmEncoding::DirectMultiplier8);
        custom_model.max_fan_level_safe = Some(54);
        custom_model.single_fan = Some(true);
        custom_model.temp_policy = Some(TempPolicy::MaxOfCputAndWmi);
        custom_model.capabilities = vec!["HasMaxFanFreeze".into(), "NoBacklight".into()];
        cfg.upsert_model(custom_model);

        cfg.save_to_path(&xml_path).unwrap();

        let loaded = AppConfig::load_from_paths(Some(&xml_path), None);
        assert_eq!(loaded.battery_glitch_drop_percent, 25);
        assert_eq!(loaded.ac_flicker_hold_ms, 8000);
        assert!(loaded.thermal_panic_enabled);
        assert_eq!(loaded.models.len(), 70);

        let m = loaded.find_model("99zz").expect("case-insensitive model");
        assert_eq!(m.rpm_encoding, Some(RpmEncoding::DirectMultiplier8));
        assert_eq!(m.max_fan_level_safe, Some(54));
        assert_eq!(m.single_fan, Some(true));
        assert_eq!(m.temp_policy, Some(TempPolicy::MaxOfCputAndWmi));
        assert_eq!(m.capabilities, vec!["HasMaxFanFreeze", "NoBacklight"]);
    }

    #[test]
    fn test_xxe_doctype_rejected_in_config_and_fan_profile() {
        let xxe = r#"<?xml version="1.0"?>
<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<OmenMon><Config></Config></OmenMon>"#;
        let err = AppConfig::from_xml_str(xxe).unwrap_err();
        assert!(matches!(
            err,
            crate::error::OmenError::Config(ConfigError::Parse(_))
        ));

        let xxe_profile = r#"<?xml version="1.0"?>
<!DOCTYPE foo>
<OmenMonFanProfile><Program Name="X"></Program></OmenMonFanProfile>"#;
        let mut cfg = AppConfig::default();
        let err2 = cfg.import_fan_program_from_str(xxe_profile).unwrap_err();
        assert!(matches!(
            err2,
            crate::error::OmenError::Config(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn test_manual_value_on_off_must_be_paired() {
        let bad_xml = r#"<?xml version="1.0"?>
<OmenMon><Config><Models>
<Model ProductId="TEST1" DisplayName="Broken">
  <FanLevelReg0>52</FanLevelReg0><FanLevelReg1>53</FanLevelReg1>
  <FanRateReadReg0>46</FanRateReadReg0><FanRateReadReg1>47</FanRateReadReg1>
  <FanRateWriteReg0>44</FanRateWriteReg0><FanRateWriteReg1>45</FanRateWriteReg1>
  <FanSpeedReg0>176</FanSpeedReg0><FanSpeedReg1>178</FanSpeedReg1>
  <CountdownReg>99</CountdownReg><ManualReg>98</ManualReg>
  <ModeReg>149</ModeReg><SwitchReg>244</SwitchReg>
  <ManualValueOn>6</ManualValueOn>
</Model>
</Models></Config></OmenMon>"#;
        let err = AppConfig::from_xml_str(bad_xml).unwrap_err();
        assert!(matches!(
            err,
            crate::error::OmenError::Config(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn test_thermal_panic_nonsensical_disables() {
        let xml = r#"<?xml version="1.0"?>
<OmenMon><Config>
  <ThermalPanicEnabled>true</ThermalPanicEnabled>
  <ThermalPanicTemperature>50</ThermalPanicTemperature>
  <ThermalPanicHysteresis>50</ThermalPanicHysteresis>
</Config></OmenMon>"#;
        let cfg = AppConfig::from_xml_str(xml).unwrap();
        assert!(!cfg.thermal_panic_enabled);
    }

    #[test]
    fn test_export_and_import_fan_program_deduplicates_name() {
        let dir = TempDir::new().unwrap();
        let profile_path = dir.path().join("Power.xml");

        let mut cfg = AppConfig::default();
        cfg.export_fan_program("Power", &profile_path).unwrap();
        let imported_name = cfg.import_fan_program(&profile_path).unwrap();
        assert_eq!(imported_name, "Power (1)");
        assert!(cfg.fan_programs.contains_key("Power (1)"));

        let imported_name_2 = cfg.import_fan_program(&profile_path).unwrap();
        assert_eq!(imported_name_2, "Power (2)");
    }

    #[test]
    fn test_legacy_toml_migration_when_xml_absent() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml"); // does not exist
        let toml_path = dir.path().join("omenmon.toml");

        std::fs::write(
            &toml_path,
            "ac_flicker_hold_ms = 4321\nbattery_glitch_drop_percent = 45\nfan_data_pipe_server = false\n",
        )
        .unwrap();

        let cfg = AppConfig::load_from_paths(Some(&xml_path), Some(&toml_path));
        assert_eq!(cfg.ac_flicker_hold_ms, 4321);
        assert_eq!(cfg.battery_glitch_drop_percent, 45);
        assert!(!cfg.fan_data_pipe_server);
        assert_eq!(cfg.models.len(), 69);

        // When OmenMon.xml IS present on disk, it takes precedence over omenmon.toml
        let disk_xml_cfg = AppConfig {
            ac_flicker_hold_ms: 7777,
            ..Default::default()
        };
        disk_xml_cfg.save_to_path(&xml_path).unwrap();
        let loaded_disk = AppConfig::load_from_paths(Some(&xml_path), Some(&toml_path));
        assert_eq!(loaded_disk.ac_flicker_hold_ms, 7777);
    }

    #[test]
    fn test_default_xml_path_uses_omenmon_xml_and_preserves_key_action_and_temp_regs() {
        let p = AppConfig::default_xml_path().expect("exe dir");
        assert_eq!(p.file_name().and_then(|s| s.to_str()), Some("OmenMon.xml"));

        // Shipped OmenMon.xml defaults KeyCustomAction to disabled with empty command/args
        // (no embedded PowerShell / DllImport payload).
        let mut cfg = AppConfig::default();
        assert!(!cfg.key_custom_action.enabled);
        assert!(cfg.key_custom_action.exec_cmd.is_empty());
        assert!(cfg.key_custom_action.exec_args.is_empty());
        assert!(cfg.key_custom_action.minimized);

        // User-configured custom action values still round-trip cleanly through XML.
        cfg.key_custom_action.exec_cmd = "notepad.exe".into();
        cfg.key_custom_action.exec_args = "--demo".into();

        let xml = cfg.to_xml_string().unwrap();
        let rt = AppConfig::from_xml_str(&xml).unwrap();
        assert_eq!(rt.key_custom_action.exec_cmd, "notepad.exe");
        assert_eq!(rt.key_custom_action.exec_args, "--demo");
        assert_eq!(rt.find_model("8BA9").map(|m| m.temp_cpu_reg), Some(178));
        assert_eq!(
            rt.find_model("8BCA")
                .map(|m| (m.temp_cpu_reg, m.temp_gpu_reg)),
            Some((176, 178))
        );
    }

    #[test]
    fn test_preset_lookup_case_insensitive_and_default_fallback() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.get_preset_for_product("8600").product_id, "8600");
        assert_eq!(cfg.get_preset_for_product("8a14").product_id, "8A14");
        let fallback = cfg.get_preset_for_product("UNKNOWN_MOTHERBOARD");
        assert_eq!(fallback.fan_level_reg0, 0x34);
    }

    #[test]
    fn test_color_presets_loaded() {
        let cfg = AppConfig::default();
        assert!(cfg.color_presets.contains_key("All Amber"));
        assert!(cfg.color_presets.contains_key("All White"));
        assert_eq!(
            cfg.color_presets.get("All Amber"),
            Some(&"FF8800:FF8800:FF8800:FF8800".to_string())
        );
    }

    #[test]
    fn test_truncated_and_empty_xml_rejected_and_side_by_side_falls_back() {
        let truncated_omenmon = r#"<?xml version="1.0" encoding="utf-8"?>
<OmenMon><Config><Models>
<Model ProductId="ONLY1" DisplayName="Partial">
  <FanLevelReg0>52</FanLevelReg0><FanLevelReg1>53</FanLevelReg1>
  <FanRateReadReg0>46</FanRateReadReg0><FanRateReadReg1>47</FanRateReadReg1>
  <FanRateWriteReg0>44</FanRateWriteReg0><FanRateWriteReg1>45</FanRateWriteReg1>
  <FanSpeedReg0>176</FanSpeedReg0><FanSpeedReg1>178</FanSpeedReg1>
  <CountdownReg>99</CountdownReg><ManualReg>98</ManualReg>
  <ModeReg>149</ModeReg><SwitchReg>244</SwitchReg>
</Model>"#;

        // Empty / declaration-only / truncated XML must fail across all 3 config/profile parsers
        assert!(xml_schema::parse_omenmon_xml("").is_err());
        assert!(xml_schema::parse_omenmon_xml("<?xml version=\"1.0\"?>").is_err());
        assert!(xml_schema::parse_omenmon_xml(truncated_omenmon).is_err());

        assert!(xml_schema::parse_models_quick_xml("").is_err());
        assert!(xml_schema::parse_models_quick_xml("<?xml version=\"1.0\"?>").is_err());
        assert!(xml_schema::parse_models_quick_xml(truncated_omenmon).is_err());

        let truncated_profile = r#"<?xml version="1.0"?>
<OmenMonFanProfile>
  <Program Name="Trunc">
    <FanMode>Default</FanMode>
    <Level Temperature="50"><Cpu>25</Cpu><Gpu>25</Gpu></Level>
  </Program>"#;
        assert!(xml_schema::parse_fan_profile_xml("").is_err());
        assert!(xml_schema::parse_fan_profile_xml(truncated_profile).is_err());
        assert!(xml_schema::parse_fan_profile_xml(
            r#"<?xml version="1.0"?><OmenMonFanProfile><Program Name="Trunc"><Level Temperature="50"><Cpu>25</Cpu>"#
        )
        .is_err());

        // Truncated side-by-side OmenMon.xml must trigger fallback to the embedded 69-model DB
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");
        std::fs::write(&xml_path, truncated_omenmon).unwrap();

        let loaded = AppConfig::load_from_paths(Some(&xml_path), None);
        assert_eq!(loaded.models.len(), 69);
        assert!(loaded.find_model("8BCD").is_some());
    }

    #[test]
    fn test_non_self_closing_sensor_tags_preserved() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<OmenMon>
  <Config>
    <Temperature>
      <Sensor Name="CPUT" Source="EC" Use="true"></Sensor>
      <Sensor Name="TNT2" Source="EC" Use="true"></Sensor>
    </Temperature>
  </Config>
</OmenMon>"#;
        let cfg = AppConfig::from_xml_str(xml).unwrap();
        assert_eq!(cfg.temperature_sensors.len(), 2);
        let cput = cfg
            .temperature_sensors
            .iter()
            .find(|s| s.name == "CPUT")
            .expect("CPUT must be preserved");
        assert!(cput.use_flag);
        let tnt2 = cfg
            .temperature_sensors
            .iter()
            .find(|s| s.name == "TNT2")
            .expect("Non-self-closing TNT2 must be preserved");
        assert!(tnt2.use_flag);

        // Unclosed <Sensor> must fail cleanly
        let unclosed = r#"<?xml version="1.0"?><OmenMon><Config><Temperature><Sensor Name="TNT2" Source="EC" Use="true"></Temperature></Config></OmenMon>"#;
        assert!(AppConfig::from_xml_str(unclosed).is_err());
    }

    #[test]
    fn test_bios_heartbeat_interval_ms_migrated_and_roundtrips() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");
        let toml_path = dir.path().join("omenmon.toml");

        std::fs::write(&toml_path, "bios_heartbeat_interval_ms = 12345\n").unwrap();
        let migrated = AppConfig::load_from_paths(None, Some(&toml_path));
        assert_eq!(migrated.bios_heartbeat_interval_ms, 12345);

        migrated.save_to_path(&xml_path).unwrap();
        let reloaded = AppConfig::load_from_path(&xml_path).unwrap();
        assert_eq!(reloaded.bios_heartbeat_interval_ms, 12345);
    }

    #[test]
    fn test_atomic_save_replaces_existing_file_without_leaving_temp_files() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");

        let mut cfg = AppConfig {
            ac_flicker_hold_ms: 4000,
            ..Default::default()
        };
        cfg.save_to_path(&xml_path).unwrap();

        cfg.ac_flicker_hold_ms = 9500;
        cfg.save_to_path(&xml_path).unwrap();

        let reloaded = AppConfig::load_from_path(&xml_path).unwrap();
        assert_eq!(reloaded.ac_flicker_hold_ms, 9500);

        let files: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, vec!["OmenMon.xml".to_string()]);
    }

    #[test]
    fn test_message_lookup_xml_override_english_fallback_and_unknown_key() {
        let mut cfg = AppConfig::default();
        // Built-in English fallback
        assert_eq!(
            cfg.message("CliHeader"),
            "Hardware Monitoring & Control Utility"
        );
        assert_eq!(cfg.message("TempUnit"), "Temperature Unit (°C / °F)");
        assert_eq!(cfg.message("FanImport"), "Import Fan Profile...");
        assert_eq!(cfg.message("FanExport"), "Export Fan Profile...");
        assert_eq!(
            cfg.message("ErrEcLock"),
            "Failed to acquire embedded controller exclusive lock"
        );

        // XML <Messages> override wins
        cfg.messages
            .insert("TempUnit".into(), "Temperatureinheit (°C / °F)".into());
        assert_eq!(cfg.message("TempUnit"), "Temperatureinheit (°C / °F)");

        // Unknown key returns key itself
        assert_eq!(cfg.message("CustomUnknownKey"), "CustomUnknownKey");

        // Code default BIOS sensor matches shipped OmenMon.xml
        let bios_sensor = default_temperature_sensors()
            .into_iter()
            .find(|s| s.name == "BIOS")
            .expect("BIOS sensor");
        assert!(bios_sensor.use_flag);
    }

    #[test]
    fn test_sanitize_bounds_clamps_zero_intervals_fan_levels_and_u32_xml_guards() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<OmenMon>
  <Config>
    <AcFlickerHoldMs>90000</AcFlickerHoldMs>
    <AcFlickerMaxDeferralMs>0</AcFlickerMaxDeferralMs>
    <BatteryGlitchWindowMs>120000</BatteryGlitchWindowMs>
    <BatteryGlitchHoldMs>0</BatteryGlitchHoldMs>
    <EcWaitLimit>0</EcWaitLimit>
    <EcRetryLimit>0</EcRetryLimit>
    <EcMonInterval>0</EcMonInterval>
    <FanLevelMax>80</FanLevelMax>
    <FanLevelMin>70</FanLevelMin>
    <UpdateIconInterval>0</UpdateIconInterval>
    <UpdateMonitorInterval>0</UpdateMonitorInterval>
    <UpdateProgramInterval>0</UpdateProgramInterval>
  </Config>
</OmenMon>"#;
        let cfg = AppConfig::from_xml_str(xml).unwrap();
        assert_eq!(cfg.ac_flicker_hold_ms, 60_000);
        assert_eq!(cfg.ac_flicker_max_deferral_ms, 1);
        assert_eq!(cfg.battery_glitch_window_ms, 60_000);
        assert_eq!(cfg.battery_glitch_hold_ms, 1);
        assert_eq!(cfg.ec_wait_limit, 1);
        assert_eq!(cfg.ec_retry_limit, 1);
        assert_eq!(cfg.ec_mon_interval, 1);
        assert_eq!(cfg.fan_level_max, 55);
        assert_eq!(cfg.fan_level_min, 55);
        assert_eq!(cfg.update_icon_interval, 1);
        assert_eq!(cfg.update_monitor_interval, 1);
        assert_eq!(cfg.update_program_interval, 1);
    }

    #[test]
    fn test_reset_safe_defaults_preserves_models_and_resets_settings() {
        let mut cfg = AppConfig::default();
        let mut custom = PlatformPreset::default_2023();
        custom.product_id = "99AA".into();
        custom.display_name = "Custom Lab Board".into();
        cfg.upsert_model(custom);
        cfg.thermal_panic_enabled = true;
        cfg.ac_flicker_guard = false;
        cfg.fan_level_max = 42;
        cfg.key_custom_action.enabled = true;

        cfg.reset_safe_defaults();
        assert!(!cfg.thermal_panic_enabled);
        assert!(cfg.ac_flicker_guard);
        assert_eq!(cfg.fan_level_max, 55);
        assert!(!cfg.key_custom_action.enabled);
        assert!(
            cfg.find_model("99AA").is_some(),
            "reset_safe_defaults must preserve loaded models"
        );
        assert_eq!(cfg.models.len(), 70);
    }

    #[test]
    fn test_split_windows_args_and_atomic_write_file() {
        assert_eq!(
            split_windows_args(r#"/c "C:\Program Files\My App\run.exe" --flag "hello \"world\"""#),
            vec![
                "/c".to_string(),
                r"C:\Program Files\My App\run.exe".to_string(),
                "--flag".to_string(),
                r#"hello "world""#.to_string(),
            ]
        );
        assert_eq!(
            split_windows_args(r#"--path "C:\Dir With Spaces\\""#),
            vec!["--path".to_string(), r"C:\Dir With Spaces\".to_string()]
        );
        assert_eq!(split_windows_args("   "), Vec::<String>::new());

        let dir = TempDir::new().unwrap();
        let target = dir.path().join("report.md");
        atomic_write_file(&target, b"first").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
        atomic_write_file(&target, b"second").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "second");
    }

    #[test]
    fn test_update_monitor_interval_ms_and_advanced_mode_roundtrip_and_compat() {
        // 1. Default shipped OmenMon.xml has 250 ms, advanced_mode = false, and Power GPU max <= 55.
        let def = AppConfig::default();
        assert_eq!(def.update_monitor_interval_ms, 250);
        assert!(!def.advanced_mode);
        let power = def.fan_programs.get("Power").expect("Power fan program");
        assert!(
            power
                .levels
                .iter()
                .all(|l| l.cpu_level <= 55 && l.gpu_level <= 55),
            "shipped Power curve must stay within 0..=55 ceiling"
        );

        // 2. Round-trip serialization preserves both new fields.
        let mut custom = AppConfig {
            update_monitor_interval_ms: 150,
            advanced_mode: true,
            ..Default::default()
        };
        custom.sanitize_bounds();
        let xml = custom.to_xml_string().unwrap();
        assert!(xml.contains("<UpdateMonitorIntervalMs>150</UpdateMonitorIntervalMs>"));
        assert!(xml.contains("<AdvancedMode>true</AdvancedMode>"));
        let parsed = AppConfig::from_xml_str(&xml).unwrap();
        assert_eq!(parsed.update_monitor_interval_ms, 150);
        assert!(parsed.advanced_mode);

        // 3. Backward compatibility: legacy XML with ONLY <UpdateMonitorInterval> derives ms = secs * 1000.
        let legacy_xml = r#"<?xml version="1.0"?>
<OmenMon><Config>
  <UpdateMonitorInterval>2</UpdateMonitorInterval>
</Config></OmenMon>"#;
        let legacy = AppConfig::from_xml_str(legacy_xml).unwrap();
        assert_eq!(legacy.update_monitor_interval, 2);
        assert_eq!(legacy.update_monitor_interval_ms, 2000);
        assert!(!legacy.advanced_mode);

        // 4. Backward compatibility: large legacy seconds clamp to MAX_UPDATE_MONITOR_INTERVAL_MS (5000).
        let legacy_large_xml = r#"<?xml version="1.0"?>
<OmenMon><Config>
  <UpdateMonitorInterval>12</UpdateMonitorInterval>
</Config></OmenMon>"#;
        let legacy_large = AppConfig::from_xml_str(legacy_large_xml).unwrap();
        assert_eq!(legacy_large.update_monitor_interval, 12);
        assert_eq!(legacy_large.update_monitor_interval_ms, 5000);

        // 5. Explicit <UpdateMonitorIntervalMs> clamps into 100..=5000 and takes precedence over seconds.
        let clamp_low_xml = r#"<?xml version="1.0"?>
<OmenMon><Config>
  <UpdateMonitorInterval>3</UpdateMonitorInterval>
  <UpdateMonitorIntervalMs>10</UpdateMonitorIntervalMs>
</Config></OmenMon>"#;
        let clamp_low = AppConfig::from_xml_str(clamp_low_xml).unwrap();
        assert_eq!(clamp_low.update_monitor_interval_ms, 100);

        let clamp_high_xml = r#"<?xml version="1.0"?>
<OmenMon><Config>
  <UpdateMonitorIntervalMs>99999</UpdateMonitorIntervalMs>
</Config></OmenMon>"#;
        let clamp_high = AppConfig::from_xml_str(clamp_high_xml).unwrap();
        assert_eq!(clamp_high.update_monitor_interval_ms, 5000);
    }

    #[test]
    fn test_update_and_network_config_defaults_roundtrip_compat_and_bounds() {
        // 1. Shipped OmenMon.xml defaults: privacy-first opt-in (offline=false, auto_update=false).
        let def = AppConfig::default();
        assert!(!def.network_offline_mode);
        assert!(!def.auto_update_enabled);
        assert_eq!(
            def.auto_update_interval_hours,
            DEFAULT_AUTO_UPDATE_INTERVAL_HOURS
        );
        assert!(!def.auto_update_include_prerelease);
        assert_eq!(def.auto_update_last_check_unix, 0);
        assert_eq!(def.auto_update_skipped_tag, "");
        assert_eq!(def.models.len(), 69);

        // 2. Round-trip XML serialization preserves all 6 updater & network settings.
        let mut custom = AppConfig {
            network_offline_mode: true,
            auto_update_enabled: true,
            auto_update_interval_hours: 168,
            auto_update_include_prerelease: true,
            auto_update_last_check_unix: 1_766_920_000,
            auto_update_skipped_tag: "v2.0.1-rc.1".into(),
            ..Default::default()
        };
        custom.sanitize_bounds();
        let xml = custom.to_xml_string().unwrap();
        assert!(xml.contains("<NetworkOfflineMode>true</NetworkOfflineMode>"));
        assert!(xml.contains("<AutoUpdateEnabled>true</AutoUpdateEnabled>"));
        assert!(xml.contains("<AutoUpdateIntervalHours>168</AutoUpdateIntervalHours>"));
        assert!(xml.contains("<AutoUpdateIncludePrerelease>true</AutoUpdateIncludePrerelease>"));
        assert!(xml.contains("<AutoUpdateLastCheckUnix>1766920000</AutoUpdateLastCheckUnix>"));
        assert!(xml.contains("<AutoUpdateSkippedTag>v2.0.1-rc.1</AutoUpdateSkippedTag>"));

        let parsed = AppConfig::from_xml_str(&xml).unwrap();
        assert!(parsed.network_offline_mode);
        assert!(parsed.auto_update_enabled);
        assert_eq!(parsed.auto_update_interval_hours, 168);
        assert!(parsed.auto_update_include_prerelease);
        assert_eq!(parsed.auto_update_last_check_unix, 1_766_920_000);
        assert_eq!(parsed.auto_update_skipped_tag, "v2.0.1-rc.1");

        // 3. Backward compatibility: older OmenMon.xml without any updater tags loads clean defaults.
        let legacy_xml = r#"<?xml version="1.0"?>
<OmenMon><Config>
  <AdvancedMode>true</AdvancedMode>
</Config></OmenMon>"#;
        let legacy = AppConfig::from_xml_str(legacy_xml).unwrap();
        assert!(legacy.advanced_mode);
        assert!(!legacy.network_offline_mode);
        assert!(!legacy.auto_update_enabled);
        assert_eq!(legacy.auto_update_interval_hours, 24);
        assert!(!legacy.auto_update_include_prerelease);
        assert_eq!(legacy.auto_update_last_check_unix, 0);
        assert!(legacy.auto_update_skipped_tag.is_empty());

        // 4. Bounds sanitization: clamps interval > MAX_AUTO_UPDATE_INTERVAL_HOURS (720)
        //    and clears overly long or control-char skipped tags.
        let bounds_xml = r#"<?xml version="1.0"?>
<OmenMon><Config>
  <AutoUpdateIntervalHours>99999</AutoUpdateIntervalHours>
  <AutoUpdateSkippedTag>  v2.0.2  </AutoUpdateSkippedTag>
</Config></OmenMon>"#;
        let bounded = AppConfig::from_xml_str(bounds_xml).unwrap();
        assert_eq!(
            bounded.auto_update_interval_hours,
            MAX_AUTO_UPDATE_INTERVAL_HOURS
        );
        assert_eq!(bounded.auto_update_skipped_tag, "v2.0.2");

        let mut bad_tag = AppConfig {
            auto_update_skipped_tag: "v".repeat(100),
            ..Default::default()
        };
        bad_tag.sanitize_bounds();
        assert!(bad_tag.auto_update_skipped_tag.is_empty());

        let mut ctrl_tag = AppConfig {
            auto_update_skipped_tag: "v2.0.1\nINJECT".into(),
            ..Default::default()
        };
        ctrl_tag.sanitize_bounds();
        assert!(ctrl_tag.auto_update_skipped_tag.is_empty());

        // Interval 0 ("Every Startup") must be preserved by sanitize_bounds
        let mut zero_interval = AppConfig {
            auto_update_interval_hours: 0,
            ..Default::default()
        };
        zero_interval.sanitize_bounds();
        assert_eq!(zero_interval.auto_update_interval_hours, 0);
    }

    #[test]
    fn test_resolve_config_path_enterprise_fallback_order() {
        let exe_dir = Path::new(r"C:\Program Files\OmenMon");
        let pd = r"C:\ProgramData";
        let ad = r"C:\Users\Alice\AppData\Roaming";

        // 1. OMENMON_CONFIG env override takes highest precedence.
        let r_env = resolve_config_path_with(
            Some(r"  D:\Enterprise\CustomOmenMon.xml  "),
            Some(exe_dir),
            Some(pd),
            Some(ad),
            |_| true,
        )
        .unwrap();
        assert_eq!(r_env.source, ConfigPathSource::EnvVar);
        assert_eq!(
            r_env.path,
            PathBuf::from(r"D:\Enterprise\CustomOmenMon.xml")
        );

        // 2. Portable <exe_dir>\OmenMon.xml when exe_dir is writable.
        let portable_dir = Path::new(r"D:\Portable\OmenMon");
        let r_portable =
            resolve_config_path_with(Some("   "), Some(portable_dir), Some(pd), Some(ad), |p| {
                p == portable_dir
            })
            .unwrap();
        assert_eq!(r_portable.source, ConfigPathSource::PortableExeDir);
        assert_eq!(r_portable.path, portable_dir.join("OmenMon.xml"));

        // 3. Read-only Program Files install -> %PROGRAMDATA%\OmenMon\OmenMon.xml when writable.
        let r_pd = resolve_config_path_with(None, Some(exe_dir), Some(pd), Some(ad), |p| {
            p == Path::new(pd) || p == Path::new(pd).join("OmenMon")
        })
        .unwrap();
        assert_eq!(r_pd.source, ConfigPathSource::ProgramData);
        assert_eq!(
            r_pd.path,
            PathBuf::from(pd).join("OmenMon").join("OmenMon.xml")
        );

        // 4. Both exe_dir and ProgramData read-only -> %APPDATA%\OmenMon\OmenMon.xml fallback.
        let r_ad =
            resolve_config_path_with(None, Some(exe_dir), Some(pd), Some(ad), |_| false).unwrap();
        assert_eq!(r_ad.source, ConfigPathSource::AppData);
        assert_eq!(
            r_ad.path,
            PathBuf::from(ad).join("OmenMon").join("OmenMon.xml")
        );
    }
}
