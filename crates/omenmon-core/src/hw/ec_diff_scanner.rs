use crate::error::{OmenError, Result};
use crate::hw::autocal::{AUTOCAL_FILENAME, AutoCalStore, FanOverride, find_known_board};
use crate::hw::bios_types::FanMode;
use crate::hw::fan_curve::{LEVEL_MAX_DEFAULT, resolve_writable_ceiling};
use crate::hw::preset::{FanRpmSource, PlatformPreset, RpmEncoding};
use crate::hw::traits::{BiosClient, Clock, EcIo};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Progress callback signature: `(phase, detail, percent_0_to_100)`.
pub type ProgressCallback<'a> = &'a mut dyn FnMut(&str, &str, u8);

/// Default 4-step sweep profile for non-freeze boards.
pub const DEFAULT_SWEEP_PROFILE: [u8; 4] = [0, 30, 70, 100];

/// Highest percent commanded during a sweep on any `HasMaxFanFreeze` board (strictly `< 100`).
pub const FREEZE_SAFE_TOP_PERCENT: u8 = 95;

/// Default settle duration per sweep step (matches C# `StepSettleMs = 12000`).
pub const DEFAULT_SETTLE_DURATION: Duration = Duration::from_secs(12);

/// Note emitted when no fan tachometer candidate survives the heuristics
/// (matches C# `EcDiffScanner.NoteNoneDetected`).
pub const NOTE_NONE_DETECTED: &str = "No plausible fan tachometer registers detected. The board may use a polling interval longer than the test window, or the EC may be locked by HP firmware. Please share the raw dumps from the report.";

// --- Heuristic tunables (exact C# Hardware/EcDiffScanner.cs parity) ---

const SLOW_MOVER_DELTA: i32 = 15;

const RPM_MIN: i32 = 1500;
const RPM_MAX: i32 = 8000;
const RPM_IDLE_CEILING: i32 = 1800;

const PERIOD_MIN: i32 = 0x10;
const PERIOD_MAX: i32 = 0xC8;
const PERIOD_MIN_DELTA: i32 = 8;

const DIRECT_MULT_BYTE_MIN: i32 = 2;
const DIRECT_MULT_BYTE_MAX: i32 = 80;
const DIRECT_MULT_IDLE_CEILING: i32 = 22;
const DIRECT_MULT_MAX_FLOOR: i32 = 25;
const DIRECT_MULT_MIN_DELTA: i32 = 10;

const RPM_INVERSION_TOLERANCE: i32 = 50;
const BYTE_INVERSION_TOLERANCE: i32 = 2;

const PLATEAU_RPM_DELTA: u16 = 150;
const PLATEAU_MIN_RPM: u16 = 1500;

/// Control registers written by OmenMon during fan sweeps — excluded from RPM candidate
/// detection so commanded setpoints/flags are never misidentified as tachometers.
/// Matches C# `EcDiffScanner.WriteRegisters` exactly (note: `0x11`/`0x14` are intentionally
/// NOT excluded because HP Victus 2024+ boards like 8BD4 report DirectMultiplier8 RPM there).
pub const WRITE_REGISTERS: [u8; 10] = [
    0x2C, 0x2D, // XSS1/XSS2 fan rate write (2022 layout)
    0x34, 0x35, // SRP1/SRP2 fan level write
    0x3A, 0x3B, // fan rate write (2023+ layout)
    0x62, // OMCC manual fan toggle
    0x63, // XFCD manual countdown
    0xEC, // FFFF max-fan toggle
    0xF4, // SFAN fan-off toggle
];

/// Returns `true` if `reg` is one of the excluded control registers in `WRITE_REGISTERS`.
pub fn is_write_register(reg: u8) -> bool {
    WRITE_REGISTERS.contains(&reg)
}

/// A single 256-byte EC dump captured at a commanded fan percentage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanSample {
    pub level_percent: u8,
    pub memory: [u8; 256],
}

impl ScanSample {
    pub const fn new(level_percent: u8, memory: [u8; 256]) -> Self {
        Self {
            level_percent,
            memory,
        }
    }
}

/// A candidate EC tachometer register identified by `EcDiffScanner`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanCandidate {
    pub offset: u8,
    pub mode: RpmEncoding,
    pub score: i32,
    pub values: Vec<i32>,
    pub description: String,
    /// Decoded value from the return-to-idle verification dump, or `None` when
    /// no verification dump was supplied.
    pub verify_value: Option<i32>,
}

impl fmt::Display for ScanCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let vals: Vec<String> = self.values.iter().map(|v| v.to_string()).collect();
        write!(
            f,
            "0x{:02X} ({}) score={} [{}]",
            self.offset,
            self.mode,
            self.score,
            vals.join(",")
        )
    }
}

/// Result of running the EC diff heuristic over a sweep's EC dumps.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScanResult {
    pub cpu_fan: Option<ScanCandidate>,
    pub gpu_fan: Option<ScanCandidate>,
    pub all: Vec<ScanCandidate>,
    pub rejected_by_verification: Vec<ScanCandidate>,
    pub verification_used: bool,
    pub notes: Vec<String>,
}

impl ScanResult {
    pub const fn is_plausible(&self) -> bool {
        self.cpu_fan.is_some()
    }
}

/// Per-step live tachometer snapshot captured during a sweep for plateau stability checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSpeedSample {
    pub level_percent: u8,
    pub cpu_rpm: u16,
    pub gpu_rpm: u16,
}

impl LiveSpeedSample {
    pub const fn new(level_percent: u8, cpu_rpm: u16, gpu_rpm: u16) -> Self {
        Self {
            level_percent,
            cpu_rpm,
            gpu_rpm,
        }
    }
}

/// Configuration knobs for `EcDiffScanner::run_sweep`.
#[derive(Debug, Clone)]
pub struct SweepConfig {
    pub profile: Vec<u8>,
    pub settle_duration: Duration,
    pub tick_interval: Duration,
    pub configured_max_level: u8,
    pub fan_level_use_ec: bool,
    pub fan_rpm_sources: Option<[FanRpmSource; 2]>,
}

impl Default for SweepConfig {
    fn default() -> Self {
        Self {
            profile: DEFAULT_SWEEP_PROFILE.to_vec(),
            settle_duration: DEFAULT_SETTLE_DURATION,
            tick_interval: Duration::from_secs(1),
            configured_max_level: LEVEL_MAX_DEFAULT,
            fan_level_use_ec: false,
            fan_rpm_sources: None,
        }
    }
}

/// Full outcome of an `EcDiffScanner::run_sweep` calibration run.
#[derive(Debug, Clone)]
pub struct CalibrationOutcome {
    pub product_id: String,
    pub bios_born_date: String,
    pub scan: ScanResult,
    pub samples: Vec<ScanSample>,
    pub verification_sample: Option<ScanSample>,
    pub live_speeds: Vec<LiveSpeedSample>,
    pub plateau_reached: bool,
    pub plateau_step_percent: Option<u8>,
    pub plateau_note: Option<String>,
    pub max_step_skipped_for_freeze: bool,
    pub top_step_no_gain_note: Option<String>,
    pub sidecar_error: Option<String>,
    pub override_rejected_note: Option<String>,
    pub markdown: String,
}

/// Result of attempting to persist a `ScanResult` to `AutoCalStore` (`OmenMon-AutoCal.xml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistOutcome {
    Saved(AutoCalStore),
    NoPlausibleCandidates,
    RejectedMirrorCollision(String),
}

/// Snapshot of prior fan control state restored unconditionally via RAII `Drop`
/// when a sweep completes, fails, or is cancelled.
struct FanStateGuard<'a> {
    ec: &'a dyn EcIo,
    bios: &'a dyn BiosClient,
    preset: &'a PlatformPreset,
    fan_level_use_ec: bool,
    prior_levels: Option<(u8, u8)>,
    prior_rates: Option<(u8, u8)>,
    prior_mode: Option<FanMode>,
    prior_max: Option<bool>,
    prior_manual: bool,
    prior_off: bool,
    prior_countdown: Option<u8>,
}

impl<'a> FanStateGuard<'a> {
    fn capture(
        ec: &'a dyn EcIo,
        bios: &'a dyn BiosClient,
        preset: &'a PlatformPreset,
        fan_level_use_ec: bool,
    ) -> Self {
        let prior_levels = bios.get_fan_level().ok();
        let prior_rates = match (
            ec.read_byte(preset.fan_rate_write_reg0),
            ec.read_byte(preset.fan_rate_write_reg1),
        ) {
            (Ok(r0), Ok(r1)) => Some((r0, r1)),
            _ => None,
        };
        let prior_mode = ec.read_byte(preset.mode_reg).ok().map(FanMode::from_u8);
        let prior_max = bios.get_max_fan().ok();
        let prior_manual = ec
            .read_byte(preset.manual_reg)
            .map(|v| v == preset.manual_value_on)
            .unwrap_or(false);
        let prior_off = ec
            .read_byte(preset.switch_reg)
            .map(|v| v == 0x02)
            .unwrap_or(false);
        let prior_countdown = ec.read_byte(preset.countdown_reg).ok();

        Self {
            ec,
            bios,
            preset,
            fan_level_use_ec,
            prior_levels,
            prior_rates,
            prior_mode,
            prior_max,
            prior_manual,
            prior_off,
            prior_countdown,
        }
    }
}

impl Drop for FanStateGuard<'_> {
    fn drop(&mut self) {
        let prior_max = self.prior_max.unwrap_or(false);

        // 1. Restore fan levels first (before SetMax / SetOff) matching C# teardown order.
        //    Under `fan_level_use_ec == true`, never write BIOS sentinel 0xFF into raw EC
        //    SRP1/SRP2 registers; step 4 clears manual mode and step 7 restores/clears XFCD.
        if !self.prior_manual {
            if !self.fan_level_use_ec {
                let _ = self.bios.set_fan_level(u8::MAX, u8::MAX);
            }
        } else if let Some((l0, l1)) = self.prior_levels
            && !prior_max
            && !self.prior_off
        {
            if self.fan_level_use_ec {
                let _ = self.ec.write_byte(self.preset.fan_level_reg0, l0);
                let _ = self.ec.write_byte(self.preset.fan_level_reg1, l1);
            } else {
                let _ = self.bios.set_fan_level(l0, l1);
            }
        }

        // 2. Restore max-fan latch (never re-assert true on a freeze board unless it was already true).
        if !self.preset.has_max_fan_freeze() || !prior_max {
            let _ = self.bios.set_max_fan(prior_max);
        }

        // 3. Restore fan-off switch.
        let _ = self.ec.write_byte(
            self.preset.switch_reg,
            if self.prior_off { 0x02 } else { 0x00 },
        );

        // 4. Restore manual mode toggle.
        let manual_val = if self.prior_manual {
            self.preset.manual_value_on
        } else {
            self.preset.manual_value_off
        };
        let _ = self.ec.write_byte(self.preset.manual_reg, manual_val);

        // 5. Restore per-fan rate write registers (issue #74: prevents sticky rate lock).
        if let Some((r0, r1)) = self.prior_rates {
            let _ = self.ec.write_byte(self.preset.fan_rate_write_reg0, r0);
            let _ = self.ec.write_byte(self.preset.fan_rate_write_reg1, r1);
        }

        // 6. Restore prior fan performance mode.
        if let Some(mode) = self.prior_mode {
            let _ = self.bios.set_fan_mode(mode);
        }

        // 7. Restore prior XFCD countdown when captured (or clear to 0 in EC-direct auto restore).
        if let Some(countdown) = self.prior_countdown {
            let _ = self.ec.write_byte(self.preset.countdown_reg, countdown);
        } else if !self.prior_manual && self.fan_level_use_ec {
            let _ = self.ec.write_byte(self.preset.countdown_reg, 0);
        }
    }
}

/// Auto-calibration sweep orchestrator and EC tachometer register diff scanner.
pub struct EcDiffScanner {
    ec: Arc<dyn EcIo>,
    bios: Arc<dyn BiosClient>,
    clock: Arc<dyn Clock>,
    preset: PlatformPreset,
    config: SweepConfig,
}

impl EcDiffScanner {
    pub fn new(
        ec: Arc<dyn EcIo>,
        bios: Arc<dyn BiosClient>,
        clock: Arc<dyn Clock>,
        preset: &PlatformPreset,
    ) -> Self {
        Self {
            ec,
            bios,
            clock,
            preset: preset.clone(),
            config: SweepConfig::default(),
        }
    }

    pub fn with_config(mut self, config: SweepConfig) -> Self {
        self.config = config;
        self
    }

    /// Resolves the sweep step profile for `self.preset`.
    ///
    /// On all 23 `MAX_FAN_FREEZE_BOARDS` (`preset.has_max_fan_freeze()`), any step `>= 100`
    /// is replaced with `FREEZE_SAFE_TOP_PERCENT` (`95`, strictly `< 100%`) and deduplicated,
    /// returning `(steps, max_step_skipped_for_freeze)`.
    pub fn effective_sweep_profile(&self) -> (Vec<u8>, bool) {
        let mut skipped_for_freeze = false;
        let mut steps = Vec::with_capacity(self.config.profile.len());

        for &raw_pct in &self.config.profile {
            let pct = if self.preset.has_max_fan_freeze() && raw_pct >= 100 {
                skipped_for_freeze = true;
                FREEZE_SAFE_TOP_PERCENT
            } else {
                raw_pct.min(100)
            };
            if !steps.contains(&pct) {
                steps.push(pct);
            }
        }
        steps.sort_unstable();
        (steps, skipped_for_freeze)
    }

    /// Executes the freeze-safe 4-step sweep, plateau check, return-to-idle verification,
    /// heuristic scan, and Markdown report generation.
    ///
    /// Fan state (levels, rates, mode, manual, max, off, countdown) is unconditionally
    /// restored via RAII `Drop` on completion, hardware error, or cancellation.
    pub fn run_sweep(
        &self,
        cancel: Option<&AtomicBool>,
        mut progress: Option<ProgressCallback<'_>>,
    ) -> Result<CalibrationOutcome> {
        let (profile, max_step_skipped_for_freeze) = self.effective_sweep_profile();
        if profile.len() < 2 {
            return Err(OmenError::Calibration(
                "Sweep profile requires at least two distinct fan steps.".into(),
            ));
        }

        let product_id =
            if !self.preset.product_id.trim().is_empty() && self.preset.product_id.trim() != "?" {
                self.preset.product_id.trim().to_string()
            } else {
                let bid = self.bios.board_id().trim();
                if bid.is_empty() {
                    "?".into()
                } else {
                    bid.to_string()
                }
            };
        let bios_born_date = self.bios.get_born_date().unwrap_or_else(|_| "?".into());

        // Capture prior fan state BEFORE touching any register; Drop guarantees restoration.
        let _restore_guard = FanStateGuard::capture(
            self.ec.as_ref(),
            self.bios.as_ref(),
            &self.preset,
            self.config.fan_level_use_ec,
        );

        Self::report_progress(&mut progress, "init", "Engaging manual fan control…", 2);
        self.ec
            .write_byte(self.preset.manual_reg, self.preset.manual_value_on)?;
        let _ = self.ec.write_byte(self.preset.switch_reg, 0x00);
        let _ = self.ec.write_byte(self.preset.countdown_reg, u8::MAX);

        let mut samples = Vec::with_capacity(profile.len());
        let mut live_speeds = Vec::with_capacity(profile.len());
        let mut plateau_reached = false;
        let mut plateau_step_percent = None;
        let mut plateau_note = None;
        let mut top_step_no_gain_note = None;

        let total_steps = profile.len();
        for (i, &level) in profile.iter().enumerate() {
            Self::check_cancelled(cancel)?;
            let base_pct = (5 + (80 * i) / total_steps) as u8;
            let phase = format!("step{}%", level);

            // Refresh XFCD countdown before each step so manual control cannot time out mid-sweep.
            let _ = self.ec.write_byte(self.preset.countdown_reg, u8::MAX);

            Self::report_progress(
                &mut progress,
                &phase,
                &format!("Setting fans to {}%…", level),
                base_pct,
            );
            self.apply_level(level)?;

            self.settle_with_cancel(&phase, level, base_pct, cancel, &mut progress)?;

            Self::report_progress(
                &mut progress,
                &phase,
                &format!("Reading EC at {}%…", level),
                base_pct.saturating_add(6),
            );
            let dump = self.ec.dump()?;
            samples.push(ScanSample::new(level, dump));

            let (live_cpu, live_gpu) = self.read_live_speeds(&dump);
            live_speeds.push(LiveSpeedSample::new(level, live_cpu, live_gpu));

            if let Some(note) = detect_plateau(&live_speeds) {
                let higher_steps_queued = profile[i + 1..].iter().any(|&next| next > level);
                if higher_steps_queued {
                    plateau_reached = true;
                    plateau_step_percent = Some(level);
                    plateau_note = Some(note);
                    Self::report_progress(
                        &mut progress,
                        &phase,
                        "Physical fan ceiling reached — skipping higher steps to avoid EC freeze.",
                        base_pct.saturating_add(8),
                    );
                    let _ = self.bios.set_max_fan(false);
                    let _ = self
                        .ec
                        .write_byte(self.preset.manual_reg, self.preset.manual_value_on);
                    break;
                } else {
                    top_step_no_gain_note = Some(note);
                }
            }
        }

        // Return-to-idle verification pass (skipped after an actionable plateau abort).
        let mut verification_sample = None;
        if !plateau_reached {
            let verify_level = profile[0];
            Self::report_progress(
                &mut progress,
                "verify",
                &format!("Returning fans to {}% to verify candidates…", verify_level),
                88,
            );
            if self.apply_level(verify_level).is_ok() {
                self.settle_with_cancel("verify", verify_level, 88, cancel, &mut progress)?;
                if let Ok(vdump) = self.ec.dump() {
                    verification_sample = Some(ScanSample::new(verify_level, vdump));
                }
            }
        }

        Self::report_progress(&mut progress, "scan", "Analysing register diffs…", 96);
        let verify_ref = verification_sample.as_ref().map(|s| &s.memory);
        let scan = Self::scan_samples(&samples, verify_ref)?;

        let mut outcome = CalibrationOutcome {
            product_id,
            bios_born_date,
            scan,
            samples,
            verification_sample,
            live_speeds,
            plateau_reached,
            plateau_step_percent,
            plateau_note,
            max_step_skipped_for_freeze,
            top_step_no_gain_note,
            sidecar_error: None,
            override_rejected_note: None,
            markdown: String::new(),
        };
        outcome.markdown = format_markdown_report(&outcome);

        Self::report_progress(&mut progress, "done", "Calibration complete.", 100);
        Ok(outcome)
    }

    /// Commands fans to `percent`, strictly enforcing freeze safety on all 23
    /// `MAX_FAN_FREEZE_BOARDS` (never calls `set_max_fan(true)`, never writes level 55
    /// or rate 100 on freeze boards).
    fn apply_level(&self, percent: u8) -> Result<()> {
        let freeze_board = self.preset.has_max_fan_freeze();
        if percent >= 100 && !freeze_board {
            // Release manual mode so BIOS thermal can drive fans to true 100% ceiling (issues #40/#41/#52).
            let _ = self
                .ec
                .write_byte(self.preset.manual_reg, self.preset.manual_value_off);
            self.bios.set_max_fan(true)?;
            return Ok(());
        }

        // Sub-100% step (or freeze-safe top step): clear max-fan first, then engage manual mode.
        let _ = self.bios.set_max_fan(false);
        let _ = self
            .ec
            .write_byte(self.preset.manual_reg, self.preset.manual_value_on);

        let safe_percent = if freeze_board {
            percent.min(FREEZE_SAFE_TOP_PERCENT)
        } else {
            percent.min(99)
        };

        let ceiling = resolve_writable_ceiling(&self.preset, self.config.configured_max_level);
        let raw_level = ((safe_percent as f64) * (ceiling as f64) / 100.0).round() as u8;
        let level = raw_level.min(ceiling);

        if self.config.fan_level_use_ec {
            self.ec.write_byte(self.preset.fan_level_reg0, level)?;
            self.ec.write_byte(self.preset.fan_level_reg1, level)?;
        } else {
            self.bios.set_fan_level(level, level)?;
        }

        // Also drive the rate write registers so both 2022 and 2023+ layouts respond.
        let _ = self
            .ec
            .write_byte(self.preset.fan_rate_write_reg0, safe_percent);
        let _ = self
            .ec
            .write_byte(self.preset.fan_rate_write_reg1, safe_percent);

        Ok(())
    }

    fn settle_with_cancel(
        &self,
        phase: &str,
        level: u8,
        base_pct: u8,
        cancel: Option<&AtomicBool>,
        progress: &mut Option<ProgressCallback<'_>>,
    ) -> Result<()> {
        if self.config.settle_duration.is_zero() {
            return Ok(());
        }
        let step = if self.config.tick_interval.is_zero() {
            self.config.settle_duration
        } else {
            self.config.tick_interval.min(self.config.settle_duration)
        };
        let mut remaining = self.config.settle_duration;
        let total_ms = self.config.settle_duration.as_millis().max(1);
        let mut elapsed_ms = 0u128;

        while !remaining.is_zero() {
            Self::check_cancelled(cancel)?;
            let slice = remaining.min(step);
            self.clock.sleep(slice);
            remaining = remaining.saturating_sub(slice);
            elapsed_ms += slice.as_millis();
            let pct = base_pct.saturating_add(((5 * elapsed_ms) / total_ms) as u8);
            Self::report_progress(
                progress,
                phase,
                &format!("Settling at {}%… {} s", level, remaining.as_secs()),
                pct,
            );
        }
        Self::check_cancelled(cancel)
    }

    fn read_live_speeds(&self, dump: &[u8; 256]) -> (u16, u16) {
        let default_enc = self
            .preset
            .rpm_encoding
            .unwrap_or(RpmEncoding::LittleEndian16);
        let sources = self.config.fan_rpm_sources.unwrap_or([
            FanRpmSource::new(self.preset.fan_speed_reg0, default_enc, 0),
            FanRpmSource::new(self.preset.fan_speed_reg1, default_enc, 0),
        ]);

        let decode = |src: FanRpmSource, idx: usize| -> u16 {
            match src.encoding {
                RpmEncoding::LittleEndian16 => {
                    let lo = dump[src.reg as usize] as u16;
                    let hi = dump[src.reg.wrapping_add(1) as usize] as u16;
                    lo | (hi << 8)
                }
                RpmEncoding::DirectMultiplier8 => {
                    (dump[src.reg as usize] as u16).saturating_mul(src.effective_multiplier())
                }
                RpmEncoding::PeriodEncoded8 => {
                    let p = dump[src.reg as usize];
                    if p == 0 {
                        0
                    } else {
                        (60_000_000u32 / ((p as u32) * 256)).min(u16::MAX as u32) as u16
                    }
                }
                RpmEncoding::BiosLevelMirror => self
                    .bios
                    .get_fan_level()
                    .ok()
                    .map(|(l0, l1)| {
                        let lvl = if idx == 0 { l0 } else { l1 } as u16;
                        lvl.saturating_mul(src.effective_multiplier())
                    })
                    .unwrap_or(0),
            }
        };

        (decode(sources[0], 0), decode(sources[1], 1))
    }

    fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<()> {
        if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            Err(OmenError::Calibration("Cancelled by user.".into()))
        } else {
            Ok(())
        }
    }

    fn report_progress(
        progress: &mut Option<ProgressCallback<'_>>,
        phase: &str,
        detail: &str,
        percent: u8,
    ) {
        if let Some(cb) = progress.as_deref_mut() {
            cb(phase, detail, percent.min(100));
        }
    }

    /// Pure heuristic register diff scanner matching C# `EcDiffScanner.Scan` exactly.
    pub fn scan_samples(
        samples: &[ScanSample],
        verification_dump: Option<&[u8; 256]>,
    ) -> Result<ScanResult> {
        if samples.len() < 2 {
            return Err(OmenError::Calibration(
                "Need at least two samples (idle + max).".into(),
            ));
        }

        let mut ordered: Vec<&ScanSample> = samples.iter().collect();
        ordered.sort_by_key(|s| s.level_percent);

        let mut hits = Vec::new();
        scan_little_endian_16(&ordered, &mut hits);
        scan_period_encoded(&ordered, &mut hits);
        scan_direct_multiplier(&ordered, &mut hits);

        // A 16-bit LE hit at r dominates 8-bit hits at r and r+1.
        hits = deduplicate(hits);

        let mut result = ScanResult::default();

        if let Some(vdump) = verification_dump {
            result.verification_used = true;
            let mut survivors = Vec::with_capacity(hits.len());
            for mut candidate in hits {
                if verify_against_return_dump(&mut candidate, vdump) {
                    survivors.push(candidate);
                } else {
                    result.rejected_by_verification.push(candidate);
                }
            }
            hits = survivors;
            if !result.rejected_by_verification.is_empty() {
                result.notes.push(format!(
                    "{} candidate(s) rejected by the return-to-idle verification pass: \
                     their value did not move back toward the idle reading after the fans were commanded back down — \
                     the signature of a register that correlates with time (timer/counter), not with fan load.",
                    result.rejected_by_verification.len()
                ));
            }
        }

        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.offset.cmp(&b.offset)));
        result.all = hits;

        // Top two candidates sorted by ascending offset (CPU fan is wired below GPU on HP boards).
        let mut top: Vec<ScanCandidate> = result.all.iter().take(2).cloned().collect();
        top.sort_by_key(|c| c.offset);
        if let Some(cpu) = top.first() {
            result.cpu_fan = Some(cpu.clone());
        }
        if let Some(gpu) = top.get(1) {
            result.gpu_fan = Some(gpu.clone());
        }

        if top.is_empty() {
            result.notes.push(NOTE_NONE_DETECTED.to_string());
        } else if top.len() == 1 {
            result.notes.push(
                "Only one fan tachometer detected — second fan may be physically absent (single-fan SKU) or wired through a different bus."
                    .to_string(),
            );
        }

        Ok(result)
    }
}

/// Detects when both fans have stopped gaining RPM (`< 150 RPM` gain over the highest prior
/// commanded step while both fans are already `>= 1500 RPM`). Matches C# `CliOpCalibration.DetectPlateau`.
pub fn detect_plateau(live: &[LiveSpeedSample]) -> Option<String> {
    if live.len() < 2 {
        return None;
    }

    let current = *live.last()?;
    if current.cpu_rpm < PLATEAU_MIN_RPM || current.gpu_rpm < PLATEAU_MIN_RPM {
        return None;
    }

    let prior = live[..live.len() - 1]
        .iter()
        .filter(|s| s.level_percent < current.level_percent)
        .max_by_key(|s| s.level_percent)?;

    if prior.cpu_rpm < PLATEAU_MIN_RPM || prior.gpu_rpm < PLATEAU_MIN_RPM {
        return None;
    }

    let d_cpu = current.cpu_rpm as i32 - prior.cpu_rpm as i32;
    let d_gpu = current.gpu_rpm as i32 - prior.gpu_rpm as i32;

    if d_cpu >= PLATEAU_RPM_DELTA as i32 || d_gpu >= PLATEAU_RPM_DELTA as i32 {
        return None;
    }

    Some(format!(
        "Live RPM at {} % matched {} % within {} RPM (CPU {} -> {}, GPU {} -> {}).",
        current.level_percent,
        prior.level_percent,
        PLATEAU_RPM_DELTA,
        prior.cpu_rpm,
        current.cpu_rpm,
        prior.gpu_rpm,
        current.gpu_rpm,
    ))
}

/// Persists a verified `ScanResult` into `AutoCalStore` and writes `OmenMon-AutoCal.xml`
/// to `path`, enforcing the issue #83 mirror-collision guard against native presets.
pub fn persist_to_autocal(
    scan: &ScanResult,
    product_id: &str,
    models: &HashMap<String, PlatformPreset>,
    path: &Path,
) -> Result<PersistOutcome> {
    if !scan.is_plausible() {
        return Ok(PersistOutcome::NoPlausibleCandidates);
    }

    let mut store = AutoCalStore::new();
    store.clear();
    store.prime(product_id);

    if let Some(ref cpu) = scan.cpu_fan {
        store.cpu = Some(FanOverride::new(cpu.offset, cpu.mode, 0));
    }
    if let Some(ref gpu) = scan.gpu_fan {
        store.gpu = Some(FanOverride::new(gpu.offset, gpu.mode, 0));
    }

    // Issue #83 mirror-collision guard: reject if applying the scan would make both fans
    // resolve to the same register on a board whose built-in preset has distinct registers.
    if store.collides_with_native_preset(product_id, models) {
        let detected = scan
            .cpu_fan
            .as_ref()
            .or(scan.gpu_fan.as_ref())
            .map(|c| format!("0x{:02X}", c.offset))
            .unwrap_or_else(|| "the scanned offset".into());
        let note = format!(
            "Detected register `{}` matches `{}`'s built-in mapping for the *other* fan, \
             so applying it would make the CPU and GPU fan readouts mirror each other. \
             OmenMon kept its verified built-in mapping and did not write a calibration override.",
            detected, product_id
        );
        return Ok(PersistOutcome::RejectedMirrorCollision(note));
    }

    store.save_to_path(path, product_id)?;
    Ok(PersistOutcome::Saved(store))
}

/// Formats a GitHub-ready Markdown report from a `CalibrationOutcome`
/// (matching C# `CliOpCalibration.BuildReport`).
pub fn format_markdown_report(outcome: &CalibrationOutcome) -> String {
    let mut sb = String::with_capacity(4096);

    let _ = writeln!(sb, "# OmenMon Auto-Calibration Report");
    let _ = writeln!(sb);
    let _ = writeln!(
        sb,
        "> Paste this into a new GitHub issue to add your board to the model database."
    );
    let _ = writeln!(sb);

    if let Some(ref err) = outcome.sidecar_error {
        let _ = writeln!(
            sb,
            "> **WARNING:** Could not save `{}` — {}.",
            AUTOCAL_FILENAME, err
        );
        let _ = writeln!(
            sb,
            "> Your calibration is active for this session but **will not survive a restart**."
        );
        let _ = writeln!(sb);
    }

    if outcome.max_step_skipped_for_freeze {
        let _ = writeln!(
            sb,
            "> **100 % step intentionally skipped.** `{}` is on OmenMon's known max-fan-freeze list: \
             on this model, commanding 100 % fan speed locks the embedded controller until a reboot. \
             The sweep deliberately stops below 100 % and caps fan levels at 54.",
            outcome.product_id
        );
        let _ = writeln!(sb);
    }

    if outcome.plateau_reached {
        let step_pct = outcome.plateau_step_percent.unwrap_or(0);
        let _ = writeln!(
            sb,
            "> **PLATEAU DETECTED at {} %.** The wizard skipped any remaining higher steps.",
            step_pct
        );
        if let Some(ref note) = outcome.plateau_note {
            let _ = writeln!(
                sb,
                "> {} The board appears to be at its physical fan ceiling.",
                note
            );
        }
        let _ = writeln!(
            sb,
            "> Please report this so `{}` can be added to `MAX_FAN_FREEZE_BOARDS` for full protection.",
            outcome.product_id
        );
        let _ = writeln!(sb);
    } else if let Some(ref note) = outcome.top_step_no_gain_note {
        let _ = writeln!(
            sb,
            "> _Note: the top step produced little RPM gain over the previous one. {} \
             This is normal on boards whose manual fan-level scale already reaches the physical ceiling._",
            note
        );
        let _ = writeln!(sb);
    }

    let profile_str: Vec<String> = outcome
        .samples
        .iter()
        .map(|s| format!("{}%", s.level_percent))
        .collect();

    let _ = writeln!(sb, "## Device");
    let _ = writeln!(sb);
    let _ = writeln!(sb, "- **Product ID:** `{}`", outcome.product_id);
    let _ = writeln!(
        sb,
        "- **BIOS Born Date:** `{}` (factory manufacture date — not the firmware build/version)",
        outcome.bios_born_date
    );
    let _ = writeln!(sb, "- **EC Read Method:** ACPI/Omen kernel driver");
    let _ = writeln!(sb, "- **Profile:** {}", profile_str.join(" -> "));
    let _ = writeln!(sb);

    let _ = writeln!(sb, "## Scan Results");
    let _ = writeln!(sb);
    append_candidate(
        &mut sb,
        "CPU",
        outcome.scan.cpu_fan.as_ref(),
        outcome.scan.verification_used,
    );
    append_candidate(
        &mut sb,
        "GPU",
        outcome.scan.gpu_fan.as_ref(),
        outcome.scan.verification_used,
    );

    if let Some(ref rejected) = outcome.override_rejected_note {
        let _ = writeln!(sb);
        let _ = writeln!(sb, "> **Detected register not applied.** {}", rejected);
    }

    let known_board_no_scan = outcome.scan.cpu_fan.is_none()
        && outcome.scan.gpu_fan.is_none()
        && find_known_board(&outcome.product_id).is_some();
    if known_board_no_scan {
        let _ = writeln!(sb);
        let _ = writeln!(
            sb,
            "> **This is expected on `{}`.** OmenMon already ships a built-in RPM mapping for this board.",
            outcome.product_id
        );
    }

    let visible_notes: Vec<&String> = outcome
        .scan
        .notes
        .iter()
        .filter(|n| !(known_board_no_scan && n.as_str() == NOTE_NONE_DETECTED))
        .collect();
    if !visible_notes.is_empty() {
        let _ = writeln!(sb);
        for note in visible_notes {
            let _ = writeln!(sb, "> {}", note);
        }
    }

    if !outcome.scan.all.is_empty() {
        let _ = writeln!(sb);
        let _ = writeln!(sb, "<details><summary>All ranked candidates</summary>");
        let _ = writeln!(sb);
        let _ = writeln!(sb, "| Offset | Mode | Score | Values | After sweep |");
        let _ = writeln!(sb, "|--------|------|-------|--------|-------------|");
        for c in &outcome.scan.all {
            let vals: Vec<String> = c.values.iter().map(|v| v.to_string()).collect();
            let after = c
                .verify_value
                .map(|v| format!("`{}`", v))
                .unwrap_or_else(|| "—".into());
            let _ = writeln!(
                sb,
                "| `0x{:02X}` | {} | {} | `{}` | {} |",
                c.offset,
                c.mode,
                c.score,
                vals.join(", "),
                after
            );
        }
        let _ = writeln!(sb);
        let _ = writeln!(sb, "</details>");
    }

    if !outcome.scan.rejected_by_verification.is_empty() {
        let _ = writeln!(sb);
        let _ = writeln!(
            sb,
            "<details><summary>Rejected by return-to-idle verification (likely timers/counters)</summary>"
        );
        let _ = writeln!(sb);
        let _ = writeln!(
            sb,
            "| Offset | Mode | Sweep values | After return to idle |"
        );
        let _ = writeln!(
            sb,
            "|--------|------|--------------|----------------------|"
        );
        for c in &outcome.scan.rejected_by_verification {
            let vals: Vec<String> = c.values.iter().map(|v| v.to_string()).collect();
            let vval = c.verify_value.unwrap_or(-1);
            let _ = writeln!(
                sb,
                "| `0x{:02X}` | {} | `{}` | `{}` (did not return) |",
                c.offset,
                c.mode,
                vals.join(", "),
                vval
            );
        }
        let _ = writeln!(sb);
        let _ = writeln!(sb, "</details>");
    }

    append_proposed_entry(&mut sb, outcome);

    if !outcome.live_speeds.is_empty() {
        let _ = writeln!(sb);
        let _ = writeln!(sb, "## Live RPM at Each Step");
        let _ = writeln!(sb);
        let _ = writeln!(sb, "| Step | CPU RPM | GPU RPM |");
        let _ = writeln!(sb, "|-----:|--------:|--------:|");
        for s in &outcome.live_speeds {
            let cpu = if s.cpu_rpm > 0 {
                s.cpu_rpm.to_string()
            } else {
                "—".into()
            };
            let gpu = if s.gpu_rpm > 0 {
                s.gpu_rpm.to_string()
            } else {
                "—".into()
            };
            let _ = writeln!(sb, "| {} % | {} | {} |", s.level_percent, cpu, gpu);
        }
    }

    let _ = writeln!(sb);
    let _ = writeln!(sb, "## Raw EC Dumps");
    let _ = writeln!(sb);
    for sample in &outcome.samples {
        append_dump_grid(
            &mut sb,
            &format!("### Fan @ {}%", sample.level_percent),
            &sample.memory,
        );
    }
    if let Some(ref vs) = outcome.verification_sample {
        append_dump_grid(
            &mut sb,
            &format!(
                "### Verification @ {}% (after sweep, fans returning to idle)",
                vs.level_percent
            ),
            &vs.memory,
        );
    }

    sb
}

fn append_candidate(
    sb: &mut String,
    label: &str,
    candidate: Option<&ScanCandidate>,
    verification_used: bool,
) {
    let Some(c) = candidate else {
        let _ = writeln!(sb, "- **{} Fan Register:** _not detected_", label);
        return;
    };
    let verified = match (verification_used, c.verify_value) {
        (true, Some(v)) => format!(
            " (confirmed by return-to-idle check: read `{}` after the sweep)",
            v
        ),
        _ => String::new(),
    };
    let _ = writeln!(
        sb,
        "- **{} Fan Register:** `0x{:02X}` (Mode: `{}`) — {}{}",
        label, c.offset, c.mode, c.description, verified
    );
}

fn append_proposed_entry(sb: &mut String, outcome: &CalibrationOutcome) {
    if !outcome.scan.is_plausible()
        || outcome.override_rejected_note.is_some()
        || find_known_board(&outcome.product_id).is_some()
    {
        return;
    }

    let cpu = outcome.scan.cpu_fan.as_ref();
    let gpu = outcome.scan.gpu_fan.as_ref();

    let _ = writeln!(sb);
    let _ = writeln!(sb, "## Proposed Database Entry");
    let _ = writeln!(sb);

    if let (Some(cpu), Some(gpu)) = (cpu, gpu)
        && cpu.mode == RpmEncoding::LittleEndian16
        && gpu.mode == RpmEncoding::LittleEndian16
    {
        let _ = writeln!(
            sb,
            "Both tachometers are 16-bit little-endian (`OmenMon.xml` decimal offsets):"
        );
        let _ = writeln!(sb);
        let _ = writeln!(sb, "```xml");
        let _ = writeln!(
            sb,
            "<FanSpeedReg0>{}</FanSpeedReg0>  <!-- 0x{:02X}, CPU fan tachometer -->",
            cpu.offset, cpu.offset
        );
        let _ = writeln!(
            sb,
            "<FanSpeedReg1>{}</FanSpeedReg1>  <!-- 0x{:02X}, GPU fan tachometer -->",
            gpu.offset, gpu.offset
        );
        let _ = writeln!(sb, "```");
    } else {
        let _ = writeln!(sb, "Suggested `KNOWN_BOARDS` entry in `hw/autocal.rs`:");
        let _ = writeln!(sb);
        let _ = writeln!(sb, "```rust");
        let cpu_reg = cpu.map(|c| c.offset).unwrap_or(0);
        let cpu_mode = cpu.map(|c| c.mode).unwrap_or(RpmEncoding::LittleEndian16);
        let gpu_reg = gpu.map(|g| g.offset).unwrap_or(0);
        let gpu_mode = gpu.map(|g| g.mode).unwrap_or(RpmEncoding::LittleEndian16);
        let single_fan = gpu.is_none();
        let _ = writeln!(
            sb,
            "kb(\"{}\", 0x{:02X}, RpmEncoding::{}, 0, 0x{:02X}, RpmEncoding::{}, 0, {}),",
            outcome.product_id, cpu_reg, cpu_mode, gpu_reg, gpu_mode, single_fan
        );
        let _ = writeln!(sb, "```");
    }
}

fn append_dump_grid(sb: &mut String, heading: &str, memory: &[u8; 256]) {
    let _ = writeln!(sb, "{}", heading);
    let _ = writeln!(sb);
    let _ = writeln!(sb, "```");
    let _ = writeln!(sb, "0x _0 _1 _2 _3 _4 _5 _6 _7 _8 _9 _a _b _c _d _e _f");
    for hi in (0usize..=0xF0).step_by(0x10) {
        let _ = write!(sb, "{:x}_ ", hi >> 4);
        for lo in 0usize..=0xF {
            let _ = write!(sb, "{:02X}", memory[hi | lo]);
            if lo < 0xF {
                sb.push(' ');
            }
        }
        sb.push('\n');
    }
    let _ = writeln!(sb, "```");
    let _ = writeln!(sb);
}

// --- Heuristics ---

fn scan_little_endian_16(samples: &[&ScanSample], hits: &mut Vec<ScanCandidate>) {
    let n = samples.len();
    for r in 0usize..255 {
        let reg = r as u8;
        let next_reg = (r + 1) as u8;
        if is_write_register(reg) || is_write_register(next_reg) {
            continue;
        }

        let values: Vec<i32> = samples
            .iter()
            .map(|s| (s.memory[r] as i32) | ((s.memory[r + 1] as i32) << 8))
            .collect();

        let min = *values.iter().min().unwrap_or(&0);
        let max = *values.iter().max().unwrap_or(&0);
        if max == min {
            continue;
        }
        if !(RPM_MIN..=RPM_MAX).contains(&max) {
            continue;
        }
        if values[0] > RPM_IDLE_CEILING {
            continue;
        }
        if max - min < 500 {
            continue;
        }

        let mut score = monotonic_score(&values, true, RPM_INVERSION_TOLERANCE);
        if score <= 0 {
            continue;
        }
        score += (max - min) / 100;

        hits.push(ScanCandidate {
            offset: reg,
            mode: RpmEncoding::LittleEndian16,
            score,
            description: format!("16-bit LE RPM, idle={}, max={}", values[0], values[n - 1]),
            values,
            verify_value: None,
        });
    }
}

fn scan_period_encoded(samples: &[&ScanSample], hits: &mut Vec<ScanCandidate>) {
    let n = samples.len();
    for r in 0usize..256 {
        let reg = r as u8;
        if is_write_register(reg) {
            continue;
        }

        let values: Vec<i32> = samples.iter().map(|s| s.memory[r] as i32).collect();
        let min = *values.iter().min().unwrap_or(&0);
        let max = *values.iter().max().unwrap_or(&0);

        if max - min < SLOW_MOVER_DELTA || max - min < PERIOD_MIN_DELTA {
            continue;
        }
        if min < PERIOD_MIN || max > PERIOD_MAX {
            continue;
        }
        if values[0] < values[n - 1] {
            continue;
        }

        let mut score = monotonic_score(&values, false, BYTE_INVERSION_TOLERANCE);
        if score <= 0 {
            continue;
        }
        score += max - min;

        hits.push(ScanCandidate {
            offset: reg,
            mode: RpmEncoding::PeriodEncoded8,
            score,
            description: format!(
                "period-encoded byte, idle=0x{:02X}, max=0x{:02X}",
                values[0],
                values[n - 1]
            ),
            values,
            verify_value: None,
        });
    }
}

fn scan_direct_multiplier(samples: &[&ScanSample], hits: &mut Vec<ScanCandidate>) {
    let n = samples.len();
    for r in 0usize..256 {
        let reg = r as u8;
        if is_write_register(reg) {
            continue;
        }

        let values: Vec<i32> = samples.iter().map(|s| s.memory[r] as i32).collect();
        let min = *values.iter().min().unwrap_or(&0);
        let max = *values.iter().max().unwrap_or(&0);

        if max - min < DIRECT_MULT_MIN_DELTA {
            continue;
        }
        if min < DIRECT_MULT_BYTE_MIN || max > DIRECT_MULT_BYTE_MAX {
            continue;
        }
        if values[0] > DIRECT_MULT_IDLE_CEILING {
            continue;
        }
        if values[n - 1] < DIRECT_MULT_MAX_FLOOR {
            continue;
        }
        if values[n - 1] <= values[0] {
            continue;
        }

        let mut score = monotonic_score(&values, true, BYTE_INVERSION_TOLERANCE);
        if score <= 0 {
            continue;
        }
        score += max - min;

        hits.push(ScanCandidate {
            offset: reg,
            mode: RpmEncoding::DirectMultiplier8,
            score,
            description: format!(
                "8-bit x100 RPM, idle={} rpm, max={} rpm",
                values[0] * 100,
                values[n - 1] * 100
            ),
            values,
            verify_value: None,
        });
    }
}

fn monotonic_score(values: &[i32], ascending: bool, inversion_tolerance: i32) -> i32 {
    let mut inversions = 0i32;
    let mut runs = 0i32;

    for pair in values.windows(2) {
        let d = pair[1] - pair[0];
        if ascending {
            if d < -inversion_tolerance {
                inversions += 1;
            } else if d > 0 {
                runs += 1;
            }
        } else if d > inversion_tolerance {
            inversions += 1;
        } else if d < 0 {
            runs += 1;
        }
    }

    if inversions > 1 {
        0
    } else {
        10 * runs - 5 * inversions
    }
}

fn verify_against_return_dump(candidate: &mut ScanCandidate, dump: &[u8; 256]) -> bool {
    let Some(&top) = candidate.values.last() else {
        return false;
    };
    let off = candidate.offset as usize;
    match candidate.mode {
        RpmEncoding::LittleEndian16 => {
            let val = (dump[off] as i32) | ((dump[(off + 1) & 0xFF] as i32) << 8);
            candidate.verify_value = Some(val);
            val < top - RPM_INVERSION_TOLERANCE
        }
        RpmEncoding::DirectMultiplier8 => {
            let val = dump[off] as i32;
            candidate.verify_value = Some(val);
            val < top - BYTE_INVERSION_TOLERANCE
        }
        RpmEncoding::PeriodEncoded8 => {
            let val = dump[off] as i32;
            candidate.verify_value = Some(val);
            val > top + BYTE_INVERSION_TOLERANCE
        }
        RpmEncoding::BiosLevelMirror => true,
    }
}

fn deduplicate(hits: Vec<ScanCandidate>) -> Vec<ScanCandidate> {
    let mut occupied = HashSet::new();
    for h in &hits {
        if h.mode == RpmEncoding::LittleEndian16 {
            occupied.insert(h.offset);
            occupied.insert(h.offset.wrapping_add(1));
        }
    }
    hits.into_iter()
        .filter(|h| h.mode == RpmEncoding::LittleEndian16 || !occupied.contains(&h.offset))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::models::load_builtin_models;
    use crate::error::{BiosError, BiosResult, EcError, EcResult};
    use crate::hw::bios_types::*;
    use crate::hw::ec_trace::EcTraceEntry;
    use crate::hw::preset::MAX_FAN_FREEZE_BOARDS;
    use std::sync::Mutex;
    use std::time::Instant;
    use tempfile::TempDir;

    fn dump_with(writes: &[(u8, u8)]) -> [u8; 256] {
        let mut d = [0u8; 256];
        for &(off, val) in writes {
            d[off as usize] = val;
        }
        d
    }

    fn put_word(d: &mut [u8; 256], off: u8, val: u16) {
        d[off as usize] = (val & 0xFF) as u8;
        d[off.wrapping_add(1) as usize] = ((val >> 8) & 0xFF) as u8;
    }

    struct FakeClock {
        now: Mutex<Instant>,
        total_slept: Mutex<Duration>,
    }

    impl FakeClock {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                now: Mutex::new(Instant::now()),
                total_slept: Mutex::new(Duration::ZERO),
            })
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            *self.now.lock().unwrap()
        }
        fn sleep(&self, dur: Duration) {
            *self.now.lock().unwrap() += dur;
            *self.total_slept.lock().unwrap() += dur;
        }
    }

    struct SweepMockEc {
        regs: Mutex<[u8; 256]>,
        writes: Mutex<Vec<(u8, u8)>>,
        dumps: Mutex<Vec<[u8; 256]>>,
        fail_on_dump_index: Option<usize>,
        dump_count: Mutex<usize>,
    }

    impl SweepMockEc {
        fn new(initial: [u8; 256], dumps: Vec<[u8; 256]>) -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new(initial),
                writes: Mutex::new(Vec::new()),
                dumps: Mutex::new(dumps),
                fail_on_dump_index: None,
                dump_count: Mutex::new(0),
            })
        }

        fn with_fail_on_dump(
            initial: [u8; 256],
            dumps: Vec<[u8; 256]>,
            fail_idx: usize,
        ) -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new(initial),
                writes: Mutex::new(Vec::new()),
                dumps: Mutex::new(dumps),
                fail_on_dump_index: Some(fail_idx),
                dump_count: Mutex::new(0),
            })
        }
    }

    impl EcIo for SweepMockEc {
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
            let mut idx = self.dump_count.lock().unwrap();
            let cur = *idx;
            *idx += 1;
            if self.fail_on_dump_index == Some(cur) {
                return Err(EcError::MutexTimeout(200));
            }
            let dumps = self.dumps.lock().unwrap();
            if cur < dumps.len() {
                Ok(dumps[cur])
            } else {
                Ok(*self.regs.lock().unwrap())
            }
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

    struct SweepMockBios {
        board_id: String,
        fan_levels: Mutex<(u8, u8)>,
        set_levels_calls: Mutex<Vec<(u8, u8)>>,
        max_fan: Mutex<bool>,
        set_max_calls: Mutex<Vec<bool>>,
        set_mode_calls: Mutex<Vec<FanMode>>,
    }

    impl SweepMockBios {
        fn new(board_id: &str) -> Arc<Self> {
            Arc::new(Self {
                board_id: board_id.to_string(),
                fan_levels: Mutex::new((20, 20)),
                set_levels_calls: Mutex::new(Vec::new()),
                max_fan: Mutex::new(false),
                set_max_calls: Mutex::new(Vec::new()),
                set_mode_calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl BiosClient for SweepMockBios {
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
            Ok(50)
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
        fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
            self.set_mode_calls.lock().unwrap().push(mode);
            Ok(())
        }
        fn get_max_fan(&self) -> BiosResult<bool> {
            Ok(*self.max_fan.lock().unwrap())
        }
        fn set_max_fan(&self, enable: bool) -> BiosResult<()> {
            *self.max_fan.lock().unwrap() = enable;
            self.set_max_calls.lock().unwrap().push(enable);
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
            Ok("20250215".into())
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
    fn test_scan_detects_all_three_ec_rpm_encodings() {
        // 1. LittleEndian16 (0xB0 / 0xB2)
        let levels = [0u8, 30, 70, 100];
        let cpu_rpm = [1200u16, 2400, 3600, 4800];
        let gpu_rpm = [1100u16, 2300, 3500, 4700];
        let le_samples: Vec<ScanSample> = (0..4)
            .map(|i| {
                let mut d = [0u8; 256];
                put_word(&mut d, 0xB0, cpu_rpm[i]);
                put_word(&mut d, 0xB2, gpu_rpm[i]);
                ScanSample::new(levels[i], d)
            })
            .collect();
        let res_le = EcDiffScanner::scan_samples(&le_samples, None).unwrap();
        assert_eq!(res_le.cpu_fan.as_ref().unwrap().offset, 0xB0);
        assert_eq!(
            res_le.cpu_fan.as_ref().unwrap().mode,
            RpmEncoding::LittleEndian16
        );
        assert_eq!(res_le.gpu_fan.as_ref().unwrap().offset, 0xB2);

        // 2. DirectMultiplier8 (8BD4 signature at 0x11 / 0x14)
        let dm_samples: Vec<ScanSample> =
            [(0u8, 14u8, 13u8), (30, 25, 24), (70, 41, 39), (100, 55, 52)]
                .iter()
                .map(|&(lvl, c, g)| ScanSample::new(lvl, dump_with(&[(0x11, c), (0x14, g)])))
                .collect();
        let res_dm = EcDiffScanner::scan_samples(&dm_samples, None).unwrap();
        assert_eq!(res_dm.cpu_fan.as_ref().unwrap().offset, 0x11);
        assert_eq!(res_dm.gpu_fan.as_ref().unwrap().offset, 0x14);
        assert_eq!(
            res_dm.cpu_fan.as_ref().unwrap().mode,
            RpmEncoding::DirectMultiplier8
        );

        // 3. PeriodEncoded8 (8C77 signature: falling byte at 0xD2)
        let pe_samples: Vec<ScanSample> = [(0u8, 0xB0u8), (30, 0x90), (70, 0x60), (100, 0x30)]
            .iter()
            .map(|&(lvl, p)| ScanSample::new(lvl, dump_with(&[(0xD2, p)])))
            .collect();
        let res_pe = EcDiffScanner::scan_samples(&pe_samples, None).unwrap();
        assert_eq!(res_pe.cpu_fan.as_ref().unwrap().offset, 0xD2);
        assert_eq!(
            res_pe.cpu_fan.as_ref().unwrap().mode,
            RpmEncoding::PeriodEncoded8
        );
        assert!(res_pe.gpu_fan.is_none());
    }

    #[test]
    fn test_write_registers_exclusion_and_return_to_idle_verification() {
        // Plant fan-like values in WriteRegisters (0x2C, 0x34, 0x3A) plus a counter at 0x90
        // and a real LE16 tachometer at 0xB0.
        let levels = [0u8, 30, 70, 100];
        let rpms = [1200u16, 2400, 3600, 4800];
        let counters = [5u8, 15, 25, 35];
        let write_vals = [10u8, 25, 40, 55];

        let samples: Vec<ScanSample> = (0..4)
            .map(|i| {
                let mut d = dump_with(&[
                    (0x2C, write_vals[i]),
                    (0x34, write_vals[i]),
                    (0x3A, write_vals[i]),
                    (0x90, counters[i]),
                ]);
                put_word(&mut d, 0xB0, rpms[i]);
                ScanSample::new(levels[i], d)
            })
            .collect();

        // Verification dump: counter kept rising (45), real tach dropped back to idle (1350).
        let mut verify = dump_with(&[(0x90, 45), (0x34, 10)]);
        put_word(&mut verify, 0xB0, 1350);

        let res = EcDiffScanner::scan_samples(&samples, Some(&verify)).unwrap();
        assert!(res.verification_used);
        // None of the WriteRegisters may appear in `all` or `rejected_by_verification`.
        for c in res.all.iter().chain(res.rejected_by_verification.iter()) {
            assert!(
                !is_write_register(c.offset),
                "Control reg 0x{:02X} leaked!",
                c.offset
            );
        }
        // Counter 0x90 rejected; real tach 0xB0 survives as sole CPU candidate.
        assert_eq!(res.cpu_fan.as_ref().unwrap().offset, 0xB0);
        assert_eq!(res.cpu_fan.as_ref().unwrap().verify_value, Some(1350));
        assert!(res.gpu_fan.is_none());
        assert_eq!(res.rejected_by_verification.len(), 1);
        assert_eq!(res.rejected_by_verification[0].offset, 0x90);
    }

    #[test]
    fn test_freeze_safe_4_step_sweep_never_sends_55_or_100_on_all_23_freeze_boards() {
        for board in MAX_FAN_FREEZE_BOARDS {
            let mut preset = PlatformPreset::default_2022();
            preset.product_id = board.to_string();

            let mut d0 = [0u8; 256];
            let mut d1 = [0u8; 256];
            let mut d2 = [0u8; 256];
            let mut d3 = [0u8; 256];
            let mut dv = [0u8; 256];
            put_word(&mut d0, 0xB0, 1200);
            put_word(&mut d0, 0xB2, 1100);
            put_word(&mut d1, 0xB0, 2300);
            put_word(&mut d1, 0xB2, 2200);
            put_word(&mut d2, 0xB0, 3600);
            put_word(&mut d2, 0xB2, 3500);
            put_word(&mut d3, 0xB0, 4800);
            put_word(&mut d3, 0xB2, 4700);
            put_word(&mut dv, 0xB0, 1300);
            put_word(&mut dv, 0xB2, 1250);

            let mut init = [0u8; 256];
            init[preset.mode_reg as usize] = FanMode::Default as u8;
            init[preset.countdown_reg as usize] = 42;
            let ec = SweepMockEc::new(init, vec![d0, d1, d2, d3, dv]);
            let bios = SweepMockBios::new(board);
            let clock = FakeClock::new();

            let scanner = EcDiffScanner::new(ec.clone(), bios.clone(), clock, &preset).with_config(
                SweepConfig {
                    settle_duration: Duration::from_secs(2),
                    ..Default::default()
                },
            );

            let outcome = scanner.run_sweep(None, None).unwrap();
            assert!(outcome.max_step_skipped_for_freeze);
            assert_eq!(
                outcome.samples.len(),
                4,
                "4-step freeze-safe sweep on {board}"
            );
            assert!(
                outcome.samples.iter().all(|s| s.level_percent < 100),
                "Freeze board {board} commanded >= 100%"
            );
            // NEVER sent set_max_fan(true)
            assert!(
                bios.set_max_calls.lock().unwrap().iter().all(|&m| !m),
                "Freeze board {board} invoked set_max_fan(true)!"
            );
            // NEVER sent level 55 (0xFF is auto release on restore)
            assert!(
                bios.set_levels_calls
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|&(l0, l1)| (l0 <= 54 || l0 == u8::MAX) && (l1 <= 54 || l1 == u8::MAX)),
                "Freeze board {board} wrote level 55!"
            );
            // Prior countdown & mode restored
            assert_eq!(ec.read_byte(preset.countdown_reg).unwrap(), 42);
            assert_eq!(
                bios.set_mode_calls.lock().unwrap().last(),
                Some(&FanMode::Default)
            );
            assert_eq!(outcome.scan.cpu_fan.as_ref().unwrap().offset, 0xB0);
            assert_eq!(outcome.scan.gpu_fan.as_ref().unwrap().offset, 0xB2);
        }
    }

    #[test]
    fn test_plateau_detection_aborts_before_higher_step() {
        let mut preset = PlatformPreset::default_2022();
        preset.product_id = "8BCD".into(); // non-freeze board with [0, 30, 70, 100]

        // Step 0%: 1200/1200, Step 30%: 3500/3500, Step 70%: 3550/3540 (<150 RPM gain -> plateau!)
        let mut d0 = [0u8; 256];
        let mut d1 = [0u8; 256];
        let mut d2 = [0u8; 256];
        put_word(&mut d0, 0xB0, 1200);
        put_word(&mut d0, 0xB2, 1200);
        put_word(&mut d1, 0xB0, 3500);
        put_word(&mut d1, 0xB2, 3500);
        put_word(&mut d2, 0xB0, 3550);
        put_word(&mut d2, 0xB2, 3540);

        let ec = SweepMockEc::new([0u8; 256], vec![d0, d1, d2]);
        let bios = SweepMockBios::new("8BCD");
        let clock = FakeClock::new();

        let scanner =
            EcDiffScanner::new(ec, bios.clone(), clock, &preset).with_config(SweepConfig {
                settle_duration: Duration::from_secs(1),
                ..Default::default()
            });
        let outcome = scanner.run_sweep(None, None).unwrap();
        assert!(outcome.plateau_reached);
        assert_eq!(outcome.plateau_step_percent, Some(70));
        assert_eq!(outcome.samples.len(), 3); // 100% step was skipped!
        assert!(outcome.verification_sample.is_none()); // skipped after plateau abort
        assert!(bios.set_max_calls.lock().unwrap().iter().all(|&m| !m));
        assert!(outcome.markdown.contains("PLATEAU DETECTED at 70 %"));
    }

    #[test]
    fn test_guaranteed_fan_mode_restoration_on_error_and_cancellation() {
        let mut preset = PlatformPreset::default_2022();
        preset.product_id = "8BCD".into();

        // 1. Restoration on EC error mid-sweep
        let mut init = [0u8; 256];
        init[preset.mode_reg as usize] = FanMode::Performance as u8;
        init[preset.manual_reg as usize] = preset.manual_value_off;
        init[preset.countdown_reg as usize] = 77;
        init[preset.fan_rate_write_reg0 as usize] = 25;
        init[preset.fan_rate_write_reg1 as usize] = 26;

        let ec_err = SweepMockEc::with_fail_on_dump(init, vec![[0u8; 256]], 1);
        let bios_err = SweepMockBios::new("8BCD");
        let scanner_err =
            EcDiffScanner::new(ec_err.clone(), bios_err.clone(), FakeClock::new(), &preset)
                .with_config(SweepConfig {
                    settle_duration: Duration::from_secs(1),
                    ..Default::default()
                });
        assert!(scanner_err.run_sweep(None, None).is_err());
        assert_eq!(
            ec_err.read_byte(preset.manual_reg).unwrap(),
            preset.manual_value_off
        );
        assert_eq!(ec_err.read_byte(preset.countdown_reg).unwrap(), 77);
        assert_eq!(ec_err.read_byte(preset.fan_rate_write_reg0).unwrap(), 25);
        assert_eq!(ec_err.read_byte(preset.fan_rate_write_reg1).unwrap(), 26);
        assert_eq!(
            bios_err.set_mode_calls.lock().unwrap().last(),
            Some(&FanMode::Performance)
        );
        assert_eq!(*bios_err.fan_levels.lock().unwrap(), (u8::MAX, u8::MAX));

        // 2. Restoration on cancellation
        let ec_cancel = SweepMockEc::new(init, vec![[0u8; 256]; 5]);
        let bios_cancel = SweepMockBios::new("8BCD");
        let cancel_flag = AtomicBool::new(true);
        let scanner_cancel = EcDiffScanner::new(
            ec_cancel.clone(),
            bios_cancel.clone(),
            FakeClock::new(),
            &preset,
        );
        let err = scanner_cancel
            .run_sweep(Some(&cancel_flag), None)
            .unwrap_err();
        assert!(err.to_string().contains("Cancelled"));
        assert_eq!(
            ec_cancel.read_byte(preset.manual_reg).unwrap(),
            preset.manual_value_off
        );
        assert_eq!(ec_cancel.read_byte(preset.countdown_reg).unwrap(), 77);
        assert_eq!(
            bios_cancel.set_mode_calls.lock().unwrap().last(),
            Some(&FanMode::Performance)
        );
    }

    #[test]
    fn test_persist_to_autocal_and_markdown_report() {
        let dir = TempDir::new().unwrap();
        let ac_path = dir.path().join(AUTOCAL_FILENAME);
        let models = load_builtin_models();

        // Valid verified scan for unknown board "99AA" persists cleanly to OmenMon-AutoCal.xml
        let levels = [0u8, 30, 70, 100];
        let samples: Vec<ScanSample> = (0..4)
            .map(|i| {
                let mut d = [0u8; 256];
                put_word(&mut d, 0xB0, 1200 + (i as u16) * 1200);
                put_word(&mut d, 0xB2, 1100 + (i as u16) * 1200);
                ScanSample::new(levels[i], d)
            })
            .collect();
        let mut verify = [0u8; 256];
        put_word(&mut verify, 0xB0, 1300);
        put_word(&mut verify, 0xB2, 1200);

        let scan = EcDiffScanner::scan_samples(&samples, Some(&verify)).unwrap();
        let outcome = persist_to_autocal(&scan, "99AA", &models, &ac_path).unwrap();
        assert!(matches!(outcome, PersistOutcome::Saved(_)));
        assert!(ac_path.exists());

        let mut loaded = AutoCalStore::new();
        assert!(loaded.load_from_path(&ac_path, "99AA", &models).unwrap());
        assert_eq!(
            loaded.cpu,
            Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0))
        );
        assert_eq!(
            loaded.gpu,
            Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0))
        );

        // Issue #83 mirror-collision guard: single-fan scan hitting native GPU reg 0xB2 on 8A14
        let single_gpu_samples: Vec<ScanSample> = (0..4)
            .map(|i| {
                let mut d = [0u8; 256];
                put_word(&mut d, 0xB2, 1200 + (i as u16) * 1200);
                ScanSample::new(levels[i], d)
            })
            .collect();
        let scan_collide = EcDiffScanner::scan_samples(&single_gpu_samples, None).unwrap();
        let p_collide = dir.path().join("collide.xml");
        let persist_res = persist_to_autocal(&scan_collide, "8A14", &models, &p_collide).unwrap();
        assert!(matches!(
            persist_res,
            PersistOutcome::RejectedMirrorCollision(_)
        ));
        assert!(!p_collide.exists());

        // Markdown report contains expected sections and hex dump grid
        let cal_out = CalibrationOutcome {
            product_id: "99AA".into(),
            bios_born_date: "20250215".into(),
            scan,
            samples,
            verification_sample: Some(ScanSample::new(0, verify)),
            live_speeds: vec![
                LiveSpeedSample::new(0, 1200, 1100),
                LiveSpeedSample::new(100, 4800, 4700),
            ],
            plateau_reached: false,
            plateau_step_percent: None,
            plateau_note: None,
            max_step_skipped_for_freeze: false,
            top_step_no_gain_note: None,
            sidecar_error: None,
            override_rejected_note: None,
            markdown: String::new(),
        };
        let md = format_markdown_report(&cal_out);
        assert!(md.contains("# OmenMon Auto-Calibration Report"));
        assert!(md.contains("`99AA`"));
        assert!(md.contains("`0xB0`"));
        assert!(md.contains("`0xB2`"));
        assert!(md.contains("## Proposed Database Entry"));
        assert!(md.contains("<FanSpeedReg0>176</FanSpeedReg0>"));
        assert!(md.contains("## Live RPM at Each Step"));
        assert!(md.contains("## Raw EC Dumps"));
        assert!(md.contains("0x _0 _1 _2 _3 _4 _5 _6 _7 _8 _9 _a _b _c _d _e _f"));
    }

    #[test]
    fn test_fan_state_guard_drop_ec_mode_never_writes_ff_to_srp_registers() {
        let mut preset = PlatformPreset::default_2022();
        preset.product_id = "8BCD".into();

        let mut regs = [0u8; 256];
        regs[preset.manual_reg as usize] = preset.manual_value_off;
        regs[preset.countdown_reg as usize] = 0;
        regs[preset.mode_reg as usize] = FanMode::Default as u8;
        let ec = SweepMockEc::new(regs, Vec::new());
        let bios = SweepMockBios::new("8BCD");

        {
            let _guard = FanStateGuard::capture(ec.as_ref(), bios.as_ref(), &preset, true);
            ec.write_byte(preset.manual_reg, preset.manual_value_on)
                .unwrap();
            ec.write_byte(preset.fan_level_reg0, 40).unwrap();
            ec.write_byte(preset.fan_level_reg1, 40).unwrap();
            ec.writes.lock().unwrap().clear();
        }

        let writes = ec.writes.lock().unwrap().clone();
        assert!(
            !writes.iter().any(|&(r, v)| (r == preset.fan_level_reg0
                || r == preset.fan_level_reg1)
                && v == u8::MAX),
            "FanStateGuard::drop under fan_level_use_ec=true must never write 0xFF to EC SRP1/SRP2: {:?}",
            writes
        );
        assert_eq!(
            ec.regs.lock().unwrap()[preset.manual_reg as usize],
            preset.manual_value_off
        );
    }
}
