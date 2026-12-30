use crate::config::{
    AppConfig, SensorSource, TemperatureSensorConfig, default_temperature_sensors,
};
use crate::error::{BiosError, OmenError, Result};
use crate::hw::autocal::AutoCalStore;
use crate::hw::autodetector::AutoDetector;
use crate::hw::bios::BiosSession;
use crate::hw::bios_types::FanMode;
use crate::hw::ec::{EcTimingConfig, EmbeddedController};
use crate::hw::fan_curve::{LEVEL_MAX_DEFAULT, resolve_writable_ceiling};
use crate::hw::preset::{
    FanRpmSource, PlatformPreset, RpmEncoding, TempPolicy, has_max_fan_freeze, is_transcend_14,
};
use crate::hw::traits::{BiosClient, EcIo};
use crate::hw::wmi_info::WmiInfo;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

pub const DEFAULT_MAX_BELIEVABLE_TEMP: u8 = 99;
pub const DEFAULT_MAX_BELIEVABLE_RPM: u16 = 8_000;

pub struct Platform {
    pub bios: Option<Arc<dyn BiosClient>>,
    pub ec: Option<Arc<dyn EcIo>>,
    pub product_id: String,
    pub preset: PlatformPreset,
    pub fan_rpm_sources: [FanRpmSource; 2],
    pub sensors: Vec<TemperatureSensorConfig>,
    pub fan_level_use_ec: bool,
    pub fan_level_need_manual: bool,
    pub max_believable_temp: u8,
    pub max_believable_rpm: u16,
    bios_init_error: Option<String>,
    ec_init_error: Option<String>,
    last_cpu_temp: u8,
    last_gpu_temp: u8,
    last_max_temp: u8,
    gpu_temp_observed: bool,
}

impl Platform {
    pub fn new() -> Result<Self> {
        let cfg = AppConfig::load_or_default();
        let wmi_info = WmiInfo::connect().ok();
        let product_id = wmi_info
            .and_then(|w| w.get_baseboard().ok())
            .map(|b| b.product)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "?".into());

        let (bios, bios_init_error) = match BiosSession::connect_with_board_id(&product_id) {
            Ok(b) => (Some(Arc::new(b) as Arc<dyn BiosClient>), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let timing = EcTimingConfig::from_app_config(&cfg);
        let (ec, ec_init_error) = match EmbeddedController::open_with_timing(timing) {
            Ok(e) => (Some(Arc::new(e) as Arc<dyn EcIo>), None),
            Err(e) => (None, Some(e.to_string())),
        };

        let autocal_path = AutoCalStore::default_sidecar_path();
        let mut platform =
            Self::from_config_and_interfaces(product_id, &cfg, bios, ec, autocal_path.as_deref());
        platform.bios_init_error = bios_init_error;
        platform.ec_init_error = ec_init_error;
        Ok(platform)
    }

    /// Deterministic constructor resolving model DB -> read-only AutoDetector -> default_2022(),
    /// plus AutoCal sidecar load + KnownBoards prime.
    pub fn from_config_and_interfaces(
        product_id: impl Into<String>,
        cfg: &AppConfig,
        bios: Option<Arc<dyn BiosClient>>,
        ec: Option<Arc<dyn EcIo>>,
        autocal_path: Option<&Path>,
    ) -> Self {
        let product_id = product_id.into();

        // 1. OmenMon.xml DB lookup (case-insensitive) -> else optional read-only AutoDetector -> else default_2022()
        let preset = if let Some(found) = cfg.find_model(&product_id) {
            found.clone()
        } else if let Some(ref controller) = ec {
            AutoDetector::detect_from_ec(controller.as_ref(), &product_id)
                .ok()
                .flatten()
                .unwrap_or_else(|| {
                    let mut p = PlatformPreset::default_2022();
                    if !product_id.trim().is_empty() {
                        p.product_id = product_id.clone();
                    }
                    p
                })
        } else {
            let mut p = PlatformPreset::default_2022();
            if !product_id.trim().is_empty() {
                p.product_id = product_id.clone();
            }
            p
        };

        // 2. AutoCal sidecar load + KnownBoards prime
        let mut autocal = AutoCalStore::new();
        if let Some(path) = autocal_path {
            let _ = autocal.load_from_path(path, &product_id, &cfg.models);
        }
        autocal.prime(&product_id);
        let fan_rpm_sources = autocal.resolve_rpm_sources(&preset);

        // 3. Sensors & fan-level control flags
        let sensors = if cfg.temperature_sensors.is_empty() {
            default_temperature_sensors()
        } else {
            cfg.temperature_sensors.clone()
        };

        Self::with_interfaces(
            product_id,
            preset,
            bios,
            ec,
            sensors,
            fan_rpm_sources,
            cfg.fan_level_use_ec,
            cfg.fan_level_need_manual,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_interfaces(
        product_id: impl Into<String>,
        preset: PlatformPreset,
        bios: Option<Arc<dyn BiosClient>>,
        ec: Option<Arc<dyn EcIo>>,
        sensors: Vec<TemperatureSensorConfig>,
        fan_rpm_sources: [FanRpmSource; 2],
        fan_level_use_ec: bool,
        fan_level_need_manual: bool,
    ) -> Self {
        let mut sensors = if sensors.is_empty() {
            default_temperature_sensors()
        } else {
            sensors
        };
        for s in &mut sensors {
            if s.source == SensorSource::Ec {
                if s.name.eq_ignore_ascii_case("CPUT") && preset.temp_cpu_reg != 0 {
                    s.reg = preset.temp_cpu_reg;
                } else if s.name.eq_ignore_ascii_case("GPTM") && preset.temp_gpu_reg != 0 {
                    s.reg = preset.temp_gpu_reg;
                }
            }
        }

        Self {
            bios,
            ec,
            product_id: product_id.into(),
            preset,
            fan_rpm_sources,
            sensors,
            fan_level_use_ec,
            fan_level_need_manual,
            max_believable_temp: DEFAULT_MAX_BELIEVABLE_TEMP,
            max_believable_rpm: DEFAULT_MAX_BELIEVABLE_RPM,
            bios_init_error: None,
            ec_init_error: None,
            last_cpu_temp: 0,
            last_gpu_temp: 0,
            last_max_temp: 0,
            gpu_temp_observed: false,
        }
    }

    pub fn bios_init_error(&self) -> Option<&str> {
        self.bios_init_error.as_deref()
    }

    pub fn ec_init_error(&self) -> Option<&str> {
        self.ec_init_error.as_deref()
    }

    pub fn has_max_fan_freeze(&self) -> bool {
        self.preset.has_max_fan_freeze() || has_max_fan_freeze(&self.product_id)
    }

    pub fn is_transcend_14(&self) -> bool {
        self.preset.is_transcend_14() || is_transcend_14(&self.product_id)
    }

    /// Returns `true` if either fan RPM source mirrors BIOS fan levels (`BiosLevelMirror`, e.g. `8C9C`/`8BAC`).
    pub fn uses_bios_level_mirror(&self) -> bool {
        self.fan_rpm_sources
            .iter()
            .any(|s| s.encoding == RpmEncoding::BiosLevelMirror)
    }

    /// Synchronizes mutable runtime fan-level control flags (`FanLevelUseEc`, `FanLevelNeedManual`)
    /// from an updated `AppConfig`.
    pub fn sync_config_flags(&mut self, cfg: &AppConfig) {
        self.fan_level_use_ec = cfg.fan_level_use_ec;
        self.fan_level_need_manual = cfg.fan_level_need_manual;
    }

    /// Explicitly updates runtime fan-level control flags (`FanLevelUseEc`, `FanLevelNeedManual`).
    pub fn set_fan_level_flags(&mut self, fan_level_use_ec: bool, fan_level_need_manual: bool) {
        self.fan_level_use_ec = fan_level_use_ec;
        self.fan_level_need_manual = fan_level_need_manual;
    }

    /// Applies a newly resolved `PlatformPreset` live, rebinding `CPUT`/`GPTM` EC sensor
    /// registers in `self.sensors`, reloading any matching `OmenMon-AutoCal.xml` sidecar
    /// + `KnownBoards`, and updating `self.fan_rpm_sources`.
    pub fn apply_preset(
        &mut self,
        preset: PlatformPreset,
        models: &HashMap<String, PlatformPreset>,
        autocal_path: Option<&Path>,
    ) {
        self.preset = preset;
        for s in &mut self.sensors {
            if s.source == SensorSource::Ec {
                if s.name.eq_ignore_ascii_case("CPUT") {
                    s.reg = if self.preset.temp_cpu_reg != 0 {
                        self.preset.temp_cpu_reg
                    } else {
                        0x57
                    };
                } else if s.name.eq_ignore_ascii_case("GPTM") {
                    s.reg = if self.preset.temp_gpu_reg != 0 {
                        self.preset.temp_gpu_reg
                    } else {
                        0xB7
                    };
                }
            }
        }
        let mut autocal = AutoCalStore::new();
        if let Some(path) = autocal_path {
            let _ = autocal.load_from_path(path, &self.product_id, models);
        }
        autocal.prime(&self.product_id);
        self.fan_rpm_sources = autocal.resolve_rpm_sources(&self.preset);
    }

    pub fn has_observed_gpu_temperature(&self) -> bool {
        self.gpu_temp_observed
    }

    pub fn last_cpu_temperature(&self) -> u8 {
        self.last_cpu_temp
    }

    pub fn last_gpu_temperature(&self) -> u8 {
        self.last_gpu_temp
    }

    pub fn last_max_temperature(&self) -> u8 {
        self.last_max_temp
    }

    fn read_sensor(&self, sensor: &TemperatureSensorConfig) -> Option<u8> {
        let raw = match sensor.source {
            SensorSource::Ec => self.ec.as_ref()?.read_byte(sensor.reg).ok()?,
            SensorSource::Bios => self.bios.as_ref()?.get_temperature().ok()?,
        };
        if raw > 0 && raw <= self.max_believable_temp {
            Some(raw)
        } else {
            None
        }
    }

    /// Issue #97: Enforces MaxOfCputAndWmi by default (`max(CPUT, BIOS)`), preventing a stuck
    /// or 0xFF EC CPUT byte (e.g. 8D87 stuck at 52 or 8C9C at 0xFF) from pinning curves low.
    pub fn get_cpu_temperature(&mut self) -> u8 {
        let cput_reg = if self.preset.temp_cpu_reg != 0 {
            self.preset.temp_cpu_reg
        } else {
            self.sensors
                .iter()
                .find(|s| s.source == SensorSource::Ec && s.name.eq_ignore_ascii_case("CPUT"))
                .map(|s| s.reg)
                .unwrap_or(0x57)
        };

        let policy = self
            .preset
            .temp_policy
            .unwrap_or(TempPolicy::MaxOfCputAndWmi);

        let ec_temp = if matches!(policy, TempPolicy::BiosOnly) {
            0
        } else {
            self.ec
                .as_ref()
                .and_then(|ec| ec.read_byte(cput_reg).ok())
                .filter(|&v| v > 0 && v <= self.max_believable_temp)
                .unwrap_or(0)
        };

        let bios_temp = if matches!(policy, TempPolicy::EcOnly) {
            0
        } else {
            self.bios
                .as_ref()
                .and_then(|bios| bios.get_temperature().ok())
                .filter(|&v| v > 0 && v <= self.max_believable_temp)
                .unwrap_or(0)
        };

        let temp = ec_temp.max(bios_temp);
        self.last_cpu_temp = temp;
        temp
    }

    /// Issue #66: Strict GPTM latch. NEVER falls back to CPU temperature when GPU temperature
    /// is unobserved or parked; returns `0` when unobserved/parked and sets sticky
    /// `gpu_temp_observed` once a valid non-zero GPTM reading is observed.
    pub fn get_gpu_temperature(&mut self) -> u8 {
        let gptm_reg = if self.preset.temp_gpu_reg != 0 {
            self.preset.temp_gpu_reg
        } else {
            self.sensors
                .iter()
                .find(|s| s.source == SensorSource::Ec && s.name.eq_ignore_ascii_case("GPTM"))
                .map(|s| s.reg)
                .unwrap_or(0xB7)
        };

        if let Some(ref ec) = self.ec
            && let Ok(val) = ec.read_byte(gptm_reg)
            && val > 0
            && val <= self.max_believable_temp
        {
            self.gpu_temp_observed = true;
            self.last_gpu_temp = val;
            return val;
        }

        self.last_gpu_temp = 0;
        0
    }

    /// Returns the maximum valid temperature across all sensors with `use_flag == true`
    /// (`TNT2–TNT5` have `use_flag == false` by default).
    pub fn get_max_temperature(&mut self) -> u8 {
        let mut max_temp = 0u8;
        for sensor in &self.sensors {
            if !sensor.use_flag {
                continue;
            }
            if let Some(val) = self.read_sensor(sensor) {
                if sensor.source == SensorSource::Ec && sensor.name.eq_ignore_ascii_case("GPTM") {
                    self.gpu_temp_observed = true;
                }
                if val > max_temp {
                    max_temp = val;
                }
            }
        }
        self.last_max_temp = max_temp;
        max_temp
    }

    pub fn read_fan_rpm(&self, fan_idx: usize) -> Option<u16> {
        let src = self.fan_rpm_sources.get(fan_idx)?;
        let rpm = match src.encoding {
            RpmEncoding::LittleEndian16 => self.ec.as_ref()?.read_word(src.reg).ok(),
            RpmEncoding::DirectMultiplier8 => self
                .ec
                .as_ref()?
                .read_byte(src.reg)
                .ok()
                .map(|b| (b as u16).saturating_mul(src.effective_multiplier())),
            RpmEncoding::PeriodEncoded8 => {
                self.ec.as_ref()?.read_byte(src.reg).ok().and_then(|p| {
                    if p == 0 {
                        None
                    } else {
                        Some((60_000_000u32 / ((p as u32) * 256)).min(u16::MAX as u32) as u16)
                    }
                })
            }
            RpmEncoding::BiosLevelMirror => {
                self.bios.as_ref()?.get_fan_level().ok().map(|(l0, l1)| {
                    let lvl = if fan_idx == 0 { l0 } else { l1 } as u16;
                    lvl.saturating_mul(src.effective_multiplier())
                })
            }
        }?;
        (rpm <= self.max_believable_rpm).then_some(rpm)
    }

    pub fn get_fan_speeds(&self) -> (u16, u16) {
        // On BiosLevelMirror boards (8C9C/8BAC), read BIOS fan levels ONCE for both fans
        // instead of issuing two separate WMI BIOS calls per telemetry tick.
        if self.fan_rpm_sources[0].encoding == RpmEncoding::BiosLevelMirror
            && self.fan_rpm_sources[1].encoding == RpmEncoding::BiosLevelMirror
        {
            return self
                .bios
                .as_ref()
                .and_then(|b| b.get_fan_level().ok())
                .map(|(l0, l1)| {
                    let r0 =
                        (l0 as u16).saturating_mul(self.fan_rpm_sources[0].effective_multiplier());
                    let r1 =
                        (l1 as u16).saturating_mul(self.fan_rpm_sources[1].effective_multiplier());
                    (
                        if r0 <= self.max_believable_rpm { r0 } else { 0 },
                        if r1 <= self.max_believable_rpm { r1 } else { 0 },
                    )
                })
                .unwrap_or((0, 0));
        }
        (
            self.read_fan_rpm(0).unwrap_or(0),
            self.read_fan_rpm(1).unwrap_or(0),
        )
    }

    /// Reads the EC fan duty-cycle rate percentages (`XGS1`/`XGS2`), clamped to `0..=100`
    /// (implausible values `> 100` are reported as `0`, matching C# `MaxBelievablePercent`).
    pub fn get_fan_rates(&self) -> (u8, u8) {
        let Some(ref ec) = self.ec else {
            return (0, 0);
        };
        let clamp_pct =
            |reg: u8| -> u8 { ec.read_byte(reg).ok().filter(|&v| v <= 100).unwrap_or(0) };
        (
            clamp_pct(self.preset.fan_rate_read_reg0),
            clamp_pct(self.preset.fan_rate_read_reg1),
        )
    }

    /// Writes the EC fan duty-cycle rate percentages (`XSS1`/`XSS2`), clamped to `0..=100`.
    pub fn set_fan_rates(&self, fan0_pct: u8, fan1_pct: u8) -> Result<()> {
        let ec = self
            .ec
            .as_ref()
            .ok_or_else(|| OmenError::Platform("EC interface required to set fan rates".into()))?;
        ec.write_byte(self.preset.fan_rate_write_reg0, fan0_pct.min(100))?;
        ec.write_byte(self.preset.fan_rate_write_reg1, fan1_pct.min(100))?;
        Ok(())
    }

    /// Reads fan levels directly from EC `fan_level_reg0`/`fan_level_reg1` in a single
    /// batched `Global\Access_EC` lock acquisition (zero WMI BIOS overhead).
    pub fn get_fan_levels_ec(&self) -> Option<(u8, u8)> {
        let ec = self.ec.as_ref()?;
        let regs = [self.preset.fan_level_reg0, self.preset.fan_level_reg1];
        let mut vals = [0u8; 2];
        ec.read_registers(&regs, &mut vals).ok()?;
        Some((vals[0], vals[1]))
    }

    /// Reads current fan levels `(fan0, fan1)`.
    ///
    /// Prefers fast single-lock EC register reads (`fan_level_reg0/1`) over expensive WMI BIOS
    /// calls whenever EC is available (except `BiosLevelMirror` boards). Falls back to BIOS
    /// `get_fan_level()` when EC is absent, on `BiosLevelMirror` boards, or when EC reports
    /// `(0, 0)` while BIOS is authoritative (`!fan_level_use_ec`).
    pub fn get_fan_levels(&self) -> (u8, u8) {
        if !self.uses_bios_level_mirror()
            && let Some((l0, l1)) = self.get_fan_levels_ec()
            && (self.fan_level_use_ec || l0 != 0 || l1 != 0 || self.bios.is_none())
        {
            return (l0, l1);
        }
        if let Some(ref bios) = self.bios
            && let Ok(levels) = bios.get_fan_level()
        {
            return levels;
        }
        self.get_fan_levels_ec().unwrap_or((0, 0))
    }

    /// Sets CPU and GPU fan levels while enforcing the board's `HasMaxFanFreeze` writable
    /// ceiling (`54` on all 23 freeze-prone boards, `55` otherwise).
    ///
    /// Preserves the BIOS auto-control release sentinel `(u8::MAX, u8::MAX)` when using BIOS
    /// fan level control (`!fan_level_use_ec`).
    /// Use [`Platform::set_fan_levels_forced`] only for explicit user `--force` overrides.
    pub fn set_fan_levels(&self, fan0: u8, fan1: u8) -> Result<()> {
        if !self.fan_level_use_ec && fan0 == u8::MAX && fan1 == u8::MAX {
            return self.set_fan_levels_forced(u8::MAX, u8::MAX);
        }
        let ceiling = resolve_writable_ceiling(&self.preset, LEVEL_MAX_DEFAULT);
        let safe_fan0 = fan0.min(ceiling);
        let safe_fan1 = fan1.min(ceiling);
        if safe_fan0 != fan0 || safe_fan1 != fan1 {
            tracing::warn!(
                "Platform::set_fan_levels clamped ({}, {}) -> ({}, {}) to respect safe writable ceiling {} on board '{}'",
                fan0,
                fan1,
                safe_fan0,
                safe_fan1,
                ceiling,
                self.product_id
            );
        }
        self.set_fan_levels_forced(safe_fan0, safe_fan1)
    }

    /// Sets CPU and GPU fan levels without clamping against `HasMaxFanFreeze` / `LEVEL_MAX_DEFAULT`.
    /// Intended strictly for explicit `--force` CLI overrides or internal BIOS sentinel calls.
    pub fn set_fan_levels_forced(&self, fan0: u8, fan1: u8) -> Result<()> {
        if self.fan_level_need_manual {
            self.set_manual(true)?;
        }

        if self.fan_level_use_ec {
            let ec = self.ec.as_ref().ok_or_else(|| {
                OmenError::Platform("EC interface required when FanLevelUseEc is enabled".into())
            })?;
            ec.write_byte(self.preset.fan_level_reg0, fan0)?;
            ec.write_byte(self.preset.fan_level_reg1, fan1)?;
            Ok(())
        } else if let Some(ref bios) = self.bios {
            bios.set_fan_level(fan0, fan1)?;
            Ok(())
        } else {
            Err(OmenError::Platform(
                "BIOS interface required to set fan levels".into(),
            ))
        }
    }

    /// Releases manual fan level override back to automatic firmware control without
    /// toggling manual mode ON first or writing BIOS sentinel `0xFF` into raw EC `SRP1/SRP2`.
    pub fn release_manual_fan_control(&self) -> Result<()> {
        let mut first_err = None;
        if !self.fan_level_use_ec
            && let Some(ref bios) = self.bios
            && let Err(e) = bios.set_fan_level(u8::MAX, u8::MAX)
        {
            first_err.get_or_insert(e.into());
        }
        if self.ec.is_some() {
            if let Err(e) = self.set_manual(false) {
                first_err.get_or_insert(e);
            }
            if self.fan_level_use_ec
                && let Err(e) = self.set_countdown(0)
            {
                first_err.get_or_insert(e);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    pub fn get_countdown(&self) -> Result<u8> {
        let ec = self.ec.as_ref().ok_or_else(|| {
            OmenError::Platform("EC interface required to read countdown (XFCD)".into())
        })?;
        Ok(ec.read_byte(self.preset.countdown_reg)?)
    }

    pub fn set_countdown(&self, secs: u8) -> Result<()> {
        let ec = self.ec.as_ref().ok_or_else(|| {
            OmenError::Platform("EC interface required to write countdown (XFCD)".into())
        })?;
        ec.write_byte(self.preset.countdown_reg, secs)?;
        Ok(())
    }

    pub fn get_manual(&self) -> Result<bool> {
        let ec = self.ec.as_ref().ok_or_else(|| {
            OmenError::Platform("EC interface required to read manual mode".into())
        })?;
        let val = ec.read_byte(self.preset.manual_reg)?;
        Ok(val == self.preset.manual_value_on)
    }

    pub fn set_manual(&self, enable: bool) -> Result<()> {
        let ec = self.ec.as_ref().ok_or_else(|| {
            OmenError::Platform("EC interface required to set manual mode".into())
        })?;
        let val = if enable {
            self.preset.manual_value_on
        } else {
            self.preset.manual_value_off
        };
        ec.write_byte(self.preset.manual_reg, val)?;
        Ok(())
    }

    pub fn get_fan_mode(&self) -> Result<FanMode> {
        let ec = self
            .ec
            .as_ref()
            .ok_or_else(|| OmenError::Platform("EC interface required to read fan mode".into()))?;
        let val = ec.read_byte(self.preset.mode_reg)?;
        Ok(FanMode::from_u8(val))
    }

    pub fn set_fan_mode(&self, mode: FanMode) -> Result<()> {
        if let Some(ref bios) = self.bios {
            bios.set_fan_mode(mode)?;
            Ok(())
        } else {
            Err(OmenError::Platform(
                "BIOS interface required to set fan mode".into(),
            ))
        }
    }

    pub fn get_fan_off(&self) -> Result<bool> {
        let ec = self.ec.as_ref().ok_or_else(|| {
            OmenError::Platform("EC interface required to read fan off switch".into())
        })?;
        Ok(ec.read_byte(self.preset.switch_reg)? == 0x02)
    }

    pub fn set_fan_off(&self, off: bool) -> Result<()> {
        if !self.fan_level_use_ec
            && let Some(ref bios) = self.bios
        {
            if off {
                bios.set_fan_level(0, 0)?;
            } else {
                // Always restore automatic BIOS fan target when exiting Fan Off so fans
                // never remain pinned at (0, 0) on BIOS+EC hosts until XFCD expires.
                bios.set_fan_level(u8::MAX, u8::MAX)?;
            }
            if let Some(ref ec) = self.ec {
                let val = if off { 0x02 } else { 0x00 };
                ec.write_byte(self.preset.switch_reg, val)?;
            }
            return Ok(());
        }
        let ec = self.ec.as_ref().ok_or_else(|| {
            OmenError::Platform("EC interface required to switch fans off/on".into())
        })?;
        let val = if off { 0x02 } else { 0x00 };
        ec.write_byte(self.preset.switch_reg, val)?;
        if !off && let Some(ref bios) = self.bios {
            // Best-effort BIOS auto restore even if FanLevelUseEc was toggled on after Fan Off.
            let _ = bios.set_fan_level(u8::MAX, u8::MAX);
        }
        Ok(())
    }

    pub fn get_max_fan(&self) -> Result<bool> {
        if let Some(ref bios) = self.bios {
            Ok(bios.get_max_fan()?)
        } else {
            Err(OmenError::Platform(
                "BIOS interface required to query max fan".into(),
            ))
        }
    }

    /// Toggles BIOS max-fan override while refusing `enable == true` on all 23
    /// `HasMaxFanFreeze` boards to prevent EC fan-controller lockups until reboot.
    ///
    /// Disabling (`enable == false`) is always allowed. Use [`Platform::set_max_fan_forced`]
    /// only for explicit user `--force` overrides.
    pub fn set_max_fan(&self, enable: bool) -> Result<()> {
        if enable && self.has_max_fan_freeze() {
            let err = BiosError::FirmwareSafetySkip("SetMaxFan", self.product_id.clone());
            tracing::warn!(
                "Platform::set_max_fan(true) blocked on HasMaxFanFreeze board '{}' ({}); use safe level 54 or set_max_fan_forced(true)",
                self.product_id,
                err
            );
            return Err(err.into());
        }
        self.set_max_fan_forced(enable)
    }

    /// Toggles BIOS max-fan override unconditionally (bypasses `HasMaxFanFreeze` guard).
    /// Intended strictly for explicit `--force` overrides.
    pub fn set_max_fan_forced(&self, enable: bool) -> Result<()> {
        if let Some(ref bios) = self.bios {
            bios.set_max_fan(enable)?;
            Ok(())
        } else {
            Err(OmenError::Platform(
                "BIOS interface required to toggle max fan".into(),
            ))
        }
    }

    /// Returns `true` if BIOS `SystemData` advertises GPU MUX mode switching support
    /// (`SUPPORTED4` or `SUPPORTED8`).
    pub fn is_gpu_mode_supported(&self) -> bool {
        self.bios
            .as_ref()
            .and_then(|b| b.get_system_data().ok())
            .map(|sys| sys.gpu_mode_switch_flags().is_supported())
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{BiosError, BiosResult, EcResult};
    use crate::hw::autocal::AutoCalStore;
    use crate::hw::bios_types::*;
    use crate::hw::ec_trace::EcTraceEntry;
    use crate::hw::preset::MAX_FAN_FREEZE_BOARDS;
    use std::sync::Mutex;
    use tempfile::TempDir;

    struct MockEc {
        regs: Mutex<[u8; 256]>,
        writes: Mutex<Vec<(u8, u8)>>,
    }

    impl MockEc {
        fn new(regs: [u8; 256]) -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new(regs),
                writes: Mutex::new(Vec::new()),
            })
        }
    }

    impl EcIo for MockEc {
        fn read_byte(&self, reg: u8) -> EcResult<u8> {
            Ok(self.regs.lock().unwrap()[reg as usize])
        }
        fn read_word(&self, reg: u8) -> EcResult<u16> {
            let guard = self.regs.lock().unwrap();
            let lo = guard[reg as usize] as u16;
            let hi = guard[reg.wrapping_add(1) as usize] as u16;
            Ok(lo | (hi << 8))
        }
        fn write_byte(&self, reg: u8, val: u8) -> EcResult<()> {
            self.regs.lock().unwrap()[reg as usize] = val;
            self.writes.lock().unwrap().push((reg, val));
            Ok(())
        }
        fn write_word(&self, reg: u8, val: u16) -> EcResult<()> {
            self.write_byte(reg, (val & 0xFF) as u8)?;
            self.write_byte(reg.wrapping_add(1), ((val >> 8) & 0xFF) as u8)
        }
        fn dump(&self) -> EcResult<[u8; 256]> {
            Ok(*self.regs.lock().unwrap())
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
    }

    struct MockBios {
        board_id: String,
        temp: Mutex<u8>,
        fan_levels: Mutex<(u8, u8)>,
        set_levels_calls: Mutex<Vec<(u8, u8)>>,
    }

    impl MockBios {
        fn new(board_id: &str, temp: u8, fan_levels: (u8, u8)) -> Arc<Self> {
            Arc::new(Self {
                board_id: board_id.to_string(),
                temp: Mutex::new(temp),
                fan_levels: Mutex::new(fan_levels),
                set_levels_calls: Mutex::new(Vec::new()),
            })
        }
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
        fn get_temperature(&self) -> BiosResult<u8> {
            Ok(*self.temp.lock().unwrap())
        }
        fn get_fan_count(&self) -> BiosResult<u8> {
            Ok(2)
        }
        fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
            Ok(*self.fan_levels.lock().unwrap())
        }
        fn set_fan_level(&self, fan1: u8, fan2: u8) -> BiosResult<()> {
            *self.fan_levels.lock().unwrap() = (fan1, fan2);
            self.set_levels_calls.lock().unwrap().push((fan1, fan2));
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
            Ok(0)
        }
        fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
            Ok(GpuPowerData::default())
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
            Ok(SystemData::default())
        }
        fn get_adapter(&self) -> BiosResult<AdapterStatus> {
            Ok(AdapterStatus::MeetsRequirement)
        }
        fn get_born_date(&self) -> BiosResult<String> {
            Ok("20250101".into())
        }
        fn get_kbd_type(&self) -> BiosResult<KbdType> {
            Ok(KbdType::Standard)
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
            Ok(0)
        }
        fn has_memory_overclock(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn set_memory_xmp(&self, _enable: bool) -> BiosResult<()> {
            Err(BiosError::CommandUnavailable)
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

    #[test]
    fn test_issue_97_max_of_cput_and_wmi_and_issue_66_strict_gptm_latch() {
        let mut regs = [0u8; 256];
        regs[0x57] = 52; // Stuck CPUT (ASCII '4' on 8D87)
        regs[0xB7] = 0; // Parked dGPU GPTM == 0
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8D87", 79, (30, 0));
        let cfg = AppConfig::default();

        let mut plat = Platform::from_config_and_interfaces(
            "8d87", // case-insensitive lookup
            &cfg,
            Some(bios),
            Some(ec.clone()),
            None,
        );
        assert_eq!(plat.preset.product_id, "8D87");
        assert_eq!(plat.fan_rpm_sources[0].reg, 0x70);
        assert_eq!(plat.fan_rpm_sources[1].reg, 0x9F);

        // Issue #97: max(CPUT=52, BIOS=79) == 79
        assert_eq!(plat.get_cpu_temperature(), 79);

        // Issue #66: unobserved GPTM == 0 must NEVER fall back to CPU temp 79
        assert!(!plat.has_observed_gpu_temperature());
        assert_eq!(plat.get_gpu_temperature(), 0);
        assert!(!plat.has_observed_gpu_temperature());

        // Once GPTM reads non-zero, latch becomes true permanently
        ec.regs.lock().unwrap()[0xB7] = 64;
        assert_eq!(plat.get_gpu_temperature(), 64);
        assert!(plat.has_observed_gpu_temperature());

        // Even if dGPU parks again later, latch remains true and reading returns 0
        ec.regs.lock().unwrap()[0xB7] = 0;
        assert_eq!(plat.get_gpu_temperature(), 0);
        assert!(plat.has_observed_gpu_temperature());
    }

    #[test]
    fn test_tnt2_through_tnt5_excluded_by_default_in_get_max_temperature() {
        let mut regs = [0u8; 256];
        regs[0x57] = 54; // CPUT
        regs[0xB7] = 51; // GPTM
        regs[0x58] = 50; // RTMP
        regs[0x59] = 49; // TMP1
        // False spike on TNT2..TNT5
        regs[0x47] = 96;
        regs[0x48] = 95;
        regs[0x49] = 94;
        regs[0x4B] = 93;

        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 53, (20, 20));
        let cfg = AppConfig::default();

        let mut plat =
            Platform::from_config_and_interfaces("8BCD", &cfg, Some(bios), Some(ec), None);
        assert_eq!(plat.get_max_temperature(), 54);
    }

    #[test]
    fn test_all_four_rpm_encodings() {
        // 1. LittleEndian16 (8BCD: 0xB0=2400, 0xB2=3100)
        let mut regs_le = [0u8; 256];
        regs_le[0xB0] = (2400u16 & 0xFF) as u8;
        regs_le[0xB1] = (2400u16 >> 8) as u8;
        regs_le[0xB2] = (3100u16 & 0xFF) as u8;
        regs_le[0xB3] = (3100u16 >> 8) as u8;
        let plat_le = Platform::from_config_and_interfaces(
            "8BCD",
            &AppConfig::default(),
            None,
            Some(MockEc::new(regs_le)),
            None,
        );
        assert_eq!(plat_le.get_fan_speeds(), (2400, 3100));

        // 2. DirectMultiplier8 (8BD4: 0x11=32 -> 3200, 0x14=35 -> 3500)
        let mut regs_dm = [0u8; 256];
        regs_dm[0x11] = 32;
        regs_dm[0x14] = 35;
        let plat_dm = Platform::from_config_and_interfaces(
            "8BD4",
            &AppConfig::default(),
            None,
            Some(MockEc::new(regs_dm)),
            None,
        );
        assert_eq!(plat_dm.get_fan_speeds(), (3200, 3500));

        // 3. PeriodEncoded8 (sidecar with 0x2E=98 -> 60_000_000 / (98*256) = 2391; 0x2F=0 -> 0 guard!)
        let dir = TempDir::new().unwrap();
        let ac_path = dir.path().join("OmenMon-AutoCal.xml");
        let mut store = AutoCalStore::new();
        store.cpu = Some(crate::hw::autocal::FanOverride::new(
            0x2E,
            RpmEncoding::PeriodEncoded8,
            0,
        ));
        store.gpu = Some(crate::hw::autocal::FanOverride::new(
            0x2F,
            RpmEncoding::PeriodEncoded8,
            0,
        ));
        store.save_to_path(&ac_path, "8A14").unwrap();

        let mut regs_pe = [0u8; 256];
        regs_pe[0x2E] = 98;
        regs_pe[0x2F] = 0; // division-by-zero guard
        let plat_pe = Platform::from_config_and_interfaces(
            "8A14",
            &AppConfig::default(),
            None,
            Some(MockEc::new(regs_pe)),
            Some(&ac_path),
        );
        assert_eq!(plat_pe.get_fan_speeds(), (2391, 0));

        // 4. BiosLevelMirror (8BAC: BIOS fan levels (34, 41) * 100 -> (3400, 4100))
        let plat_blm = Platform::from_config_and_interfaces(
            "8BAC",
            &AppConfig::default(),
            Some(MockBios::new("8BAC", 55, (34, 41))),
            Some(MockEc::new([0u8; 256])),
            None,
        );
        assert_eq!(plat_blm.get_fan_speeds(), (3400, 4100));
    }

    #[test]
    fn test_fan_level_use_ec_need_manual_xfcd_and_switch_off() {
        let mut regs = [0u8; 256];
        regs[0x95] = 49; // ModeReg = Performance
        regs[0x63] = 120; // XFCD
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 55, (20, 20));

        let cfg = AppConfig {
            fan_level_use_ec: true,
            fan_level_need_manual: true,
            ..Default::default()
        };

        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );

        assert_eq!(plat.get_fan_mode().unwrap(), FanMode::Performance);
        assert_eq!(plat.get_countdown().unwrap(), 120);
        plat.set_countdown(90).unwrap();
        assert_eq!(plat.get_countdown().unwrap(), 90);

        plat.set_fan_levels(38, 42).unwrap();
        assert!(plat.get_manual().unwrap());
        assert_eq!(ec.read_byte(plat.preset.fan_level_reg0).unwrap(), 38);
        assert_eq!(ec.read_byte(plat.preset.fan_level_reg1).unwrap(), 42);
        assert!(bios.set_levels_calls.lock().unwrap().is_empty());

        plat.set_fan_off(true).unwrap();
        assert_eq!(ec.read_byte(plat.preset.switch_reg).unwrap(), 0x02);
        plat.set_fan_off(false).unwrap();
        assert_eq!(ec.read_byte(plat.preset.switch_reg).unwrap(), 0x00);

        plat.set_manual(false).unwrap();
        assert!(!plat.get_manual().unwrap());
    }

    #[test]
    fn test_all_23_max_fan_freeze_boards_and_transcend_14_flag() {
        let cfg = AppConfig::default();
        for board in MAX_FAN_FREEZE_BOARDS {
            let plat = Platform::from_config_and_interfaces(board, &cfg, None, None, None);
            assert!(
                plat.has_max_fan_freeze(),
                "Board {} must report has_max_fan_freeze() == true",
                board
            );
        }
        let plat_8e41 = Platform::from_config_and_interfaces("8e41", &cfg, None, None, None);
        assert!(plat_8e41.is_transcend_14());
        assert!(plat_8e41.has_max_fan_freeze());

        let plat_safe = Platform::from_config_and_interfaces("8BCD", &cfg, None, None, None);
        assert!(!plat_safe.has_max_fan_freeze());
        assert!(!plat_safe.is_transcend_14());
    }

    #[test]
    fn test_model_resolution_precedence_db_then_autodetector_then_default() {
        let cfg = AppConfig::default();

        // 1. DB match (8D87) wins over AutoDetector even if EC dump looks like 2022
        let mut dump_2022 = [0u8; 256];
        dump_2022[0x57] = 52;
        dump_2022[0x34] = 20;
        let plat_db = Platform::from_config_and_interfaces(
            "8D87",
            &cfg,
            None,
            Some(MockEc::new(dump_2022)),
            None,
        );
        assert_eq!(plat_db.preset.product_id, "8D87");
        assert_eq!(plat_db.preset.fan_level_reg0, 17); // 8D87 uses 2023+ layout in OmenMon.xml

        // 2. DB miss + valid EC dump -> AutoDetector chooses 2023+ layout
        let mut dump_2023 = [0u8; 256];
        dump_2023[0x57] = 0xFF;
        dump_2023[0x11] = 24;
        let plat_auto = Platform::from_config_and_interfaces(
            "9Z99",
            &cfg,
            None,
            Some(MockEc::new(dump_2023)),
            None,
        );
        assert_eq!(plat_auto.preset.product_id, "9Z99");
        assert_eq!(plat_auto.preset.fan_level_reg0, 0x11);

        // 3. DB miss + no EC -> default_2022()
        let plat_def = Platform::from_config_and_interfaces("9Z98", &cfg, None, None, None);
        assert_eq!(plat_def.preset.product_id, "9Z98");
        assert_eq!(plat_def.preset.fan_level_reg0, 0x34);
    }

    #[test]
    fn test_platform_period_encoded8_saturates_and_filters_implausible_rpm() {
        let sources = [
            FanRpmSource::new(0x2E, RpmEncoding::PeriodEncoded8, 0),
            FanRpmSource::new(0x2F, RpmEncoding::PeriodEncoded8, 0),
        ];
        // Under default max_believable_rpm (8000), tiny period bytes p=1,2,3 (>8000 RPM) filter to None.
        for (p0, p1, exp0, exp1) in [
            (1u8, 2u8, None, None),
            (3u8, 100u8, None, Some(2343)),
            (0u8, 100u8, None, Some(2343)),
        ] {
            let mut regs = [0u8; 256];
            regs[0x2E] = p0;
            regs[0x2F] = p1;
            let plat = Platform::with_interfaces(
                "8A14",
                PlatformPreset::default_2022(),
                None,
                Some(MockEc::new(regs)),
                default_temperature_sensors(),
                sources,
                false,
                false,
            );
            assert_eq!(plat.read_fan_rpm(0), exp0);
            assert_eq!(plat.read_fan_rpm(1), exp1);
            assert_eq!(
                plat.get_fan_speeds(),
                (exp0.unwrap_or(0), exp1.unwrap_or(0))
            );
        }

        // When max_believable_rpm is relaxed to u16::MAX, p=1..=3 saturate cleanly to u16::MAX.
        let mut regs = [0u8; 256];
        regs[0x2E] = 1;
        regs[0x2F] = 3;
        let mut plat_unbounded = Platform::with_interfaces(
            "8A14",
            PlatformPreset::default_2022(),
            None,
            Some(MockEc::new(regs)),
            default_temperature_sensors(),
            sources,
            false,
            false,
        );
        plat_unbounded.max_believable_rpm = u16::MAX;
        assert_eq!(plat_unbounded.read_fan_rpm(0), Some(u16::MAX));
        assert_eq!(plat_unbounded.read_fan_rpm(1), Some(u16::MAX));

        // DirectMultiplier8 and BiosLevelMirror also honor max_believable_rpm (8000).
        let mut dm_regs = [0u8; 256];
        dm_regs[0x11] = 250; // 250 * 100 = 25000 > 8000 -> None
        dm_regs[0x14] = 45; // 45 * 100 = 4500 <= 8000 -> Some(4500)
        let plat_dm = Platform::from_config_and_interfaces(
            "8BD4",
            &AppConfig::default(),
            None,
            Some(MockEc::new(dm_regs)),
            None,
        );
        assert_eq!(plat_dm.read_fan_rpm(0), None);
        assert_eq!(plat_dm.read_fan_rpm(1), Some(4500));

        let plat_blm = Platform::from_config_and_interfaces(
            "8BAC",
            &AppConfig::default(),
            Some(MockBios::new("8BAC", 55, (255, 42))), // 255*100 > 8000 -> None; 42*100 = 4200
            Some(MockEc::new([0u8; 256])),
            None,
        );
        assert_eq!(plat_blm.read_fan_rpm(0), None);
        assert_eq!(plat_blm.read_fan_rpm(1), Some(4200));
    }

    #[test]
    fn test_set_fan_off_symmetry_on_bios_ec_and_bios_only_hosts() {
        // BIOS + EC host with fan_level_use_ec = false: set_fan_off(true) updates BOTH BIOS and switch_reg.
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8BCD", 55, (20, 20));
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &AppConfig::default(),
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );
        plat.set_fan_off(true).unwrap();
        assert_eq!(*bios.fan_levels.lock().unwrap(), (0, 0));
        assert!(plat.get_fan_off().unwrap());
        plat.set_fan_off(false).unwrap();
        assert!(!plat.get_fan_off().unwrap());
        assert_eq!(
            *bios.fan_levels.lock().unwrap(),
            (u8::MAX, u8::MAX),
            "set_fan_off(false) MUST restore BIOS fan levels to (255, 255) on BIOS+EC hosts"
        );

        // BIOS-only host (ec = None): both set_fan_off(true) and set_fan_off(false) succeed cleanly.
        let bios_only = MockBios::new("8BCD", 55, (20, 20));
        let plat_bios_only = Platform::from_config_and_interfaces(
            "8BCD",
            &AppConfig::default(),
            Some(bios_only.clone()),
            None,
            None,
        );
        plat_bios_only.set_fan_off(true).unwrap();
        assert_eq!(*bios_only.fan_levels.lock().unwrap(), (0, 0));
        plat_bios_only.set_fan_off(false).unwrap();
        assert_eq!(*bios_only.fan_levels.lock().unwrap(), (u8::MAX, u8::MAX));
    }

    #[test]
    fn test_fan_rates_fan_off_max_fan_gpu_mode_support_and_init_errors() {
        let mut regs = [0u8; 256];
        regs[0x2E] = 48; // XGS1
        regs[0x2F] = 150; // implausible > 100 -> reported as 0
        regs[0xF4] = 0x02; // SFAN off
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 55, (20, 20));

        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &AppConfig::default(),
            Some(bios),
            Some(ec.clone()),
            None,
        );

        assert_eq!(plat.bios_init_error(), None);
        assert_eq!(plat.ec_init_error(), None);
        assert_eq!(plat.get_fan_rates(), (48, 0));
        plat.set_fan_rates(65, 120).unwrap(); // 120 clamped to 100
        assert_eq!(ec.read_byte(plat.preset.fan_rate_write_reg0).unwrap(), 65);
        assert_eq!(ec.read_byte(plat.preset.fan_rate_write_reg1).unwrap(), 100);

        assert!(plat.get_fan_off().unwrap());
        plat.set_fan_off(false).unwrap();
        assert!(!plat.get_fan_off().unwrap());

        assert!(!plat.get_max_fan().unwrap());
        assert!(!plat.is_gpu_mode_supported());
    }

    #[test]
    fn test_direct_multiplier8_failure_never_falls_back_to_read_word_and_le16_plausibility_bound() {
        struct FailByteEc {
            word_val: u16,
            word_reads: Mutex<usize>,
        }
        impl EcIo for FailByteEc {
            fn read_byte(&self, _reg: u8) -> EcResult<u8> {
                Err(crate::error::EcError::WaitTimeout("simulated".into()))
            }
            fn read_word(&self, _reg: u8) -> EcResult<u16> {
                *self.word_reads.lock().unwrap() += 1;
                Ok(self.word_val)
            }
            fn write_byte(&self, _reg: u8, _val: u8) -> EcResult<()> {
                Ok(())
            }
            fn write_word(&self, _reg: u8, _val: u16) -> EcResult<()> {
                Ok(())
            }
            fn dump(&self) -> EcResult<[u8; 256]> {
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
        }

        // DirectMultiplier8 failure must return 0 without calling read_word on preset LE16 fallback
        let fail_ec = Arc::new(FailByteEc {
            word_val: 4200,
            word_reads: Mutex::new(0),
        });
        let plat_dm = Platform::from_config_and_interfaces(
            "8BD4",
            &AppConfig::default(),
            None,
            Some(fail_ec.clone()),
            None,
        );
        assert_eq!(plat_dm.get_fan_speeds(), (0, 0));
        assert_eq!(
            *fail_ec.word_reads.lock().unwrap(),
            0,
            "DirectMultiplier8 failure must never fall back to LE16 read_word"
        );

        // Raw LE16 plausibility bound rejects bogus >8000 RPM values (e.g. 0xFFFF or ASCII string bytes)
        let mut bogus_regs = [0u8; 256];
        bogus_regs[0xB0] = 0xFF; // 65535 RPM -> rejected -> 0
        bogus_regs[0xB1] = 0xFF;
        bogus_regs[0xB2] = (5400u16 & 0xFF) as u8; // 5400 RPM -> valid
        bogus_regs[0xB3] = (5400u16 >> 8) as u8;
        let plat_le = Platform::from_config_and_interfaces(
            "8BCD",
            &AppConfig::default(),
            None,
            Some(MockEc::new(bogus_regs)),
            None,
        );
        assert_eq!(plat_le.read_fan_rpm(0), None);
        assert_eq!(plat_le.read_fan_rpm(1), Some(5400));
        assert_eq!(plat_le.get_fan_speeds(), (0, 5400));
    }

    #[test]
    fn test_get_fan_levels_prefers_ec_over_bios_and_sync_config_flags() {
        let mut regs = [0u8; 256];
        // 8BCD uses FanLevelReg0=52 (0x34), FanLevelReg1=53 (0x35)
        regs[0x34] = 29;
        regs[0x35] = 33;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 55, (11, 12));

        let mut plat = Platform::from_config_and_interfaces(
            "8BCD",
            &AppConfig::default(),
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );

        // Non-BiosLevelMirror board with non-zero EC fan level registers returns EC levels directly
        assert!(!plat.uses_bios_level_mirror());
        assert_eq!(plat.get_fan_levels_ec(), Some((29, 33)));
        assert_eq!(plat.get_fan_levels(), (29, 33));

        // BiosLevelMirror board (8BAC) still reads BIOS levels directly
        let plat_blm = Platform::from_config_and_interfaces(
            "8BAC",
            &AppConfig::default(),
            Some(MockBios::new("8BAC", 55, (41, 44))),
            Some(ec),
            None,
        );
        assert!(plat_blm.uses_bios_level_mirror());
        assert_eq!(plat_blm.get_fan_levels(), (41, 44));

        // sync_config_flags & set_fan_level_flags update runtime flags cleanly
        let updated_cfg = AppConfig {
            fan_level_use_ec: true,
            fan_level_need_manual: true,
            ..Default::default()
        };
        plat.sync_config_flags(&updated_cfg);
        assert!(plat.fan_level_use_ec);
        assert!(plat.fan_level_need_manual);
        plat.set_fan_level_flags(false, false);
        assert!(!plat.fan_level_use_ec);
        assert!(!plat.fan_level_need_manual);
    }

    #[test]
    fn test_release_manual_fan_control_ec_and_bios_modes() {
        // 1. EC-direct mode (`fan_level_use_ec = true`, `fan_level_need_manual = true`):
        //    MUST NOT toggle manual ON, MUST NOT write 0xFF to EC fan_level_reg0/1,
        //    MUST clear manual_reg to manual_value_off and reset countdown_reg to 0.
        let mut regs = [0u8; 256];
        regs[0x62] = 0x06; // OMCC manual ON
        regs[0x63] = 95; // XFCD active countdown
        regs[0x34] = 30; // fan_level_reg0
        regs[0x35] = 32; // fan_level_reg1
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 55, (30, 32));
        let cfg = AppConfig {
            fan_level_use_ec: true,
            fan_level_need_manual: true,
            ..Default::default()
        };
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );
        plat.release_manual_fan_control().unwrap();

        let ec_writes = ec.writes.lock().unwrap().clone();
        assert!(
            !ec_writes
                .iter()
                .any(|&(r, v)| (r == 0x34 || r == 0x35) && v == u8::MAX),
            "EC mode must never write raw 0xFF to SRP1/SRP2: {:?}",
            ec_writes
        );
        assert!(
            !ec_writes.iter().any(|&(r, v)| r == 0x62 && v == 0x06),
            "release_manual_fan_control must never toggle manual ON before OFF: {:?}",
            ec_writes
        );
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x00);
        assert_eq!(ec.regs.lock().unwrap()[0x63], 0x00);
        assert!(bios.set_levels_calls.lock().unwrap().is_empty());

        // 2. BIOS mode (`fan_level_use_ec = false`, `fan_level_need_manual = true`):
        //    Sends BIOS (0xFF, 0xFF) and clears manual_reg WITHOUT toggling manual ON first.
        let mut regs2 = [0u8; 256];
        regs2[0x62] = 0x06;
        let ec2 = MockEc::new(regs2);
        let bios2 = MockBios::new("8BCD", 55, (30, 32));
        let cfg2 = AppConfig {
            fan_level_use_ec: false,
            fan_level_need_manual: true,
            ..Default::default()
        };
        let plat2 = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg2,
            Some(bios2.clone()),
            Some(ec2.clone()),
            None,
        );
        plat2.release_manual_fan_control().unwrap();

        assert_eq!(
            bios2.set_levels_calls.lock().unwrap().as_slice(),
            &[(u8::MAX, u8::MAX)]
        );
        let ec2_writes = ec2.writes.lock().unwrap().clone();
        assert_eq!(ec2_writes, vec![(0x62, 0x00)]);
    }

    #[test]
    fn test_apply_preset_rebinds_sensors_and_rpm_sources_live() {
        let cfg = AppConfig::default();
        let mut plat = Platform::from_config_and_interfaces("99ZZ", &cfg, None, None, None);
        // Initial fallback preset is default_2022 (0xB0/0xB2 LE16, CPUT=0x57, GPTM=0xB7)
        assert_eq!(plat.fan_rpm_sources[0].reg, 0xB0);
        assert_eq!(plat.fan_rpm_sources[1].reg, 0xB2);

        let mut custom = PlatformPreset::default_2022();
        custom.product_id = "99ZZ".into();
        custom.display_name = "Detected Custom 2024".into();
        custom.fan_speed_reg0 = 0x11;
        custom.fan_speed_reg1 = 0x14;
        custom.rpm_encoding = Some(RpmEncoding::DirectMultiplier8);
        custom.temp_cpu_reg = 0x5A;
        custom.temp_gpu_reg = 0xBA;

        plat.apply_preset(custom, &cfg.models, None);

        assert_eq!(plat.preset.display_name, "Detected Custom 2024");
        assert_eq!(plat.fan_rpm_sources[0].reg, 0x11);
        assert_eq!(
            plat.fan_rpm_sources[0].encoding,
            RpmEncoding::DirectMultiplier8
        );
        assert_eq!(plat.fan_rpm_sources[1].reg, 0x14);
        assert_eq!(
            plat.fan_rpm_sources[1].encoding,
            RpmEncoding::DirectMultiplier8
        );

        let cput = plat.sensors.iter().find(|s| s.name == "CPUT").unwrap();
        let gptm = plat.sensors.iter().find(|s| s.name == "GPTM").unwrap();
        assert_eq!(cput.reg, 0x5A);
        assert_eq!(gptm.reg, 0xBA);

        // Switching back to a preset with default temp_cpu_reg=0 / temp_gpu_reg=0 resets to 0x57 / 0xB7.
        let reset_preset = PlatformPreset::default_2022();
        plat.apply_preset(reset_preset, &cfg.models, None);
        let cput_reset = plat.sensors.iter().find(|s| s.name == "CPUT").unwrap();
        let gptm_reset = plat.sensors.iter().find(|s| s.name == "GPTM").unwrap();
        assert_eq!(cput_reset.reg, 0x57);
        assert_eq!(gptm_reset.reg, 0xB7);
    }

    #[test]
    fn test_has_max_fan_freeze_internal_clamp_and_forced_overrides() {
        let cfg = AppConfig::default();
        let bios = MockBios::new("8C30", 60, (20, 20));
        let ec = MockEc::new([0u8; 256]);
        let plat = Platform::from_config_and_interfaces(
            "8C30",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );
        assert!(plat.has_max_fan_freeze());

        // Safe-by-default set_fan_levels clamps 55 -> 54 internally on HasMaxFanFreeze boards.
        plat.set_fan_levels(55, 60).unwrap();
        assert_eq!(*bios.fan_levels.lock().unwrap(), (54, 54));

        // Reset sentinel (255, 255) is preserved untouched to release manual control.
        plat.set_fan_levels(u8::MAX, u8::MAX).unwrap();
        assert_eq!(*bios.fan_levels.lock().unwrap(), (u8::MAX, u8::MAX));

        // Safe-by-default set_max_fan(true) refuses on HasMaxFanFreeze boards; disabling succeeds.
        let max_err = plat.set_max_fan(true).unwrap_err();
        assert!(matches!(
            max_err,
            crate::error::OmenError::Bios(BiosError::FirmwareSafetySkip("SetMaxFan", _))
        ));
        plat.set_max_fan(false).unwrap();

        // Explicit --force overrides bypass the clamp / refusal.
        plat.set_fan_levels_forced(55, 55).unwrap();
        assert_eq!(*bios.fan_levels.lock().unwrap(), (55, 55));
        plat.set_max_fan_forced(true).unwrap();
    }
}
