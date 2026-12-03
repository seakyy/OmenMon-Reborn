use std::time::{Duration, Instant};
use tracing::{info, warn};
use windows::Win32::System::Power::{
    GetSystemPowerStatus, SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
    SYSTEM_POWER_STATUS,
};

pub struct BatteryGlitchGuard {
    drop_threshold_percent: u8,
    window: Duration,
    hold_duration: Duration,
    last_battery_percent: Option<u8>,
    last_reading_time: Instant,
    guard_held_until: Option<Instant>,
}

impl BatteryGlitchGuard {
    pub fn new(drop_threshold_percent: u8, window_ms: u64, hold_ms: u64) -> Self {
        Self {
            drop_threshold_percent,
            window: Duration::from_millis(window_ms),
            hold_duration: Duration::from_millis(hold_ms),
            last_battery_percent: None,
            last_reading_time: Instant::now(),
            guard_held_until: None,
        }
    }

    /// Checks power status and asserts hibernation prevention if a transient glitch is detected
    pub fn check_tick(&mut self) {
        unsafe {
            let mut status = SYSTEM_POWER_STATUS::default();
            if GetSystemPowerStatus(&mut status).is_err() {
                return;
            }

            let is_on_ac = status.ACLineStatus == 1;
            let percent = status.BatteryLifePercent;
            let now = Instant::now();

            if self.evaluate_reading(is_on_ac, percent, now) {
                // Assert ES_SYSTEM_REQUIRED to suppress forced hibernate
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
                self.guard_held_until = Some(now + self.hold_duration);
            }
        }
    }

    /// Evaluates a power reading and returns true if an abnormal glitch was detected
    pub fn evaluate_reading(&mut self, is_on_ac: bool, percent: u8, now: Instant) -> bool {
        // Release hold if duration has expired
        if let Some(until) = self.guard_held_until {
            if now >= until {
                info!("BatteryGlitchGuard: Releasing hibernation block");
                unsafe { SetThreadExecutionState(ES_CONTINUOUS); }
                self.guard_held_until = None;
            }
        }

        let mut glitch_detected = false;

        // Only guard against glitches when on AC power
        if is_on_ac && percent <= 100 {
            if let Some(last) = self.last_battery_percent {
                let elapsed = now.duration_since(self.last_reading_time);

                if elapsed <= self.window && last > percent {
                    let drop = last - percent;
                    if drop >= self.drop_threshold_percent {
                        warn!(
                            "BatteryGlitchGuard: Glitch detected! Battery dropped from {}% to {}% in {:?} on AC power. Blocking Windows Critical Battery Hibernate.",
                            last, percent, elapsed
                        );
                        glitch_detected = true;
                    }
                }
            }
            self.last_battery_percent = Some(percent);
            self.last_reading_time = now;
        } else if !is_on_ac {
            // If legitimately on battery, update baseline without triggering glitch guard
            self.last_battery_percent = Some(percent);
            self.last_reading_time = now;
        }

        glitch_detected
    }

    pub fn is_held(&self) -> bool {
        self.guard_held_until.is_some()
    }

    pub fn release(&mut self) {
        if self.guard_held_until.is_some() {
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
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

    #[test]
    fn test_glitch_guard_detects_abnormal_drop() {
        let mut guard = BatteryGlitchGuard::new(30, 5000, 60000);
        let t0 = Instant::now();

        // Reading 1: 85% on AC
        assert!(!guard.evaluate_reading(true, 85, t0));

        // Reading 2: 2 seconds later, drops to 40% on AC (45% drop >= 30% threshold)
        let t1 = t0 + Duration::from_secs(2);
        assert!(guard.evaluate_reading(true, 40, t1), "Should detect glitch drop");
    }

    #[test]
    fn test_glitch_guard_ignores_normal_discharge() {
        let mut guard = BatteryGlitchGuard::new(30, 5000, 60000);
        let t0 = Instant::now();

        // Reading 1: 85% on AC
        assert!(!guard.evaluate_reading(true, 85, t0));

        // Reading 2: drops only 5% (to 80%)
        let t1 = t0 + Duration::from_secs(2);
        assert!(!guard.evaluate_reading(true, 80, t1), "Normal small drop should not trigger glitch guard");
    }

    #[test]
    fn test_glitch_guard_ignores_battery_discharge() {
        let mut guard = BatteryGlitchGuard::new(30, 5000, 60000);
        let t0 = Instant::now();

        // Reading 1: 80% on battery (is_on_ac = false)
        assert!(!guard.evaluate_reading(false, 80, t0));

        // Reading 2: drops to 30% on battery
        let t1 = t0 + Duration::from_secs(2);
        assert!(!guard.evaluate_reading(false, 30, t1), "Legitimate battery discharge should not trigger AC glitch guard");
    }

    #[test]
    fn test_glitch_guard_ignores_slow_drop_outside_window() {
        let mut guard = BatteryGlitchGuard::new(30, 5000, 60000); // 5-second window
        let t0 = Instant::now();

        // Reading 1: 90%
        assert!(!guard.evaluate_reading(true, 90, t0));

        // Reading 2: drops 40%, but took 30 seconds (elapsed > window)
        let t1 = t0 + Duration::from_secs(30);
        assert!(!guard.evaluate_reading(true, 50, t1), "Drop outside time window should not trigger transient glitch guard");
    }
}
