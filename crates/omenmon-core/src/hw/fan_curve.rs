use crate::config::{FanProgramConfig, FanProgramLevelConfig};
use crate::hw::preset::PlatformPreset;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use thiserror::Error;

/// Minimum temperature accepted by the fan curve schema [deg C].
pub const TEMPERATURE_MIN: u8 = 0;

/// Maximum temperature accepted by the fan curve schema [deg C]
/// (matches `DEFAULT_MAX_BELIEVABLE_TEMP` / C# `ConfigData.MaxBelievableTemperature`).
pub const TEMPERATURE_MAX: u8 = 99;

/// Minimum fan level [decimal].
pub const LEVEL_MIN: u8 = 0;

/// Default maximum fan level [decimal, not hex] (matches C# `FanCurve.LevelMaxDefault`).
pub const LEVEL_MAX_DEFAULT: u8 = 55;

/// Safe maximum fan level enforced on all 23 `MAX_FAN_FREEZE_BOARDS`.
pub const LEVEL_MAX_FREEZE_SAFE: u8 = 54;

/// A single node of a fan curve: one temperature threshold together with the CPU
/// and GPU fan levels applied once that threshold is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanCurvePoint {
    pub temperature: u8,
    pub cpu: u8,
    pub gpu: u8,
}

impl FanCurvePoint {
    pub const fn new(temperature: u8, cpu: u8, gpu: u8) -> Self {
        Self {
            temperature,
            cpu,
            gpu,
        }
    }

    pub const fn to_config_level(self) -> FanProgramLevelConfig {
        FanProgramLevelConfig {
            temperature: self.temperature,
            cpu_level: self.cpu,
            gpu_level: self.gpu,
        }
    }
}

impl From<&FanProgramLevelConfig> for FanCurvePoint {
    fn from(cfg: &FanProgramLevelConfig) -> Self {
        Self {
            temperature: cfg.temperature,
            cpu: cfg.cpu_level,
            gpu: cfg.gpu_level,
        }
    }
}

impl From<FanProgramLevelConfig> for FanCurvePoint {
    fn from(cfg: FanProgramLevelConfig) -> Self {
        Self::from(&cfg)
    }
}

impl From<FanCurvePoint> for FanProgramLevelConfig {
    fn from(pt: FanCurvePoint) -> Self {
        pt.to_config_level()
    }
}

impl fmt::Display for FanCurvePoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} C -> {} / {}", self.temperature, self.cpu, self.gpu)
    }
}

/// Validation errors returned when building a fan curve from raw points.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FanCurveError {
    #[error("The curve needs at least one point.")]
    Empty,

    #[error("Temperature {0} C is out of range ({TEMPERATURE_MIN}..={TEMPERATURE_MAX}).")]
    TemperatureOutOfRange(u8),

    #[error("CPU level {level} is out of range ({LEVEL_MIN}..={max}).")]
    CpuLevelOutOfRange { level: u8, max: u8 },

    #[error("GPU level {level} is out of range ({LEVEL_MIN}..={max}).")]
    GpuLevelOutOfRange { level: u8, max: u8 },

    #[error("Two points share the same temperature ({0} C).")]
    DuplicateTemperature(u8),

    #[error("Temperatures must be strictly ascending ({prev} C followed by {next} C).")]
    OutOfOrder { prev: u8, next: u8 },
}

/// Step-wise floor fan curve with optional downward hysteresis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanCurve {
    levels: BTreeMap<u8, [u8; 2]>,
    hysteresis_c: u8,
}

impl FanCurve {
    /// Builds a validated `FanCurve` from raw points, enforcing `level_max` (clamped to `0..=55`).
    pub fn from_points(points: &[FanCurvePoint], level_max: u8) -> Result<Self, FanCurveError> {
        let levels = try_build_levels(points, level_max)?;
        Ok(Self {
            levels,
            hysteresis_c: 0,
        })
    }

    /// Builds a validated `FanCurve` from `FanProgramLevelConfig` items.
    pub fn from_level_configs(
        levels: &[FanProgramLevelConfig],
        level_max: u8,
    ) -> Result<Self, FanCurveError> {
        let points: Vec<FanCurvePoint> = levels.iter().map(FanCurvePoint::from).collect();
        Self::from_points(&points, level_max)
    }

    /// Builds a validated `FanCurve` from a `FanProgramConfig`.
    pub fn from_program_config(
        program: &FanProgramConfig,
        level_max: u8,
    ) -> Result<Self, FanCurveError> {
        Self::from_level_configs(&program.levels, level_max)
    }

    /// Builds a `FanCurve` from a `FanProgramConfig`, clamping each point's CPU/GPU
    /// level to the board's freeze-safe writable ceiling (`resolve_writable_ceiling`).
    pub fn from_program_config_clamped(
        program: &FanProgramConfig,
        preset: &PlatformPreset,
        requested_max: u8,
    ) -> Result<Self, FanCurveError> {
        let ceiling = resolve_writable_ceiling(preset, requested_max);
        let points: Vec<FanCurvePoint> = program
            .levels
            .iter()
            .map(|lvl| FanCurvePoint {
                temperature: clamp_temperature(lvl.temperature as i32),
                cpu: clamp_level(lvl.cpu_level as i32, ceiling),
                gpu: clamp_level(lvl.gpu_level as i32, ceiling),
            })
            .collect();
        Self::from_points(&points, ceiling)
    }

    /// Configures downward hysteresis in degrees Celsius (`0` = pure C# step-wise floor).
    pub const fn with_hysteresis(mut self, hysteresis_c: u8) -> Self {
        self.hysteresis_c = hysteresis_c;
        self
    }

    /// Returns the configured downward hysteresis in degrees Celsius.
    pub const fn hysteresis_c(&self) -> u8 {
        self.hysteresis_c
    }

    /// Returns the underlying sorted threshold -> `[cpu, gpu]` mapping.
    pub fn levels(&self) -> &BTreeMap<u8, [u8; 2]> {
        &self.levels
    }

    /// Returns the sorted ascending list of temperature thresholds.
    pub fn thresholds(&self) -> Vec<u8> {
        self.levels.keys().copied().collect()
    }

    /// Flattens the curve into an ordered list of `FanCurvePoint`s.
    pub fn to_points(&self) -> Vec<FanCurvePoint> {
        to_points(&self.levels)
    }

    /// Converts the curve back into `FanProgramLevelConfig` rows.
    pub fn to_level_configs(&self) -> Vec<FanProgramLevelConfig> {
        self.levels
            .iter()
            .map(
                |(&temperature, &[cpu_level, gpu_level])| FanProgramLevelConfig {
                    temperature,
                    cpu_level,
                    gpu_level,
                },
            )
            .collect()
    }

    /// Step-wise floor lookup returning the governing temperature threshold for `temp_c`.
    pub fn lookup_threshold(&self, temp_c: u8) -> u8 {
        self.levels
            .range(..=temp_c)
            .next_back()
            .or_else(|| self.levels.first_key_value())
            .map(|(&threshold, _)| threshold)
            .unwrap_or(TEMPERATURE_MIN)
    }

    /// Step-wise floor evaluation returning the primary (CPU) fan level for `temp_c`.
    pub fn evaluate_level(&self, temp_c: u8) -> u8 {
        self.evaluate_levels(temp_c)[0]
    }

    /// Step-wise floor evaluation returning the GPU fan level for `temp_c`.
    pub fn evaluate_gpu_level(&self, temp_c: u8) -> u8 {
        self.evaluate_levels(temp_c)[1]
    }

    /// Step-wise floor evaluation returning `[cpu_level, gpu_level]` for `temp_c`.
    pub fn evaluate_levels(&self, temp_c: u8) -> [u8; 2] {
        self.levels
            .range(..=temp_c)
            .next_back()
            .or_else(|| self.levels.first_key_value())
            .map(|(_, &levels)| levels)
            .unwrap_or([LEVEL_MIN, LEVEL_MIN])
    }

    /// Evaluates `[cpu_level, gpu_level]` with downward hysteresis relative to `prev_threshold`.
    /// Returns `([cpu, gpu], active_threshold)`.
    pub fn evaluate_levels_with_hysteresis(
        &self,
        temp_c: u8,
        prev_threshold: Option<u8>,
    ) -> ([u8; 2], u8) {
        let Some((&raw_thresh, &raw_levels)) = self
            .levels
            .range(..=temp_c)
            .next_back()
            .or_else(|| self.levels.first_key_value())
        else {
            return ([LEVEL_MIN, LEVEL_MIN], TEMPERATURE_MIN);
        };
        let Some(prev) = prev_threshold else {
            return (raw_levels, raw_thresh);
        };
        if self.hysteresis_c == 0 || raw_thresh >= prev {
            return (raw_levels, raw_thresh);
        }
        let Some(&prev_levels) = self.levels.get(&prev) else {
            return (raw_levels, raw_thresh);
        };
        let release_temp = prev.saturating_sub(self.hysteresis_c);
        if temp_c <= release_temp {
            (raw_levels, raw_thresh)
        } else {
            (prev_levels, prev)
        }
    }

    /// Evaluates the primary (CPU) fan level with downward hysteresis relative to `prev_threshold`.
    /// Returns `(level, active_threshold)`.
    pub fn evaluate_level_with_hysteresis(
        &self,
        temp_c: u8,
        prev_threshold: Option<u8>,
    ) -> (u8, u8) {
        let (levels, active) = self.evaluate_levels_with_hysteresis(temp_c, prev_threshold);
        (levels[0], active)
    }

    /// Evaluates independent CPU and GPU temperatures (each on its own column of the curve).
    pub fn evaluate_independent(&self, cpu_temp_c: u8, gpu_temp_c: u8) -> (u8, u8) {
        let cpu = self.evaluate_levels(cpu_temp_c)[0];
        let gpu = self.evaluate_levels(gpu_temp_c)[1];
        (cpu, gpu)
    }
}

/// Stateful evaluator wrapping a `FanCurve` and tracking independent CPU/GPU
/// active thresholds for hysteresis across consecutive ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanCurveEvaluator {
    curve: FanCurve,
    last_cpu_threshold: Option<u8>,
    last_gpu_threshold: Option<u8>,
}

impl FanCurveEvaluator {
    pub const fn new(curve: FanCurve) -> Self {
        Self {
            curve,
            last_cpu_threshold: None,
            last_gpu_threshold: None,
        }
    }

    pub fn curve(&self) -> &FanCurve {
        &self.curve
    }

    pub fn reset(&mut self) {
        self.last_cpu_threshold = None;
        self.last_gpu_threshold = None;
    }

    pub fn last_cpu_threshold(&self) -> Option<u8> {
        self.last_cpu_threshold
    }

    pub fn last_gpu_threshold(&self) -> Option<u8> {
        self.last_gpu_threshold
    }

    /// Evaluates a single channel (primary/CPU) with stateful downward hysteresis.
    pub fn evaluate_level(&mut self, temp_c: u8) -> u8 {
        let (level, next) = self
            .curve
            .evaluate_level_with_hysteresis(temp_c, self.last_cpu_threshold);
        self.last_cpu_threshold = Some(next);
        level
    }

    /// Evaluates CPU and GPU fan levels independently with separate hysteresis state per channel.
    pub fn evaluate_cpu_gpu(&mut self, cpu_temp_c: u8, gpu_temp_c: u8) -> (u8, u8) {
        let (cpu_row, next_cpu) = self
            .curve
            .evaluate_levels_with_hysteresis(cpu_temp_c, self.last_cpu_threshold);
        let (gpu_row, next_gpu) = self
            .curve
            .evaluate_levels_with_hysteresis(gpu_temp_c, self.last_gpu_threshold);
        self.last_cpu_threshold = Some(next_cpu);
        self.last_gpu_threshold = Some(next_gpu);
        (cpu_row[0], gpu_row[1])
    }
}

/// Step-wise floor threshold lookup matching C# `FanCurve.LookupThreshold` and
/// `FanProgram.GetTemperatureLevel` byte-for-byte.
///
/// Expects `thresholds` sorted in ascending order. Returns `None` when empty.
pub fn lookup_threshold(thresholds: &[u8], temperature: u8) -> Option<u8> {
    if thresholds.is_empty() {
        return None;
    }
    match thresholds.binary_search(&temperature) {
        Ok(idx) => Some(thresholds[idx]),
        Err(insert_pos) => {
            if insert_pos == 0 {
                Some(thresholds[0])
            } else {
                Some(thresholds[insert_pos - 1])
            }
        }
    }
}

/// Step-wise floor threshold lookup with downward hysteresis.
///
/// - Stepping UP happens immediately as soon as `temperature` reaches a higher threshold.
/// - Stepping DOWN from `prev_threshold` only occurs once
///   `temperature <= prev_threshold.saturating_sub(hysteresis_c)`.
/// - When `hysteresis_c == 0` or `prev_threshold` is `None`, behaves identically to
///   `lookup_threshold`.
pub fn lookup_threshold_with_hysteresis(
    thresholds: &[u8],
    temperature: u8,
    prev_threshold: Option<u8>,
    hysteresis_c: u8,
) -> Option<u8> {
    let raw = lookup_threshold(thresholds, temperature)?;
    let Some(prev) = prev_threshold else {
        return Some(raw);
    };
    if hysteresis_c == 0 || raw >= prev {
        return Some(raw);
    }
    // Verify `prev` still exists in the curve; otherwise fall back to `raw`.
    if thresholds.binary_search(&prev).is_err() {
        return Some(raw);
    }
    let release_temp = prev.saturating_sub(hysteresis_c);
    if temperature <= release_temp {
        Some(raw)
    } else {
        Some(prev)
    }
}

/// Resolves `[cpu, gpu]` levels directly from a sorted mapping.
pub fn lookup_levels(levels: &BTreeMap<u8, [u8; 2]>, temperature: u8) -> Option<[u8; 2]> {
    if levels.is_empty() {
        return None;
    }
    let thresholds: Vec<u8> = levels.keys().copied().collect();
    let threshold = lookup_threshold(&thresholds, temperature)?;
    levels.get(&threshold).copied()
}

pub const fn is_valid_temperature(temperature: u8) -> bool {
    temperature <= TEMPERATURE_MAX
}

pub const fn is_valid_level(level: u8, level_max: u8) -> bool {
    let max = if level_max > LEVEL_MAX_DEFAULT {
        LEVEL_MAX_DEFAULT
    } else {
        level_max
    };
    level <= max
}

pub const fn clamp_temperature(temperature: i32) -> u8 {
    if temperature < TEMPERATURE_MIN as i32 {
        TEMPERATURE_MIN
    } else if temperature > TEMPERATURE_MAX as i32 {
        TEMPERATURE_MAX
    } else {
        temperature as u8
    }
}

pub const fn clamp_level(level: i32, level_max: u8) -> u8 {
    let max = if level_max > LEVEL_MAX_DEFAULT {
        LEVEL_MAX_DEFAULT
    } else {
        level_max
    };
    if level < LEVEL_MIN as i32 {
        LEVEL_MIN
    } else if level > max as i32 {
        max
    } else {
        level as u8
    }
}

/// Effective highest writable fan level for `preset` given a `requested` level or ceiling.
///
/// Enforces max writable level `54` (instead of `55`) on all 23 `MAX_FAN_FREEZE_BOARDS`
/// (`preset.has_max_fan_freeze()`), and honors any stricter `preset.max_fan_level_safe`.
/// Always bounded to `0..=55`.
pub fn resolve_writable_ceiling(preset: &PlatformPreset, requested: u8) -> u8 {
    let capped_request = requested.min(LEVEL_MAX_DEFAULT);
    let mut ceiling = preset.effective_max_fan_level_safe(capped_request);
    if preset.has_max_fan_freeze() {
        ceiling = ceiling.min(LEVEL_MAX_FREEZE_SAFE);
    }
    ceiling
}

/// Raw boolean equivalent of C# `FanCurve.ResolveWritableCeiling(configuredMax, freezeRisk)`.
pub const fn resolve_writable_ceiling_raw(configured_max: u8, freeze_risk: bool) -> u8 {
    let capped = if configured_max > LEVEL_MAX_DEFAULT {
        LEVEL_MAX_DEFAULT
    } else {
        configured_max
    };
    if !freeze_risk {
        capped
    } else {
        capped.saturating_sub(1)
    }
}

/// Flattens a sorted level mapping into an ordered vector of `FanCurvePoint`s.
pub fn to_points(levels: &BTreeMap<u8, [u8; 2]>) -> Vec<FanCurvePoint> {
    levels
        .iter()
        .map(|(&temperature, &[cpu, gpu])| FanCurvePoint::new(temperature, cpu, gpu))
        .collect()
}

/// Validates and builds a strictly sorted `BTreeMap<u8, [u8; 2]>` from `points`.
///
/// Rejects empty curves, temperatures outside `0..=99`, fan levels outside `0..=effective_max`
/// (with `effective_max = level_max.min(55)`), and duplicate temperatures.
/// Unsorted inputs with unique valid temperatures are sorted ascending in the output map.
pub fn try_build_levels(
    points: &[FanCurvePoint],
    level_max: u8,
) -> Result<BTreeMap<u8, [u8; 2]>, FanCurveError> {
    if points.is_empty() {
        return Err(FanCurveError::Empty);
    }

    let effective_max = level_max.min(LEVEL_MAX_DEFAULT);
    let mut levels = BTreeMap::new();

    for &point in points {
        if !is_valid_temperature(point.temperature) {
            return Err(FanCurveError::TemperatureOutOfRange(point.temperature));
        }
        if !is_valid_level(point.cpu, effective_max) {
            return Err(FanCurveError::CpuLevelOutOfRange {
                level: point.cpu,
                max: effective_max,
            });
        }
        if !is_valid_level(point.gpu, effective_max) {
            return Err(FanCurveError::GpuLevelOutOfRange {
                level: point.gpu,
                max: effective_max,
            });
        }
        if levels.contains_key(&point.temperature) {
            return Err(FanCurveError::DuplicateTemperature(point.temperature));
        }
        levels.insert(point.temperature, [point.cpu, point.gpu]);
    }

    Ok(levels)
}

/// Validates that `points` are already in strictly ascending temperature order as well as
/// passing all `try_build_levels` range/non-empty checks.
pub fn try_build_levels_strict_order(
    points: &[FanCurvePoint],
    level_max: u8,
) -> Result<BTreeMap<u8, [u8; 2]>, FanCurveError> {
    for window in points.windows(2) {
        let prev = window[0].temperature;
        let next = window[1].temperature;
        if next == prev {
            return Err(FanCurveError::DuplicateTemperature(next));
        }
        if next < prev {
            return Err(FanCurveError::OutOfOrder { prev, next });
        }
    }
    try_build_levels(points, level_max)
}

/// Clamps all points' temperatures to `0..=99` and fan levels to `0..=level_max.min(55)`.
pub fn clamp_points(points: &[FanCurvePoint], level_max: u8) -> Vec<FanCurvePoint> {
    let max = level_max.min(LEVEL_MAX_DEFAULT);
    points
        .iter()
        .map(|p| FanCurvePoint {
            temperature: clamp_temperature(p.temperature as i32),
            cpu: clamp_level(p.cpu as i32, max),
            gpu: clamp_level(p.gpu as i32, max),
        })
        .collect()
}

/// Returns the index of the point whose temperature is closest to `temperature`,
/// breaking ties in favor of the earlier index (matching C# `FanCurve.FindNearest`).
pub fn find_nearest(points: &[FanCurvePoint], temperature: u8) -> Option<usize> {
    if points.is_empty() {
        return None;
    }
    let mut best_idx = 0usize;
    let mut best_dist = points[0].temperature.abs_diff(temperature);
    for (idx, pt) in points.iter().enumerate().skip(1) {
        let dist = pt.temperature.abs_diff(temperature);
        if dist < best_dist {
            best_idx = idx;
            best_dist = dist;
        }
    }
    Some(best_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::hw::preset::MAX_FAN_FREEZE_BOARDS;

    fn sample_curve() -> FanCurve {
        FanCurve::from_points(
            &[
                FanCurvePoint::new(30, 10, 12),
                FanCurvePoint::new(50, 25, 28),
                FanCurvePoint::new(70, 40, 42),
                FanCurvePoint::new(90, 55, 55),
            ],
            LEVEL_MAX_DEFAULT,
        )
        .unwrap()
    }

    #[test]
    fn test_stepwise_floor_evaluation_parity() {
        let curve = sample_curve();
        // Below lowest threshold clamps to lowest row (30 C -> 10 / 12)
        for t in 0..30 {
            assert_eq!(curve.lookup_threshold(t), 30, "temp={t}");
            assert_eq!(curve.evaluate_level(t), 10);
            assert_eq!(curve.evaluate_levels(t), [10, 12]);
        }
        // Step edges: 49 holds 30's level, 50 jumps to 50's level
        assert_eq!(curve.evaluate_levels(49), [10, 12]);
        assert_eq!(curve.evaluate_levels(50), [25, 28]);
        assert_eq!(curve.evaluate_levels(69), [25, 28]);
        assert_eq!(curve.evaluate_levels(70), [40, 42]);
        assert_eq!(curve.evaluate_levels(89), [40, 42]);
        // At and above highest threshold clamps to top row
        for t in 90..=120 {
            assert_eq!(curve.lookup_threshold(t), 90);
            assert_eq!(curve.evaluate_levels(t), [55, 55]);
        }
    }

    #[test]
    fn test_single_point_and_dense_curve() {
        let single = FanCurve::from_points(&[FanCurvePoint::new(60, 33, 33)], 55).unwrap();
        for t in 0..=120 {
            assert_eq!(single.lookup_threshold(t), 60);
            assert_eq!(single.evaluate_level(t), 33);
        }

        let dense_pts: Vec<FanCurvePoint> = (20..=99u8)
            .map(|t| FanCurvePoint::new(t, t % 56, ((t as u16 * 3) % 56) as u8))
            .collect();
        let dense = FanCurve::from_points(&dense_pts, 55).unwrap();
        for t in 0..=130u8 {
            let expected_thresh = t.clamp(20, 99);
            assert_eq!(dense.lookup_threshold(t), expected_thresh);
        }
    }

    #[test]
    fn test_hysteresis_behavior() {
        let curve = sample_curve().with_hysteresis(3);
        let mut eval = FanCurveEvaluator::new(curve);

        // Start at 40 C -> threshold 30, level 10
        assert_eq!(eval.evaluate_level(40), 10);
        assert_eq!(eval.last_cpu_threshold(), Some(30));

        // Rise to 50 C -> immediately steps up to 50, level 25
        assert_eq!(eval.evaluate_level(50), 25);
        assert_eq!(eval.last_cpu_threshold(), Some(50));

        // Drop slightly within 3 C hysteresis band (49, 48) -> holds 50, level 25
        assert_eq!(eval.evaluate_level(49), 25);
        assert_eq!(eval.evaluate_level(48), 25);
        assert_eq!(eval.last_cpu_threshold(), Some(50));

        // Drop to 47 C (== 50 - 3) -> releases down to threshold 30, level 10
        assert_eq!(eval.evaluate_level(47), 10);
        assert_eq!(eval.last_cpu_threshold(), Some(30));

        // Jump straight to 75 C -> steps up to 70, level 40
        assert_eq!(eval.evaluate_level(75), 40);
        // Drop to 68 C (> 67) -> holds 70
        assert_eq!(eval.evaluate_level(68), 40);
        // Drop to 66 C (<= 67) -> drops to 50, level 25
        assert_eq!(eval.evaluate_level(66), 25);
    }

    #[test]
    fn test_independent_cpu_gpu_hysteresis() {
        let curve = sample_curve().with_hysteresis(4);
        let mut eval = FanCurveEvaluator::new(curve);

        assert_eq!(eval.evaluate_cpu_gpu(72, 35), (40, 12));
        // CPU drops to 68 (within 4 C of 70 -> holds 40); GPU jumps to 52 (immediate -> 28)
        assert_eq!(eval.evaluate_cpu_gpu(68, 52), (40, 28));
        // CPU drops to 66 (<= 70-4 -> drops to 25); GPU drops to 48 (within 4 C of 50 -> holds 28)
        assert_eq!(eval.evaluate_cpu_gpu(66, 48), (25, 28));
        // GPU drops to 46 (<= 50-4 -> drops to 12)
        assert_eq!(eval.evaluate_cpu_gpu(66, 46), (25, 12));
    }

    #[test]
    fn test_resolve_writable_ceiling_all_23_freeze_boards() {
        assert_eq!(MAX_FAN_FREEZE_BOARDS.len(), 23);
        for board in MAX_FAN_FREEZE_BOARDS {
            let mut preset = PlatformPreset::default_2022();
            preset.product_id = board.to_string();
            assert!(preset.has_max_fan_freeze());
            assert_eq!(
                resolve_writable_ceiling(&preset, 55),
                54,
                "Freeze board {board} must clamp requested 55 -> 54"
            );
            assert_eq!(
                resolve_writable_ceiling(&preset, 100),
                54,
                "Freeze board {board} must clamp requested 100 -> 54"
            );
            assert_eq!(resolve_writable_ceiling(&preset, 54), 54);
            assert_eq!(resolve_writable_ceiling(&preset, 40), 40);
            assert_eq!(resolve_writable_ceiling(&preset, 0), 0);
        }

        // Non-freeze board allows full 55
        let mut safe_preset = PlatformPreset::default_2022();
        safe_preset.product_id = "8BCD".into();
        assert!(!safe_preset.has_max_fan_freeze());
        assert_eq!(resolve_writable_ceiling(&safe_preset, 55), 55);
        assert_eq!(resolve_writable_ceiling(&safe_preset, 80), 55);
        assert_eq!(resolve_writable_ceiling(&safe_preset, 40), 40);

        // Capability-flagged freeze board
        let mut cap_preset = PlatformPreset::default_2022();
        cap_preset.product_id = "9999".into();
        cap_preset.capabilities = vec!["HasMaxFanFreeze".into()];
        assert_eq!(resolve_writable_ceiling(&cap_preset, 55), 54);

        // Stricter explicit max_fan_level_safe
        safe_preset.max_fan_level_safe = Some(48);
        assert_eq!(resolve_writable_ceiling(&safe_preset, 55), 48);
    }

    #[test]
    fn test_try_build_levels_validation_and_sorting() {
        assert_eq!(try_build_levels(&[], 55), Err(FanCurveError::Empty));

        assert_eq!(
            try_build_levels(&[FanCurvePoint::new(100, 10, 10)], 55),
            Err(FanCurveError::TemperatureOutOfRange(100))
        );

        assert_eq!(
            try_build_levels(&[FanCurvePoint::new(50, 55, 10)], 54),
            Err(FanCurveError::CpuLevelOutOfRange { level: 55, max: 54 })
        );

        assert_eq!(
            try_build_levels(&[FanCurvePoint::new(50, 10, 55)], 54),
            Err(FanCurveError::GpuLevelOutOfRange { level: 55, max: 54 })
        );

        // Hard ceiling 55 enforced even if caller passes level_max > 55
        assert_eq!(
            try_build_levels(&[FanCurvePoint::new(50, 56, 10)], 80),
            Err(FanCurveError::CpuLevelOutOfRange { level: 56, max: 55 })
        );

        assert_eq!(
            try_build_levels(
                &[
                    FanCurvePoint::new(50, 10, 10),
                    FanCurvePoint::new(50, 20, 20),
                ],
                55
            ),
            Err(FanCurveError::DuplicateTemperature(50))
        );

        // Unsorted valid points are sorted ascending in output
        let built = try_build_levels(
            &[
                FanCurvePoint::new(90, 50, 50),
                FanCurvePoint::new(30, 10, 10),
                FanCurvePoint::new(60, 30, 30),
            ],
            55,
        )
        .unwrap();
        let keys: Vec<u8> = built.keys().copied().collect();
        assert_eq!(keys, vec![30, 60, 90]);
        assert_eq!(to_points(&built).len(), 3);
    }

    #[test]
    fn test_conversion_from_shipped_program_config_and_freeze_clamping() {
        let cfg = AppConfig::default();
        let power = cfg.fan_programs.get("Power").expect("Power program");
        let silent = cfg.fan_programs.get("Silent").expect("Silent program");

        // Shipped OmenMon.xml Power & Silent curves stay strictly within 0..=55 ceiling
        let strict_power = FanCurve::from_program_config(power, 55).unwrap();
        assert_eq!(strict_power.evaluate_level(84), 55);
        assert_eq!(strict_power.evaluate_gpu_level(84), 55);
        let strict_silent = FanCurve::from_program_config(silent, 55).unwrap();
        assert_eq!(strict_silent.evaluate_level(85), 55);
        assert_eq!(strict_silent.evaluate_gpu_level(85), 55);

        // Legacy/out-of-range <Gpu>57</Gpu> is caught by strict validation and clamped by helper
        let mut legacy_power = power.clone();
        legacy_power
            .levels
            .iter_mut()
            .find(|l| l.temperature == 84)
            .expect("84 C level")
            .gpu_level = 57;
        assert_eq!(
            FanCurve::from_program_config(&legacy_power, 55),
            Err(FanCurveError::GpuLevelOutOfRange { level: 57, max: 55 })
        );

        // Normal board (8BCD) clamps 57 -> 55 via from_program_config_clamped
        let mut normal_preset = PlatformPreset::default_2022();
        normal_preset.product_id = "8BCD".into();
        let normal_curve =
            FanCurve::from_program_config_clamped(&legacy_power, &normal_preset, 55).unwrap();
        assert_eq!(normal_curve.evaluate_level(84), 55);
        assert_eq!(normal_curve.evaluate_gpu_level(84), 55);
        assert_eq!(normal_curve.to_level_configs().len(), power.levels.len());

        // Freeze board (8C30) clamps both 55 and 57 -> 54 via from_program_config_clamped
        let mut freeze_preset = PlatformPreset::default_2022();
        freeze_preset.product_id = "8C30".into();
        let safe_curve =
            FanCurve::from_program_config_clamped(&legacy_power, &freeze_preset, 55).unwrap();
        assert_eq!(safe_curve.evaluate_level(84), 54);
        assert_eq!(safe_curve.evaluate_gpu_level(84), 54);
    }

    #[test]
    fn test_find_nearest_and_clamp_helpers() {
        let pts = [
            FanCurvePoint::new(40, 1, 1),
            FanCurvePoint::new(70, 2, 2),
            FanCurvePoint::new(90, 3, 3),
        ];
        assert_eq!(find_nearest(&[], 50), None);
        assert_eq!(find_nearest(&pts, 0), Some(0));
        assert_eq!(find_nearest(&pts, 46), Some(0));
        assert_eq!(find_nearest(&pts, 55), Some(0)); // exact tie keeps earlier index
        assert_eq!(find_nearest(&pts, 56), Some(1));
        assert_eq!(find_nearest(&pts, 80), Some(1)); // tie 70 vs 90 keeps earlier index
        assert_eq!(find_nearest(&pts, 90), Some(2));

        assert_eq!(clamp_temperature(-5), 0);
        assert_eq!(clamp_temperature(150), 99);
        assert_eq!(clamp_level(-1, 55), 0);
        assert_eq!(clamp_level(99, 54), 54);
        assert_eq!(resolve_writable_ceiling_raw(55, true), 54);
        assert_eq!(resolve_writable_ceiling_raw(0, true), 0);
        assert_eq!(resolve_writable_ceiling_raw(55, false), 55);
    }

    #[test]
    fn test_deserialized_empty_curve_never_panics() {
        let empty: FanCurve = toml::from_str("hysteresis_c = 3\n[levels]\n").expect("deserialize");
        assert_eq!(empty.lookup_threshold(50), TEMPERATURE_MIN);
        assert_eq!(empty.evaluate_levels(50), [LEVEL_MIN, LEVEL_MIN]);
        assert_eq!(
            empty.evaluate_levels_with_hysteresis(50, Some(60)),
            ([LEVEL_MIN, LEVEL_MIN], TEMPERATURE_MIN)
        );
    }

    #[test]
    fn test_try_build_levels_strict_order_rejects_descending_and_duplicates() {
        let ok = try_build_levels_strict_order(
            &[
                FanCurvePoint::new(40, 10, 10),
                FanCurvePoint::new(60, 25, 25),
                FanCurvePoint::new(80, 45, 45),
            ],
            LEVEL_MAX_DEFAULT,
        );
        assert!(ok.is_ok());

        let dup = try_build_levels_strict_order(
            &[
                FanCurvePoint::new(50, 10, 10),
                FanCurvePoint::new(50, 20, 20),
            ],
            LEVEL_MAX_DEFAULT,
        );
        assert_eq!(dup, Err(FanCurveError::DuplicateTemperature(50)));

        let unsorted = try_build_levels_strict_order(
            &[
                FanCurvePoint::new(40, 10, 10),
                FanCurvePoint::new(75, 40, 40),
                FanCurvePoint::new(60, 25, 25),
            ],
            LEVEL_MAX_DEFAULT,
        );
        assert_eq!(
            unsorted,
            Err(FanCurveError::OutOfOrder { prev: 75, next: 60 })
        );
    }
}
