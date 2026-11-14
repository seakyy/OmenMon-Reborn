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

            // ACLineStatus: 1 = Online (plugged in), 0 = Offline (battery)
            let is_on_ac = status.ACLineStatus == 1;
            let percent = status.BatteryLifePercent;

            let now = Instant::now();

            // Release hold if duration has expired
            if let Some(until) = self.guard_held_until {
                if now >= until {
                    info!("BatteryGlitchGuard: Releasing hibernation block");
                    SetThreadExecutionState(ES_CONTINUOUS);
                    self.guard_held_until = None;
                }
            }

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

                            // Assert ES_SYSTEM_REQUIRED to suppress forced hibernate
                            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
                            self.guard_held_until = Some(now + self.hold_duration);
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
        }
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
