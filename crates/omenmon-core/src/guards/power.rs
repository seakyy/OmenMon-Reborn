use std::time::{Duration, Instant};
use tracing::info;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub struct AcFlickerGuard {
    hold_duration: Duration,
    #[allow(dead_code)]
    confirm_samples: usize,
    #[allow(dead_code)]
    sample_interval: Duration,
    last_confirmed_ac: bool,
    pending_state_change: Option<(bool, Instant)>,
}

impl AcFlickerGuard {
    pub fn new(hold_ms: u64, confirm_samples: usize) -> Self {
        let initial_ac = get_current_ac_line_status();
        Self {
            hold_duration: Duration::from_millis(hold_ms),
            confirm_samples,
            sample_interval: Duration::from_millis(250),
            last_confirmed_ac: initial_ac,
            pending_state_change: None,
        }
    }

    /// Evaluates live power state against debounce window. Returns Some(new_ac_status) if a state change is confirmed.
    pub fn tick(&mut self) -> Option<bool> {
        let live_ac = get_current_ac_line_status();
        let now = Instant::now();
        self.update_state(live_ac, now)
    }

    /// Pure debounce evaluation logic with time parameter for deterministic testing
    pub fn update_state(&mut self, live_ac: bool, now: Instant) -> Option<bool> {
        if live_ac != self.last_confirmed_ac {
            if let Some((pending_ac, change_time)) = self.pending_state_change {
                if pending_ac == live_ac {
                    if now.duration_since(change_time) >= self.hold_duration {
                        info!("AcFlickerGuard: AC line state change confirmed: {}", live_ac);
                        self.last_confirmed_ac = live_ac;
                        self.pending_state_change = None;
                        return Some(live_ac);
                    }
                } else {
                    // Reverted back before hold window expired -> flicker suppressed!
                    info!("AcFlickerGuard: AC flicker detected and suppressed (state reverted to {})", live_ac);
                    self.pending_state_change = None;
                }
            } else {
                // First observation of state change -> start debounce timer
                self.pending_state_change = Some((live_ac, now));
            }
        } else {
            // Live AC matches confirmed state -> clear any pending change
            self.pending_state_change = None;
        }

        None
    }

    #[allow(dead_code)]
    fn multi_sample_confirm(&self, target_ac: bool) -> bool {
        for _ in 0..self.confirm_samples {
            std::thread::sleep(self.sample_interval);
            if get_current_ac_line_status() != target_ac {
                return false;
            }
        }
        true
    }

    pub fn is_on_ac(&self) -> bool {
        self.last_confirmed_ac
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_debounce_suppresses_transient_flicker() {
        let mut guard = AcFlickerGuard::new(3000, 1); // 3-second hold
        guard.last_confirmed_ac = true;

        let t0 = Instant::now();

        // Sample 1: Transient drop to battery
        assert_eq!(guard.update_state(false, t0), None);
        assert!(guard.is_on_ac());

        // Sample 2: 1 second later, still false (pending)
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(guard.update_state(false, t1), None);
        assert!(guard.is_on_ac());

        // Sample 3: 2 seconds later (within 3s hold), AC reconnects (flicker ends)
        let t2 = t0 + Duration::from_millis(2000);
        assert_eq!(guard.update_state(true, t2), None);
        assert!(guard.is_on_ac(), "Flicker was suppressed, AC status never toggled to battery");
    }

    #[test]
    fn test_debounce_confirms_genuine_disconnect() {
        let mut guard = AcFlickerGuard::new(3000, 1);
        guard.last_confirmed_ac = true;

        let t0 = Instant::now();

        // Sample 1: Disconnect
        assert_eq!(guard.update_state(false, t0), None);

        // Sample 2: After 3.5 seconds of sustained disconnect
        let t1 = t0 + Duration::from_millis(3500);
        let res = guard.update_state(false, t1);
        assert_eq!(res, Some(false), "State transition to battery should be confirmed");
        assert!(!guard.is_on_ac());
    }

    #[test]
    fn test_debounce_confirms_reconnect() {
        let mut guard = AcFlickerGuard::new(2000, 1);
        guard.last_confirmed_ac = false;

        let t0 = Instant::now();

        // Sample 1: Plugged in
        assert_eq!(guard.update_state(true, t0), None);

        // Sample 2: After 2.5 seconds
        let t1 = t0 + Duration::from_millis(2500);
        let res = guard.update_state(true, t1);
        assert_eq!(res, Some(true), "State transition back to AC confirmed");
        assert!(guard.is_on_ac());
    }
}

pub fn get_current_ac_line_status() -> bool {
    unsafe {
        let mut status = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut status).is_ok() {
            status.ACLineStatus == 1
        } else {
            true // Safe default: assume plugged in
        }
    }
}
