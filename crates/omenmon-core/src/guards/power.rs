use crate::config::AppConfig;
use crate::guards::is_full_power_confirmed;
use crate::hw::traits::{
    BiosClient, Clock, PowerStatusSource, SystemClock, Win32PowerStatusSource,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tracing::info;

/// Configuration for [`AcFlickerGuard`] matching all C# `GuiTray.cs` / `AppConfig` flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcFlickerConfig {
    pub enabled: bool,
    pub hold_duration: Duration,
    pub confirm_samples: usize,
    pub confirm_interval: Duration,
    pub max_deferral: Duration,
    pub passive_poll: bool,
}

impl Default for AcFlickerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hold_duration: Duration::from_millis(10_000),
            confirm_samples: 3,
            confirm_interval: Duration::from_millis(250),
            max_deferral: Duration::from_millis(60_000),
            passive_poll: true,
        }
    }
}

impl AcFlickerConfig {
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            enabled: cfg.ac_flicker_guard,
            hold_duration: Duration::from_millis(cfg.ac_flicker_hold_ms.min(60_000) as u64),
            confirm_samples: cfg.ac_flicker_confirm_samples.clamp(1, 20) as usize,
            confirm_interval: Duration::from_millis(
                cfg.ac_flicker_confirm_interval_ms.clamp(10, 2000) as u64,
            ),
            max_deferral: Duration::from_millis(
                cfg.ac_flicker_max_deferral_ms.clamp(1, 60_000) as u64
            ),
            passive_poll: cfg.ac_flicker_passive_poll,
        }
    }
}

/// Debounces transient AC-adapter status flickers (issue #70), matching C# `App/Gui/GuiTray.cs`:
/// - Thread-safe `notify_power_event()` signal handoff
/// - Optional edge-triggered passive poll (`passive_poll`) to recover dropped Windows events
/// - Hold window (`hold_duration`)
/// - Non-blocking per-tick multi-sample confirmation (`confirm_samples`, `confirm_interval`)
/// - Re-deferral on dissenter bounded by cascade ceiling (`max_deferral`)
/// - Optional multi-source AC confirmation (`BiosClient::get_adapter` + charging flag)
pub struct AcFlickerGuard {
    config: AcFlickerConfig,
    power_source: Arc<dyn PowerStatusSource>,
    clock: Arc<dyn Clock>,
    bios: Option<Arc<dyn BiosClient>>,
    last_confirmed_ac: bool,

    // Pure `update_state` debounce state (backwards-compatible with direct callers)
    pending_state_change: Option<(bool, Instant)>,

    // Full C# GuiTray.cs event + passive-poll + multi-sample confirmation state machine
    pending_event_signal: AtomicBool,
    pending_change_at: Option<Instant>,
    pending_change_origin_at: Option<Instant>,
    last_passive_poll_online: Option<bool>,
    confirm_in_progress: bool,
    confirm_expected_ac: bool,
    confirm_samples_remaining: usize,
    confirm_last_sample_at: Option<Instant>,
}

impl AcFlickerGuard {
    /// Backwards-compatible constructor using real Win32 power status and system clock.
    pub fn new(hold_ms: u64, confirm_samples: usize) -> Self {
        let config = AcFlickerConfig {
            enabled: true,
            hold_duration: Duration::from_millis(hold_ms),
            confirm_samples: confirm_samples.max(1),
            confirm_interval: Duration::from_millis(250),
            max_deferral: Duration::from_millis(60_000),
            passive_poll: true,
        };
        Self::with_backends(
            config,
            Arc::new(Win32PowerStatusSource),
            Arc::new(SystemClock),
        )
    }

    /// Creates a guard with injected power source and clock backends.
    pub fn with_backends(
        config: AcFlickerConfig,
        power_source: Arc<dyn PowerStatusSource>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let (initial_raw, initial_confirmed) = match power_source.power_status() {
            Ok(status) => (status.ac_online, is_full_power_confirmed(&status, None)),
            Err(_) => (true, true),
        };
        Self {
            config,
            power_source,
            clock,
            bios: None,
            last_confirmed_ac: initial_confirmed,
            pending_state_change: None,
            pending_event_signal: AtomicBool::new(false),
            pending_change_at: None,
            pending_change_origin_at: None,
            last_passive_poll_online: Some(initial_raw),
            confirm_in_progress: false,
            confirm_expected_ac: initial_confirmed,
            confirm_samples_remaining: 0,
            confirm_last_sample_at: None,
        }
    }

    /// Creates a guard configured from [`AppConfig`] with injected backends.
    pub fn from_config(
        cfg: &AppConfig,
        power_source: Arc<dyn PowerStatusSource>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self::with_backends(AcFlickerConfig::from_app_config(cfg), power_source, clock)
    }

    /// Attaches an optional [`BiosClient`] for multi-source AC confirmation (`IsFullPowerConfirmed`).
    pub fn with_bios(mut self, bios: Arc<dyn BiosClient>) -> Self {
        let confirmed = match self.power_source.power_status() {
            Ok(status) => is_full_power_confirmed(&status, Some(bios.as_ref())),
            Err(_) => self.last_confirmed_ac,
        };
        self.bios = Some(bios);
        self.last_confirmed_ac = confirmed;
        self
    }

    pub fn config(&self) -> &AcFlickerConfig {
        &self.config
    }

    /// Updates guard configuration at runtime.
    pub fn update_config(&mut self, config: AcFlickerConfig) {
        self.config = config;
    }

    /// Thread-safe signal raised when Windows delivers `PBT_APMPOWERSTATUSCHANGE`.
    /// Drained on the next [`AcFlickerGuard::tick`].
    pub fn notify_power_event(&self) {
        self.pending_event_signal.store(true, Ordering::SeqCst);
    }

    /// Resets any pending debounce / confirmation cascade and re-baselines from the power source
    /// (e.g. after system resume from sleep).
    pub fn reset(&mut self) {
        self.pending_event_signal.store(false, Ordering::SeqCst);
        self.pending_state_change = None;
        self.pending_change_at = None;
        self.pending_change_origin_at = None;
        self.reset_confirm_state();
        if let Ok(status) = self.power_source.power_status() {
            self.last_passive_poll_online = Some(status.ac_online);
            self.last_confirmed_ac = is_full_power_confirmed(&status, self.bios.as_deref());
        }
    }

    /// Evaluates live power state through the full C# `GuiTray.cs` AC-flicker debounce &
    /// multi-sample confirmation state machine.
    ///
    /// Returns `Some(new_ac_status)` only when a genuine AC/battery state transition is confirmed.
    pub fn tick(&mut self) -> Option<bool> {
        let now = self.clock.now();
        let guard_active = self.config.enabled && !self.config.hold_duration.is_zero();

        // 1. Drain any PowerModeChanged signal raised (possibly off-thread).
        if self.pending_event_signal.swap(false, Ordering::SeqCst) {
            if guard_active {
                self.queue_deferred_change(now);
            } else {
                return self.apply_immediate_change();
            }
        }

        // 2. Passive AC-state poll when nothing is already pending.
        if self.pending_change_at.is_none() {
            if guard_active {
                if self.config.passive_poll
                    && let Ok(status) = self.power_source.power_status()
                {
                    let now_online = status.ac_online;
                    match self.last_passive_poll_online {
                        None => {
                            self.last_passive_poll_online = Some(now_online);
                        }
                        Some(prev_online) if now_online != prev_online => {
                            self.last_passive_poll_online = Some(now_online);
                            if now_online != self.last_confirmed_ac {
                                self.queue_deferred_change(now);
                            }
                        }
                        Some(_) => {}
                    }
                }
            } else if self.config.passive_poll {
                // Guard disabled -> react immediately on live change.
                return self.apply_immediate_change();
            }
        }

        // 3. Process pending deferred change once hold window elapses.
        if let Some(pending_at) = self.pending_change_at
            && now.saturating_duration_since(pending_at) >= self.config.hold_duration
        {
            return self.process_pending_change(now);
        }

        None
    }

    /// Pure single-stage debounce evaluation with explicit `now` timestamp for deterministic
    /// testing and backwards compatibility.
    pub fn update_state(&mut self, live_ac: bool, now: Instant) -> Option<bool> {
        if live_ac != self.last_confirmed_ac {
            if let Some((pending_ac, change_time)) = self.pending_state_change {
                if pending_ac == live_ac {
                    if now.saturating_duration_since(change_time) >= self.config.hold_duration {
                        info!(
                            "AcFlickerGuard: AC line state change confirmed: {}",
                            live_ac
                        );
                        self.last_confirmed_ac = live_ac;
                        self.pending_state_change = None;
                        return Some(live_ac);
                    }
                } else {
                    info!(
                        "AcFlickerGuard: AC flicker detected and suppressed (state reverted to {})",
                        live_ac
                    );
                    self.pending_state_change = None;
                }
            } else {
                self.pending_state_change = Some((live_ac, now));
            }
        } else {
            self.pending_state_change = None;
        }

        None
    }

    /// Synchronous multi-sample confirmation using the injected [`Clock`] and [`PowerStatusSource`].
    pub fn multi_sample_confirm(&self, target_ac: bool) -> bool {
        let samples = self.config.confirm_samples.max(1);
        for idx in 0..samples {
            if idx > 0 && !self.config.confirm_interval.is_zero() {
                self.clock.sleep(self.config.confirm_interval);
            }
            if self.read_confirmed_ac() != target_ac {
                return false;
            }
        }
        true
    }

    pub fn is_on_ac(&self) -> bool {
        self.last_confirmed_ac
    }

    pub fn is_deferral_pending(&self) -> bool {
        self.pending_change_at.is_some()
    }

    pub fn is_confirming(&self) -> bool {
        self.confirm_in_progress
    }

    fn queue_deferred_change(&mut self, now: Instant) {
        self.pending_change_at = Some(now);
        if self.pending_change_origin_at.is_none() {
            self.pending_change_origin_at = Some(now);
        }
        self.reset_confirm_state();
    }

    fn reset_confirm_state(&mut self) {
        self.confirm_in_progress = false;
        self.confirm_samples_remaining = 0;
        self.confirm_last_sample_at = None;
    }

    fn clear_pending_cascade(&mut self) {
        self.pending_change_at = None;
        self.pending_change_origin_at = None;
        self.reset_confirm_state();
    }

    fn read_confirmed_ac(&self) -> bool {
        match self.power_source.power_status() {
            Ok(status) => is_full_power_confirmed(&status, self.bios.as_deref()),
            Err(_) => self.last_confirmed_ac,
        }
    }

    fn apply_immediate_change(&mut self) -> Option<bool> {
        self.clear_pending_cascade();
        if let Ok(status) = self.power_source.power_status() {
            self.last_passive_poll_online = Some(status.ac_online);
            let live = is_full_power_confirmed(&status, self.bios.as_deref());
            if live != self.last_confirmed_ac {
                info!(
                    "AcFlickerGuard: Immediate AC state change applied: {}",
                    live
                );
                self.last_confirmed_ac = live;
                return Some(live);
            }
        }
        None
    }

    fn process_pending_change(&mut self, now: Instant) -> Option<bool> {
        // Safety ceiling: prevent a pathological flapper from re-deferring forever.
        let cascade_expired = self.pending_change_origin_at.is_some_and(|origin| {
            now.saturating_duration_since(origin) >= self.config.max_deferral
        });

        if cascade_expired {
            info!(
                "AcFlickerGuard: Max deferral {:?} reached; applying current confirmed state",
                self.config.max_deferral
            );
            return self.apply_immediate_change();
        }

        let samples = self.config.confirm_samples.max(1);
        let gap = self.config.confirm_interval;

        if !self.confirm_in_progress {
            self.confirm_expected_ac = self.read_confirmed_ac();
            self.confirm_samples_remaining = samples.saturating_sub(1);
            self.confirm_last_sample_at = Some(now);
            self.confirm_in_progress = true;
        } else if self
            .confirm_last_sample_at
            .is_some_and(|last| now.saturating_duration_since(last) >= gap)
        {
            let sample = self.read_confirmed_ac();
            if sample != self.confirm_expected_ac {
                info!(
                    "AcFlickerGuard: Confirmation sample disagreed ({} != {}); re-deferring",
                    sample, self.confirm_expected_ac
                );
                self.queue_deferred_change(now);
                return None;
            }
            self.confirm_samples_remaining = self.confirm_samples_remaining.saturating_sub(1);
            self.confirm_last_sample_at = Some(now);
        }

        if self.confirm_samples_remaining == 0 {
            let confirmed = self.confirm_expected_ac;
            self.clear_pending_cascade();
            if let Ok(status) = self.power_source.power_status() {
                self.last_passive_poll_online = Some(status.ac_online);
            }
            if confirmed != self.last_confirmed_ac {
                info!(
                    "AcFlickerGuard: Confirmed AC state transition -> {}",
                    confirmed
                );
                self.last_confirmed_ac = confirmed;
                return Some(confirmed);
            }
            info!(
                "AcFlickerGuard: Flicker suppressed (reverted to confirmed state {})",
                self.last_confirmed_ac
            );
        }

        None
    }
}

/// Reads current OS AC line status via [`Win32PowerStatusSource`], defaulting to `true` on error.
pub fn get_current_ac_line_status() -> bool {
    Win32PowerStatusSource
        .power_status()
        .map(|s| s.ac_online)
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Result;
    use crate::hw::traits::PowerStatus;
    use std::sync::Mutex;

    struct MockClock {
        now: Mutex<Instant>,
        sleeps: Mutex<Vec<Duration>>,
    }

    impl MockClock {
        fn new() -> Self {
            Self {
                now: Mutex::new(Instant::now()),
                sleeps: Mutex::new(Vec::new()),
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
            self.sleeps.lock().unwrap().push(dur);
            self.advance(dur);
        }
    }

    struct MockPower {
        status: Mutex<PowerStatus>,
    }

    impl MockPower {
        fn new(ac_online: bool, battery_flag: u8) -> Self {
            Self {
                status: Mutex::new(PowerStatus {
                    ac_online,
                    battery_percent: Some(80),
                    battery_flag,
                }),
            }
        }
        fn set(&self, ac_online: bool, battery_flag: u8) {
            let mut s = self.status.lock().unwrap();
            s.ac_online = ac_online;
            s.battery_flag = battery_flag;
        }
    }

    impl PowerStatusSource for MockPower {
        fn power_status(&self) -> Result<PowerStatus> {
            Ok(*self.status.lock().unwrap())
        }
    }

    #[test]
    fn test_debounce_suppresses_transient_flicker() {
        let mut guard = AcFlickerGuard::new(3000, 1);
        guard.last_confirmed_ac = true;

        let t0 = Instant::now();
        assert_eq!(guard.update_state(false, t0), None);
        assert!(guard.is_on_ac());

        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(guard.update_state(false, t1), None);
        assert!(guard.is_on_ac());

        let t2 = t0 + Duration::from_millis(2000);
        assert_eq!(guard.update_state(true, t2), None);
        assert!(
            guard.is_on_ac(),
            "Flicker was suppressed, AC status never toggled to battery"
        );
    }

    #[test]
    fn test_debounce_confirms_genuine_disconnect() {
        let mut guard = AcFlickerGuard::new(3000, 1);
        guard.last_confirmed_ac = true;

        let t0 = Instant::now();
        assert_eq!(guard.update_state(false, t0), None);

        let t1 = t0 + Duration::from_millis(3500);
        let res = guard.update_state(false, t1);
        assert_eq!(
            res,
            Some(false),
            "State transition to battery should be confirmed"
        );
        assert!(!guard.is_on_ac());
    }

    #[test]
    fn test_debounce_confirms_reconnect() {
        let mut guard = AcFlickerGuard::new(2000, 1);
        guard.last_confirmed_ac = false;

        let t0 = Instant::now();
        assert_eq!(guard.update_state(true, t0), None);

        let t1 = t0 + Duration::from_millis(2500);
        let res = guard.update_state(true, t1);
        assert_eq!(res, Some(true), "State transition back to AC confirmed");
        assert!(guard.is_on_ac());
    }

    #[test]
    fn test_tick_multi_sample_confirmation_and_passive_poll() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, 0));
        let cfg = AcFlickerConfig {
            enabled: true,
            hold_duration: Duration::from_secs(10),
            confirm_samples: 3,
            confirm_interval: Duration::from_millis(250),
            max_deferral: Duration::from_secs(60),
            passive_poll: true,
        };

        let mut guard = AcFlickerGuard::with_backends(cfg, power.clone(), clock.clone());
        assert!(guard.is_on_ac());

        // Passive poll detects unplug without explicit event
        power.set(false, 0);
        assert_eq!(guard.tick(), None);
        assert!(guard.is_deferral_pending());

        // Hold elapsed -> sample 1 of 3
        clock.advance(Duration::from_secs(10));
        assert_eq!(guard.tick(), None);
        assert!(guard.is_confirming());

        // Too early for sample 2 (only 100ms < 250ms)
        clock.advance(Duration::from_millis(100));
        assert_eq!(guard.tick(), None);
        assert!(guard.is_confirming());

        // Sample 2 of 3
        clock.advance(Duration::from_millis(200));
        assert_eq!(guard.tick(), None);

        // Sample 3 of 3 -> confirmed transition to battery!
        clock.advance(Duration::from_millis(250));
        assert_eq!(guard.tick(), Some(false));
        assert!(!guard.is_on_ac());
        assert!(!guard.is_deferral_pending());
        assert!(!guard.is_confirming());
    }

    #[test]
    fn test_tick_dissenter_redefers_and_max_deferral_caps_cascade() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, 0));
        let cfg = AcFlickerConfig {
            enabled: true,
            hold_duration: Duration::from_secs(5),
            confirm_samples: 3,
            confirm_interval: Duration::from_millis(250),
            max_deferral: Duration::from_secs(12),
            passive_poll: false,
        };

        let mut guard = AcFlickerGuard::with_backends(cfg, power.clone(), clock.clone());

        // With passive_poll=false, changing power alone does not queue anything
        power.set(false, 0);
        assert_eq!(guard.tick(), None);
        assert!(!guard.is_deferral_pending());

        // Explicit OS event queues deferral
        guard.notify_power_event();
        assert_eq!(guard.tick(), None);
        assert!(guard.is_deferral_pending());

        // At t=5s: sample 1 sees false
        clock.advance(Duration::from_secs(5));
        assert_eq!(guard.tick(), None);
        assert!(guard.is_confirming());

        // At t=5.3s: sample 2 disagrees (flickered back to true) -> re-defers for another 5s!
        clock.advance(Duration::from_millis(300));
        power.set(true, 0);
        assert_eq!(guard.tick(), None);
        assert!(guard.is_deferral_pending());
        assert!(!guard.is_confirming());

        // At t=10.3s: sample 1 sees false, t=10.6s sample 2 disagrees -> re-defers again
        power.set(false, 0);
        clock.advance(Duration::from_secs(5));
        assert_eq!(guard.tick(), None);
        power.set(true, 0);
        clock.advance(Duration::from_millis(300));
        assert_eq!(guard.tick(), None);

        // At t=15.6s (origin elapsed 15.6s >= max_deferral 12s): cascade ceiling forces decision!
        power.set(false, 0);
        clock.advance(Duration::from_secs(5));
        assert_eq!(guard.tick(), Some(false));
        assert!(!guard.is_on_ac());
        assert!(!guard.is_deferral_pending());
    }

    #[test]
    fn test_disabled_guard_applies_immediately() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, 0));
        let cfg = AcFlickerConfig {
            enabled: false,
            hold_duration: Duration::from_secs(10),
            confirm_samples: 3,
            confirm_interval: Duration::from_millis(250),
            max_deferral: Duration::from_secs(60),
            passive_poll: true,
        };

        let mut guard = AcFlickerGuard::with_backends(cfg, power.clone(), clock);
        power.set(false, 0);
        assert_eq!(guard.tick(), Some(false));
        assert!(!guard.is_on_ac());
    }

    #[test]
    fn test_multi_sample_confirm_uses_injected_clock() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(false, 0));
        let cfg = AcFlickerConfig {
            enabled: true,
            hold_duration: Duration::from_secs(5),
            confirm_samples: 3,
            confirm_interval: Duration::from_millis(250),
            max_deferral: Duration::from_secs(60),
            passive_poll: true,
        };
        let guard = AcFlickerGuard::with_backends(cfg, power, clock.clone());
        assert!(guard.multi_sample_confirm(false));
        assert_eq!(
            *clock.sleeps.lock().unwrap(),
            vec![Duration::from_millis(250), Duration::from_millis(250)]
        );
    }
}
