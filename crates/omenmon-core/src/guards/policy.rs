use crate::config::AppConfig;
use crate::guards::battery::{BatteryGlitchConfig, BatteryGlitchEvent, BatteryGlitchGuard};
use crate::guards::power::{AcFlickerConfig, AcFlickerGuard};
use crate::guards::{
    ES_CONTINUOUS_FLAG, ES_SYSTEM_REQUIRED_FLAG, ExecutionStateBackend, Win32ExecutionStateBackend,
};
use crate::hw::traits::{
    BiosClient, Clock, EcIo, PowerStatusSource, SystemClock, Win32PowerStatusSource,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Default post-resume grace duration (15 s) matching C# EC/monitor resume handling.
pub const DEFAULT_RESUME_GRACE: Duration = Duration::from_secs(15);

/// Edge-detected confirmed AC/battery state transition emitted by [`PowerPolicy::tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcTransition {
    /// Confirmed transition from battery to AC power.
    ToAc,
    /// Confirmed transition from AC power to battery.
    ToBattery,
    /// No confirmed AC/battery transition on this tick.
    Unchanged,
}

/// Action emitted by [`ThermalPanicGuard`] / [`PowerPolicy`] when evaluating max temperature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalPanicAction {
    /// No change required.
    None,
    /// Temperature reached or exceeded the panic threshold — force max fan immediately.
    EngageMaxFan,
    /// Temperature dropped to/below `(threshold - hysteresis)` or feature was disabled —
    /// release max fan override and restore normal fan control.
    Release,
}

/// Overtemperature safety state machine matching C# `App/Gui/GuiOp.cs::CheckThermalPanic`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThermalPanicGuard {
    enabled: bool,
    trigger_temp: u8,
    hysteresis: u8,
    active: bool,
}

impl ThermalPanicGuard {
    pub fn new(enabled: bool, trigger_temp: u8, hysteresis: u8) -> Self {
        Self {
            enabled,
            trigger_temp,
            hysteresis,
            active: false,
        }
    }

    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self::new(
            cfg.thermal_panic_enabled,
            cfg.thermal_panic_temperature,
            cfg.thermal_panic_hysteresis,
        )
    }

    /// Returns `true` only when enabled AND thresholds are sensible
    /// (`trigger_temp >= 1 && hysteresis < trigger_temp`).
    pub fn is_effectively_enabled(&self) -> bool {
        self.enabled && self.trigger_temp >= 1 && self.hysteresis < self.trigger_temp
    }

    /// Computes the hysteresis recovery threshold `(trigger_temp - min(hysteresis, trigger_temp - 1))`.
    pub fn off_threshold(&self) -> u8 {
        let max_hysteresis = self.trigger_temp.saturating_sub(1);
        self.trigger_temp - self.hysteresis.min(max_hysteresis)
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn trigger_temp(&self) -> u8 {
        self.trigger_temp
    }

    pub fn hysteresis(&self) -> u8 {
        self.hysteresis
    }

    /// Evaluates a fresh hardware temperature reading (in °C).
    pub fn evaluate(&mut self, max_temp: u8) -> ThermalPanicAction {
        if !self.is_effectively_enabled() {
            if self.active {
                self.active = false;
                info!("ThermalPanicGuard: Disabled while active; releasing max fan");
                return ThermalPanicAction::Release;
            }
            return ThermalPanicAction::None;
        }

        if !self.active && max_temp >= self.trigger_temp {
            self.active = true;
            warn!(
                "ThermalPanicGuard: {}°C >= {}°C threshold — engaging max fan!",
                max_temp, self.trigger_temp
            );
            return ThermalPanicAction::EngageMaxFan;
        }

        if self.active && max_temp <= self.off_threshold() {
            self.active = false;
            info!(
                "ThermalPanicGuard: Temperature normalized ({}°C <= {}°C) — releasing max fan",
                max_temp,
                self.off_threshold()
            );
            return ThermalPanicAction::Release;
        }

        ThermalPanicAction::None
    }

    /// Silently clears an active panic state (e.g. when dynamic icon / policy is turned off).
    pub fn clear(&mut self) -> ThermalPanicAction {
        if self.active {
            self.active = false;
            ThermalPanicAction::Release
        } else {
            ThermalPanicAction::None
        }
    }

    /// Updates thresholds at runtime; returns [`ThermalPanicAction::Release`] if disabling
    /// cleared an active panic latch.
    pub fn update_config(
        &mut self,
        enabled: bool,
        trigger_temp: u8,
        hysteresis: u8,
    ) -> ThermalPanicAction {
        self.enabled = enabled;
        self.trigger_temp = trigger_temp;
        self.hysteresis = hysteresis;
        if !self.is_effectively_enabled() && self.active {
            self.active = false;
            ThermalPanicAction::Release
        } else {
            ThermalPanicAction::None
        }
    }
}

/// Keeps Modern Standby (S0ix) systems awake while the user explicitly turns the display off
/// (matching C# `Library/Os.cs::SetDisplayOff`, issue #103).
pub struct DisplayOffKeepAwakeGuard {
    enabled: bool,
    active: bool,
    exec_state: Arc<dyn ExecutionStateBackend>,
}

impl DisplayOffKeepAwakeGuard {
    pub fn new(enabled: bool, exec_state: Arc<dyn ExecutionStateBackend>) -> Self {
        Self {
            enabled,
            active: false,
            exec_state,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.release();
        }
    }

    /// Called when the display is turned off via OmenMon (`SC_MONITORPOWER`).
    /// Returns `true` if a new keep-awake hold was asserted.
    pub fn on_display_off(&mut self) -> bool {
        if !self.enabled || self.active {
            return false;
        }
        if self
            .exec_state
            .set_thread_execution_state(ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG)
        {
            self.active = true;
            info!("DisplayOffKeepAwakeGuard: Asserted ES_SYSTEM_REQUIRED for display-off");
            true
        } else {
            false
        }
    }

    /// Called when user input or system wake restores the display.
    /// Returns `true` if an active hold was released.
    pub fn on_display_wake(&mut self) -> bool {
        self.release()
    }

    /// Releases any active keep-awake hold. Safe to call repeatedly.
    pub fn release(&mut self) -> bool {
        if self.active {
            let _ = self
                .exec_state
                .set_thread_execution_state(ES_CONTINUOUS_FLAG);
            self.active = false;
            info!("DisplayOffKeepAwakeGuard: Released ES_SYSTEM_REQUIRED");
            true
        } else {
            false
        }
    }
}

impl Drop for DisplayOffKeepAwakeGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Shared bitmask coordinator so `BatteryGlitchGuard` and `DisplayOffKeepAwakeGuard` inside
/// [`PowerPolicy`] never prematurely clear each other's `ES_SYSTEM_REQUIRED` wake-lock.
///
/// Serializes bitmask updates and `SetThreadExecutionState` calls under a `Mutex<u8>` to
/// prevent TOCTOU races between concurrent acquire and release operations.
struct CoordinatedExecHub {
    inner: Arc<dyn ExecutionStateBackend>,
    holders: Mutex<u8>,
}

impl CoordinatedExecHub {
    const SLOT_BATTERY: u8 = 0b01;
    const SLOT_DISPLAY_OFF: u8 = 0b10;

    fn new(inner: Arc<dyn ExecutionStateBackend>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            holders: Mutex::new(0),
        })
    }

    fn is_any_held(&self) -> bool {
        *self.holders.lock().unwrap_or_else(|e| e.into_inner()) != 0
    }

    fn slot_backend(self: &Arc<Self>, bit: u8) -> Arc<dyn ExecutionStateBackend> {
        Arc::new(CoordinatedExecSlot {
            hub: Arc::clone(self),
            bit,
        })
    }
}

struct CoordinatedExecSlot {
    hub: Arc<CoordinatedExecHub>,
    bit: u8,
}

impl ExecutionStateBackend for CoordinatedExecSlot {
    fn set_thread_execution_state(&self, flags: u32) -> bool {
        let mut holders = self.hub.holders.lock().unwrap_or_else(|e| e.into_inner());
        let wants_system_required = (flags & ES_SYSTEM_REQUIRED_FLAG) != 0;
        if wants_system_required {
            if *holders == 0
                && !self
                    .hub
                    .inner
                    .set_thread_execution_state(ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG)
            {
                return false;
            }
            *holders |= self.bit;
            true
        } else {
            let prev = *holders;
            let remaining = prev & !self.bit;
            *holders = remaining;
            if prev != 0 && remaining == 0 {
                self.hub
                    .inner
                    .set_thread_execution_state(ES_CONTINUOUS_FLAG)
            } else {
                true
            }
        }
    }
}

/// Consolidated output of a single [`PowerPolicy::tick`] step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerPolicyDecision {
    pub ac_transition: AcTransition,
    pub is_on_ac: bool,
    pub battery_glitch_event: BatteryGlitchEvent,
    pub battery_guard_held: bool,
    pub thermal_panic: ThermalPanicAction,
    pub thermal_panic_active: bool,
    pub display_off_keep_awake_active: bool,
    pub bios_heartbeat_due: bool,
    pub in_resume_grace: bool,
}

/// Unified power & thermal safety policy state machine combining:
/// - [`BatteryGlitchGuard`] (battery percentage torn-read hibernate suppression)
/// - [`AcFlickerGuard`] (AC/battery transition debounce & multi-sample confirmation)
/// - [`ThermalPanicGuard`] (overtemperature max-fan override with hysteresis)
/// - [`DisplayOffKeepAwakeGuard`] (Modern Standby display-off keep-awake)
/// - `BiosHeartbeatPauseOnBattery` timer & pause gating
/// - `ResumeGracePeriod` coordination
pub struct PowerPolicy {
    clock: Arc<dyn Clock>,
    exec_hub: Arc<CoordinatedExecHub>,
    battery_guard: BatteryGlitchGuard,
    ac_guard: AcFlickerGuard,
    thermal_panic: ThermalPanicGuard,
    display_off_keep_awake: DisplayOffKeepAwakeGuard,
    bios_heartbeat_interval: Duration,
    bios_heartbeat_pause_on_battery: bool,
    last_bios_heartbeat_at: Option<Instant>,
    resume_grace_until: Option<Instant>,
}

impl PowerPolicy {
    /// Creates a `PowerPolicy` wired to production Win32 backends.
    pub fn new(cfg: &AppConfig) -> Self {
        Self::with_backends(
            cfg,
            Arc::new(Win32PowerStatusSource),
            Arc::new(SystemClock),
            Arc::new(Win32ExecutionStateBackend),
        )
    }

    /// Creates a `PowerPolicy` wired to injected mockable HAL backends.
    pub fn with_backends(
        cfg: &AppConfig,
        power_source: Arc<dyn PowerStatusSource>,
        clock: Arc<dyn Clock>,
        exec_state: Arc<dyn ExecutionStateBackend>,
    ) -> Self {
        let exec_hub = CoordinatedExecHub::new(exec_state);
        let battery_exec = exec_hub.slot_backend(CoordinatedExecHub::SLOT_BATTERY);
        let display_exec = exec_hub.slot_backend(CoordinatedExecHub::SLOT_DISPLAY_OFF);

        let battery_guard =
            BatteryGlitchGuard::from_config(cfg, power_source.clone(), clock.clone(), battery_exec);
        let ac_guard = AcFlickerGuard::from_config(cfg, power_source, clock.clone());
        let thermal_panic = ThermalPanicGuard::from_app_config(cfg);
        let display_off_keep_awake =
            DisplayOffKeepAwakeGuard::new(cfg.display_off_keep_awake, display_exec);

        let now = clock.now();
        Self {
            clock,
            exec_hub,
            battery_guard,
            ac_guard,
            thermal_panic,
            display_off_keep_awake,
            bios_heartbeat_interval: Duration::from_millis(cfg.bios_heartbeat_interval_ms as u64),
            bios_heartbeat_pause_on_battery: cfg.bios_heartbeat_pause_on_battery,
            last_bios_heartbeat_at: Some(now),
            resume_grace_until: None,
        }
    }

    /// Attaches an optional [`BiosClient`] to both `AcFlickerGuard` and `BatteryGlitchGuard`
    /// for multi-source smart-adapter AC confirmation.
    pub fn with_bios(mut self, bios: Arc<dyn BiosClient>) -> Self {
        self.battery_guard = self.battery_guard.with_bios(bios.clone());
        self.ac_guard = self.ac_guard.with_bios(bios);
        self
    }

    /// Thread-safe signal from Windows `WM_POWERBROADCAST` / `PBT_APMPOWERSTATUSCHANGE`.
    pub fn notify_power_event(&self) {
        self.ac_guard.notify_power_event();
    }

    /// Enters (or clears if `grace.is_zero()`) the post-resume grace period.
    ///
    /// Resets `BatteryGlitchGuard` and `AcFlickerGuard` baselines so post-sleep state jumps
    /// are never misinterpreted as glitches or stale flickers, and releases `DisplayOffKeepAwake`.
    pub fn notify_resume(&mut self, grace: Duration) {
        self.notify_resume_with_ec(grace, None);
    }

    /// Enters the post-resume grace period and optionally forwards the notification to an [`EcIo`].
    pub fn notify_resume_with_ec(&mut self, grace: Duration, ec: Option<&dyn EcIo>) {
        if grace.is_zero() {
            self.resume_grace_until = None;
            if let Some(ec_io) = ec {
                ec_io.notify_resume(0);
            }
            return;
        }

        let now = self.clock.now();
        // Saturate on overflow (matching `EmbeddedController::notify_resume`) so huge durations
        // remain active instead of expiring immediately.
        self.resume_grace_until = Some(
            now.checked_add(grace)
                .or_else(|| now.checked_add(Duration::from_secs(86_400 * 365 * 100)))
                .or_else(|| now.checked_add(Duration::from_secs(86_400 * 365)))
                .unwrap_or(now),
        );
        self.battery_guard.reset();
        self.ac_guard.reset();
        self.display_off_keep_awake.release();
        self.last_bios_heartbeat_at = Some(now);

        if let Some(ec_io) = ec {
            ec_io.notify_resume(grace.as_secs().max(1));
        }
    }

    /// Returns `true` while the system is inside the post-resume grace window.
    pub fn is_in_resume_grace(&self) -> bool {
        self.resume_grace_until
            .is_some_and(|until| self.clock.now() < until)
    }

    /// Returns remaining duration of the post-resume grace window (zero if inactive/expired).
    pub fn resume_grace_remaining(&self) -> Duration {
        let now = self.clock.now();
        self.resume_grace_until
            .map(|until| until.saturating_duration_since(now))
            .unwrap_or(Duration::ZERO)
    }

    /// Engages display-off keep-awake if `DisplayOffKeepAwake` is enabled.
    pub fn on_display_off(&mut self) -> bool {
        self.display_off_keep_awake.on_display_off()
    }

    /// Releases display-off keep-awake when user input or system wake turns the display back on.
    pub fn on_display_wake(&mut self) -> bool {
        self.display_off_keep_awake.on_display_wake()
    }

    /// Evaluates thermal panic directly with a fresh max temperature (°C).
    pub fn evaluate_thermal_panic(&mut self, max_temp: u8) -> ThermalPanicAction {
        self.thermal_panic.evaluate(max_temp)
    }

    /// Silently clears an active thermal panic latch.
    pub fn clear_thermal_panic(&mut self) -> ThermalPanicAction {
        self.thermal_panic.clear()
    }

    /// Returns `true` if BIOS heartbeat is currently permitted (enabled, outside resume grace,
    /// and either on AC or `bios_heartbeat_pause_on_battery` is false).
    pub fn should_allow_bios_heartbeat(&self) -> bool {
        if self.bios_heartbeat_interval.is_zero() || self.is_in_resume_grace() {
            return false;
        }
        !self.bios_heartbeat_pause_on_battery || self.ac_guard.is_on_ac()
    }

    /// Updates all policy sub-components from a refreshed [`AppConfig`].
    /// Returns [`ThermalPanicAction::Release`] if updating config cleared an active thermal panic.
    pub fn update_config(&mut self, cfg: &AppConfig) -> ThermalPanicAction {
        self.battery_guard
            .update_config(BatteryGlitchConfig::from_app_config(cfg));
        self.ac_guard
            .update_config(AcFlickerConfig::from_app_config(cfg));
        self.display_off_keep_awake
            .set_enabled(cfg.display_off_keep_awake);
        self.bios_heartbeat_interval = Duration::from_millis(cfg.bios_heartbeat_interval_ms as u64);
        self.bios_heartbeat_pause_on_battery = cfg.bios_heartbeat_pause_on_battery;
        self.thermal_panic.update_config(
            cfg.thermal_panic_enabled,
            cfg.thermal_panic_temperature,
            cfg.thermal_panic_hysteresis,
        )
    }

    /// Runs one coordinated policy tick and returns all resulting actions/states.
    pub fn tick(&mut self, max_temp: Option<u8>) -> PowerPolicyDecision {
        let now = self.clock.now();

        // Clear expired resume grace marker cleanly
        let in_resume_grace = match self.resume_grace_until {
            Some(until) if now < until => true,
            Some(_) => {
                self.resume_grace_until = None;
                false
            }
            None => false,
        };

        // 1. AC flicker debounce & transition edge detection
        let ac_transition = match self.ac_guard.tick() {
            Some(true) => AcTransition::ToAc,
            Some(false) => AcTransition::ToBattery,
            None => AcTransition::Unchanged,
        };
        let is_on_ac = self.ac_guard.is_on_ac();

        // 2. Battery glitch hibernate protection
        let battery_glitch_event = self.battery_guard.tick();
        let battery_guard_held = self.battery_guard.is_held();

        // 3. Thermal panic safety net (always active even during resume grace)
        let thermal_panic = match max_temp {
            Some(temp) => self.thermal_panic.evaluate(temp),
            None => ThermalPanicAction::None,
        };

        // 4. BIOS heartbeat timer respecting pause-on-battery and resume grace
        let bios_heartbeat_due = self.poll_bios_heartbeat(now, in_resume_grace, is_on_ac);

        PowerPolicyDecision {
            ac_transition,
            is_on_ac,
            battery_glitch_event,
            battery_guard_held,
            thermal_panic,
            thermal_panic_active: self.thermal_panic.is_active(),
            display_off_keep_awake_active: self.display_off_keep_awake.is_active(),
            bios_heartbeat_due,
            in_resume_grace,
        }
    }

    fn poll_bios_heartbeat(&mut self, now: Instant, in_resume_grace: bool, is_on_ac: bool) -> bool {
        if self.bios_heartbeat_interval.is_zero() || in_resume_grace {
            return false;
        }
        if self.bios_heartbeat_pause_on_battery && !is_on_ac {
            // Pause on battery: reset baseline so we don't fire stale bursts
            self.last_bios_heartbeat_at = Some(now);
            return false;
        }

        let due = match self.last_bios_heartbeat_at {
            None => true,
            Some(last) => now.saturating_duration_since(last) >= self.bios_heartbeat_interval,
        };

        if due {
            self.last_bios_heartbeat_at = Some(now);
        }
        due
    }

    pub fn is_on_ac(&self) -> bool {
        self.ac_guard.is_on_ac()
    }

    pub fn is_wake_lock_held(&self) -> bool {
        self.exec_hub.is_any_held()
    }

    pub fn thermal_panic_active(&self) -> bool {
        self.thermal_panic.is_active()
    }

    pub fn display_off_keep_awake_active(&self) -> bool {
        self.display_off_keep_awake.is_active()
    }

    pub fn battery_guard(&self) -> &BatteryGlitchGuard {
        &self.battery_guard
    }

    pub fn ac_guard(&self) -> &AcFlickerGuard {
        &self.ac_guard
    }

    pub fn thermal_panic(&self) -> &ThermalPanicGuard {
        &self.thermal_panic
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Result;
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
        fn new(ac_online: bool, battery_percent: Option<u8>) -> Self {
            Self {
                status: Mutex::new(PowerStatus {
                    ac_online,
                    battery_percent,
                    battery_flag: 0,
                }),
            }
        }
        fn set(&self, ac_online: bool, battery_percent: Option<u8>) {
            *self.status.lock().unwrap() = PowerStatus {
                ac_online,
                battery_percent,
                battery_flag: 0,
            };
        }
    }

    impl PowerStatusSource for MockPower {
        fn power_status(&self) -> Result<PowerStatus> {
            Ok(*self.status.lock().unwrap())
        }
    }

    struct MockExec {
        calls: Mutex<Vec<u32>>,
    }

    impl MockExec {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
            }
        }
        fn calls(&self) -> Vec<u32> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ExecutionStateBackend for MockExec {
        fn set_thread_execution_state(&self, flags: u32) -> bool {
            self.calls.lock().unwrap().push(flags);
            true
        }
    }

    #[test]
    fn test_thermal_panic_trigger_hysteresis_and_nonsensical_disable() {
        // Nonsensical: hysteresis >= trigger_temp -> effectively disabled
        let mut bad = ThermalPanicGuard::new(true, 50, 50);
        assert!(!bad.is_effectively_enabled());
        assert_eq!(bad.evaluate(99), ThermalPanicAction::None);
        assert!(!bad.is_active());

        // Nonsensical: trigger_temp == 0 -> effectively disabled
        let mut zero = ThermalPanicGuard::new(true, 0, 0);
        assert!(!zero.is_effectively_enabled());
        assert_eq!(zero.evaluate(80), ThermalPanicAction::None);

        // Sensible: trigger 90°C, hysteresis 5°C -> off_threshold = 85°C
        let mut guard = ThermalPanicGuard::new(true, 90, 5);
        assert!(guard.is_effectively_enabled());
        assert_eq!(guard.off_threshold(), 85);

        assert_eq!(guard.evaluate(89), ThermalPanicAction::None);
        assert_eq!(guard.evaluate(90), ThermalPanicAction::EngageMaxFan);
        assert!(guard.is_active());

        // Stays engaged at 86°C (above off_threshold)
        assert_eq!(guard.evaluate(86), ThermalPanicAction::None);
        assert!(guard.is_active());

        // Releases at <= 85°C
        assert_eq!(guard.evaluate(85), ThermalPanicAction::Release);
        assert!(!guard.is_active());

        // Re-engage, then disable at runtime -> must release stuck max fan!
        assert_eq!(guard.evaluate(92), ThermalPanicAction::EngageMaxFan);
        assert_eq!(
            guard.update_config(false, 90, 5),
            ThermalPanicAction::Release
        );
        assert!(!guard.is_active());
    }

    #[test]
    fn test_coordinated_wake_locks_between_battery_glitch_and_display_off() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, Some(95)));
        let exec = Arc::new(MockExec::new());

        let mut cfg = AppConfig::code_defaults();
        cfg.display_off_keep_awake = true;
        cfg.battery_glitch_guard = true;
        cfg.battery_glitch_hold_ms = 10_000;

        let mut policy =
            PowerPolicy::with_backends(&cfg, power.clone(), clock.clone(), exec.clone());

        // Baseline tick
        policy.tick(Some(50));

        // 1. User triggers DisplayOffKeepAwake -> asserts ES_SYSTEM_REQUIRED once
        assert!(policy.on_display_off());
        assert!(policy.display_off_keep_awake_active());
        assert!(policy.is_wake_lock_held());
        assert_eq!(
            exec.calls(),
            vec![ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG]
        );

        // 2. Battery glitch happens while display is off -> hub already holds wake-lock,
        //    so no redundant Win32 assert is needed and both slots are active
        clock.advance(Duration::from_secs(1));
        power.set(true, Some(10));
        let d = policy.tick(Some(50));
        assert!(matches!(
            d.battery_glitch_event,
            BatteryGlitchEvent::GlitchAsserted { .. }
        ));
        assert!(d.battery_guard_held);
        assert_eq!(exec.calls().len(), 1);

        // 3. Display wakes -> DisplayOffKeepAwake releases, BUT BatteryGlitchGuard is still held,
        //    so ES_CONTINUOUS MUST NOT be sent to the OS yet!
        assert!(policy.on_display_wake());
        assert!(!policy.display_off_keep_awake_active());
        assert!(policy.is_wake_lock_held());
        assert_eq!(exec.calls().len(), 1);

        // 4. Battery rebounds and hold expires -> now BOTH slots are clear, so OS receives ES_CONTINUOUS
        power.set(true, Some(95));
        policy.tick(Some(50));
        clock.advance(Duration::from_secs(11));
        let d2 = policy.tick(Some(50));
        assert_eq!(d2.battery_glitch_event, BatteryGlitchEvent::Released);
        assert!(!policy.is_wake_lock_held());
        assert_eq!(
            exec.calls(),
            vec![
                ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG,
                ES_CONTINUOUS_FLAG,
            ]
        );
    }

    #[test]
    fn test_ac_transition_edges_and_bios_heartbeat_pause_on_battery() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, Some(100)));
        let exec = Arc::new(MockExec::new());

        let mut cfg = AppConfig::code_defaults();
        cfg.bios_heartbeat_interval_ms = 30_000;
        cfg.bios_heartbeat_pause_on_battery = true;
        cfg.ac_flicker_guard = true;
        cfg.ac_flicker_hold_ms = 5_000;
        cfg.ac_flicker_confirm_samples = 1;

        let mut policy =
            PowerPolicy::with_backends(&cfg, power.clone(), clock.clone(), exec.clone());

        // On AC: heartbeat fires after 30s
        let d0 = policy.tick(Some(50));
        assert_eq!(d0.ac_transition, AcTransition::Unchanged);
        assert!(!d0.bios_heartbeat_due);

        clock.advance(Duration::from_secs(30));
        let d1 = policy.tick(Some(50));
        assert!(d1.bios_heartbeat_due);

        // Unplug AC -> pending for 5s -> confirms ToBattery
        power.set(false, Some(98));
        assert_eq!(policy.tick(Some(50)).ac_transition, AcTransition::Unchanged);
        clock.advance(Duration::from_secs(5));
        let d2 = policy.tick(Some(50));
        assert_eq!(d2.ac_transition, AcTransition::ToBattery);
        assert!(!d2.is_on_ac);
        assert!(!policy.should_allow_bios_heartbeat());

        // Advance 60s on battery -> BIOS heartbeat stays paused!
        clock.advance(Duration::from_secs(60));
        let d3 = policy.tick(Some(50));
        assert!(!d3.bios_heartbeat_due);

        // Plug back in -> confirms ToAc -> heartbeat resumes after interval
        power.set(true, Some(90));
        assert_eq!(policy.tick(Some(50)).ac_transition, AcTransition::Unchanged);
        clock.advance(Duration::from_secs(5));
        let d4 = policy.tick(Some(50));
        assert_eq!(d4.ac_transition, AcTransition::ToAc);
        assert!(d4.is_on_ac);
        assert!(policy.should_allow_bios_heartbeat());

        clock.advance(Duration::from_secs(30));
        assert!(policy.tick(Some(50)).bios_heartbeat_due);
    }

    #[test]
    fn test_resume_grace_resets_guards_suppresses_heartbeat_but_keeps_thermal_panic() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, Some(100)));
        let exec = Arc::new(MockExec::new());

        let mut cfg = AppConfig::code_defaults();
        cfg.thermal_panic_enabled = true;
        cfg.thermal_panic_temperature = 90;
        cfg.thermal_panic_hysteresis = 5;
        cfg.bios_heartbeat_interval_ms = 5_000;

        let mut policy =
            PowerPolicy::with_backends(&cfg, power.clone(), clock.clone(), exec.clone());

        // Establish 100% baseline and DisplayOffKeepAwake
        policy.tick(Some(50));
        assert!(policy.on_display_off());

        // System sleeps and resumes with battery now at 40% (not a glitch!)
        power.set(true, Some(40));
        policy.notify_resume(DEFAULT_RESUME_GRACE);
        assert!(policy.is_in_resume_grace());
        assert!(!policy.display_off_keep_awake_active());
        assert!(!policy.should_allow_bios_heartbeat());

        // Advance 10s (still in 15s grace): heartbeat suppressed, 40% is baseline (no glitch),
        // BUT 92°C thermal panic STILL fires!
        clock.advance(Duration::from_secs(10));
        let d = policy.tick(Some(92));
        assert!(d.in_resume_grace);
        assert!(!d.bios_heartbeat_due);
        assert_eq!(d.battery_glitch_event, BatteryGlitchEvent::None);
        assert_eq!(d.thermal_panic, ThermalPanicAction::EngageMaxFan);

        // Advance 6s (past 15s grace): grace expires, heartbeat resumes, temp drops to 84°C -> Release
        clock.advance(Duration::from_secs(6));
        let d2 = policy.tick(Some(84));
        assert!(!d2.in_resume_grace);
        assert!(d2.bios_heartbeat_due);
        assert_eq!(d2.thermal_panic, ThermalPanicAction::Release);
    }

    #[test]
    fn test_notify_resume_duration_max_saturates_and_stays_active() {
        let clock = Arc::new(MockClock::new());
        let power = Arc::new(MockPower::new(true, Some(100)));
        let exec = Arc::new(MockExec::new());
        let cfg = AppConfig::code_defaults();
        let mut policy = PowerPolicy::with_backends(&cfg, power, clock.clone(), exec);

        policy.notify_resume(Duration::MAX);
        assert!(
            policy.is_in_resume_grace(),
            "Duration::MAX must saturate instead of expiring immediately"
        );
        assert!(policy.resume_grace_remaining() > Duration::from_secs(86_400));

        // Clearing with Duration::ZERO still exits grace immediately.
        policy.notify_resume(Duration::ZERO);
        assert!(!policy.is_in_resume_grace());
    }
}
