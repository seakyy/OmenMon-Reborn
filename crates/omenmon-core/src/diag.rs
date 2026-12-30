use crate::config::AppConfig;
use crate::hw::autocal::{AUTOCAL_FILENAME, AutoCalStore, FanOverride, find_known_board};
use crate::hw::autodetector::AutoDetector;
use crate::hw::bios_types::{
    AdapterStatus, FanType, GpuMode, GpuPowerData, KbdType, SystemData, Throttling,
};
use crate::hw::ec_trace::{EcTraceEntry, EcTraceOp};
use crate::hw::pawnio::PawnIoDriver;
use crate::hw::platform::Platform;
use crate::hw::preset::{FanRpmSource, PlatformPreset, has_max_fan_freeze, is_transcend_14};
use crate::hw::traits::{BiosClient, Clock, EcIo, SystemClock, WmiSysInfo};
use crate::hw::wmi_info::{BaseboardInfo, SystemMetaInfo};
use crate::os::display::is_process_elevated;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::PCWSTR;

/// Placeholder substituted for `serial_number` whenever `ProbeOptions::include_serial` is `false`.
pub const REDACTED_SERIAL: &str = "[REDACTED]";

/// Maximum number of rotating `OmenMon-crash-*.log` files retained per crash-log directory.
pub const CRASH_LOG_MAX_FILES: usize = 10;

/// Default EC diff observation duration in milliseconds (matching C# 5 s probe diff).
pub const DEFAULT_EC_DIFF_DURATION_MS: u64 = 5_000;

/// Default maximum EC trace entries included in a diagnostic Markdown report.
pub const DEFAULT_DIAG_TRACE_MAX_ENTRIES: usize = 192;

/// Options controlling hardware probe & diagnostic report generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeOptions {
    /// When `false` (the default), baseboard `serial_number` is ALWAYS redacted to `"[REDACTED]"`.
    pub include_serial: bool,
    /// When `true`, captures two EC snapshots separated by `ec_diff_duration_ms` and records deltas.
    pub include_ec_diff: bool,
    /// Delay between Snapshot 1 and Snapshot 2 when `include_ec_diff` is `true` (default: 5000 ms).
    pub ec_diff_duration_ms: u64,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        Self {
            include_serial: false,
            include_ec_diff: false,
            ec_diff_duration_ms: DEFAULT_EC_DIFF_DURATION_MS,
        }
    }
}

/// Optional runtime environment overrides for deterministic diagnostic report construction.
#[derive(Debug, Clone, Default)]
pub struct DiagEnvOptions {
    pub pawnio_version: Option<u32>,
    pub hvci_enabled: Option<bool>,
    pub autocal_path: Option<PathBuf>,
    pub max_trace_entries: usize,
}

impl DiagEnvOptions {
    /// Collects live Windows host hints (read-only HVCI registry state, PawnIO version, default AutoCal path).
    pub fn from_live_host() -> Self {
        Self::from_live_host_with_pawnio(query_pawnio_version())
    }

    /// Collects live Windows host hints reusing a pre-cached PawnIO version (never opens a
    /// second `PawnIoDriver` kernel handle or reloads `LpcACPIEC.bin`).
    pub fn from_live_host_with_pawnio(pawnio_version: Option<u32>) -> Self {
        Self {
            pawnio_version,
            hvci_enabled: detect_hvci_enabled(),
            autocal_path: AutoCalStore::default_sidecar_path(),
            max_trace_entries: DEFAULT_DIAG_TRACE_MAX_ENTRIES,
        }
    }

    /// Collects live Windows host hints using the cached PawnIO version from an already-open
    /// `EcIo` handle (avoiding a second `PawnIoDriver::open()`), falling back to a one-shot
    /// driver query only when `ec` is `None`.
    pub fn from_live_host_with_ec(ec: Option<&dyn EcIo>) -> Self {
        let pawnio_version = match ec {
            Some(controller) => controller.pawnio_version(),
            None => query_pawnio_version(),
        };
        Self::from_live_host_with_pawnio(pawnio_version)
    }
}

/// Baseboard section of a probe report with explicit serial redaction tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseboardReport {
    pub manufacturer: String,
    pub product: String,
    pub serial_number: String,
    pub version: String,
    pub serial_redacted: bool,
}

impl BaseboardReport {
    pub fn from_baseboard(info: BaseboardInfo, include_serial: bool) -> Self {
        let (serial_number, serial_redacted) = if include_serial {
            (info.serial_number, false)
        } else {
            (REDACTED_SERIAL.to_string(), true)
        };
        Self {
            manufacturer: info.manufacturer,
            product: info.product,
            serial_number,
            version: info.version,
            serial_redacted,
        }
    }
}

/// Summary of model database, `AutoDetector`, `KnownBoards`, and `AutoCal` resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetResolutionReport {
    pub product_id: String,
    pub in_xml_db: bool,
    pub in_known_boards: bool,
    pub autocal_sidecar_present: bool,
    pub autocal_sidecar_path: Option<String>,
    pub has_max_fan_freeze: bool,
    pub is_transcend_14: bool,
    pub resolved_display_name: String,
    pub auto_detected_layout: Option<String>,
    pub preset: PlatformPreset,
}

/// BIOS read-only probe results.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BiosProbeReport {
    pub available: bool,
    pub board_id: Option<String>,
    pub last_warning: Option<String>,
    pub born_date: Option<String>,
    pub kbd_type: Option<KbdType>,
    pub has_backlight: Option<bool>,
    pub adapter: Option<AdapterStatus>,
    pub gpu_mode: Option<GpuMode>,
    pub gpu_power: Option<GpuPowerData>,
    pub fan_count: Option<u8>,
    pub fan_type: Option<u8>,
    pub fan_level: Option<(u8, u8)>,
    pub temperature: Option<u8>,
    pub max_fan: Option<bool>,
    pub throttling: Option<Throttling>,
    pub system_data: Option<SystemData>,
    pub has_overclock: Option<u8>,
    pub has_memory_overclock: Option<u8>,
    pub has_undervolt_bios: Option<u8>,
    pub errors: Vec<String>,
}

/// Single decoded well-known EC register row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcDecodedRegister {
    pub register: String,
    pub name: String,
    pub raw: String,
    pub interpretation: String,
}

/// Single register change detected between EC Snapshot 1 and Snapshot 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcDiffEntry {
    pub register: u8,
    pub register_hex: String,
    pub name: String,
    pub before: u8,
    pub after: u8,
}

/// Embedded Controller snapshot, decoded well-known registers, and optional 5 s diff.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EcProbeReport {
    pub available: bool,
    pub snapshot_1: Option<Vec<u8>>,
    pub decoded: Vec<EcDecodedRegister>,
    pub snapshot_2: Option<Vec<u8>>,
    pub diff: Vec<EcDiffEntry>,
    pub diff_duration_ms: Option<u64>,
    pub lock_timeout_count: u64,
    pub in_resume_grace: bool,
    pub error: Option<String>,
}

/// Shared, serializable hardware probe report (usable by CLI `--json`/Markdown and GUI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub generated_at: String,
    pub version: String,
    pub options: ProbeOptions,
    pub baseboard: Option<BaseboardReport>,
    pub baseboard_error: Option<String>,
    pub system_info: Option<SystemMetaInfo>,
    pub system_info_error: Option<String>,
    pub preset_resolution: PresetResolutionReport,
    pub bios: BiosProbeReport,
    pub ec: EcProbeReport,
}

/// Kernel driver (PawnIO) and HVCI status summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverStatusReport {
    pub ec_available: bool,
    pub pawnio_version: Option<u32>,
    pub pawnio_version_formatted: Option<String>,
    pub hvci_enabled: Option<bool>,
    pub hvci_hint: String,
    pub lock_timeout_count: u64,
    #[serde(default)]
    pub wait_read_fail_count: u64,
}

/// Live fan telemetry snapshot from `Platform`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveFanTelemetryReport {
    pub fan_mode: Option<String>,
    pub manual_mode: Option<bool>,
    pub countdown_secs: Option<u8>,
    pub max_fan: Option<bool>,
    pub fan_levels: (u8, u8),
    pub fan_speeds_rpm: (u16, u16),
    pub has_max_fan_freeze: bool,
    pub is_transcend_14: bool,
}

/// Auto-Calibration (`OmenMon-AutoCal.xml` + `KnownBoards`) status summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoCalStatusReport {
    pub sidecar_path: Option<String>,
    pub sidecar_exists: bool,
    pub sidecar_contents: Option<String>,
    pub known_board_match: bool,
    pub cpu_override: Option<FanOverride>,
    pub gpu_override: Option<FanOverride>,
    pub resolved_fan_rpm_sources: Option<[FanRpmSource; 2]>,
}

/// Environment summary section of a diagnostic report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagEnvironmentReport {
    pub omenmon_version: String,
    pub process_arch: String,
    pub os_family: String,
    pub is_elevated: bool,
    pub system_info: Option<SystemMetaInfo>,
}

/// Full diagnostic bundle ready for CLI `--json`, CLI `-Diag`, and GUI Copy/Save Diag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagReport {
    pub generated_at: String,
    pub environment: DiagEnvironmentReport,
    pub driver_status: DriverStatusReport,
    pub bios_last_warning: Option<String>,
    pub fan_telemetry: Option<LiveFanTelemetryReport>,
    pub autocal: AutoCalStatusReport,
    pub ec_trace: Vec<EcTraceEntry>,
    pub ec_trace_markdown: String,
    pub probe: ProbeReport,
}

impl ProbeReport {
    /// Builds a `ProbeReport` from HAL traits using the system clock and default AutoCal path.
    pub fn build(
        bios: Option<&dyn BiosClient>,
        ec: Option<&dyn EcIo>,
        wmi: Option<&dyn WmiSysInfo>,
        platform: Option<&Platform>,
        cfg: &AppConfig,
        opts: ProbeOptions,
    ) -> Self {
        let autocal_path = AutoCalStore::default_sidecar_path();
        Self::build_with_env(
            bios,
            ec,
            wmi,
            platform,
            cfg,
            opts,
            autocal_path.as_deref(),
            &SystemClock,
        )
    }

    /// Deterministic builder accepting explicit `autocal_path` and `Clock` for unit tests.
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_env(
        bios: Option<&dyn BiosClient>,
        ec: Option<&dyn EcIo>,
        wmi: Option<&dyn WmiSysInfo>,
        platform: Option<&Platform>,
        cfg: &AppConfig,
        opts: ProbeOptions,
        autocal_path: Option<&Path>,
        clock: &dyn Clock,
    ) -> Self {
        let generated_at = current_timestamp_string();

        // 1. WMI Baseboard & System Info (strictly redacting serial unless include_serial == true)
        let mut baseboard = None;
        let mut baseboard_error = None;
        let mut system_info = None;
        let mut system_info_error = None;

        if let Some(wmi_src) = wmi {
            match wmi_src.get_baseboard() {
                Ok(bb) => {
                    baseboard = Some(BaseboardReport::from_baseboard(bb, opts.include_serial))
                }
                Err(e) => baseboard_error = Some(e.to_string()),
            }
            match wmi_src.get_system_info() {
                Ok(si) => system_info = Some(si),
                Err(e) => system_info_error = Some(e.to_string()),
            }
        }

        let product_id = baseboard
            .as_ref()
            .map(|b| b.product.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                platform
                    .map(|p| p.product_id.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                bios.map(|b| b.board_id().trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "?".to_string());

        // 2. EC snapshot(s) + optional diff
        let ec_report = build_ec_probe(ec, &opts, clock);

        // 3. Preset & AutoDetector resolution
        let in_xml_db = cfg.find_model(&product_id).is_some();
        let in_known_boards = find_known_board(&product_id).is_some();
        let autocal_sidecar_present = autocal_path.map(|p| p.exists()).unwrap_or(false);

        let auto_detected = ec_report.snapshot_1.as_deref().and_then(|snap| {
            let arr: [u8; 256] = snap.try_into().ok()?;
            AutoDetector::detect_heuristic(&arr, &product_id)
        });

        let resolved_preset = if let Some(plat) = platform {
            plat.preset.clone()
        } else if let Some(found) = cfg.find_model(&product_id) {
            found.clone()
        } else if let Some(ref detected) = auto_detected {
            detected.clone()
        } else {
            let mut p = PlatformPreset::default_2022();
            if !product_id.trim().is_empty() {
                p.product_id = product_id.clone();
            }
            p
        };

        let preset_resolution = PresetResolutionReport {
            product_id: product_id.clone(),
            in_xml_db,
            in_known_boards,
            autocal_sidecar_present,
            autocal_sidecar_path: autocal_path.map(|p| format_sidecar_path(p, opts.include_serial)),
            has_max_fan_freeze: resolved_preset.has_max_fan_freeze()
                || has_max_fan_freeze(&product_id),
            is_transcend_14: resolved_preset.is_transcend_14() || is_transcend_14(&product_id),
            resolved_display_name: resolved_preset.display_name.clone(),
            auto_detected_layout: auto_detected.map(|d| d.display_name),
            preset: resolved_preset,
        };

        // 4. BIOS read-only probe
        let bios_report = build_bios_probe(bios);

        Self {
            generated_at,
            version: crate::version().to_string(),
            options: opts,
            baseboard,
            baseboard_error,
            system_info,
            system_info_error,
            preset_resolution,
            bios: bios_report,
            ec: ec_report,
        }
    }

    /// Formats the hardware probe report as GitHub-ready Markdown.
    pub fn to_markdown(&self) -> String {
        let mut md = String::with_capacity(4096);
        let _ = writeln!(md, "# OmenMon-Reborn Hardware Probe");
        let _ = writeln!(md);
        let _ = writeln!(md, "> Generated: {}  ", self.generated_at);
        let _ = writeln!(md, "> Version: `v{}`  ", self.version);
        let _ = writeln!(
            md,
            "> Paste this output into a GitHub issue to contribute model database entries."
        );
        let _ = writeln!(md);
        self.write_sections_markdown(&mut md);
        md
    }

    fn write_sections_markdown(&self, md: &mut String) {
        // WMI Baseboard
        let _ = writeln!(md, "## WMI Baseboard");
        let _ = writeln!(md);
        let _ = writeln!(md, "| Field | Value |");
        let _ = writeln!(md, "|-------|-------|");
        if let Some(ref bb) = self.baseboard {
            let _ = writeln!(md, "| Manufacturer | `{}` |", bb.manufacturer);
            let _ = writeln!(md, "| Product      | `{}` |", bb.product);
            let _ = writeln!(md, "| Serial       | `{}` |", bb.serial_number);
            let _ = writeln!(md, "| Version      | `{}` |", bb.version);
        } else if let Some(ref err) = self.baseboard_error {
            let _ = writeln!(md, "| Error | `{}` |", err);
        } else {
            let _ = writeln!(md, "| Status | `Unavailable (WMI not connected)` |");
        }
        let _ = writeln!(md);

        if let Some(ref sys) = self.system_info {
            let _ = writeln!(md, "## System Info");
            let _ = writeln!(md);
            let _ = writeln!(md, "| Field | Value |");
            let _ = writeln!(md, "|-------|-------|");
            let _ = writeln!(
                md,
                "| System | `{} {}` |",
                sys.system_manufacturer, sys.system_model
            );
            let _ = writeln!(md, "| SKU | `{}` |", sys.system_sku);
            let _ = writeln!(
                md,
                "| BIOS | `{} ({}, {})` |",
                sys.bios_version, sys.bios_manufacturer, sys.bios_release_date
            );
            let _ = writeln!(
                md,
                "| OS | `{} {} (Build {}, {})` |",
                sys.os_caption, sys.os_version, sys.os_build, sys.os_architecture
            );
            let _ = writeln!(md);
        }

        // Preset Resolution
        let pr = &self.preset_resolution;
        let _ = writeln!(md, "## Preset Resolution");
        let _ = writeln!(md);
        let _ = writeln!(md, "- **Product ID:** `{}`", pr.product_id);
        let _ = writeln!(md, "- **Resolved Preset:** `{}`", pr.resolved_display_name);
        let _ = writeln!(
            md,
            "- **`OmenMon.xml` `<Model>` entry:** {}",
            if pr.in_xml_db {
                "yes"
            } else {
                "no — using AutoDetector or built-in default preset"
            }
        );
        let _ = writeln!(
            md,
            "- **Built-in RPM mapping (`KnownBoards`):** {}",
            if pr.in_known_boards { "yes" } else { "no" }
        );
        let _ = writeln!(
            md,
            "- **Auto-calibration sidecar present:** {}",
            if pr.autocal_sidecar_present {
                format!("yes (`{}`)", AUTOCAL_FILENAME)
            } else {
                "no".to_string()
            }
        );
        if let Some(ref detected) = pr.auto_detected_layout {
            let _ = writeln!(md, "- **AutoDetector heuristic:** `{}`", detected);
        }
        let _ = writeln!(
            md,
            "- **Board quirks:** `has_max_fan_freeze={}`, `is_transcend_14={}`",
            pr.has_max_fan_freeze, pr.is_transcend_14
        );
        let _ = writeln!(md);

        // BIOS Capabilities
        let _ = writeln!(md, "## BIOS Capabilities");
        let _ = writeln!(md);
        let _ = writeln!(md, "| Call | Value | Detail |");
        let _ = writeln!(md, "|------|-------|--------|");
        if !self.bios.available {
            let _ = writeln!(md, "| Init | FAILED | BIOS WMI interface unavailable |");
        } else {
            if let Some(ref v) = self.bios.born_date {
                let _ = writeln!(md, "| `GetBornDate` | `{}` | |", v);
            }
            if let Some(v) = self.bios.kbd_type {
                let _ = writeln!(md, "| `GetKbdType` | `0x{:02X}` | {:?} |", v as u8, v);
            }
            if let Some(v) = self.bios.has_backlight {
                let _ = writeln!(md, "| `HasBacklight` | `{}` | |", v);
            }
            if let Some(v) = self.bios.adapter {
                let _ = writeln!(md, "| `GetAdapter` | `0x{:02X}` | {:?} |", v as u8, v);
            }
            if let Some(v) = self.bios.gpu_mode {
                let _ = writeln!(md, "| `GetGpuMode` | `0x{:02X}` | {:?} |", v as u8, v);
            }
            if let Some(v) = self.bios.gpu_power {
                let _ = writeln!(
                    md,
                    "| `GetGpuPower` | `CustomTgp={} Ppab={} DState={}` | `PeakTemp={}` |",
                    v.custom_tgp, v.ppab, v.d_state, v.peak_temperature
                );
            }
            if let Some(v) = self.bios.fan_count {
                let _ = writeln!(md, "| `GetFanCount` | `0x{:02X}` | |", v);
            }
            if let Some(v) = self.bios.fan_type {
                let f1 = fan_type_name(v & 0x0F);
                let f2 = fan_type_name(v >> 4);
                let _ = writeln!(
                    md,
                    "| `GetFanType` | `0x{:02X}` | Fan1={} Fan2={} |",
                    v, f1, f2
                );
            }
            if let Some((f0, f1)) = self.bios.fan_level {
                let _ = writeln!(
                    md,
                    "| `GetFanLevel` | `CPU=0x{:02X} GPU=0x{:02X}` | |",
                    f0, f1
                );
            }
            if let Some(v) = self.bios.temperature {
                let _ = writeln!(md, "| `GetTemperature` | `{} °C` | |", v);
            }
            if let Some(v) = self.bios.max_fan {
                let _ = writeln!(md, "| `GetMaxFan` | `{}` | |", v);
            }
            if let Some(v) = self.bios.throttling {
                let _ = writeln!(md, "| `GetThrottling` | `0x{:02X}` | {:?} |", v as u8, v);
            }
            if let Some(ref v) = self.bios.system_data {
                let _ = writeln!(
                    md,
                    "| `GetSystem` | `ThermalPolicy={} GpuModeSwitch=0x{:02X}` | `CpuPL4={}W BiosOc={} SupportFlags=0x{:02X}` |",
                    v.thermal_policy,
                    v.gpu_mode_switch,
                    v.default_cpu_power_limit4,
                    v.bios_oc,
                    v.support_flags
                );
            }
            if let Some(v) = self.bios.has_overclock {
                let _ = writeln!(md, "| `HasOverclock` | `0x{:02X}` | |", v);
            }
            if let Some(v) = self.bios.has_memory_overclock {
                let _ = writeln!(md, "| `HasMemoryOverclock` | `0x{:02X}` | |", v);
            }
            if let Some(v) = self.bios.has_undervolt_bios {
                let _ = writeln!(md, "| `HasUndervoltBios` | `0x{:02X}` | |", v);
            }
            if let Some(ref warn) = self.bios.last_warning {
                let _ = writeln!(md, "| `LastWarning` | WARNING | `{}` |", warn);
            }
            for err in &self.bios.errors {
                let _ = writeln!(md, "| `Error` | Error | `{}` |", err);
            }
        }
        let _ = writeln!(md);

        // EC Registers
        if !self.ec.available {
            let _ = writeln!(md, "## EC Registers");
            let _ = writeln!(md);
            if let Some(ref err) = self.ec.error {
                let _ = writeln!(md, "EC init/dump failed: `{}`", err);
            } else {
                let _ = writeln!(
                    md,
                    "EC unavailable — PawnIO driver not installed, access denied (not Administrator), or blocked."
                );
            }
            let _ = writeln!(md);
            return;
        }

        if let Some(ref snap1) = self.ec.snapshot_1 {
            let _ = writeln!(md, "## EC Registers — Snapshot 1");
            let _ = writeln!(md);
            write_ec_grid(md, snap1);
            let _ = writeln!(md);
        }

        if !self.ec.decoded.is_empty() {
            let _ = writeln!(md, "## Well-Known Registers (decoded from Snapshot 1)");
            let _ = writeln!(md);
            let _ = writeln!(md, "| Register | Name | Raw | Interpretation |");
            let _ = writeln!(md, "|----------|------|-----|----------------|");
            for row in &self.ec.decoded {
                let _ = writeln!(
                    md,
                    "| `{}` | {} | `{}` | {} |",
                    row.register, row.name, row.raw, row.interpretation
                );
            }
            let _ = writeln!(md);
        }

        if let Some(ref snap2) = self.ec.snapshot_2 {
            let _ = writeln!(md, "## EC Registers — Snapshot 2");
            let _ = writeln!(md);
            write_ec_grid(md, snap2);
            let _ = writeln!(md);

            let _ = writeln!(md, "## EC Registers — Delta (registers that changed)");
            let _ = writeln!(md);
            if self.ec.diff.is_empty() {
                let _ = writeln!(
                    md,
                    "_No registers changed between Snapshot 1 and Snapshot 2._"
                );
            } else {
                let _ = writeln!(md, "| Register | Name | Snap1 | Snap2 |");
                let _ = writeln!(md, "|----------|------|-------|-------|");
                for d in &self.ec.diff {
                    let _ = writeln!(
                        md,
                        "| `{}` | {} | `0x{:02X}` | `0x{:02X}` |",
                        d.register_hex, d.name, d.before, d.after
                    );
                }
            }
            let _ = writeln!(md);
        }
    }
}

impl DiagReport {
    /// Builds a `DiagReport` from HAL traits without probing live kernel drivers.
    ///
    /// Use `DiagReport::build_live(...)` or `DiagReport::build_with_env(...)` to attach
    /// `pawnio_version()` from a live PawnIO installation.
    pub fn build(
        bios: Option<&dyn BiosClient>,
        ec: Option<&dyn EcIo>,
        wmi: Option<&dyn WmiSysInfo>,
        platform: Option<&Platform>,
        cfg: &AppConfig,
        opts: ProbeOptions,
    ) -> Self {
        let env_opts = DiagEnvOptions {
            pawnio_version: None,
            hvci_enabled: detect_hvci_enabled(),
            autocal_path: AutoCalStore::default_sidecar_path(),
            max_trace_entries: DEFAULT_DIAG_TRACE_MAX_ENTRIES,
        };
        Self::build_with_env(bios, ec, wmi, platform, cfg, opts, env_opts, &SystemClock)
    }

    /// Builds a `DiagReport` querying live host hints (reusing cached PawnIO version from `ec` when open).
    pub fn build_live(
        bios: Option<&dyn BiosClient>,
        ec: Option<&dyn EcIo>,
        wmi: Option<&dyn WmiSysInfo>,
        platform: Option<&Platform>,
        cfg: &AppConfig,
        opts: ProbeOptions,
    ) -> Self {
        Self::build_with_env(
            bios,
            ec,
            wmi,
            platform,
            cfg,
            opts,
            DiagEnvOptions::from_live_host_with_ec(ec),
            &SystemClock,
        )
    }

    /// Fully injectable diagnostic builder for deterministic unit testing and custom environments.
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_env(
        bios: Option<&dyn BiosClient>,
        ec: Option<&dyn EcIo>,
        wmi: Option<&dyn WmiSysInfo>,
        platform: Option<&Platform>,
        cfg: &AppConfig,
        opts: ProbeOptions,
        env_opts: DiagEnvOptions,
        clock: &dyn Clock,
    ) -> Self {
        let include_serial = opts.include_serial;
        let probe = ProbeReport::build_with_env(
            bios,
            ec,
            wmi,
            platform,
            cfg,
            opts,
            env_opts.autocal_path.as_deref(),
            clock,
        );

        let lock_timeout_count = ec.map(|e| e.lock_timeout_count()).unwrap_or(0);
        let wait_read_fail_count = ec.map(|e| e.wait_read_fail_count()).unwrap_or(0);
        let effective_pawnio_version = env_opts
            .pawnio_version
            .or_else(|| ec.and_then(|e| e.pawnio_version()));
        let hvci_hint = build_hvci_pawnio_hint(
            probe.ec.available,
            env_opts.hvci_enabled,
            effective_pawnio_version,
        );

        let driver_status = DriverStatusReport {
            ec_available: probe.ec.available,
            pawnio_version: effective_pawnio_version,
            pawnio_version_formatted: effective_pawnio_version.map(format_pawnio_version),
            hvci_enabled: env_opts.hvci_enabled,
            hvci_hint,
            lock_timeout_count,
            wait_read_fail_count,
        };

        let bios_last_warning = bios
            .and_then(|b| b.last_warning())
            .or_else(|| platform.and_then(|p| p.bios.as_ref().and_then(|b| b.last_warning())));

        let fan_telemetry = platform.map(|plat| LiveFanTelemetryReport {
            fan_mode: plat.get_fan_mode().ok().map(|m| format!("{:?}", m)),
            manual_mode: plat.get_manual().ok(),
            countdown_secs: plat.get_countdown().ok(),
            max_fan: plat
                .bios
                .as_ref()
                .and_then(|b| b.get_max_fan().ok())
                .or_else(|| bios.and_then(|b| b.get_max_fan().ok())),
            fan_levels: plat.get_fan_levels(),
            fan_speeds_rpm: plat.get_fan_speeds(),
            has_max_fan_freeze: plat.has_max_fan_freeze(),
            is_transcend_14: plat.is_transcend_14(),
        });

        let autocal = build_autocal_status(
            &probe.preset_resolution.product_id,
            cfg,
            platform,
            env_opts.autocal_path.as_deref(),
            include_serial,
        );

        let max_trace = if env_opts.max_trace_entries == 0 {
            DEFAULT_DIAG_TRACE_MAX_ENTRIES
        } else {
            env_opts.max_trace_entries
        };
        let ec_trace = ec.map(|e| e.trace_snapshot()).unwrap_or_default();
        let ec_trace_markdown = format_ec_trace_markdown(&ec_trace, max_trace);

        let environment = DiagEnvironmentReport {
            omenmon_version: crate::version().to_string(),
            process_arch: std::env::consts::ARCH.to_string(),
            os_family: std::env::consts::OS.to_string(),
            is_elevated: is_process_elevated(),
            system_info: probe.system_info.clone(),
        };

        Self {
            generated_at: probe.generated_at.clone(),
            environment,
            driver_status,
            bios_last_warning,
            fan_telemetry,
            autocal,
            ec_trace,
            ec_trace_markdown,
            probe,
        }
    }

    /// Formats the complete diagnostic bundle as GitHub-ready Markdown.
    pub fn to_markdown(&self) -> String {
        let mut md = String::with_capacity(8192);
        let _ = writeln!(md, "# OmenMon-Reborn Diagnostic Report");
        let _ = writeln!(md);
        let _ = writeln!(md, "> Generated: {}  ", self.generated_at);
        let _ = writeln!(
            md,
            "> Paste this into a GitHub issue at <https://github.com/seakyy/OmenMon-Reborn/issues>."
        );
        let _ = writeln!(md);

        // Environment
        let _ = writeln!(md, "## Environment");
        let _ = writeln!(md);
        let _ = writeln!(md, "| Field | Value |");
        let _ = writeln!(md, "|-------|-------|");
        let _ = writeln!(
            md,
            "| OmenMon version | `v{}` |",
            self.environment.omenmon_version
        );
        let _ = writeln!(md, "| Process arch | `{}` |", self.environment.process_arch);
        let _ = writeln!(md, "| OS family | `{}` |", self.environment.os_family);
        let _ = writeln!(
            md,
            "| Elevated (Admin) | `{}` |",
            self.environment.is_elevated
        );
        if let Some(ref sys) = self.environment.system_info {
            let _ = writeln!(
                md,
                "| OS | `{} {} (Build {})` |",
                sys.os_caption, sys.os_version, sys.os_build
            );
            let _ = writeln!(md, "| BIOS Version | `{}` |", sys.bios_version);
        }
        let _ = writeln!(md);

        // Kernel Driver (PawnIO) & HVCI
        let _ = writeln!(md, "## Kernel Driver (PawnIO) & HVCI");
        let _ = writeln!(md);
        let _ = writeln!(
            md,
            "- **EC available:** `{}`",
            self.driver_status.ec_available
        );
        let _ = writeln!(
            md,
            "- **PawnIO version:** `{}`",
            self.driver_status
                .pawnio_version_formatted
                .as_deref()
                .unwrap_or("unavailable")
        );
        let _ = writeln!(
            md,
            "- **HVCI (Memory Integrity):** `{}`",
            match self.driver_status.hvci_enabled {
                Some(true) => "enabled",
                Some(false) => "disabled",
                None => "unknown",
            }
        );
        let _ = writeln!(
            md,
            "- **EC lock timeouts this session:** `{}`",
            self.driver_status.lock_timeout_count
        );
        let _ = writeln!(
            md,
            "- **EC WaitRead failures this session:** `{}`",
            self.driver_status.wait_read_fail_count
        );
        let _ = writeln!(md, "- **Hint:** {}", self.driver_status.hvci_hint);
        if let Some(ref warn) = self.bios_last_warning {
            let _ = writeln!(md, "- **Firmware Warning:** `{}`", warn);
        }
        let _ = writeln!(md);

        // Model Database Match
        let pr = &self.probe.preset_resolution;
        let _ = writeln!(md, "## Model Database & Preset Summary");
        let _ = writeln!(md);
        let _ = writeln!(md, "- **ProductId:** `{}`", pr.product_id);
        let _ = writeln!(md, "- **Preset:** `{}`", pr.resolved_display_name);
        let _ = writeln!(md, "- **In OmenMon.xml DB:** `{}`", pr.in_xml_db);
        if let Some(ref auto) = pr.auto_detected_layout {
            let _ = writeln!(md, "- **AutoDetector:** `{}`", auto);
        }
        let _ = writeln!(
            md,
            "- **Registers:** `FanLevel=0x{:02X}/0x{:02X}`, `FanSpeed=0x{:02X}/0x{:02X}`, `Manual=0x{:02X}`, `Countdown=0x{:02X}`, `Mode=0x{:02X}`, `Switch=0x{:02X}`",
            pr.preset.fan_level_reg0,
            pr.preset.fan_level_reg1,
            pr.preset.fan_speed_reg0,
            pr.preset.fan_speed_reg1,
            pr.preset.manual_reg,
            pr.preset.countdown_reg,
            pr.preset.mode_reg,
            pr.preset.switch_reg
        );
        let _ = writeln!(md);

        // Live Fan Telemetry
        if let Some(ref fan) = self.fan_telemetry {
            let _ = writeln!(md, "## Live Fan Telemetry");
            let _ = writeln!(md);
            let _ = writeln!(
                md,
                "- **Mode:** `{}` | **Manual:** `{:?}` | **MaxFan:** `{:?}` | **Countdown:** `{:?}` s",
                fan.fan_mode.as_deref().unwrap_or("?"),
                fan.manual_mode,
                fan.max_fan,
                fan.countdown_secs
            );
            let _ = writeln!(
                md,
                "- **Fan Levels:** `CPU={} GPU={}` | **Fan Speeds:** `CPU={} RPM GPU={} RPM`",
                fan.fan_levels.0, fan.fan_levels.1, fan.fan_speeds_rpm.0, fan.fan_speeds_rpm.1
            );
            let _ = writeln!(md);
        }

        // AutoCal Sidecar
        let _ = writeln!(md, "## Auto-Calibration Sidecar");
        let _ = writeln!(md);
        let _ = writeln!(
            md,
            "- **KnownBoards match:** `{}` | **Sidecar present:** `{}`",
            self.autocal.known_board_match, self.autocal.sidecar_exists
        );
        if let Some(cpu) = self.autocal.cpu_override {
            let _ = writeln!(
                md,
                "- **CPU override:** `reg=0x{:02X}, mode={}, mul={}`",
                cpu.reg, cpu.mode, cpu.multiplier
            );
        }
        if let Some(gpu) = self.autocal.gpu_override {
            let _ = writeln!(
                md,
                "- **GPU override:** `reg=0x{:02X}, mode={}, mul={}`",
                gpu.reg, gpu.mode, gpu.multiplier
            );
        }
        if let Some(ref xml) = self.autocal.sidecar_contents {
            let _ = writeln!(md);
            let _ = writeln!(md, "```xml");
            let _ = writeln!(md, "{}", xml.trim());
            let _ = writeln!(md, "```");
        }
        let _ = writeln!(md);

        // Recent EC Trace
        let _ = writeln!(md, "## Recent EC Activity");
        let _ = writeln!(md);
        let _ = writeln!(md, "{}", self.ec_trace_markdown);
        let _ = writeln!(md);

        // Embedded Hardware Probe
        let _ = writeln!(md, "---");
        let _ = writeln!(md);
        self.probe.write_sections_markdown(&mut md);

        md
    }
}

/// Formats a sidecar path for reports: redacts directory/username to filename-only unless
/// `include_serial` is explicitly opted in (prevents Windows username leaks in JSON/Markdown).
fn format_sidecar_path(path: &Path, include_serial: bool) -> String {
    if include_serial {
        path.display().to_string()
    } else {
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(AUTOCAL_FILENAME)
            .to_string()
    }
}

/// Redacts Windows user-profile paths (e.g. `C:\Users\<name>\...` or `%USERPROFILE%`)
/// from diagnostic or crash log text so usernames are not accidentally exposed.
pub fn redact_user_paths(input: &str) -> String {
    let mut out = input.to_string();

    if let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        out = replace_case_insensitive(&out, &profile, r"C:\Users\[REDACTED]");
    }

    // Also scrub generic `Users\<segment>\` or `Users/<segment>/` segments case-insensitively.
    for sep in ['\\', '/'] {
        out = scrub_users_segment(&out, sep);
    }

    out
}

fn replace_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let lower_hay = haystack.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let mut result = String::with_capacity(haystack.len());
    let mut cursor = 0usize;
    while let Some(rel_idx) = lower_hay[cursor..].find(&lower_needle) {
        let abs_idx = cursor + rel_idx;
        if haystack.is_char_boundary(abs_idx) && haystack.is_char_boundary(abs_idx + needle.len()) {
            result.push_str(&haystack[cursor..abs_idx]);
            result.push_str(replacement);
            cursor = abs_idx + needle.len();
        } else {
            break;
        }
    }
    result.push_str(&haystack[cursor..]);
    result
}

fn scrub_users_segment(input: &str, sep: char) -> String {
    let marker = format!("users{}", sep);
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(rel_idx) = lower[cursor..].find(&marker) {
        let start = cursor + rel_idx;
        let after_marker = start + marker.len();
        if !input.is_char_boundary(start) || !input.is_char_boundary(after_marker) {
            break;
        }
        // Only redact when preceded by path separator/drive or start-of-string.
        let preceded_by_boundary = start == 0
            || matches!(
                input[..start].chars().next_back(),
                Some('\\' | '/' | ':' | ' ' | '"' | '\'' | '(' | '[')
            );
        if !preceded_by_boundary {
            out.push_str(&input[cursor..after_marker]);
            cursor = after_marker;
            continue;
        }
        let rest = &input[after_marker..];
        let seg_len = rest
            .find(|c: char| c == '\\' || c == '/' || c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(rest.len());
        let seg = &rest[..seg_len];
        if seg.is_empty() || seg == REDACTED_SERIAL || seg.eq_ignore_ascii_case("Public") {
            out.push_str(&input[cursor..after_marker + seg_len]);
            cursor = after_marker + seg_len;
        } else {
            out.push_str(&input[cursor..after_marker]);
            out.push_str(REDACTED_SERIAL);
            cursor = after_marker + seg_len;
        }
    }
    out.push_str(&input[cursor..]);
    out
}

static CRASH_LOG_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Writes a PII-safe, timestamped `OmenMon-crash-YYYYMMDD-HHMMSS.log` crash report
/// (rotated to at most [`CRASH_LOG_MAX_FILES`] = 10 files) and returns the written path.
///
/// Designed to be safely callable from a `std::panic::set_hook` handler (never panics).
/// Attempts the executable directory first, falling back to `%LOCALAPPDATA%\OmenMon\logs`
/// and finally `%TEMP%`.
pub fn write_crash_log(context: &str, details: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(3);
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        candidates.push(parent.to_path_buf());
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
        && !local_app_data.trim().is_empty()
    {
        candidates.push(PathBuf::from(local_app_data).join("OmenMon").join("logs"));
    }
    candidates.push(std::env::temp_dir());

    for dir in candidates {
        if let Some(path) = write_crash_log_in_dir(&dir, context, details, CRASH_LOG_MAX_FILES) {
            return Some(path);
        }
    }
    None
}

/// Deterministic directory-scoped crash-log writer + rotator (used by [`write_crash_log`] and tests).
pub fn write_crash_log_in_dir(
    dir: &Path,
    context: &str,
    details: &str,
    max_files: usize,
) -> Option<PathBuf> {
    if std::fs::create_dir_all(dir).is_err() {
        return None;
    }

    let st = local_system_time();
    let ts_stem = format!(
        "OmenMon-crash-{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );

    let mut path = dir.join(format!("{}.log", ts_stem));
    if path.exists() {
        let seq = CRASH_LOG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        path = dir.join(format!("{}-{:03}.log", ts_stem, seq));
    }

    let safe_context = redact_user_paths(context);
    let safe_details = redact_user_paths(details);
    let body = format!(
        "OmenMon Crash Report\r\n\
         Timestamp: {:04}-{:02}-{:02} {:02}:{:02}:{:02}\r\n\
         Version: v{}\r\n\
         Arch: {} ({})\r\n\
         Context: {}\r\n\
         ---\r\n\
         {}\r\n",
        st.wYear,
        st.wMonth,
        st.wDay,
        st.wHour,
        st.wMinute,
        st.wSecond,
        crate::version(),
        std::env::consts::ARCH,
        std::env::consts::OS,
        safe_context,
        safe_details
    );

    if crate::config::atomic_write_file(&path, body.as_bytes()).is_err() {
        std::fs::write(&path, body.as_bytes()).ok()?;
    }

    rotate_crash_logs(dir, max_files.max(1));
    Some(path)
}

fn rotate_crash_logs(dir: &Path, max_files: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            if name.starts_with("OmenMon-crash-") && name.ends_with(".log") {
                Some((name, entry.path()))
            } else {
                None
            }
        })
        .collect();

    if logs.len() <= max_files {
        return;
    }

    // Filenames are ISO-like `OmenMon-crash-YYYYMMDD-HHMMSS[-NNN].log`, so lexicographical
    // sorting orders oldest -> newest reliably.
    logs.sort_by(|a, b| a.0.cmp(&b.0));
    let remove_count = logs.len().saturating_sub(max_files);
    for (_, old_path) in logs.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(old_path);
    }
}

/// Returns the default diagnostic filename: `OmenMon-Diag-YYYYMMDD-HHMMSS.md`.
pub fn default_diag_filename() -> String {
    let st = local_system_time();
    format_diag_filename(
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond,
    )
}

/// Formats a diagnostic filename from explicit date/time fields (`OmenMon-Diag-YYYYMMDD-HHMMSS.md`).
pub fn format_diag_filename(
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
) -> String {
    format!(
        "OmenMon-Diag-{:04}{:02}{:02}-{:02}{:02}{:02}.md",
        year, month, day, hour, minute, second
    )
}

/// Returns the default hardware probe filename: `OmenMon-Probe-YYYYMMDD.md`.
pub fn default_probe_filename() -> String {
    let st = local_system_time();
    format!(
        "OmenMon-Probe-{:04}{:02}{:02}.md",
        st.wYear, st.wMonth, st.wDay
    )
}

/// Formats a raw PawnIO `u32` version word (major.minor.patch or hex).
pub fn format_pawnio_version(version: u32) -> String {
    let major = (version >> 16) & 0xFFFF;
    let minor = (version >> 8) & 0xFF;
    let patch = version & 0xFF;
    format!("{}.{}.{} (0x{:08X})", major, minor, patch, version)
}

/// Safely attempts to query `PawnIoDriver::pawnio_version()`. Returns `None` if PawnIO is
/// unavailable or the process is not elevated.
pub fn query_pawnio_version() -> Option<u32> {
    PawnIoDriver::open()
        .ok()
        .and_then(|drv| drv.pawnio_version().ok())
}

/// Reads the Windows HVCI (Memory Integrity) registry toggle (read-only HKLM query).
pub fn detect_hvci_enabled() -> Option<bool> {
    const SUBKEY: &str =
        r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity";
    let subkey: Vec<u16> = SUBKEY.encode_utf16().chain(std::iter::once(0)).collect();
    let value_name: Vec<u16> = "Enabled".encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let mut val: u32 = 0;
        let mut val_size = std::mem::size_of::<u32>() as u32;
        let mut val_type = REG_DWORD;
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut val_type),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut val_size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() && val_type == REG_DWORD && val_size == 4 {
            Some(val != 0)
        } else {
            None
        }
    }
}

/// Formats an EC trace slice into a chronological Markdown table (mirroring `EcTrace::format_markdown`).
pub fn format_ec_trace_markdown(entries: &[EcTraceEntry], max_entries: usize) -> String {
    if entries.is_empty() || max_entries == 0 {
        return "No EC trace entries recorded.".to_string();
    }
    let start = entries.len().saturating_sub(max_entries);
    let slice = &entries[start..];
    let newest_ts = slice.last().map(|e| e.timestamp_ms).unwrap_or(0) as i64;

    let mut out = String::from("```text\n   Δms  Op     Reg   Val\n");
    for entry in slice {
        let delta = (entry.timestamp_ms as i64) - newest_ts;
        let op_str = match entry.op {
            EcTraceOp::Read => "READ ",
            EcTraceOp::Write => "WRITE",
        };
        let _ = writeln!(
            out,
            "{:>6}  {}  0x{:02X}  0x{:02X}",
            delta, op_str, entry.register, entry.value
        );
    }
    out.push_str("```");
    out
}

fn build_hvci_pawnio_hint(
    ec_available: bool,
    hvci_enabled: Option<bool>,
    pawnio_version: Option<u32>,
) -> String {
    match (ec_available, hvci_enabled, pawnio_version) {
        (true, Some(true), Some(ver)) => format!(
            "PawnIO {} active with HVCI (Memory Integrity) enabled.",
            format_pawnio_version(ver)
        ),
        (true, Some(true), None) => {
            "EC interface active with HVCI (Memory Integrity) enabled (PawnIO is HVCI-compatible)."
                .to_string()
        }
        (true, _, Some(ver)) => format!("PawnIO {} active.", format_pawnio_version(ver)),
        (true, _, None) => "EC interface active.".to_string(),
        (false, Some(true), _) => "EC unavailable while HVCI (Memory Integrity) is enabled — install the signed PawnIO driver (https://pawnio.eu/) and run as Administrator.".to_string(),
        (false, _, _) => "EC unavailable — ensure PawnIO (PawnIOLib.dll + signed PawnIO driver) is installed and OmenMon is running elevated.".to_string(),
    }
}

fn build_bios_probe(bios: Option<&dyn BiosClient>) -> BiosProbeReport {
    let Some(bios) = bios else {
        return BiosProbeReport::default();
    };
    let mut report = BiosProbeReport {
        available: true,
        board_id: Some(bios.board_id().to_string()),
        last_warning: bios.last_warning(),
        ..Default::default()
    };

    match bios.get_born_date() {
        Ok(v) => report.born_date = Some(v),
        Err(e) => report.errors.push(format!("GetBornDate: {}", e)),
    }
    match bios.get_kbd_type() {
        Ok(v) => report.kbd_type = Some(v),
        Err(e) => report.errors.push(format!("GetKbdType: {}", e)),
    }
    match bios.has_backlight() {
        Ok(v) => report.has_backlight = Some(v),
        Err(e) => report.errors.push(format!("HasBacklight: {}", e)),
    }
    match bios.get_adapter() {
        Ok(v) => report.adapter = Some(v),
        Err(e) => report.errors.push(format!("GetAdapter: {}", e)),
    }
    match bios.get_gpu_mode() {
        Ok(v) => report.gpu_mode = Some(v),
        Err(e) => report.errors.push(format!("GetGpuMode: {}", e)),
    }
    match bios.get_gpu_power() {
        Ok(v) => report.gpu_power = Some(v),
        Err(e) => report.errors.push(format!("GetGpuPower: {}", e)),
    }
    match bios.get_fan_count() {
        Ok(v) => report.fan_count = Some(v),
        Err(e) => report.errors.push(format!("GetFanCount: {}", e)),
    }
    match bios.get_fan_type() {
        Ok(v) => report.fan_type = Some(v),
        Err(e) => report.errors.push(format!("GetFanType: {}", e)),
    }
    match bios.get_fan_level() {
        Ok(v) => report.fan_level = Some(v),
        Err(e) => report.errors.push(format!("GetFanLevel: {}", e)),
    }
    match bios.get_temperature() {
        Ok(v) => report.temperature = Some(v),
        Err(e) => report.errors.push(format!("GetTemperature: {}", e)),
    }
    match bios.get_max_fan() {
        Ok(v) => report.max_fan = Some(v),
        Err(e) => report.errors.push(format!("GetMaxFan: {}", e)),
    }
    match bios.get_throttling() {
        Ok(v) => report.throttling = Some(v),
        Err(e) => report.errors.push(format!("GetThrottling: {}", e)),
    }
    match bios.get_system_data() {
        Ok(v) => report.system_data = Some(v),
        Err(e) => report.errors.push(format!("GetSystem: {}", e)),
    }
    match bios.has_overclock() {
        Ok(v) => report.has_overclock = Some(v),
        Err(e) => report.errors.push(format!("HasOverclock: {}", e)),
    }
    match bios.has_memory_overclock() {
        Ok(v) => report.has_memory_overclock = Some(v),
        Err(e) => report.errors.push(format!("HasMemoryOverclock: {}", e)),
    }
    match bios.has_undervolt_bios() {
        Ok(v) => report.has_undervolt_bios = Some(v),
        Err(e) => report.errors.push(format!("HasUndervoltBios: {}", e)),
    }

    report
}

fn build_ec_probe(ec: Option<&dyn EcIo>, opts: &ProbeOptions, clock: &dyn Clock) -> EcProbeReport {
    let Some(ec) = ec else {
        return EcProbeReport::default();
    };

    let lock_timeout_count = ec.lock_timeout_count();
    let in_resume_grace = ec.is_in_resume_grace();

    let snap1 = match ec.dump() {
        Ok(d) => d,
        Err(e) => {
            return EcProbeReport {
                available: false,
                lock_timeout_count,
                in_resume_grace,
                error: Some(e.to_string()),
                ..Default::default()
            };
        }
    };

    let decoded = decode_well_known_registers(&snap1);

    let mut snapshot_2 = None;
    let mut diff = Vec::new();
    let mut diff_duration_ms = None;

    if opts.include_ec_diff {
        if opts.ec_diff_duration_ms > 0 {
            clock.sleep(Duration::from_millis(opts.ec_diff_duration_ms));
        }
        diff_duration_ms = Some(opts.ec_diff_duration_ms);
        if let Ok(snap2) = ec.dump() {
            for r in 0..256usize {
                if snap1[r] != snap2[r] {
                    diff.push(EcDiffEntry {
                        register: r as u8,
                        register_hex: format!("0x{:02X}", r),
                        name: well_known_register_name(r as u8).to_string(),
                        before: snap1[r],
                        after: snap2[r],
                    });
                }
            }
            snapshot_2 = Some(snap2.to_vec());
        }
    }

    EcProbeReport {
        available: true,
        snapshot_1: Some(snap1.to_vec()),
        decoded,
        snapshot_2,
        diff,
        diff_duration_ms,
        lock_timeout_count: ec.lock_timeout_count(),
        in_resume_grace: ec.is_in_resume_grace(),
        error: None,
    }
}

fn build_autocal_status(
    product_id: &str,
    cfg: &AppConfig,
    platform: Option<&Platform>,
    autocal_path: Option<&Path>,
    include_serial: bool,
) -> AutoCalStatusReport {
    let sidecar_exists = autocal_path.map(|p| p.exists()).unwrap_or(false);
    let sidecar_contents = if sidecar_exists {
        autocal_path.and_then(|p| std::fs::read_to_string(p).ok())
    } else {
        None
    };

    let mut store = AutoCalStore::new();
    if let Some(path) = autocal_path
        && path.exists()
    {
        // Parse read-only without auto-deleting during diagnostics!
        if let Some(ref xml) = sidecar_contents
            && let Ok(parsed) = crate::hw::autocal::parse_autocal_xml(xml)
        {
            store.cpu = parsed.cpu;
            store.gpu = parsed.gpu;
        }
    }
    store.prime(product_id);

    let resolved_fan_rpm_sources = platform.map(|p| p.fan_rpm_sources).or_else(|| {
        let preset = cfg.get_preset_for_product(product_id);
        Some(store.resolve_rpm_sources(&preset))
    });

    AutoCalStatusReport {
        sidecar_path: autocal_path.map(|p| format_sidecar_path(p, include_serial)),
        sidecar_exists,
        sidecar_contents,
        known_board_match: find_known_board(product_id).is_some(),
        cpu_override: store.cpu,
        gpu_override: store.gpu,
        resolved_fan_rpm_sources,
    }
}

fn decode_well_known_registers(d: &[u8; 256]) -> Vec<EcDecodedRegister> {
    let byte_row = |reg: u8, name: &str, interp: String| EcDecodedRegister {
        register: format!("0x{:02X}", reg),
        name: name.to_string(),
        raw: format!("0x{:02X}", d[reg as usize]),
        interpretation: interp,
    };
    let word_row = |reg: u8, name: &str, interp: String| {
        let lo = d[reg as usize];
        let hi = d[reg.wrapping_add(1) as usize];
        EcDecodedRegister {
            register: format!("0x{:02X}/0x{:02X}", reg, reg.wrapping_add(1)),
            name: name.to_string(),
            raw: format!("0x{:02X}{:02X}", hi, lo),
            interpretation: interp,
        }
    };

    let rpm1 = u16::from_le_bytes([d[0xB0], d[0xB1]]);
    let rpm3 = u16::from_le_bytes([d[0xB2], d[0xB3]]);

    vec![
        byte_row(0x2C, "XSS1", format!("{} % commanded (L fan)", d[0x2C])),
        byte_row(0x2D, "XSS2", format!("{} % commanded (R fan)", d[0x2D])),
        byte_row(0x2E, "XGS1", format!("{} % reported (L fan)", d[0x2E])),
        byte_row(0x2F, "XGS2", format!("{} % reported (R fan)", d[0x2F])),
        byte_row(
            0x34,
            "SRP1",
            format!("{} rpm set-point (L fan)", u32::from(d[0x34]) * 100),
        ),
        byte_row(
            0x35,
            "SRP2",
            format!("{} rpm set-point (R fan)", u32::from(d[0x35]) * 100),
        ),
        byte_row(0x57, "CPUT", format!("{} °C CPU", d[0x57])),
        byte_row(
            0x62,
            "OMCC",
            if d[0x62] == 0 {
                "BIOS fan control".to_string()
            } else {
                format!("manual fan control (0x{:02X})", d[0x62])
            },
        ),
        byte_row(0x63, "XFCD", format!("{} s manual-mode countdown", d[0x63])),
        byte_row(
            0x95,
            "HPCM",
            format!("performance mode raw 0x{:02X}", d[0x95]),
        ),
        byte_row(0x96, "XBCH", format!("{} % battery charge", d[0x96])),
        word_row(
            0xB0,
            "RPM1/RPM2",
            format!("{} rpm (L fan, legacy LE16)", rpm1),
        ),
        word_row(
            0xB2,
            "RPM3/RPM4",
            format!("{} rpm (R fan, legacy LE16)", rpm3),
        ),
        byte_row(
            0xB7,
            "GPTM",
            if d[0xB7] == 0xFF {
                "0xFF — GPU sensor parked (dGPU asleep)".to_string()
            } else {
                format!("{} °C GPU", d[0xB7])
            },
        ),
        byte_row(
            0xEC,
            "FFFF",
            if d[0xEC] == 0 {
                "max-fan off".to_string()
            } else {
                format!("max-fan flag 0x{:02X}", d[0xEC])
            },
        ),
        byte_row(0xF4, "SFAN", format!("fan toggle 0x{:02X}", d[0xF4])),
    ]
}

fn well_known_register_name(reg: u8) -> &'static str {
    match reg {
        0x2C => "XSS1",
        0x2D => "XSS2",
        0x2E => "XGS1",
        0x2F => "XGS2",
        0x34 => "SRP1",
        0x35 => "SRP2",
        0x47 => "TNT2",
        0x48 => "TNT3",
        0x49 => "TNT4",
        0x4B => "TNT5",
        0x57 => "CPUT",
        0x58 => "RTMP",
        0x59 => "TMP1",
        0x62 => "OMCC",
        0x63 => "XFCD",
        0x95 => "HPCM",
        0x96 => "XBCH",
        0xB0 => "RPM1",
        0xB1 => "RPM2",
        0xB2 => "RPM3",
        0xB3 => "RPM4",
        0xB7 => "GPTM",
        0xEC => "FFFF",
        0xF4 => "SFAN",
        _ => "—",
    }
}

fn fan_type_name(nibble: u8) -> &'static str {
    match nibble {
        x if x == FanType::Unsupported as u8 => "Unsupported",
        x if x == FanType::Cpu as u8 => "Cpu",
        x if x == FanType::Gpu as u8 => "Gpu",
        x if x == FanType::Exhaust as u8 => "Exhaust",
        x if x == FanType::Pump as u8 => "Pump",
        x if x == FanType::Intake as u8 => "Intake",
        _ => "Unknown",
    }
}

fn write_ec_grid(md: &mut String, data: &[u8]) {
    let _ = writeln!(md, "```");
    let _ = writeln!(md, "0x _0 _1 _2 _3 _4 _5 _6 _7 _8 _9 _a _b _c _d _e _f");
    for row in 0..16usize {
        let _ = write!(md, "{:x}_ ", row);
        for col in 0..16usize {
            let val = data.get(row * 16 + col).copied().unwrap_or(0);
            let _ = write!(md, "{:02X}", val);
            if col < 15 {
                md.push(' ');
            }
        }
        md.push('\n');
    }
    let _ = writeln!(md, "```");
}

fn local_system_time() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

fn current_timestamp_string() -> String {
    let st = local_system_time();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{BiosResult, EcResult, Result};
    use crate::hw::bios_types::*;
    use crate::hw::preset::RpmEncoding;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;
    use tempfile::TempDir;

    struct FakeClock {
        sleeps: Mutex<Vec<Duration>>,
    }

    impl FakeClock {
        fn new() -> Self {
            Self {
                sleeps: Mutex::new(Vec::new()),
            }
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn sleep(&self, dur: Duration) {
            self.sleeps.lock().unwrap().push(dur);
        }
    }

    struct MockWmi {
        serial: String,
        product: String,
    }

    impl WmiSysInfo for MockWmi {
        fn get_baseboard(&self) -> Result<BaseboardInfo> {
            Ok(BaseboardInfo {
                manufacturer: "HP".into(),
                product: self.product.clone(),
                serial_number: self.serial.clone(),
                version: "1.0".into(),
            })
        }
        fn get_system_info(&self) -> Result<SystemMetaInfo> {
            Ok(SystemMetaInfo {
                bios_version: "F.14".into(),
                bios_manufacturer: "AMI".into(),
                bios_release_date: "20250201".into(),
                os_caption: "Windows 11 Pro".into(),
                os_version: "10.0.26100".into(),
                os_build: "26100".into(),
                os_architecture: "64-bit".into(),
                system_manufacturer: "HP".into(),
                system_model: "OMEN 16".into(),
                system_sku: "9X123EA".into(),
            })
        }
    }

    struct MockBios {
        board_id: String,
        warning: Option<String>,
    }

    impl BiosClient for MockBios {
        fn board_id(&self) -> &str {
            &self.board_id
        }
        fn send_raw(
            &self,
            _cmd: u32,
            _cmd_type: u32,
            _input: &[u8],
            _out_size: usize,
        ) -> BiosResult<Vec<u8>> {
            Ok(vec![])
        }
        fn last_warning(&self) -> Option<String> {
            self.warning.clone()
        }
        fn get_temperature(&self) -> BiosResult<u8> {
            Ok(62)
        }
        fn get_fan_count(&self) -> BiosResult<u8> {
            Ok(2)
        }
        fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
            Ok((28, 30))
        }
        fn set_fan_level(&self, _fan1: u8, _fan2: u8) -> BiosResult<()> {
            Ok(())
        }
        fn set_fan_mode(&self, _mode: FanMode) -> BiosResult<()> {
            Ok(())
        }
        fn get_max_fan(&self) -> BiosResult<bool> {
            Ok(false)
        }
        fn set_max_fan(&self, _enable: bool) -> BiosResult<()> {
            Ok(())
        }
        fn get_fan_table(&self) -> BiosResult<FanTable> {
            Ok(FanTable::default())
        }
        fn set_fan_table(&self, _table: &FanTable) -> BiosResult<()> {
            Ok(())
        }
        fn get_fan_type(&self) -> BiosResult<u8> {
            Ok(0x21)
        }
        fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
            Ok(GpuPowerData::from_level(GpuPowerLevel::Maximum))
        }
        fn set_gpu_power(&self, _power: &GpuPowerData) -> BiosResult<()> {
            Ok(())
        }
        fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
            Ok(GpuMode::Hybrid)
        }
        fn set_gpu_mode(&self, _mode: GpuMode) -> BiosResult<()> {
            Ok(())
        }
        fn get_system_data(&self) -> BiosResult<SystemData> {
            Ok(SystemData {
                thermal_policy: 1,
                default_cpu_power_limit4: 115,
                gpu_mode_switch: 0x04,
                ..Default::default()
            })
        }
        fn get_adapter(&self) -> BiosResult<AdapterStatus> {
            Ok(AdapterStatus::MeetsRequirement)
        }
        fn get_born_date(&self) -> BiosResult<String> {
            Ok("20250115".into())
        }
        fn get_kbd_type(&self) -> BiosResult<KbdType> {
            Ok(KbdType::WithNumPad)
        }
        fn has_backlight(&self) -> BiosResult<bool> {
            Ok(true)
        }
        fn get_backlight(&self) -> BiosResult<Backlight> {
            Ok(Backlight::On)
        }
        fn set_backlight(&self, _val: Backlight) -> BiosResult<()> {
            Ok(())
        }
        fn has_kbd_color_support(&self) -> BiosResult<bool> {
            Ok(true)
        }
        fn get_color_table(&self) -> BiosResult<ColorTable> {
            Ok(ColorTable::default())
        }
        fn set_color_table(&self, _table: &ColorTable) -> BiosResult<()> {
            Ok(())
        }
        fn get_anim_table(&self) -> BiosResult<AnimTable> {
            Ok(AnimTable::default())
        }
        fn set_anim_table(&self, _table: &AnimTable) -> BiosResult<()> {
            Ok(())
        }
        fn set_cpu_power(&self, _power: &CpuPowerData) -> BiosResult<()> {
            Ok(())
        }
        fn has_overclock(&self) -> BiosResult<u8> {
            Ok(1)
        }
        fn has_memory_overclock(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn set_memory_xmp(&self, _enable: bool) -> BiosResult<()> {
            Ok(())
        }
        fn has_undervolt_bios(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn get_throttling(&self) -> BiosResult<Throttling> {
            Ok(Throttling::Default)
        }
        fn set_idle(&self, _on: bool) -> BiosResult<()> {
            Ok(())
        }
    }

    struct MockEcSequence {
        dumps: Vec<[u8; 256]>,
        dump_idx: AtomicUsize,
        trace: Vec<EcTraceEntry>,
        lock_timeouts: u64,
    }

    impl EcIo for MockEcSequence {
        fn read_byte(&self, reg: u8) -> EcResult<u8> {
            Ok(self.dumps[0][reg as usize])
        }
        fn read_word(&self, reg: u8) -> EcResult<u16> {
            let d = &self.dumps[0];
            Ok(u16::from_le_bytes([
                d[reg as usize],
                d[reg.wrapping_add(1) as usize],
            ]))
        }
        fn write_byte(&self, _reg: u8, _val: u8) -> EcResult<()> {
            Ok(())
        }
        fn write_word(&self, _reg: u8, _val: u16) -> EcResult<()> {
            Ok(())
        }
        fn dump(&self) -> EcResult<[u8; 256]> {
            let idx = self.dump_idx.fetch_add(1, Ordering::SeqCst);
            Ok(self.dumps[idx.min(self.dumps.len() - 1)])
        }
        fn trace_snapshot(&self) -> Vec<EcTraceEntry> {
            self.trace.clone()
        }
        fn is_in_resume_grace(&self) -> bool {
            false
        }
        fn notify_resume(&self, _secs: u64) {}
        fn lock_timeout_count(&self) -> u64 {
            self.lock_timeouts
        }
    }

    #[test]
    fn test_probe_redacts_serial_by_default_and_includes_when_opted_in() {
        let wmi = MockWmi {
            serial: "SECRET-SERIAL-9999".into(),
            product: "8BCD".into(),
        };
        let cfg = AppConfig::default();
        let clock = FakeClock::new();

        // Default ProbeOptions: include_serial == false -> MUST redact
        let report_default = ProbeReport::build_with_env(
            None,
            None,
            Some(&wmi),
            None,
            &cfg,
            ProbeOptions::default(),
            None,
            &clock,
        );
        let bb = report_default.baseboard.as_ref().expect("baseboard");
        assert_eq!(bb.serial_number, REDACTED_SERIAL);
        assert!(bb.serial_redacted);
        let md = report_default.to_markdown();
        assert!(md.contains("[REDACTED]"));
        assert!(!md.contains("SECRET-SERIAL-9999"));

        // Explicit opt-in: include_serial == true
        let opts_with_serial = ProbeOptions {
            include_serial: true,
            ..Default::default()
        };
        let report_serial = ProbeReport::build_with_env(
            None,
            None,
            Some(&wmi),
            None,
            &cfg,
            opts_with_serial,
            None,
            &clock,
        );
        let bb2 = report_serial.baseboard.as_ref().expect("baseboard");
        assert_eq!(bb2.serial_number, "SECRET-SERIAL-9999");
        assert!(!bb2.serial_redacted);
        assert!(report_serial.to_markdown().contains("SECRET-SERIAL-9999"));
    }

    #[test]
    fn test_probe_ec_5s_diff_uses_clock_and_reports_changed_registers() {
        let mut snap1 = [0u8; 256];
        snap1[0x57] = 52; // CPUT
        snap1[0x34] = 20; // SRP1
        snap1[0xB0] = 0x58; // 2400 RPM
        snap1[0xB1] = 0x09;

        let mut snap2 = snap1;
        snap2[0x57] = 58; // CPUT changed
        snap2[0xB0] = 0xB8; // 2500 RPM (0x09C4 -> low changed)
        snap2[0xB7] = 61; // GPTM woke up

        let ec = MockEcSequence {
            dumps: vec![snap1, snap2],
            dump_idx: AtomicUsize::new(0),
            trace: Vec::new(),
            lock_timeouts: 2,
        };
        let clock = FakeClock::new();
        let cfg = AppConfig::default();

        let opts = ProbeOptions {
            include_serial: false,
            include_ec_diff: true,
            ec_diff_duration_ms: 5_000,
        };
        let report =
            ProbeReport::build_with_env(None, Some(&ec), None, None, &cfg, opts, None, &clock);

        assert!(report.ec.available);
        assert_eq!(
            *clock.sleeps.lock().unwrap(),
            vec![Duration::from_millis(5_000)]
        );
        assert_eq!(report.ec.diff.len(), 3);
        assert!(
            report
                .ec
                .diff
                .iter()
                .any(|d| d.register == 0x57 && d.name == "CPUT" && d.before == 52 && d.after == 58)
        );
        assert!(
            report
                .ec
                .diff
                .iter()
                .any(|d| d.register == 0xB7 && d.name == "GPTM" && d.before == 0 && d.after == 61)
        );

        let md = report.to_markdown();
        assert!(md.contains("EC Registers — Snapshot 1"));
        assert!(md.contains("EC Registers — Snapshot 2"));
        assert!(md.contains("EC Registers — Delta"));
        assert!(md.contains("`0x57`"));
    }

    #[test]
    fn test_diag_report_bundles_all_sections_and_serializes() {
        let dir = TempDir::new().unwrap();
        let ac_path = dir.path().join(AUTOCAL_FILENAME);
        let mut store = AutoCalStore::new();
        store.cpu = Some(crate::hw::autocal::FanOverride::new(
            0xB0,
            RpmEncoding::LittleEndian16,
            0,
        ));
        store.gpu = Some(crate::hw::autocal::FanOverride::new(
            0xB2,
            RpmEncoding::LittleEndian16,
            0,
        ));
        store.save_to_path(&ac_path, "8BCD").unwrap();

        let mut snap = [0u8; 256];
        snap[0x57] = 55;
        snap[0x34] = 24;
        snap[0x95] = 49; // Performance
        snap[0xB0] = 0x60;
        snap[0xB1] = 0x09; // 2400 RPM
        snap[0xB2] = 0xC4;
        snap[0xB3] = 0x09; // 2500 RPM

        let ec = Arc::new(MockEcSequence {
            dumps: vec![snap],
            dump_idx: AtomicUsize::new(0),
            trace: vec![
                EcTraceEntry {
                    timestamp_ms: 1000,
                    register: 0x57,
                    value: 55,
                    op: EcTraceOp::Read,
                },
                EcTraceEntry {
                    timestamp_ms: 1050,
                    register: 0x62,
                    value: 0x06,
                    op: EcTraceOp::Write,
                },
            ],
            lock_timeouts: 3,
        });
        let bios = Arc::new(MockBios {
            board_id: "8BCD".into(),
            warning: Some("SetMaxFan readback remained false".into()),
        });
        let wmi = MockWmi {
            serial: "PRIVATE-SN-12345".into(),
            product: "8BCD".into(),
        };
        let cfg = AppConfig::default();
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            Some(&ac_path),
        );
        let clock = FakeClock::new();

        let diag = DiagReport::build_with_env(
            Some(bios.as_ref()),
            Some(ec.as_ref()),
            Some(&wmi),
            Some(&plat),
            &cfg,
            ProbeOptions::default(),
            DiagEnvOptions {
                pawnio_version: Some(0x0002_0103),
                hvci_enabled: Some(true),
                autocal_path: Some(ac_path),
                max_trace_entries: 64,
            },
            &clock,
        );

        assert_eq!(diag.driver_status.lock_timeout_count, 3);
        assert_eq!(
            diag.driver_status.pawnio_version_formatted.as_deref(),
            Some("2.1.3 (0x00020103)")
        );
        assert_eq!(diag.driver_status.hvci_enabled, Some(true));
        assert!(diag.driver_status.hvci_hint.contains("HVCI"));
        assert_eq!(
            diag.bios_last_warning.as_deref(),
            Some("SetMaxFan readback remained false")
        );
        assert!(diag.autocal.sidecar_exists);
        assert!(diag.autocal.known_board_match);
        assert_eq!(diag.ec_trace.len(), 2);
        assert_eq!(
            diag.probe.baseboard.as_ref().unwrap().serial_number,
            REDACTED_SERIAL
        );

        let md = diag.to_markdown();
        assert!(md.contains("# OmenMon-Reborn Diagnostic Report"));
        assert!(md.contains("2.1.3 (0x00020103)"));
        assert!(md.contains("EC lock timeouts this session:** `3`"));
        assert!(md.contains("SetMaxFan readback remained false"));
        assert!(md.contains("OmenMon-AutoCal.xml"));
        assert!(md.contains("0x57"));
        assert!(md.contains("0x62"));
        assert!(md.contains("[REDACTED]"));
        assert!(!md.contains("PRIVATE-SN-12345"));

        // Verify serde::Serialize works cleanly (using toml, which is already in omenmon-core!)
        let _serialized_probe = toml::to_string(&diag.probe).expect("ProbeReport must serialize");
    }

    #[test]
    fn test_default_diag_filename_format() {
        assert_eq!(
            format_diag_filename(2026, 4, 9, 7, 5, 3),
            "OmenMon-Diag-20260409-070503.md"
        );
        let live_name = default_diag_filename();
        assert!(live_name.starts_with("OmenMon-Diag-"));
        assert!(live_name.ends_with(".md"));
        assert_eq!(live_name.len(), "OmenMon-Diag-YYYYMMDD-HHMMSS.md".len());
    }

    #[test]
    fn test_diag_and_probe_graceful_when_hal_none_and_autodetector_for_unknown_board() {
        let cfg = AppConfig::default();
        let clock = FakeClock::new();

        // All HAL interfaces None must never panic and still render HVCI/PawnIO hint.
        let diag_none = DiagReport::build_with_env(
            None,
            None,
            None,
            None,
            &cfg,
            ProbeOptions::default(),
            DiagEnvOptions {
                pawnio_version: None,
                hvci_enabled: Some(true),
                autocal_path: None,
                max_trace_entries: 32,
            },
            &clock,
        );
        assert!(!diag_none.driver_status.ec_available);
        assert!(diag_none.driver_status.hvci_hint.contains("PawnIO"));
        let md_none = diag_none.to_markdown();
        assert!(md_none.contains("No EC trace entries recorded."));

        // Unknown board with 2023+ EC layout triggers AutoDetector summary in ProbeReport
        let mut snap_2023 = [0u8; 256];
        snap_2023[0x57] = 0xFF;
        snap_2023[0x11] = 24;
        let ec = MockEcSequence {
            dumps: vec![snap_2023],
            dump_idx: AtomicUsize::new(0),
            trace: Vec::new(),
            lock_timeouts: 0,
        };
        let wmi = MockWmi {
            serial: String::new(), // even empty raw serial is redacted to "[REDACTED]" when include_serial == false
            product: "9ZZZ".into(),
        };
        let probe = ProbeReport::build_with_env(
            None,
            Some(&ec),
            Some(&wmi),
            None,
            &cfg,
            ProbeOptions::default(),
            None,
            &clock,
        );
        assert!(!probe.preset_resolution.in_xml_db);
        assert!(
            probe
                .preset_resolution
                .auto_detected_layout
                .as_deref()
                .unwrap_or("")
                .contains("2023+")
        );
        assert_eq!(probe.preset_resolution.preset.fan_level_reg0, 0x11);
        assert_eq!(
            probe.baseboard.as_ref().unwrap().serial_number,
            REDACTED_SERIAL
        );
    }

    #[test]
    fn test_autocal_sidecar_path_redacted_unless_include_serial() {
        let fake_path = PathBuf::from(r"C:\Users\alice\Desktop\OmenMon\OmenMon-AutoCal.xml");
        let cfg = AppConfig::default();
        let clock = FakeClock::new();

        // Default (include_serial == false) must redact directory / username to filename only.
        let diag_default = DiagReport::build_with_env(
            None,
            None,
            None,
            None,
            &cfg,
            ProbeOptions::default(),
            DiagEnvOptions {
                autocal_path: Some(fake_path.clone()),
                ..Default::default()
            },
            &clock,
        );
        assert_eq!(
            diag_default
                .probe
                .preset_resolution
                .autocal_sidecar_path
                .as_deref(),
            Some("OmenMon-AutoCal.xml")
        );
        assert_eq!(
            diag_default.autocal.sidecar_path.as_deref(),
            Some("OmenMon-AutoCal.xml")
        );
        let serialized_default = toml::to_string(&diag_default.probe).unwrap();
        assert!(!serialized_default.contains("alice"));
        let serialized_ac = toml::to_string(&diag_default.autocal).unwrap();
        assert!(!serialized_ac.contains("alice"));

        // Opt-in (include_serial == true) includes full path.
        let diag_full = DiagReport::build_with_env(
            None,
            None,
            None,
            None,
            &cfg,
            ProbeOptions {
                include_serial: true,
                ..Default::default()
            },
            DiagEnvOptions {
                autocal_path: Some(fake_path.clone()),
                ..Default::default()
            },
            &clock,
        );
        assert_eq!(
            diag_full
                .probe
                .preset_resolution
                .autocal_sidecar_path
                .as_deref(),
            Some(r"C:\Users\alice\Desktop\OmenMon\OmenMon-AutoCal.xml")
        );
        assert_eq!(
            diag_full.autocal.sidecar_path.as_deref(),
            Some(r"C:\Users\alice\Desktop\OmenMon\OmenMon-AutoCal.xml")
        );
    }

    #[test]
    fn test_crash_log_redacts_user_paths_and_rotates_to_max_files() {
        let dir = TempDir::new().unwrap();

        // Pre-seed 12 older crash logs to test rotation down to 10.
        for i in 0..12u32 {
            let name = format!("OmenMon-crash-20250101-0000{:02}.log", i);
            std::fs::write(dir.path().join(name), "old").unwrap();
        }

        let written = write_crash_log_in_dir(
            dir.path(),
            "gui-panic",
            r"panicked at C:\Users\alice\projects\omenmon\main.rs:42",
            CRASH_LOG_MAX_FILES,
        )
        .expect("write crash log");
        assert!(written.exists());
        let body = std::fs::read_to_string(&written).unwrap();
        assert!(body.contains("OmenMon Crash Report"));
        assert!(body.contains("Context: gui-panic"));
        assert!(body.contains(r"C:\Users\[REDACTED]\projects\omenmon\main.rs:42"));
        assert!(!body.contains("alice"));

        let remaining: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(remaining.len(), CRASH_LOG_MAX_FILES);
        assert!(
            !remaining.contains(&"OmenMon-crash-20250101-000000.log".to_string()),
            "Oldest crash log must be rotated out"
        );
    }

    #[test]
    fn test_diag_env_options_reuses_cached_ec_pawnio_version() {
        struct CachedVerEc;
        impl EcIo for CachedVerEc {
            fn read_byte(&self, _reg: u8) -> crate::error::EcResult<u8> {
                Ok(0)
            }
            fn read_word(&self, _reg: u8) -> crate::error::EcResult<u16> {
                Ok(0)
            }
            fn write_byte(&self, _reg: u8, _val: u8) -> crate::error::EcResult<()> {
                Ok(())
            }
            fn write_word(&self, _reg: u8, _val: u16) -> crate::error::EcResult<()> {
                Ok(())
            }
            fn dump(&self) -> crate::error::EcResult<[u8; 256]> {
                Ok([0u8; 256])
            }
            fn trace_snapshot(&self) -> Vec<EcTraceEntry> {
                Vec::new()
            }
            fn is_in_resume_grace(&self) -> bool {
                false
            }
            fn notify_resume(&self, _secs: u64) {}
            fn lock_timeout_count(&self) -> u64 {
                0
            }
            fn pawnio_version(&self) -> Option<u32> {
                Some(0x0002_0103)
            }
        }

        let ec = CachedVerEc;
        let opts = DiagEnvOptions::from_live_host_with_ec(Some(&ec));
        assert_eq!(opts.pawnio_version, Some(0x0002_0103));

        let opts_direct = DiagEnvOptions::from_live_host_with_pawnio(Some(0x0003_0000));
        assert_eq!(opts_direct.pawnio_version, Some(0x0003_0000));

        // Even when env_opts.pawnio_version is None, build_with_env falls back to ec.pawnio_version()
        let cfg = AppConfig::default();
        let clock = FakeClock::new();
        let report = DiagReport::build_with_env(
            None,
            Some(&ec),
            None,
            None,
            &cfg,
            ProbeOptions::default(),
            DiagEnvOptions::default(),
            &clock,
        );
        assert_eq!(report.driver_status.pawnio_version, Some(0x0002_0103));
        assert_eq!(
            report.driver_status.pawnio_version_formatted.as_deref(),
            Some("2.1.3 (0x00020103)")
        );
    }
}
