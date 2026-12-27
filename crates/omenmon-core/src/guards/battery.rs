use crate::config::AppConfig;
use crate::guards::{
    ES_CONTINUOUS_FLAG, ES_SYSTEM_REQUIRED_FLAG, ExecutionStateBackend, Win32ExecutionStateBackend,
    is_full_power_confirmed,
};
use crate::hw::traits::{
    BiosClient, Clock, PowerStatusSource, SystemClock, Win32PowerStatusSource,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Default safety timeout (60 s) after which a sustained glitch stops extending the
/// wake-lock unless `disable_timeout` is enabled (matching C# `PowerGuard.cs`).
pub const DEFAULT_BATTERY_GLITCH_TIMEOUT_SECS: u64 = 60;

/// Configuration for [`BatteryGlitchGuard`] matching all C# `PowerGuard.cs` / `AppConfig` flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryGlitchConfig {
    pub enabled: bool,
    pub drop_threshold_percent: u8,
    pub window: Duration,
    pub hold_duration: Duration,
    pub on_battery: bool,
    pub disable_timeout: bool,
    pub hold_always: bool,
    pub glitch_timeout: Duration,
    pub ac_flicker_guard: bool,
    pub ac_flicker_hold: Duration,
}

impl Default for BatteryGlitchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            drop_threshold_percent: 30,
            window: Duration::from_millis(5000),
            hold_duration: Duration::from_millis(30000),
            on_battery: false,
            disable_timeout: false,
            hold_always: false,
            glitch_timeout: Duration::from_secs(DEFAULT_BATTERY_GLITCH_TIMEOUT_SECS),
            ac_flicker_guard: true,
            ac_flicker_hold: Duration::from_millis(10000),
        }
    }
}

impl BatteryGlitchConfig {
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            enabled: cfg.battery_glitch_guard,
            drop_threshold_percent: cfg.battery_glitch_drop_percent.clamp(1, 100),
            window: Duration::from_millis(cfg.battery_glitch_window_ms.clamp(1, 60_000) as u64),
            hold_duration: Duration::from_millis(cfg.battery_glitch_hold_ms.clamp(1, 60_000) as u64),
            on_battery: cfg.battery_glitch_guard_on_battery,
            disable_timeout: cfg.battery_glitch_guard_disable_timeout,
            hold_always: cfg.battery_glitch_guard_hold_always,
            glitch_timeout: Duration::from_secs(DEFAULT_BATTERY_GLITCH_TIMEOUT_SECS),
            ac_flicker_guard: cfg.ac_flicker_guard,
            ac_flicker_hold: Duration::from_millis(cfg.ac_flicker_hold_ms.min(60_000) as u64),
        }
    }
}

/// Outcome of a single [`BatteryGlitchGuard::tick`] evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryGlitchEvent {
    None,
    /// Permanent `HoldAlways` wake-lock was asserted.
    HoldAlwaysAsserted,
    /// A transient battery drop glitch was detected and wake-lock was newly asserted.
    GlitchAsserted {
        prior_percent: u8,
        current_percent: u8,
    },
    /// A sustained glitch extended an already-held wake-lock window.
    GlitchExtended {
        prior_percent: u8,
        current_percent: u8,
    },
    /// A previously held wake-lock was released.
    Released,
}

/// Detects transient Smart Battery System percentage torn-reads (e.g. 100% -> 2% under load)
/// and temporarily asserts `ES_CONTINUOUS | ES_SYSTEM_REQUIRED` to block Windows' Critical
/// Battery Hibernate action (parity with C# `Library/PowerGuard.cs`).
pub struct BatteryGlitchGuard {
    config: BatteryGlitchConfig,
    power_source: Arc<dyn PowerStatusSource>,
    clock: Arc<dyn Clock>,
    exec_state: Arc<dyn ExecutionStateBackend>,
    bios: Option<Arc<dyn BiosClient>>,
    initialized: bool,
    last_battery_percent: Option<u8>,
    last_reading_time: Instant,
    prior_percent: Option<u8>,
    guard_held_until: Option<Instant>,
    hold_always_latched: bool,
    ac_offline_since: Option<Instant>,
}

impl BatteryGlitchGuard {
    /// Backwards-compatible constructor using real Win32 power, system clock, and execution state.
    pub fn new(drop_threshold_percent: u8, window_ms: u64, hold_ms: u64) -> Self {
        let config = BatteryGlitchConfig {
            enabled: true,
            drop_threshold_percent: drop_threshold_percent.clamp(1, 100),
            window: Duration::from_millis(window_ms),
            hold_duration: Duration::from_millis(hold_ms),
            on_battery: false,
            disable_timeout: false,
            hold_always: false,
            glitch_timeout: Duration::from_secs(DEFAULT_BATTERY_GLITCH_TIMEOUT_SECS),
            ac_flicker_guard: false,
            ac_flicker_hold: Duration::ZERO,
        };
        Self::with_backends(
            config,
            Arc::new(Win32PowerStatusSource),
            Arc::new(SystemClock),
            Arc::new(Win32ExecutionStateBackend),
        )
    }

    /// Creates a guard with injected power source, clock, and execution-state backends.
    pub fn with_backends(
        config: BatteryGlitchConfig,
        power_source: Arc<dyn PowerStatusSource>,
        clock: Arc<dyn Clock>,
        exec_state: Arc<dyn ExecutionStateBackend>,
    ) -> Self {
        let now = clock.now();
        Self {
            config,
            power_source,
            clock,
            exec_state,
            bios: None,
            initialized: false,
            last_battery_percent: None,
            last_reading_time: now,
            prior_percent: None,
            guard_held_until: None,
            hold_always_latched: false,
            ac_offline_since: None,
        }
    }

    /// Creates a guard configured from [`AppConfig`] with injected backends.
    pub fn from_config(
        cfg: &AppConfig,
        power_source: Arc<dyn PowerStatusSource>,
        clock: Arc<dyn Clock>,
        exec_state: Arc<dyn ExecutionStateBackend>,
    ) -> Self {
        Self::with_backends(
            BatteryGlitchConfig::from_app_config(cfg),
            power_source,
            clock,
            exec_state,
        )
    }

    /// Attaches an optional [`BiosClient`] for firmware smart-adapter confirmation during
    /// overlapping AC-flicker + battery-glitch events.
    pub fn with_bios(mut self, bios: Arc<dyn BiosClient>) -> Self {
        self.bios = Some(bios);
        self
    }

    pub fn config(&self) -> &BatteryGlitchConfig {
        &self.config
    }

    /// Updates guard configuration at runtime (e.g. toggling `hold_always` or `enabled`).
    pub fn update_config(&mut self, config: BatteryGlitchConfig) {
        self.config = config;
    }

    /// Resets cached baselines (e.g. after sleep/resume) and releases any active wake-lock.
    pub fn reset(&mut self) {
        self.release();
        self.initialized = false;
        self.last_battery_percent = None;
        self.last_reading_time = self.clock.now();
        self.prior_percent = None;
        self.ac_offline_since = None;
    }

    /// Checks power status and asserts hibernation prevention if a transient glitch is detected.
    pub fn check_tick(&mut self) {
        let _ = self.tick();
    }

    /// Runs one tick of the full C# `PowerGuard.Tick()` state machine using injected backends.
    pub fn tick(&mut self) -> BatteryGlitchEvent {
        // 1. Permanent-hold mode is independent of BatteryGlitchGuard enabled flag
        //    (matching C# PowerGuard.cs v1.4.2).
        if self.config.hold_always {
            if !self.hold_always_latched
                && self
                    .exec_state
                    .set_thread_execution_state(ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG)
            {
                self.hold_always_latched = true;
                self.guard_held_until = None;
                info!("BatteryGlitchGuard: Permanent HoldAlways wake-lock asserted");
                return BatteryGlitchEvent::HoldAlwaysAsserted;
            }
            return BatteryGlitchEvent::None;
        }

        let mut released_this_tick = false;

        // 2. If HoldAlways was just turned off, release the permanent latch immediately.
        if self.hold_always_latched {
            self.release();
            released_this_tick = true;
        }

        // 3. If feature is disabled, ensure we never hold ES_SYSTEM_REQUIRED.
        if !self.config.enabled {
            if self.guard_held_until.is_some() {
                self.release();
                released_this_tick = true;
            }
            return if released_this_tick {
                BatteryGlitchEvent::Released
            } else {
                BatteryGlitchEvent::None
            };
        }

        // 4. Query power status & current clock.
        let status = match self.power_source.power_status() {
            Ok(s) => s,
            Err(_) => {
                return if released_this_tick {
                    BatteryGlitchEvent::Released
                } else {
                    BatteryGlitchEvent::None
                };
            }
        };

        let now = self.clock.now();
        let Some(percent) = status.battery_percent else {
            return if released_this_tick {
                BatteryGlitchEvent::Released
            } else {
                BatteryGlitchEvent::None
            };
        };
        if percent > 100 {
            return if released_this_tick {
                BatteryGlitchEvent::Released
            } else {
                BatteryGlitchEvent::None
            };
        }

        // 5. First-tick baseline: record and bail without firing detector.
        if !self.initialized || self.last_battery_percent.is_none() {
            self.last_battery_percent = Some(percent);
            self.last_reading_time = now;
            self.initialized = true;
            return if released_this_tick {
                BatteryGlitchEvent::Released
            } else {
                BatteryGlitchEvent::None
            };
        }

        // 6. Release previously-held guard once hold window expires (before glitch detection
        //    so a sustained glitch properly re-asserts/extends).
        if let Some(until) = self.guard_held_until
            && now >= until
        {
            self.release();
            released_this_tick = true;
        }

        // 7. AC-only invariant (overridden by on_battery, AC-flicker hold overlap, or
        //    multi-source AC confirmation during active glitch).
        let mut effectively_on_ac = status.ac_online;
        if !effectively_on_ac && !self.config.on_battery {
            let offline_since = *self.ac_offline_since.get_or_insert(now);
            let flicker_hold_active = self.config.ac_flicker_guard
                && !self.config.ac_flicker_hold.is_zero()
                && now.saturating_duration_since(offline_since) < self.config.ac_flicker_hold;

            // Only query BIOS/charging cross-check outside flicker hold AND while the guard
            // is actively engaged (never spam BIOS while plainly running on battery).
            let still_on_ac_other =
                if !flicker_hold_active && (self.prior_percent.is_some() || self.is_held_at(now)) {
                    is_full_power_confirmed(&status, self.bios.as_deref())
                } else {
                    false
                };

            if flicker_hold_active || still_on_ac_other {
                effectively_on_ac = true;
            } else {
                if self.prior_percent.is_some() || self.is_held_at(now) {
                    self.release();
                    self.prior_percent = None;
                    released_this_tick = true;
                }
                self.last_battery_percent = Some(percent);
                self.last_reading_time = now;
                return if released_this_tick {
                    BatteryGlitchEvent::Released
                } else {
                    BatteryGlitchEvent::None
                };
            }
        } else if status.ac_online {
            self.ac_offline_since = None;
        }

        // 8. Glitch detection state machine (prior_percent baseline + 60s safety timeout).
        let threshold = self.config.drop_threshold_percent.max(1);
        let last_pct = self.last_battery_percent.unwrap_or(percent);
        let is_glitch: bool;

        if let Some(prior) = self.prior_percent {
            let drop_from_prior = prior.saturating_sub(percent);
            let has_rebounded = drop_from_prior < threshold;
            let has_timed_out = !self.config.disable_timeout
                && now.saturating_duration_since(self.last_reading_time)
                    > self.config.glitch_timeout;

            if has_rebounded || has_timed_out {
                self.prior_percent = None;
                self.last_battery_percent = Some(percent);
                self.last_reading_time = now;
                is_glitch = false;
            } else {
                is_glitch = true;
                // Keep baseline frozen at prior_percent so glitched samples don't overwrite it.
                self.last_battery_percent = Some(prior);
            }
        } else {
            let drop = last_pct.saturating_sub(percent);
            let elapsed = now.saturating_duration_since(self.last_reading_time);
            is_glitch = (self.config.on_battery || effectively_on_ac)
                && last_pct >= threshold
                && drop >= threshold
                && elapsed <= self.config.window;

            if is_glitch {
                self.prior_percent = Some(last_pct);
            }
        }

        // 9. Assert or extend wake-lock.
        if is_glitch {
            let prior = self.prior_percent.unwrap_or(last_pct);
            if !self.is_held_at(now) {
                if self
                    .exec_state
                    .set_thread_execution_state(ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG)
                {
                    self.guard_held_until = Some(now + self.config.hold_duration);
                    warn!(
                        "BatteryGlitchGuard: Glitch detected ({}% -> {}%). Asserting ES_SYSTEM_REQUIRED for {:?}.",
                        prior, percent, self.config.hold_duration
                    );
                    return BatteryGlitchEvent::GlitchAsserted {
                        prior_percent: prior,
                        current_percent: percent,
                    };
                }
                return BatteryGlitchEvent::None;
            } else {
                self.guard_held_until = Some(now + self.config.hold_duration);
                return BatteryGlitchEvent::GlitchExtended {
                    prior_percent: prior,
                    current_percent: percent,
                };
            }
        }

        if self.prior_percent.is_none() {
            self.last_battery_percent = Some(percent);
            self.last_reading_time = now;
        }

        if released_this_tick {
            BatteryGlitchEvent::Released
        } else {
            BatteryGlitchEvent::None
        }
    }

    /// Evaluates a single power reading and returns `true` if an abnormal glitch drop occurred.
    ///
    /// Pure evaluation helper preserved for backwards compatibility with existing unit & E2E tests:
    /// it does not assert `ES_SYSTEM_REQUIRED` directly (only releases an expired hold via the
    /// injected `ExecutionStateBackend` if one was previously held).
    pub fn evaluate_reading(&mut self, is_on_ac: bool, percent: u8, now: Instant) -> bool {
        if let Some(until) = self.guard_held_until
            && now >= until
        {
            info!("BatteryGlitchGuard: Releasing hibernation block");
            self.release();
        }

        let mut glitch_detected = false;
        let threshold = self.config.drop_threshold_percent.max(1);

        if (is_on_ac || self.config.on_battery) && percent <= 100 {
            if let Some(last) = self.last_battery_percent {
                let elapsed = now.saturating_duration_since(self.last_reading_time);

                if elapsed <= self.config.window && last > percent {
                    let drop = last - percent;
                    if drop >= threshold {
                        warn!(
                            "BatteryGlitchGuard: Glitch detected! Battery dropped from {}% to {}% in {:?}.",
                            last, percent, elapsed
                        );
                        glitch_detected = true;
                    }
                }
            }
            self.last_battery_percent = Some(percent);
            self.last_reading_time = now;
            self.initialized = true;
        } else if !is_on_ac && percent <= 100 {
            self.last_battery_percent = Some(percent);
            self.last_reading_time = now;
            self.initialized = true;
        }

        glitch_detected
    }

    /// Returns `true` if `ES_SYSTEM_REQUIRED` is currently held according to the injected clock.
    pub fn is_held(&self) -> bool {
        self.is_held_at(self.clock.now())
    }

    /// Returns `true` if `ES_SYSTEM_REQUIRED` is held at timestamp `now`.
    pub fn is_held_at(&self, now: Instant) -> bool {
        if self.hold_always_latched {
            return true;
        }
        self.guard_held_until.is_some_and(|until| now < until)
    }

    /// Returns the backed-up pre-glitch battery percentage while a glitch is active.
    pub fn prior_percent(&self) -> Option<u8> {
        self.prior_percent
    }

    /// Releases any currently held wake-lock. Safe to call repeatedly.
    pub fn release(&mut self) {
        if self.hold_always_latched || self.guard_held_until.is_some() {
            let _ = self
                .exec_state
                .set_thread_execution_state(ES_CONTINUOUS_FLAG);
            self.hold_always_latched = false;
            self.guard_held_until = None;
        }
    }
}

impl Drop for BatteryGlitchGuard {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{BiosResult, Result};
    use crate::hw::bios_types::*;
    use crate::hw::traits::PowerStatus;
    use std::sync::Mutex;

    struct MockClock {
        now: Mutex<Instant>,
    }

    impl MockClock {
        fn new() -> Self {
            Self {
                now: Mutex::new(Instant::now()),
            }
        }
        fn advance(&self, dur: Duration) {
            *self.now.lock().unwrap() += dur;
        }
    }

    impl Clock for MockClock {
        fn now(&self) -> Instant {
            *self.now.lock().unwrap()
        }
        fn sleep(&self, dur: Duration) {
            self.advance(dur);
        }
    }

    struct MockPower {
        status: Mutex<PowerStatus>,
    }

    impl MockPower {
        fn new(ac_online: bool, battery_percent: Option<u8>, battery_flag: u8) -> Self {
            Self {
                status: Mutex::new(PowerStatus {
                    ac_online,
                    battery_percent,
                    battery_flag,
                }),
            }
        }
        fn set(&self, ac_online: bool, battery_percent: Option<u8>, battery_flag: u8) {
            *self.status.lock().unwrap() = PowerStatus {
                ac_online,
                battery_percent,
                battery_flag,
            };
        }
    }

    impl PowerStatusSource for MockPower {
        fn power_status(&self) -> Result<PowerStatus> {
            Ok(*self.status.lock().unwrap())
        }
    }

    struct MockExecState {
        calls: Mutex<Vec<u32>>,
        succeed: Mutex<bool>,
    }

    impl MockExecState {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                succeed: Mutex::new(true),
            }
        }
        fn set_succeed(&self, ok: bool) {
            *self.succeed.lock().unwrap() = ok;
        }
        fn calls(&self) -> Vec<u32> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ExecutionStateBackend for MockExecState {
        fn set_thread_execution_state(&self, flags: u32) -> bool {
            self.calls.lock().unwrap().push(flags);
            *self.succeed.lock().unwrap()
        }
    }

    struct MockAdapterBios {
        adapter: Mutex<AdapterStatus>,
        adapter_calls: Mutex<usize>,
    }

    impl MockAdapterBios {
        fn new(adapter: AdapterStatus) -> Self {
            Self {
                adapter: Mutex::new(adapter),
                adapter_calls: Mutex::new(0),
            }
        }
        fn adapter_calls(&self) -> usize {
            *self.adapter_calls.lock().unwrap()
        }
    }

    impl BiosClient for MockAdapterBios {
        fn board_id(&self) -> &str {
            "8BCD"
        }
        fn send_raw(&self, _: u32, _: u32, _: &[u8], _: usize) -> BiosResult<Vec<u8>> {
            Ok(vec![])
        }
        fn get_temperature(&self) -> BiosResult<u8> {
            Ok(50)
        }
        fn get_fan_count(&self) -> BiosResult<u8> {
            Ok(2)
        }
        fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
            Ok((20, 20))
        }
        fn set_fan_level(&self, _: u8, _: u8) -> BiosResult<()> {
            Ok(())
        }
        fn set_fan_mode(&self, _: FanMode) -> BiosResult<()> {
            Ok(())
        }
        fn get_max_fan(&self) -> BiosResult<bool> {
            Ok(false)
        }
        fn set_max_fan(&self, _: bool) -> BiosResult<()> {
            Ok(())
        }
        fn get_fan_table(&self) -> BiosResult<FanTable> {
            Ok(FanTable::default())
        }
        fn set_fan_table(&self, _: &FanTable) -> BiosResult<()> {
            Ok(())
        }
        fn get_fan_type(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
            Ok(GpuPowerData::default())
        }
        fn set_gpu_power(&self, _: &GpuPowerData) -> BiosResult<()> {
            Ok(())
        }
        fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
            Ok(GpuMode::Hybrid)
        }
        fn set_gpu_mode(&self, _: GpuMode) -> BiosResult<()> {
            Ok(())
        }
        fn get_system_data(&self) -> BiosResult<SystemData> {
            Ok(SystemData::default())
        }
        fn get_adapter(&self) -> BiosResult<AdapterStatus> {
            *self.adapter_calls.lock().unwrap() += 1;
            Ok(*self.adapter.lock().unwrap())
        }
        fn get_born_date(&self) -> BiosResult<String> {
            Ok(String::new())
        }
        fn get_kbd_type(&self) -> BiosResult<KbdType> {
            Ok(KbdType::Standard)
        }
        fn has_backlight(&self) -> BiosResult<bool> {
            Ok(false)
        }
        fn get_backlight(&self) -> BiosResult<Backlight> {
            Ok(Backlight::Off)
        }
        fn set_backlight(&self, _: Backlight) -> BiosResult<()> {
            Ok(())
        }
        fn has_kbd_color_support(&self) -> BiosResult<bool> {
            Ok(false)
        }
        fn get_color_table(&self) -> BiosResult<ColorTable> {
            Ok(ColorTable::default())
        }
        fn set_color_table(&self, _: &ColorTable) -> BiosResult<()> {
            Ok(())
        }
        fn get_anim_table(&self) -> BiosResult<AnimTable> {
            Ok(AnimTable::default())
        }
        fn set_anim_table(&self, _: &AnimTable) -> BiosResult<()> {
            Ok(())
        }
        fn set_cpu_power(&self, _: &CpuPowerData) -> BiosResult<()> {
            Ok(())
        }
        fn has_overclock(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn has_memory_overclock(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn set_memory_xmp(&self, _: bool) -> BiosResult<()> {
            Ok(())
        }
        fn has_undervolt_bios(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn get_throttling(&self) -> BiosResult<Throttling> {
            Ok(Throttling::Default)
        }
        fn set_idle(&self, _: bool) -> BiosResult<()> {
            Ok(())
        }
    }

    #[test]
    fn test_glitch_guard_detects_abnormal_drop() {
        let mut guard = BatteryGlitchGuard::new(30, 5000, 60000);
        let t0 = Instant::now();

        assert!(!guard.evaluate_reading(true, 85, t0));
        let t1 = t0 + Duration::from_secs(2);
        assert!(
            guard.evaluate_reading(true, 40, t1),
            "Should detect glitch drop"
        );
    }

    #[test]
    fn test_glitch_guard_ignores_normal_discharge() {
        let mut guard = BatteryGlitchGuard::new(30, 5000, 60000);
        let t0 = Instant::now();

        assert!(!guard.evaluate_reading(true, 85, t0));
        let t1 = t0 + Duration::from_secs(2);
        assert!(
            !guard.evaluate_reading(true, 80, t1),
            "Normal small drop should not trigger glitch guard"
        );
    }

    #[test]
    fn test_glitch_guard_ignores_battery_discharge() {
        let mut guard = BatteryGlitchGuard::new(30, 5000, 60000);
        let t0 = Instant::now();

        assert!(!guard.evaluate_reading(false, 80, t0));
        let t1 = t0 + Duration::from_secs(2);
        assert!(
            !guard.evaluate_reading(false, 30, t1),
            "Legitimate battery discharge should not trigger AC glitch guard"
        );
    }

    #[test]
    fn test_glitch_guard_ignores_slow_drop_outside_window() {
        let mut guard = BatteryGlitchGuard::new(30, 5000, 60000);
        let t0 = Instant::now();

        assert!(!guard.evaluate_reading(true, 90, t0));
        let t1 = t0 + Duration::from_secs(30);
        assert!(
            !guard.evaluate_reading(true, 50, t1),
            "Drop outside time window should not trigger transient glitch guard"
        );
    }

    #[test]
    fn test_tick_asserts_extends_rebounds_and_releases_via_mock_backend() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, Some(95), 0));
        let exec = Arc::new(MockExecState::new());

        let cfg = BatteryGlitchConfig {
            hold_duration: Duration::from_secs(30),
            ..Default::default()
        };
        let mut guard =
            BatteryGlitchGuard::with_backends(cfg, power.clone(), clock.clone(), exec.clone());

        // First tick records baseline
        assert_eq!(guard.tick(), BatteryGlitchEvent::None);
        assert!(!guard.is_held());

        // 2s later: torn read 95% -> 2%
        clock.advance(Duration::from_secs(2));
        power.set(true, Some(2), 0);
        assert_eq!(
            guard.tick(),
            BatteryGlitchEvent::GlitchAsserted {
                prior_percent: 95,
                current_percent: 2,
            }
        );
        assert!(guard.is_held());
        assert_eq!(guard.prior_percent(), Some(95));
        assert_eq!(
            exec.calls(),
            vec![ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG]
        );

        // 5s later: still glitched at 3% -> extends hold window without re-calling Win32
        clock.advance(Duration::from_secs(5));
        power.set(true, Some(3), 0);
        assert_eq!(
            guard.tick(),
            BatteryGlitchEvent::GlitchExtended {
                prior_percent: 95,
                current_percent: 3,
            }
        );
        assert!(guard.is_held());

        // 5s later: rebounds to 92% -> clears prior_percent, hold expires after 30s
        clock.advance(Duration::from_secs(5));
        power.set(true, Some(92), 0);
        assert_eq!(guard.tick(), BatteryGlitchEvent::None);
        assert_eq!(guard.prior_percent(), None);
        assert!(guard.is_held());

        clock.advance(Duration::from_secs(30));
        assert_eq!(guard.tick(), BatteryGlitchEvent::Released);
        assert!(!guard.is_held());
        assert_eq!(
            exec.calls(),
            vec![
                ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG,
                ES_CONTINUOUS_FLAG,
            ]
        );
    }

    #[test]
    fn test_hold_always_independent_of_enabled_and_respects_os_failure() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(false, Some(50), 0));
        let exec = Arc::new(MockExecState::new());
        exec.set_succeed(false);

        let mut cfg = BatteryGlitchConfig {
            enabled: false,
            hold_always: true,
            ..Default::default()
        };

        let mut guard = BatteryGlitchGuard::with_backends(cfg.clone(), power, clock, exec.clone());

        // Failure on OS call must NOT advance hold_always_latched bookkeeping
        assert_eq!(guard.tick(), BatteryGlitchEvent::None);
        assert!(!guard.is_held());

        // Once OS succeeds, HoldAlways latches even though enabled == false
        exec.set_succeed(true);
        assert_eq!(guard.tick(), BatteryGlitchEvent::HoldAlwaysAsserted);
        assert!(guard.is_held());

        // Turning off HoldAlways releases immediately
        cfg.hold_always = false;
        guard.update_config(cfg);
        assert_eq!(guard.tick(), BatteryGlitchEvent::Released);
        assert!(!guard.is_held());
        assert_eq!(exec.calls().last().copied(), Some(ES_CONTINUOUS_FLAG));
    }

    #[test]
    fn test_on_battery_flag_allows_glitch_protection_when_unplugged() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(false, Some(80), 0));
        let exec = Arc::new(MockExecState::new());

        let cfg = BatteryGlitchConfig {
            on_battery: true,
            ..Default::default()
        };
        let mut guard =
            BatteryGlitchGuard::with_backends(cfg, power.clone(), clock.clone(), exec.clone());

        assert_eq!(guard.tick(), BatteryGlitchEvent::None);
        clock.advance(Duration::from_secs(1));
        power.set(false, Some(10), 0);
        assert_eq!(
            guard.tick(),
            BatteryGlitchEvent::GlitchAsserted {
                prior_percent: 80,
                current_percent: 10,
            }
        );
        assert!(guard.is_held());
    }

    #[test]
    fn test_60s_safety_timeout_vs_disable_timeout() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, Some(90), 0));
        let exec = Arc::new(MockExecState::new());

        let mut cfg = BatteryGlitchConfig {
            hold_duration: Duration::from_secs(10),
            disable_timeout: false,
            ..Default::default()
        };

        let mut guard = BatteryGlitchGuard::with_backends(
            cfg.clone(),
            power.clone(),
            clock.clone(),
            exec.clone(),
        );

        assert_eq!(guard.tick(), BatteryGlitchEvent::None);
        clock.advance(Duration::from_secs(1));
        power.set(true, Some(5), 0);
        assert!(matches!(
            guard.tick(),
            BatteryGlitchEvent::GlitchAsserted { .. }
        ));

        // Sustained glitch at 55s still extends
        clock.advance(Duration::from_secs(54));
        assert!(matches!(
            guard.tick(),
            BatteryGlitchEvent::GlitchAsserted { .. }
        ));

        // Past 60s from last healthy tick -> safety timeout clears prior_percent
        clock.advance(Duration::from_secs(7));
        assert_eq!(guard.tick(), BatteryGlitchEvent::None);
        assert_eq!(guard.prior_percent(), None);

        // Now with disable_timeout = true, sustained glitch keeps extending past 60s
        cfg.disable_timeout = true;
        guard.update_config(cfg);
        guard.reset();
        power.set(true, Some(90), 0);
        guard.tick();
        clock.advance(Duration::from_secs(1));
        power.set(true, Some(5), 0);
        assert!(matches!(
            guard.tick(),
            BatteryGlitchEvent::GlitchAsserted { .. }
        ));

        clock.advance(Duration::from_secs(120));
        // Hold expired after 10s, so it re-asserts because disable_timeout kept glitch active
        assert!(matches!(
            guard.tick(),
            BatteryGlitchEvent::GlitchAsserted { .. }
        ));
        assert_eq!(guard.prior_percent(), Some(90));
    }

    #[test]
    fn test_ac_flicker_overlap_and_bios_adapter_preserve_wake_lock() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, Some(95), 0));
        let exec = Arc::new(MockExecState::new());
        let bios = Arc::new(MockAdapterBios::new(AdapterStatus::MeetsRequirement));

        let cfg = BatteryGlitchConfig {
            ac_flicker_guard: true,
            ac_flicker_hold: Duration::from_secs(10),
            hold_duration: Duration::from_secs(30),
            ..Default::default()
        };

        let mut guard = BatteryGlitchGuard::with_backends(cfg, power.clone(), clock.clone(), exec)
            .with_bios(bios.clone());

        guard.tick();
        // Simultaneous AC flicker (ac_online=false) + battery torn read (95% -> 4%)
        clock.advance(Duration::from_secs(1));
        power.set(false, Some(4), 0);
        assert!(matches!(
            guard.tick(),
            BatteryGlitchEvent::GlitchAsserted { .. }
        ));
        assert!(guard.is_held());
        // Inside flicker hold window -> BIOS was NOT queried
        assert_eq!(bios.adapter_calls(), 0);

        // After 11s (past flicker hold), BIOS smart-adapter still confirms AC -> keeps wake-lock
        clock.advance(Duration::from_secs(11));
        assert!(matches!(
            guard.tick(),
            BatteryGlitchEvent::GlitchExtended { .. }
        ));
        assert_eq!(bios.adapter_calls(), 1);
        assert!(guard.is_held());

        // If BIOS now agrees it's on battery -> sustained AC-offline releases wake-lock
        *bios.adapter.lock().unwrap() = AdapterStatus::BatteryPower;
        clock.advance(Duration::from_secs(1));
        assert_eq!(guard.tick(), BatteryGlitchEvent::Released);
        assert!(!guard.is_held());
        assert_eq!(guard.prior_percent(), None);
    }
}
