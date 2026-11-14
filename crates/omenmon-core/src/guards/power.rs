use std::time::{Duration, Instant};
use tracing::info;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub struct AcFlickerGuard {
    hold_duration: Duration,
    confirm_samples: usize,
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

        if live_ac != self.last_confirmed_ac {
            if let Some((pending_ac, change_time)) = self.pending_state_change {
                if pending_ac == live_ac {
                    if now.duration_since(change_time) >= self.hold_duration {
                        // Hold window elapsed — confirm change across multiple samples
                        if self.multi_sample_confirm(live_ac) {
                            info!("AcFlickerGuard: AC line state change confirmed: {}", live_ac);
                            self.last_confirmed_ac = live_ac;
                            self.pending_state_change = None;
                            return Some(live_ac);
                        }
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
