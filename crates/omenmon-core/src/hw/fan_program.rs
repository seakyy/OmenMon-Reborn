use crate::config::{AppConfig, FanProgramConfig, SensorSource};
use crate::error::{BiosError, OmenError, Result};
use crate::hw::bios_types::{FanMode, GpuPowerData};
use crate::hw::fan_curve::{
    FanCurve, FanCurveEvaluator, LEVEL_MAX_DEFAULT, resolve_writable_ceiling,
};
use crate::hw::platform::Platform;
use crate::hw::preset::TempPolicy;
use crate::hw::traits::Clock;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// Status severity rating matching C# `FanProgram.Severity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramSeverity {
    Verbose,
    Notice,
    Important,
}

/// Human-readable status update emitted by `FanProgramRunner`, accompanied by
/// structured telemetry fields so CLI/GUI consumers never need to parse `message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatusEvent {
    pub severity: ProgramSeverity,
    pub message: String,
    pub cpu_temp: Option<i32>,
    pub gpu_temp: Option<i32>,
    pub fan1_level: Option<u8>,
    pub fan2_level: Option<u8>,
}

/// Summary of a single `update()` or `tick()` pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TickOutcome {
    pub applied: bool,
    pub deferred_resume_grace: bool,
    pub cpu_temp: u8,
    pub gpu_temp: u8,
    pub effective_cpu_temp: u8,
    pub effective_gpu_temp: u8,
    pub cpu_level: u8,
    pub gpu_level: u8,
    pub countdown_extended: bool,
    pub heartbeat_sent: bool,
    pub status: Option<ProgramStatusEvent>,
}

/// Stateful fan-program controller, XFCD countdown maintainer, AC/Battery profile
/// switcher, and BIOS heartbeat scheduler with full C# `Hardware/FanProgram.cs` parity.
pub struct FanProgramRunner {
    config: AppConfig,
    clock: Arc<dyn Clock>,
    hysteresis_c: u8,

    active_name: String,
    active_fan_mode: FanMode,
    active_gpu_power: GpuPowerData,
    evaluator: Option<FanCurveEvaluator>,

    is_alternate: bool,
    is_enabled: bool,
    is_suspended: bool,

    last_fan_mode: FanMode,
    last_gpu_power: GpuPowerData,
    last_ac_online: Option<bool>,
    gpu_temp_observed: bool,
    gpu_power_supported: Option<bool>,

    last_program_tick: Option<Instant>,
    last_heartbeat: Instant,
    last_status: Option<ProgramStatusEvent>,
    last_outcome: Option<TickOutcome>,
}

impl FanProgramRunner {
    pub fn new(config: AppConfig, clock: Arc<dyn Clock>) -> Self {
        let now = clock.now();
        Self {
            config,
            clock,
            hysteresis_c: 0,
            active_name: String::new(),
            active_fan_mode: FanMode::Default,
            active_gpu_power: GpuPowerData::default(),
            evaluator: None,
            is_alternate: false,
            is_enabled: false,
            is_suspended: false,
            last_fan_mode: FanMode::Default,
            last_gpu_power: GpuPowerData::default(),
            last_ac_online: None,
            gpu_temp_observed: false,
            gpu_power_supported: None,
            last_program_tick: None,
            last_heartbeat: now,
            last_status: None,
            last_outcome: None,
        }
    }

    /// Configures downward curve hysteresis in degrees Celsius (`0` = pure C# step-wise floor).
    pub const fn with_hysteresis(mut self, hysteresis_c: u8) -> Self {
        self.hysteresis_c = hysteresis_c;
        self
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut AppConfig {
        &mut self.config
    }

    pub fn name(&self) -> &str {
        &self.active_name
    }

    pub const fn is_enabled(&self) -> bool {
        self.is_enabled
    }

    pub const fn is_suspended(&self) -> bool {
        self.is_suspended
    }

    pub const fn is_alternate(&self) -> bool {
        self.is_alternate
    }

    pub const fn has_observed_gpu_temperature(&self) -> bool {
        self.gpu_temp_observed
    }

    pub fn last_status(&self) -> Option<&ProgramStatusEvent> {
        self.last_status.as_ref()
    }

    /// Returns the most recent structured [`TickOutcome`] emitted by `update()`.
    pub fn last_outcome(&self) -> Option<&TickOutcome> {
        self.last_outcome.as_ref()
    }

    /// Returns whether BIOS `SetGpuPower` (`0x22`) has been observed as supported (`Some(true)`),
    /// latched as unsupported (`Some(false)`), or not yet probed (`None`).
    pub const fn gpu_power_supported(&self) -> Option<bool> {
        self.gpu_power_supported
    }

    /// Starts (or switches to) the named fan program from `AppConfig::fan_programs`.
    /// Returns `Ok(false)` if the named program does not exist or has no curve points.
    pub fn run(&mut self, platform: &Platform, name: &str, is_alternate: bool) -> Result<bool> {
        let Some(program) = self.find_program(name).cloned() else {
            return Ok(false);
        };

        let configured_max = self.config.fan_level_max.min(LEVEL_MAX_DEFAULT as u16) as u8;
        let Ok(curve) =
            FanCurve::from_program_config_clamped(&program, &platform.preset, configured_max)
        else {
            return Ok(false);
        };

        // Snapshot prior fan mode and GPU power once when transitioning from idle -> enabled
        // so switching AC <-> Battery preserves the pre-program hardware baseline for Terminate().
        if !self.is_enabled && !Self::is_in_resume_grace(platform) {
            self.last_fan_mode = platform.get_fan_mode().unwrap_or(FanMode::Default);
            self.last_gpu_power = platform
                .bios
                .as_ref()
                .and_then(|b| b.get_gpu_power().ok())
                .unwrap_or_default();
        }

        self.active_name = program.name.clone();
        self.active_fan_mode = program.fan_mode;
        self.active_gpu_power = GpuPowerData::from_level(program.gpu_power);
        self.evaluator = Some(FanCurveEvaluator::new(
            curve.with_hysteresis(self.hysteresis_c),
        ));
        self.is_alternate = is_alternate;
        self.is_enabled = true;
        self.is_suspended = false;
        self.last_program_tick = None;

        if self.config.fan_level_need_manual && !Self::is_in_resume_grace(platform) {
            platform.set_manual(true)?;
        }

        let _ = self.update(platform)?;
        Ok(true)
    }

    /// Suspends an active fan program, releasing manual fan control and restoring prior
    /// fan mode and GPU power state (matching C# `FanProgram.Suspend`).
    pub fn suspend(&mut self, platform: &Platform) -> Result<bool> {
        if !self.is_enabled || self.is_suspended {
            return Ok(false);
        }

        self.is_suspended = true;

        if !Self::is_in_resume_grace(platform) {
            self.restore_hardware_baseline(platform, true)?;
        }

        Ok(true)
    }

    /// Marks an active fan program as suspended without calling `restore_hardware_baseline()`.
    ///
    /// Used when an external cooling override (such as Thermal Panic or BIOS Max Fan) takes
    /// immediate ownership of the fans so hardware restore cannot undo the active override.
    pub fn pause_for_override(&mut self) -> bool {
        if !self.is_enabled || self.is_suspended {
            return false;
        }
        self.is_suspended = true;
        true
    }

    /// Resumes a previously suspended fan program (matching C# `FanProgram.Resume`).
    /// If the EC is currently within its resume-grace window, the hardware update is
    /// deferred until the grace window clears.
    pub fn resume(&mut self, platform: &Platform) -> Result<bool> {
        if !self.is_enabled || !self.is_suspended {
            return Ok(false);
        }

        self.is_suspended = false;
        self.last_program_tick = None;

        if self.config.fan_level_need_manual && !Self::is_in_resume_grace(platform) {
            platform.set_manual(true)?;
        }

        let _ = self.update(platform)?;
        Ok(true)
    }

    /// Handles OS suspend notifications (`PBT_APMSUSPEND`), honoring `config.fan_program_suspend`
    /// and arming the EC resume-grace window afterwards.
    pub fn on_system_suspend(
        &mut self,
        platform: &Platform,
        resume_grace_secs: u64,
    ) -> Result<bool> {
        let suspended = if self.config.fan_program_suspend {
            self.suspend(platform)?
        } else {
            false
        };
        if let Some(ref ec) = platform.ec {
            ec.notify_resume(resume_grace_secs);
        }
        Ok(suspended)
    }

    /// Handles OS resume notifications (`PBT_APMRESUMEAUTOMATIC`), arming the EC
    /// resume-grace window BEFORE attempting `resume()` so immediate EC writes are deferred
    /// safely until firmware settles (issue #198).
    pub fn on_system_resume(
        &mut self,
        platform: &Platform,
        resume_grace_secs: u64,
    ) -> Result<bool> {
        if let Some(ref ec) = platform.ec {
            ec.notify_resume(resume_grace_secs);
        }
        if self.config.fan_program_suspend {
            self.resume(platform)
        } else {
            Ok(false)
        }
    }

    /// Terminates the active fan program, restores hardware baseline best-effort, and resets state
    /// (preserving `name()` for post-termination UI status, matching C# `FanProgram.Terminate`).
    pub fn terminate(&mut self, platform: &Platform) -> Result<bool> {
        self.terminate_with_mode_restore(platform, true)
    }

    /// Terminates the active fan program, optionally skipping restoration of `last_fan_mode`
    /// when the caller has already applied an explicit new BIOS fan mode or cooling override.
    pub fn terminate_with_mode_restore(
        &mut self,
        platform: &Platform,
        restore_fan_mode: bool,
    ) -> Result<bool> {
        if !self.is_enabled {
            return Ok(false);
        }

        let restore_res = if !Self::is_in_resume_grace(platform) {
            self.restore_hardware_baseline(platform, restore_fan_mode)
        } else {
            Ok(())
        };

        self.is_alternate = false;
        self.is_enabled = false;
        self.is_suspended = false;
        self.evaluator = None;
        self.active_gpu_power = GpuPowerData::default();
        self.last_fan_mode = FanMode::Default;
        self.last_gpu_power = GpuPowerData::default();
        self.last_program_tick = None;
        self.last_outcome = None;

        self.record_status(ProgramSeverity::Notice, "Fan program ended", None);
        restore_res?;
        Ok(true)
    }

    /// Selects the configured AC (`fan_program_default`) or Battery (`fan_program_default_alt`,
    /// falling back to `fan_program_default`) profile name and `is_alternate` flag.
    pub fn select_profile_for_power(&self, ac_online: bool) -> Option<(&str, bool)> {
        if ac_online {
            let def = self.config.fan_program_default.trim();
            if def.is_empty() {
                None
            } else {
                Some((def, false))
            }
        } else {
            let alt = self.config.fan_program_default_alt.trim();
            if !alt.is_empty() {
                Some((alt, true))
            } else {
                let def = self.config.fan_program_default.trim();
                if def.is_empty() {
                    None
                } else {
                    Some((def, true))
                }
            }
        }
    }

    /// Applies the AC or Battery fan program immediately.
    pub fn apply_power_profile(&mut self, platform: &Platform, ac_online: bool) -> Result<bool> {
        self.last_ac_online = Some(ac_online);
        let Some((prog_name, is_alt)) = self
            .select_profile_for_power(ac_online)
            .map(|(n, alt)| (n.to_string(), alt))
        else {
            return Ok(false);
        };
        self.run(platform, &prog_name, is_alt)
    }

    /// Responds to a confirmed AC/Battery power-state transition (mirrors C# `GuiOp.PowerChange`).
    /// Only switches profiles when the power state actually changed, `auto_config` is enabled,
    /// and either a program is already active or an alternate battery profile is configured.
    pub fn on_power_state_change(&mut self, platform: &Platform, ac_online: bool) -> Result<bool> {
        let changed = self.last_ac_online != Some(ac_online);
        self.last_ac_online = Some(ac_online);

        if !changed
            || !self.config.auto_config
            || (!self.is_enabled && self.config.fan_program_default_alt.trim().is_empty())
        {
            return Ok(false);
        }

        let Some((prog_name, is_alt)) = self
            .select_profile_for_power(ac_online)
            .map(|(n, alt)| (n.to_string(), alt))
        else {
            return Ok(false);
        };

        self.run(platform, &prog_name, is_alt)
    }

    /// Executes one fan-program evaluation pass against `platform`.
    pub fn update(&mut self, platform: &Platform) -> Result<TickOutcome> {
        if !self.is_enabled || self.is_suspended {
            return Ok(TickOutcome::default());
        }

        if Self::is_in_resume_grace(platform) {
            debug!("FanProgramRunner: deferring update while EC is in resume grace");
            return Ok(TickOutcome {
                deferred_resume_grace: true,
                ..Default::default()
            });
        }

        let cpu_temp = Self::read_cpu_temperature(platform);
        let raw_gpu_temp = self.read_gpu_temperature(platform);

        // Issue #66 vs #62 discriminator:
        // - If GPTM has produced any non-zero reading previously, a 0 reading means the dGPU
        //   is parked -> keep GPU fan at idle curve row (0 C).
        // - If GPTM has NEVER produced a non-zero reading, the board has no usable GPU temp
        //   sensor -> track CPU temperature so the GPU fan never stays permanently parked.
        let gpu_observed = self.gpu_temp_observed || platform.has_observed_gpu_temperature();
        let gpu_temp = if raw_gpu_temp == 0 && !gpu_observed {
            cpu_temp
        } else {
            raw_gpu_temp
        };

        let (effective_cpu_temp, effective_gpu_temp) = if self.config.fan_program_shared_temperature
        {
            let shared = cpu_temp.max(gpu_temp);
            (shared, shared)
        } else {
            (cpu_temp, gpu_temp)
        };

        let (raw_cpu_level, raw_gpu_level) = {
            let Some(ref mut eval) = self.evaluator else {
                return Ok(TickOutcome::default());
            };
            eval.evaluate_cpu_gpu(effective_cpu_temp, effective_gpu_temp)
        };

        let configured_max = self.config.fan_level_max.min(LEVEL_MAX_DEFAULT as u16) as u8;
        let ceiling = resolve_writable_ceiling(&platform.preset, configured_max);
        let cpu_level = raw_cpu_level.min(ceiling);
        let gpu_level = raw_gpu_level.min(ceiling);

        let status_msg = format!(
            "CPU {:02} C GPU {:02} C Fans {:02}, {:02}",
            cpu_temp, gpu_temp, cpu_level, gpu_level
        );
        let status = self.record_status(
            ProgramSeverity::Notice,
            status_msg,
            Some((
                i32::from(cpu_temp),
                i32::from(gpu_temp),
                cpu_level,
                gpu_level,
            )),
        );

        self.set_fan_level(platform, cpu_level, gpu_level)?;

        // Update fan mode (skip checking first when fan_program_mode_check_first == false)
        self.update_fan_mode(platform, !self.config.fan_program_mode_check_first, None)?;
        self.update_gpu_power(platform, false, None)?;

        // When fan_program_mode_check_first is false, setting fan mode already resets XFCD.
        // When true, the mode write may be skipped, so extend XFCD countdown explicitly.
        let countdown_extended = if self.config.fan_program_mode_check_first {
            self.update_countdown(platform, false, false)?
        } else {
            false
        };

        self.last_program_tick = Some(self.clock.now());

        let outcome = TickOutcome {
            applied: true,
            deferred_resume_grace: false,
            cpu_temp,
            gpu_temp,
            effective_cpu_temp,
            effective_gpu_temp,
            cpu_level,
            gpu_level,
            countdown_extended,
            heartbeat_sent: false,
            status: Some(status),
        };
        self.last_outcome = Some(outcome.clone());

        Ok(outcome)
    }

    /// Updates the EC manual-mode countdown register (`XFCD`) when below
    /// `update_program_interval + fan_countdown_extend_threshold`, or unconditionally
    /// when `force_update` is true (matching C# `FanProgram.UpdateCountdown`).
    pub fn update_countdown(
        &self,
        platform: &Platform,
        force_update: bool,
        skip_zero: bool,
    ) -> Result<bool> {
        if Self::is_in_resume_grace(platform) {
            debug!("FanProgramRunner: deferring XFCD countdown extend during resume grace");
            return Ok(false);
        }

        let countdown = if force_update {
            1u16
        } else {
            platform.get_countdown()? as u16
        };

        if skip_zero && countdown == 0 {
            return Ok(false);
        }

        let threshold = self
            .config
            .update_program_interval
            .saturating_add(self.config.fan_countdown_extend_threshold);

        if force_update || countdown < threshold {
            let extend_secs = self
                .config
                .fan_countdown_extend_interval
                .min(u8::MAX as u16) as u8;
            platform.set_countdown(extend_secs)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Evaluates the periodic BIOS heartbeat timer using `self.clock`.
    ///
    /// - Disabled when `bios_heartbeat_interval_ms == 0`.
    /// - Paused on battery when `bios_heartbeat_pause_on_battery == true` and `!ac_online`
    ///   (prevents HP firmware from triggering unexpected hibernation on battery).
    /// - Deferred while `ec.is_in_resume_grace()` is true.
    pub fn tick_heartbeat(&mut self, platform: &Platform, ac_online: bool) -> Result<bool> {
        if self.config.bios_heartbeat_interval_ms == 0 {
            return Ok(false);
        }

        let now = self.clock.now();
        let interval = Duration::from_millis(self.config.bios_heartbeat_interval_ms as u64);
        if now.saturating_duration_since(self.last_heartbeat) < interval {
            return Ok(false);
        }

        self.last_heartbeat = now;

        if self.config.bios_heartbeat_pause_on_battery && !ac_online {
            return Ok(false);
        }

        if Self::is_in_resume_grace(platform) {
            debug!("FanProgramRunner: skipping BIOS heartbeat during resume grace");
            return Ok(false);
        }

        if let Some(ref bios) = platform.bios {
            let _ = bios.get_fan_count()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Unified periodic monitor tick combining:
    /// 1. Scheduled fan-program `update()` (every `update_program_interval` seconds), or
    ///    `fan_countdown_extend_always` XFCD extension when no program is active.
    /// 2. Scheduled BIOS heartbeat (`bios_heartbeat_interval_ms` / `bios_heartbeat_pause_on_battery`).
    pub fn tick(&mut self, platform: &Platform, ac_online: bool) -> Result<TickOutcome> {
        let now = self.clock.now();
        let prog_interval = Duration::from_secs(self.config.update_program_interval.max(1) as u64);
        let prog_due = self
            .last_program_tick
            .map(|last| now.saturating_duration_since(last) >= prog_interval)
            .unwrap_or(true);

        let mut outcome = if prog_due {
            if self.is_enabled && !self.is_suspended {
                self.update(platform)?
            } else if !self.is_enabled && self.config.fan_countdown_extend_always {
                if Self::is_in_resume_grace(platform) {
                    TickOutcome {
                        deferred_resume_grace: true,
                        ..Default::default()
                    }
                } else {
                    let extended = self.update_countdown(platform, false, true)?;
                    self.last_program_tick = Some(now);
                    TickOutcome {
                        countdown_extended: extended,
                        ..Default::default()
                    }
                }
            } else {
                TickOutcome::default()
            }
        } else {
            TickOutcome::default()
        };

        outcome.heartbeat_sent = self.tick_heartbeat(platform, ac_online)?;
        Ok(outcome)
    }

    fn find_program(&self, name: &str) -> Option<&FanProgramConfig> {
        let target = name.trim();
        if target.is_empty() {
            return None;
        }
        self.config.fan_programs.get(target).or_else(|| {
            self.config
                .fan_programs
                .iter()
                .find(|(k, _)| k.trim().eq_ignore_ascii_case(target))
                .map(|(_, v)| v)
        })
    }

    fn is_in_resume_grace(platform: &Platform) -> bool {
        platform
            .ec
            .as_ref()
            .is_some_and(|ec| ec.is_in_resume_grace())
    }

    fn read_cpu_temperature(platform: &Platform) -> u8 {
        let cput_reg = if platform.preset.temp_cpu_reg != 0 {
            platform.preset.temp_cpu_reg
        } else {
            platform
                .sensors
                .iter()
                .find(|s| s.source == SensorSource::Ec && s.name.eq_ignore_ascii_case("CPUT"))
                .map(|s| s.reg)
                .unwrap_or(0x57)
        };

        let policy = platform
            .preset
            .temp_policy
            .unwrap_or(TempPolicy::MaxOfCputAndWmi);

        let ec_temp = if matches!(policy, TempPolicy::BiosOnly) {
            0
        } else {
            platform
                .ec
                .as_ref()
                .and_then(|ec| ec.read_byte(cput_reg).ok())
                .filter(|&v| v > 0 && v <= platform.max_believable_temp)
                .unwrap_or(0)
        };

        let bios_temp = if matches!(policy, TempPolicy::EcOnly) {
            0
        } else {
            platform
                .bios
                .as_ref()
                .and_then(|bios| bios.get_temperature().ok())
                .filter(|&v| v > 0 && v <= platform.max_believable_temp)
                .unwrap_or(0)
        };

        ec_temp.max(bios_temp)
    }

    fn read_gpu_temperature(&mut self, platform: &Platform) -> u8 {
        let gptm_reg = if platform.preset.temp_gpu_reg != 0 {
            platform.preset.temp_gpu_reg
        } else {
            platform
                .sensors
                .iter()
                .find(|s| s.source == SensorSource::Ec && s.name.eq_ignore_ascii_case("GPTM"))
                .map(|s| s.reg)
                .unwrap_or(0xB7)
        };

        if let Some(ref ec) = platform.ec
            && let Ok(val) = ec.read_byte(gptm_reg)
            && val > 0
            && val <= platform.max_believable_temp
        {
            self.gpu_temp_observed = true;
            return val;
        }
        0
    }

    fn set_fan_level(&self, platform: &Platform, fan0: u8, fan1: u8) -> Result<()> {
        // Issue #39: clear stale fan-off latch before writing levels so GPU fan doesn't
        // remain parked. Deliberately do NOT clear max-fan latch (Thermal Panic override).
        if let Some(ref ec) = platform.ec
            && matches!(ec.read_byte(platform.preset.switch_reg), Ok(0x02))
            && let Err(e) = platform.set_fan_off(false)
        {
            warn!("FanProgramRunner: failed to clear stale fan-off latch: {e}");
        }
        platform.set_fan_levels(fan0, fan1)
    }

    fn restore_hardware_baseline(
        &mut self,
        platform: &Platform,
        restore_fan_mode: bool,
    ) -> Result<()> {
        // Execute every restoration step best-effort so a single transient BIOS/EC error
        // never leaves fans stuck in manual mode or wrong power state.
        let mut first_err = None;
        if let Some(ref ec) = platform.ec
            && matches!(ec.read_byte(platform.preset.switch_reg), Ok(0x02))
            && let Err(e) = platform.set_fan_off(false)
        {
            warn!("FanProgramRunner: restore clear stale fan-off latch failed: {e}");
        }
        if let Err(e) = platform.release_manual_fan_control() {
            warn!("FanProgramRunner: restore release_manual_fan_control failed: {e}");
            first_err.get_or_insert(e);
        }
        if restore_fan_mode
            && let Err(e) = self.update_fan_mode(platform, true, Some(self.last_fan_mode))
        {
            warn!("FanProgramRunner: restore fan_mode failed: {e}");
            first_err.get_or_insert(e);
        }
        if let Err(e) = self.update_gpu_power(platform, true, Some(self.last_gpu_power)) {
            warn!("FanProgramRunner: restore gpu_power failed: {e}");
            first_err.get_or_insert(e);
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn update_fan_mode(
        &self,
        platform: &Platform,
        force_update: bool,
        mode: Option<FanMode>,
    ) -> Result<()> {
        let target = mode.unwrap_or(self.active_fan_mode);
        if (force_update || platform.get_fan_mode().ok() != Some(target)) && platform.bios.is_some()
        {
            platform.set_fan_mode(target)?;
        }
        Ok(())
    }

    fn is_unsupported_gpu_power_error(err: &BiosError) -> bool {
        matches!(
            err,
            BiosError::CommandUnavailable
                | BiosError::ErrorCode(1 | 3 | 4 | 6 | 46)
                | BiosError::FirmwareSafetySkip(_, _)
        )
    }

    fn latch_gpu_power_unsupported(&mut self, platform: &Platform, err: &BiosError) {
        if self.gpu_power_supported != Some(false) {
            warn!(
                "FanProgramRunner: BIOS SetGpuPower (0x22) is unsupported on board '{}' ({}); \
                 latching GPU power control off for this session so fan curve, XFCD countdown, \
                 and BIOS heartbeat continue cleanly.",
                platform.product_id, err
            );
            self.gpu_power_supported = Some(false);
        }
    }

    fn update_gpu_power(
        &mut self,
        platform: &Platform,
        force_update: bool,
        power: Option<GpuPowerData>,
    ) -> Result<()> {
        if self.gpu_power_supported == Some(false) {
            return Ok(());
        }
        let Some(ref bios) = platform.bios else {
            return Ok(());
        };
        let target = power.unwrap_or(self.active_gpu_power);
        let interval = Duration::from_millis(u64::from(self.config.gpu_power_set_interval));

        let needs_update = if force_update {
            true
        } else {
            match bios.get_gpu_power() {
                Ok(c) => c.custom_tgp != target.custom_tgp || c.ppab != target.ppab,
                Err(err) if Self::is_unsupported_gpu_power_error(&err) => {
                    self.latch_gpu_power_unsupported(platform, &err);
                    return Ok(());
                }
                Err(_) => true,
            }
        };

        if needs_update {
            match bios.set_gpu_power_with_interval(&target, interval) {
                Ok(()) => {
                    self.gpu_power_supported = Some(true);
                }
                Err(err) if Self::is_unsupported_gpu_power_error(&err) => {
                    self.latch_gpu_power_unsupported(platform, &err);
                    return Ok(());
                }
                Err(err) => return Err(OmenError::Bios(err)),
            }
        }
        Ok(())
    }

    fn record_status(
        &mut self,
        severity: ProgramSeverity,
        message: impl Into<String>,
        metrics: Option<(i32, i32, u8, u8)>,
    ) -> ProgramStatusEvent {
        let (cpu_temp, gpu_temp, fan1_level, fan2_level) = match metrics {
            Some((ct, gt, f1, f2)) => (Some(ct), Some(gt), Some(f1), Some(f2)),
            None => (None, None, None, None),
        };
        let evt = ProgramStatusEvent {
            severity,
            message: message.into(),
            cpu_temp,
            gpu_temp,
            fan1_level,
            fan2_level,
        };
        self.last_status = Some(evt.clone());
        evt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{FanProgramConfig, FanProgramLevelConfig};
    use crate::error::{BiosError, BiosResult, EcResult};
    use crate::hw::bios_types::*;
    use crate::hw::ec_trace::EcTraceEntry;
    use crate::hw::traits::{BiosClient, EcIo};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    struct FakeClock {
        now: Mutex<Instant>,
    }

    impl FakeClock {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                now: Mutex::new(Instant::now()),
            })
        }

        fn advance(&self, dur: Duration) {
            *self.now.lock().unwrap() += dur;
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            *self.now.lock().unwrap()
        }

        fn sleep(&self, dur: Duration) {
            self.advance(dur);
        }
    }

    struct MockEc {
        regs: Mutex<[u8; 256]>,
        writes: Mutex<Vec<(u8, u8)>>,
        resume_grace: AtomicBool,
    }

    impl MockEc {
        fn new(regs: [u8; 256]) -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new(regs),
                writes: Mutex::new(Vec::new()),
                resume_grace: AtomicBool::new(false),
            })
        }

        fn set_reg(&self, reg: u8, val: u8) {
            self.regs.lock().unwrap()[reg as usize] = val;
        }

        fn set_resume_grace(&self, active: bool) {
            self.resume_grace.store(active, Ordering::SeqCst);
        }

        fn writes(&self) -> Vec<(u8, u8)> {
            self.writes.lock().unwrap().clone()
        }

        fn clear_writes(&self) {
            self.writes.lock().unwrap().clear();
        }
    }

    impl EcIo for MockEc {
        fn read_byte(&self, reg: u8) -> EcResult<u8> {
            Ok(self.regs.lock().unwrap()[reg as usize])
        }
        fn read_word(&self, reg: u8) -> EcResult<u16> {
            let g = self.regs.lock().unwrap();
            Ok((g[reg as usize] as u16) | ((g[reg.wrapping_add(1) as usize] as u16) << 8))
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
            self.resume_grace.load(Ordering::SeqCst)
        }
        fn notify_resume(&self, secs: u64) {
            self.resume_grace.store(secs > 0, Ordering::SeqCst);
        }
        fn lock_timeout_count(&self) -> u64 {
            0
        }
    }

    struct MockBios {
        board_id: String,
        temp: Mutex<u8>,
        fan_levels: Mutex<(u8, u8)>,
        set_levels_calls: Mutex<Vec<(u8, u8)>>,
        set_mode_calls: Mutex<Vec<FanMode>>,
        gpu_power: Mutex<GpuPowerData>,
        set_gpu_power_calls: Mutex<Vec<GpuPowerData>>,
        fan_count_calls: AtomicU32,
    }

    impl MockBios {
        fn new(board_id: &str, temp: u8) -> Arc<Self> {
            Arc::new(Self {
                board_id: board_id.to_string(),
                temp: Mutex::new(temp),
                fan_levels: Mutex::new((20, 20)),
                set_levels_calls: Mutex::new(Vec::new()),
                set_mode_calls: Mutex::new(Vec::new()),
                gpu_power: Mutex::new(GpuPowerData::from_level(GpuPowerLevel::Minimum)),
                set_gpu_power_calls: Mutex::new(Vec::new()),
                fan_count_calls: AtomicU32::new(0),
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
            self.fan_count_calls.fetch_add(1, Ordering::SeqCst);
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
        fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
            self.set_mode_calls.lock().unwrap().push(mode);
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
            Ok(*self.gpu_power.lock().unwrap())
        }
        fn set_gpu_power(&self, power: &GpuPowerData) -> BiosResult<()> {
            *self.gpu_power.lock().unwrap() = *power;
            self.set_gpu_power_calls.lock().unwrap().push(*power);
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

    fn make_test_config() -> AppConfig {
        let mut cfg = AppConfig::code_defaults();
        cfg.auto_config = true;
        cfg.fan_program_default = "Power".into();
        cfg.fan_program_default_alt = "Silent".into();
        cfg.update_program_interval = 15;
        cfg.fan_countdown_extend_interval = 120;
        cfg.fan_countdown_extend_threshold = 5;
        cfg.bios_heartbeat_interval_ms = 30_000;
        cfg.bios_heartbeat_pause_on_battery = true;

        cfg.fan_programs.insert(
            "Power".into(),
            FanProgramConfig {
                name: "Power".into(),
                fan_mode: FanMode::Performance,
                gpu_power: GpuPowerLevel::Maximum,
                levels: vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: 10,
                        gpu_level: 12,
                    },
                    FanProgramLevelConfig {
                        temperature: 50,
                        cpu_level: 25,
                        gpu_level: 28,
                    },
                    FanProgramLevelConfig {
                        temperature: 70,
                        cpu_level: 40,
                        gpu_level: 44,
                    },
                    FanProgramLevelConfig {
                        temperature: 85,
                        cpu_level: 55,
                        gpu_level: 55,
                    },
                ],
            },
        );

        cfg.fan_programs.insert(
            "Silent".into(),
            FanProgramConfig {
                name: "Silent".into(),
                fan_mode: FanMode::Default,
                gpu_power: GpuPowerLevel::Minimum,
                levels: vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: 15,
                        gpu_level: 15,
                    },
                    FanProgramLevelConfig {
                        temperature: 75,
                        cpu_level: 35,
                        gpu_level: 35,
                    },
                ],
            },
        );
        cfg
    }

    #[test]
    fn test_independent_vs_shared_temperature_and_gpu_fallback() {
        let mut regs = [0u8; 256];
        regs[0x57] = 72; // CPUT = 72 C
        regs[0xB7] = 45; // GPTM = 45 C (observed)
        regs[0x95] = FanMode::Default as u8;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 70);
        let cfg = make_test_config();
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );

        let clock = FakeClock::new();
        let mut runner = FanProgramRunner::new(cfg.clone(), clock.clone());
        assert!(runner.run(&plat, "Power", false).unwrap());

        // Independent mode: CPU=72 -> 40, GPU=45 -> 12
        assert_eq!(*bios.fan_levels.lock().unwrap(), (40, 12));
        assert!(runner.has_observed_gpu_temperature());

        // dGPU parks (GPTM=0) AFTER observation -> GPU stays at idle row 12 (issue #66)
        ec.set_reg(0xB7, 0);
        let out = runner.update(&plat).unwrap();
        assert_eq!((out.cpu_level, out.gpu_level), (40, 12));

        // Shared temperature mode: max(72, 0) = 72 -> CPU=40, GPU=44
        runner.config_mut().fan_program_shared_temperature = true;
        let out_shared = runner.update(&plat).unwrap();
        assert_eq!(
            (out_shared.effective_cpu_temp, out_shared.effective_gpu_temp),
            (72, 72)
        );
        assert_eq!((out_shared.cpu_level, out_shared.gpu_level), (40, 44));

        // Fresh runner where GPTM was NEVER observed (0 from boot -> issue #62 fallback to CPU temp)
        let mut runner2 = FanProgramRunner::new(cfg, clock);
        assert!(runner2.run(&plat, "Power", false).unwrap());
        assert!(!runner2.has_observed_gpu_temperature());
        assert_eq!(*bios.fan_levels.lock().unwrap(), (40, 44));
    }

    #[test]
    fn test_mode_check_first_and_xfcd_countdown_extension() {
        let mut regs = [0u8; 256];
        regs[0x57] = 55;
        regs[0xB7] = 55;
        regs[0x95] = FanMode::Performance as u8; // already in target mode
        regs[0x63] = 10; // XFCD < (15 + 5 = 20) -> must extend to 120
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 55);

        let mut cfg = make_test_config();
        cfg.fan_program_mode_check_first = true;
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );

        let clock = FakeClock::new();
        let mut runner = FanProgramRunner::new(cfg, clock);
        assert!(runner.run(&plat, "Power", false).unwrap());

        // Mode already matched Performance -> set_fan_mode must NOT be called
        assert!(bios.set_mode_calls.lock().unwrap().is_empty());
        // Countdown was 10 < 20 -> extended to 120 via XFCD (0x63)
        assert_eq!(ec.read_byte(0x63).unwrap(), 120);

        // Next update with countdown == 120 (>= 20) -> XFCD not written again
        ec.clear_writes();
        let out = runner.update(&plat).unwrap();
        assert!(!out.countdown_extended);
        assert!(ec.writes().iter().all(|&(reg, _)| reg != 0x63));
    }

    #[test]
    fn test_countdown_extend_always_when_program_disabled() {
        let mut regs = [0u8; 256];
        regs[0x63] = 12; // active countdown < 20
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 50);

        let mut cfg = make_test_config();
        cfg.fan_countdown_extend_always = true;
        let plat =
            Platform::from_config_and_interfaces("8BCD", &cfg, Some(bios), Some(ec.clone()), None);
        let clock = FakeClock::new();
        let mut runner = FanProgramRunner::new(cfg, clock.clone());

        // Countdown is 12 -> extended to 120 even though no fan program is enabled
        let out = runner.tick(&plat, true).unwrap();
        assert!(out.countdown_extended);
        assert_eq!(ec.read_byte(0x63).unwrap(), 120);

        // When countdown == 0 (skip_zero=true), extend_always leaves 0 untouched
        ec.set_reg(0x63, 0);
        clock.advance(Duration::from_secs(16));
        let out2 = runner.tick(&plat, true).unwrap();
        assert!(!out2.countdown_extended);
        assert_eq!(ec.read_byte(0x63).unwrap(), 0);
    }

    #[test]
    fn test_suspend_resume_and_resume_grace_deferral() {
        let mut regs = [0u8; 256];
        regs[0x57] = 75;
        regs[0xB7] = 60;
        regs[0x95] = FanMode::Default as u8;
        regs[0xF4] = 0x02; // stale fan-off latch (issue #39)
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 75);

        let mut cfg = make_test_config();
        cfg.fan_level_need_manual = true;
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );
        let clock = FakeClock::new();
        let mut runner = FanProgramRunner::new(cfg, clock.clone());

        assert!(runner.run(&plat, "Power", false).unwrap());
        // Stale fan-off latch cleared to 0x00
        assert_eq!(ec.read_byte(0xF4).unwrap(), 0x00);

        // System suspend restores baseline (0xFF, 0xFF), manual off, Default mode, Minimum GPU power
        assert!(runner.on_system_suspend(&plat, 15).unwrap());
        assert!(runner.is_suspended());
        assert_eq!(*bios.fan_levels.lock().unwrap(), (0xFF, 0xFF));
        assert_eq!(
            bios.set_mode_calls.lock().unwrap().last(),
            Some(&FanMode::Default)
        );
        assert!(ec.is_in_resume_grace());

        // System resume arms resume grace and defers EC writes
        bios.set_levels_calls.lock().unwrap().clear();
        assert!(runner.on_system_resume(&plat, 15).unwrap());
        assert!(!runner.is_suspended());
        assert!(bios.set_levels_calls.lock().unwrap().is_empty());

        let deferred = runner.tick(&plat, true).unwrap();
        assert!(deferred.deferred_resume_grace);
        assert!(!deferred.applied);
        assert!(bios.set_levels_calls.lock().unwrap().is_empty());

        // Grace expires -> next tick immediately applies fan program
        ec.set_resume_grace(false);
        let applied = runner.tick(&plat, true).unwrap();
        assert!(!applied.deferred_resume_grace);
        assert!(applied.applied);
        assert_eq!((applied.cpu_level, applied.gpu_level), (40, 28));

        // Terminate restores baseline and preserves name
        assert!(runner.terminate(&plat).unwrap());
        assert!(!runner.is_enabled());
        assert_eq!(runner.name(), "Power");
        assert_eq!(*bios.fan_levels.lock().unwrap(), (0xFF, 0xFF));
    }

    #[test]
    fn test_ac_vs_battery_profile_selection_and_freeze_board_ceiling() {
        let mut regs = [0u8; 256];
        regs[0x57] = 90; // High temp -> curve asks for level 55
        regs[0xB7] = 90;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8C30", 90); // 8C30 is a MAX_FAN_FREEZE_BOARDS model!

        let cfg = make_test_config();
        let plat =
            Platform::from_config_and_interfaces("8C30", &cfg, Some(bios.clone()), Some(ec), None);
        let clock = FakeClock::new();
        let mut runner = FanProgramRunner::new(cfg, clock);

        // AC online -> selects "Power", clamped to 54 (NEVER 55!) on freeze board 8C30
        assert!(runner.on_power_state_change(&plat, true).unwrap());
        assert_eq!(runner.name(), "Power");
        assert!(!runner.is_alternate());
        assert_eq!(*bios.fan_levels.lock().unwrap(), (54, 54));

        // Battery -> switches to "Silent"
        assert!(runner.on_power_state_change(&plat, false).unwrap());
        assert_eq!(runner.name(), "Silent");
        assert!(runner.is_alternate());
        assert_eq!(*bios.fan_levels.lock().unwrap(), (35, 35));

        // Duplicate battery notification -> no-op
        assert!(!runner.on_power_state_change(&plat, false).unwrap());
    }

    #[test]
    fn test_bios_heartbeat_timer_and_pause_on_battery() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8BCD", 50);
        let cfg = make_test_config(); // 30_000 ms interval, pause_on_battery = true
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );
        let clock = FakeClock::new();
        let mut runner = FanProgramRunner::new(cfg, clock.clone());

        // Before 30s elapsed -> no heartbeat
        clock.advance(Duration::from_secs(29));
        assert!(!runner.tick_heartbeat(&plat, true).unwrap());
        assert_eq!(bios.fan_count_calls.load(Ordering::SeqCst), 0);

        // At 30s on AC -> heartbeat fires!
        clock.advance(Duration::from_secs(1));
        assert!(runner.tick_heartbeat(&plat, true).unwrap());
        assert_eq!(bios.fan_count_calls.load(Ordering::SeqCst), 1);

        // At 60s on Battery with pause_on_battery=true -> skipped!
        clock.advance(Duration::from_secs(30));
        assert!(!runner.tick_heartbeat(&plat, false).unwrap());
        assert_eq!(bios.fan_count_calls.load(Ordering::SeqCst), 1);

        // Disable pause_on_battery -> fires on Battery at 90s
        runner.config_mut().bios_heartbeat_pause_on_battery = false;
        clock.advance(Duration::from_secs(30));
        assert!(runner.tick_heartbeat(&plat, false).unwrap());
        assert_eq!(bios.fan_count_calls.load(Ordering::SeqCst), 2);

        // Resume grace active -> skipped at 120s
        ec.set_resume_grace(true);
        clock.advance(Duration::from_secs(30));
        assert!(!runner.tick_heartbeat(&plat, true).unwrap());
        assert_eq!(bios.fan_count_calls.load(Ordering::SeqCst), 2);

        // Interval 0 -> disabled
        ec.set_resume_grace(false);
        runner.config_mut().bios_heartbeat_interval_ms = 0;
        clock.advance(Duration::from_secs(60));
        assert!(!runner.tick_heartbeat(&plat, true).unwrap());
        assert_eq!(bios.fan_count_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn test_terminate_best_effort_restores_manual_mode_and_gpu_power_on_fan_level_error_and_honors_interval()
     {
        struct FlakyRestoreBios {
            inner: Arc<MockBios>,
            fail_auto_level: AtomicBool,
            recorded_intervals: Mutex<Vec<Duration>>,
        }
        impl BiosClient for FlakyRestoreBios {
            fn board_id(&self) -> &str {
                self.inner.board_id()
            }
            fn send_raw(&self, c: u32, t: u32, i: &[u8], o: usize) -> BiosResult<Vec<u8>> {
                self.inner.send_raw(c, t, i, o)
            }
            fn get_temperature(&self) -> BiosResult<u8> {
                self.inner.get_temperature()
            }
            fn get_fan_count(&self) -> BiosResult<u8> {
                self.inner.get_fan_count()
            }
            fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
                self.inner.get_fan_level()
            }
            fn set_fan_level(&self, f1: u8, f2: u8) -> BiosResult<()> {
                if self.fail_auto_level.load(Ordering::SeqCst) && f1 == u8::MAX && f2 == u8::MAX {
                    return Err(BiosError::CommandUnavailable);
                }
                self.inner.set_fan_level(f1, f2)
            }
            fn set_fan_mode(&self, m: FanMode) -> BiosResult<()> {
                self.inner.set_fan_mode(m)
            }
            fn get_max_fan(&self) -> BiosResult<bool> {
                self.inner.get_max_fan()
            }
            fn set_max_fan(&self, e: bool) -> BiosResult<()> {
                self.inner.set_max_fan(e)
            }
            fn get_fan_table(&self) -> BiosResult<FanTable> {
                self.inner.get_fan_table()
            }
            fn set_fan_table(&self, t: &FanTable) -> BiosResult<()> {
                self.inner.set_fan_table(t)
            }
            fn get_fan_type(&self) -> BiosResult<u8> {
                self.inner.get_fan_type()
            }
            fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
                self.inner.get_gpu_power()
            }
            fn set_gpu_power(&self, p: &GpuPowerData) -> BiosResult<()> {
                self.inner.set_gpu_power(p)
            }
            fn set_gpu_power_with_interval(
                &self,
                p: &GpuPowerData,
                iv: Duration,
            ) -> BiosResult<()> {
                self.recorded_intervals.lock().unwrap().push(iv);
                self.inner.set_gpu_power(p)
            }
            fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
                self.inner.get_gpu_mode()
            }
            fn set_gpu_mode(&self, m: GpuMode) -> BiosResult<()> {
                self.inner.set_gpu_mode(m)
            }
            fn get_system_data(&self) -> BiosResult<SystemData> {
                self.inner.get_system_data()
            }
            fn get_adapter(&self) -> BiosResult<AdapterStatus> {
                self.inner.get_adapter()
            }
            fn get_born_date(&self) -> BiosResult<String> {
                self.inner.get_born_date()
            }
            fn get_kbd_type(&self) -> BiosResult<KbdType> {
                self.inner.get_kbd_type()
            }
            fn has_backlight(&self) -> BiosResult<bool> {
                self.inner.has_backlight()
            }
            fn get_backlight(&self) -> BiosResult<Backlight> {
                self.inner.get_backlight()
            }
            fn set_backlight(&self, v: Backlight) -> BiosResult<()> {
                self.inner.set_backlight(v)
            }
            fn has_kbd_color_support(&self) -> BiosResult<bool> {
                self.inner.has_kbd_color_support()
            }
            fn get_color_table(&self) -> BiosResult<ColorTable> {
                self.inner.get_color_table()
            }
            fn set_color_table(&self, t: &ColorTable) -> BiosResult<()> {
                self.inner.set_color_table(t)
            }
            fn get_anim_table(&self) -> BiosResult<AnimTable> {
                self.inner.get_anim_table()
            }
            fn set_anim_table(&self, t: &AnimTable) -> BiosResult<()> {
                self.inner.set_anim_table(t)
            }
            fn set_cpu_power(&self, p: &CpuPowerData) -> BiosResult<()> {
                self.inner.set_cpu_power(p)
            }
            fn has_overclock(&self) -> BiosResult<u8> {
                self.inner.has_overclock()
            }
            fn has_memory_overclock(&self) -> BiosResult<u8> {
                self.inner.has_memory_overclock()
            }
            fn set_memory_xmp(&self, e: bool) -> BiosResult<()> {
                self.inner.set_memory_xmp(e)
            }
            fn has_undervolt_bios(&self) -> BiosResult<u8> {
                self.inner.has_undervolt_bios()
            }
            fn get_throttling(&self) -> BiosResult<Throttling> {
                self.inner.get_throttling()
            }
            fn set_idle(&self, o: bool) -> BiosResult<()> {
                self.inner.set_idle(o)
            }
        }

        let mut regs = [0u8; 256];
        regs[0x57] = 65;
        regs[0xB7] = 55;
        regs[0x95] = FanMode::Default as u8;
        let ec = MockEc::new(regs);
        let mock_bios = MockBios::new("8BCD", 65);
        let flaky = Arc::new(FlakyRestoreBios {
            inner: mock_bios.clone(),
            fail_auto_level: AtomicBool::new(true),
            recorded_intervals: Mutex::new(Vec::new()),
        });

        let mut cfg = make_test_config();
        cfg.fan_level_need_manual = true;
        cfg.gpu_power_set_interval = 375;

        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(flaky.clone()),
            Some(ec.clone()),
            None,
        );
        let mut runner = FanProgramRunner::new(cfg, FakeClock::new());
        assert!(runner.run(&plat, "Power", false).unwrap());
        assert!(plat.get_manual().unwrap());
        assert_eq!(
            flaky.recorded_intervals.lock().unwrap().as_slice(),
            &[Duration::from_millis(375)]
        );

        // Terminate fails on set_fan_level(0xFF, 0xFF), yet MUST still clear manual mode,
        // restore FanMode::Default, restore GPU power with 375ms interval, and mark disabled.
        assert!(runner.terminate(&plat).is_err());
        assert!(!runner.is_enabled());
        assert!(!plat.get_manual().unwrap());
        assert_eq!(
            mock_bios.set_mode_calls.lock().unwrap().last(),
            Some(&FanMode::Default)
        );
        assert_eq!(
            *mock_bios.gpu_power.lock().unwrap(),
            GpuPowerData::from_level(GpuPowerLevel::Minimum)
        );
        assert_eq!(
            flaky.recorded_intervals.lock().unwrap().as_slice(),
            &[Duration::from_millis(375), Duration::from_millis(375)]
        );
    }

    #[test]
    fn test_terminate_with_mode_restore_false_and_pause_for_override() {
        let mut regs = [0u8; 256];
        regs[0x57] = 62;
        regs[0xB7] = 52;
        regs[0x95] = FanMode::Default as u8;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 62);
        let cfg = make_test_config();
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );
        let mut runner = FanProgramRunner::new(cfg, FakeClock::new());

        // Start "Power" program while prior mode is Default
        assert!(runner.run(&plat, "Power", false).unwrap());
        assert!(runner.is_enabled());
        assert!(!runner.is_suspended());

        // pause_for_override marks suspended WITHOUT touching BIOS/EC registers
        let mode_calls_before = bios.set_mode_calls.lock().unwrap().len();
        let level_before = *bios.fan_levels.lock().unwrap();
        assert!(runner.pause_for_override());
        assert!(runner.is_suspended());
        assert!(!runner.pause_for_override()); // idempotent
        assert_eq!(bios.set_mode_calls.lock().unwrap().len(), mode_calls_before);
        assert_eq!(*bios.fan_levels.lock().unwrap(), level_before);

        // Resume restores curve ticks, then caller sets FanMode::Cool and calls
        // terminate_with_mode_restore(&plat, false) -> Cool MUST NOT be reverted to Default.
        assert!(runner.resume(&plat).unwrap());
        plat.set_fan_mode(FanMode::Cool).unwrap();
        assert!(runner.terminate_with_mode_restore(&plat, false).unwrap());
        assert!(!runner.is_enabled());
        assert_eq!(
            bios.set_mode_calls.lock().unwrap().last(),
            Some(&FanMode::Cool)
        );
        assert_eq!(*bios.fan_levels.lock().unwrap(), (u8::MAX, u8::MAX));
    }

    #[test]
    fn test_restore_hardware_baseline_ec_mode_never_writes_ff_to_ec_levels() {
        let mut regs = [0u8; 256];
        regs[0x57] = 65;
        regs[0xB7] = 55;
        regs[0x95] = FanMode::Default as u8;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD", 65);

        let mut cfg = make_test_config();
        cfg.fan_level_use_ec = true;
        cfg.fan_level_need_manual = true;
        let plat = Platform::from_config_and_interfaces(
            "8BCD",
            &cfg,
            Some(bios.clone()),
            Some(ec.clone()),
            None,
        );
        let mut runner = FanProgramRunner::new(cfg, FakeClock::new());
        assert!(runner.run(&plat, "Power", false).unwrap());
        ec.writes.lock().unwrap().clear();

        assert!(runner.terminate(&plat).unwrap());
        let writes = ec.writes.lock().unwrap().clone();
        assert!(
            !writes
                .iter()
                .any(|&(r, v)| (r == 0x34 || r == 0x35) && v == u8::MAX),
            "restore_hardware_baseline must not write 0xFF to EC SRP1/SRP2: {:?}",
            writes
        );
        assert!(
            !writes.iter().any(|&(r, v)| r == 0x62 && v == 0x06),
            "restore_hardware_baseline must not toggle manual ON before OFF: {:?}",
            writes
        );
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x00);
        assert_eq!(ec.regs.lock().unwrap()[0x63], 0x00);
    }

    #[test]
    fn test_unsupported_set_gpu_power_latches_once_no_storm_and_structured_status() {
        struct UnsupportedGpuPowerBios {
            inner: Arc<MockBios>,
            err_kind: fn() -> BiosError,
            fail_get: bool,
            get_gpu_attempts: AtomicU32,
            set_gpu_attempts: AtomicU32,
        }

        impl BiosClient for UnsupportedGpuPowerBios {
            fn board_id(&self) -> &str {
                self.inner.board_id()
            }
            fn send_raw(
                &self,
                cmd: u32,
                cmd_type: u32,
                input: &[u8],
                out_size: usize,
            ) -> BiosResult<Vec<u8>> {
                self.inner.send_raw(cmd, cmd_type, input, out_size)
            }
            fn get_temperature(&self) -> BiosResult<u8> {
                self.inner.get_temperature()
            }
            fn get_fan_count(&self) -> BiosResult<u8> {
                self.inner.get_fan_count()
            }
            fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
                self.inner.get_fan_level()
            }
            fn set_fan_level(&self, fan1: u8, fan2: u8) -> BiosResult<()> {
                self.inner.set_fan_level(fan1, fan2)
            }
            fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
                self.inner.set_fan_mode(mode)
            }
            fn get_max_fan(&self) -> BiosResult<bool> {
                self.inner.get_max_fan()
            }
            fn set_max_fan(&self, enable: bool) -> BiosResult<()> {
                self.inner.set_max_fan(enable)
            }
            fn get_fan_table(&self) -> BiosResult<FanTable> {
                self.inner.get_fan_table()
            }
            fn set_fan_table(&self, table: &FanTable) -> BiosResult<()> {
                self.inner.set_fan_table(table)
            }
            fn get_fan_type(&self) -> BiosResult<u8> {
                self.inner.get_fan_type()
            }
            fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
                self.get_gpu_attempts.fetch_add(1, Ordering::SeqCst);
                if self.fail_get {
                    Err((self.err_kind)())
                } else {
                    self.inner.get_gpu_power()
                }
            }
            fn set_gpu_power(&self, _power: &GpuPowerData) -> BiosResult<()> {
                self.set_gpu_attempts.fetch_add(1, Ordering::SeqCst);
                Err((self.err_kind)())
            }
            fn set_gpu_power_with_interval(
                &self,
                _power: &GpuPowerData,
                _interval: Duration,
            ) -> BiosResult<()> {
                self.set_gpu_attempts.fetch_add(1, Ordering::SeqCst);
                Err((self.err_kind)())
            }
            fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
                self.inner.get_gpu_mode()
            }
            fn set_gpu_mode(&self, mode: GpuMode) -> BiosResult<()> {
                self.inner.set_gpu_mode(mode)
            }
            fn get_system_data(&self) -> BiosResult<SystemData> {
                self.inner.get_system_data()
            }
            fn get_adapter(&self) -> BiosResult<AdapterStatus> {
                self.inner.get_adapter()
            }
            fn get_born_date(&self) -> BiosResult<String> {
                self.inner.get_born_date()
            }
            fn get_kbd_type(&self) -> BiosResult<KbdType> {
                self.inner.get_kbd_type()
            }
            fn has_backlight(&self) -> BiosResult<bool> {
                self.inner.has_backlight()
            }
            fn get_backlight(&self) -> BiosResult<Backlight> {
                self.inner.get_backlight()
            }
            fn set_backlight(&self, val: Backlight) -> BiosResult<()> {
                self.inner.set_backlight(val)
            }
            fn has_kbd_color_support(&self) -> BiosResult<bool> {
                self.inner.has_kbd_color_support()
            }
            fn get_color_table(&self) -> BiosResult<ColorTable> {
                self.inner.get_color_table()
            }
            fn set_color_table(&self, table: &ColorTable) -> BiosResult<()> {
                self.inner.set_color_table(table)
            }
            fn get_anim_table(&self) -> BiosResult<AnimTable> {
                self.inner.get_anim_table()
            }
            fn set_anim_table(&self, table: &AnimTable) -> BiosResult<()> {
                self.inner.set_anim_table(table)
            }
            fn set_cpu_power(&self, power: &CpuPowerData) -> BiosResult<()> {
                self.inner.set_cpu_power(power)
            }
            fn has_overclock(&self) -> BiosResult<u8> {
                self.inner.has_overclock()
            }
            fn has_memory_overclock(&self) -> BiosResult<u8> {
                self.inner.has_memory_overclock()
            }
            fn set_memory_xmp(&self, enable: bool) -> BiosResult<()> {
                self.inner.set_memory_xmp(enable)
            }
            fn has_undervolt_bios(&self) -> BiosResult<u8> {
                self.inner.has_undervolt_bios()
            }
            fn get_throttling(&self) -> BiosResult<Throttling> {
                self.inner.get_throttling()
            }
            fn set_idle(&self, on: bool) -> BiosResult<()> {
                self.inner.set_idle(on)
            }
        }

        for (err_fn, fail_get, expected_set_attempts) in [
            (
                (|| BiosError::CommandUnavailable) as fn() -> BiosError,
                false,
                1,
            ),
            (|| BiosError::ErrorCode(4), false, 1),
            (|| BiosError::CommandUnavailable, true, 0),
        ] {
            let mut regs = [0u8; 256];
            regs[0x57] = 72; // CPUT = 72 -> level 40
            regs[0xB7] = 55; // GPTM = 55 -> level 28
            regs[0x63] = 10; // XFCD < 20 -> should extend to 120
            let ec = MockEc::new(regs);
            let inner_bios = MockBios::new("8BCD", 72);
            let bios = Arc::new(UnsupportedGpuPowerBios {
                inner: inner_bios.clone(),
                err_kind: err_fn,
                fail_get,
                get_gpu_attempts: AtomicU32::new(0),
                set_gpu_attempts: AtomicU32::new(0),
            });
            let mut cfg = make_test_config();
            cfg.fan_program_mode_check_first = true;
            let plat = Platform::from_config_and_interfaces(
                "8BCD",
                &cfg,
                Some(bios.clone()),
                Some(ec.clone()),
                None,
            );

            let clock = FakeClock::new();
            let mut runner = FanProgramRunner::new(cfg, clock.clone());
            assert!(runner.run(&plat, "Power", false).unwrap());
            assert_eq!(runner.gpu_power_supported(), Some(false));
            assert_eq!(
                bios.set_gpu_attempts.load(Ordering::SeqCst),
                expected_set_attempts
            );
            let get_after_run = bios.get_gpu_attempts.load(Ordering::SeqCst);
            assert!(
                get_after_run <= 2,
                "Expected at most 2 GetGpuPower calls during run(), got {}",
                get_after_run
            );
            // Countdown extension still ran on the initial update!
            assert_eq!(ec.read_byte(0x63).unwrap(), 120);

            // Structured telemetry on ProgramStatusEvent & last_outcome
            let status = runner.last_status().expect("status populated");
            assert_eq!(status.cpu_temp, Some(72));
            assert_eq!(status.gpu_temp, Some(55));
            assert_eq!(status.fan1_level, Some(40));
            assert_eq!(status.fan2_level, Some(28));
            let outcome = runner.last_outcome().expect("outcome populated");
            assert_eq!((outcome.cpu_level, outcome.gpu_level), (40, 28));

            // Subsequent ticks advance timers & heartbeat without retrying SetGpuPower (no retry storm)
            let fan_count_before = inner_bios.fan_count_calls.load(Ordering::SeqCst);
            for _ in 0..3 {
                clock.advance(Duration::from_secs(31));
                let tick_out = runner.tick(&plat, true).unwrap();
                assert!(tick_out.applied);
                assert!(tick_out.heartbeat_sent);
            }
            assert_eq!(
                bios.set_gpu_attempts.load(Ordering::SeqCst),
                expected_set_attempts,
                "Unsupported SetGpuPower must latch once and never retry-storm"
            );
            assert_eq!(
                bios.get_gpu_attempts.load(Ordering::SeqCst),
                get_after_run,
                "Unsupported GetGpuPower must latch once and never retry-storm"
            );
            assert!(
                inner_bios.fan_count_calls.load(Ordering::SeqCst) >= fan_count_before + 3,
                "BIOS heartbeat must continue running even when SetGpuPower is unsupported"
            );
        }
    }
}
