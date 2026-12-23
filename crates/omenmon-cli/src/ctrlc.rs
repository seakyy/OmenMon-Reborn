use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::BOOL;
use windows::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT,
    CTRL_SHUTDOWN_EVENT,
};

/// Maximum duration the Win32 console control handler waits for active `prog`/`cal`/`ecmon`
/// teardown before returning on `CTRL_CLOSE_EVENT`, `CTRL_LOGOFF_EVENT`, or `CTRL_SHUTDOWN_EVENT`.
/// Kept under Windows's 5-second console shutdown kill window.
const DEFAULT_TEARDOWN_WAIT_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone)]
struct CtrlCState {
    cancel: Arc<AtomicBool>,
    teardown_done: Arc<(Mutex<bool>, Condvar)>,
    wait_timeout: Duration,
}

fn active_state_slot() -> &'static Mutex<Option<CtrlCState>> {
    static SLOT: OnceLock<Mutex<Option<CtrlCState>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    let is_handled = matches!(
        ctrl_type,
        CTRL_C_EVENT
            | CTRL_BREAK_EVENT
            | CTRL_CLOSE_EVENT
            | CTRL_LOGOFF_EVENT
            | CTRL_SHUTDOWN_EVENT
    );
    if !is_handled {
        return BOOL(0);
    }

    // Clone active state and release slot mutex immediately so `CtrlCGuard::drop()`
    // can never deadlock while signaling `teardown_done` or unregistering the handler.
    let state = active_state_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    if let Some(state) = state {
        state.cancel.store(true, Ordering::SeqCst);

        // Returning immediately on CLOSE/LOGOFF/SHUTDOWN allows Windows to terminate the
        // process before `FanProgramRunner::terminate` or `FanStateGuard::drop` restores fans.
        // Wait up to `wait_timeout` for `CtrlCGuard::drop()` to signal teardown completion.
        if matches!(
            ctrl_type,
            CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
        ) {
            let (lock, cvar) = &*state.teardown_done;
            let deadline = Instant::now().checked_add(state.wait_timeout);
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*done {
                let remaining = match deadline {
                    Some(end) => end.saturating_duration_since(Instant::now()),
                    None => Duration::ZERO,
                };
                if remaining.is_zero() {
                    break;
                }
                let (guard, timeout_res) = cvar
                    .wait_timeout(done, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                done = guard;
                if timeout_res.timed_out() {
                    break;
                }
            }
        }
    }

    BOOL(1)
}

/// RAII Win32 `SetConsoleCtrlHandler` registration that sets an `AtomicBool` on
/// Ctrl+C / Ctrl+Break / console close / logoff / shutdown and coordinates graceful
/// teardown completion before process exit on `Drop`.
pub struct CtrlCGuard {
    registered: bool,
    teardown_done: Arc<(Mutex<bool>, Condvar)>,
    previous: Option<CtrlCState>,
}

impl CtrlCGuard {
    pub fn install(flag: Arc<AtomicBool>) -> Self {
        Self::install_with_timeout(flag, DEFAULT_TEARDOWN_WAIT_TIMEOUT)
    }

    fn install_with_timeout(flag: Arc<AtomicBool>, wait_timeout: Duration) -> Self {
        let teardown_done = Arc::new((Mutex::new(false), Condvar::new()));
        let state = CtrlCState {
            cancel: flag,
            teardown_done: Arc::clone(&teardown_done),
            wait_timeout,
        };
        let previous = {
            let mut slot = active_state_slot()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            slot.replace(state)
        };
        let registered = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), true).is_ok() };
        Self {
            registered,
            teardown_done,
            previous,
        }
    }
}

impl Drop for CtrlCGuard {
    fn drop(&mut self) {
        // Signal any blocked CLOSE/LOGOFF/SHUTDOWN handler thread first so teardown
        // completes cleanly without deadlock.
        {
            let (lock, cvar) = &*self.teardown_done;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            *done = true;
            cvar.notify_all();
        }
        if self.registered {
            let _ = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), false) };
        }
        let mut slot = active_state_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = self.previous.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes tests that touch the process-global console ctrl handler slot.
    fn test_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    #[test]
    fn test_ctrlc_guard_install_and_handler_sets_flag() {
        let _guard = test_lock().lock().unwrap_or_else(|e| e.into_inner());
        let flag = Arc::new(AtomicBool::new(false));
        let ctrlc = CtrlCGuard::install_with_timeout(Arc::clone(&flag), Duration::from_millis(500));
        let handled = unsafe { console_ctrl_handler(CTRL_C_EVENT) };
        assert!(handled.as_bool());
        assert!(flag.load(Ordering::SeqCst));
        drop(ctrlc);
    }

    #[test]
    fn test_ctrlc_logoff_and_shutdown_wait_for_teardown_drop() {
        let _guard = test_lock().lock().unwrap_or_else(|e| e.into_inner());

        for event in [CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, CTRL_CLOSE_EVENT] {
            let flag = Arc::new(AtomicBool::new(false));
            let ctrlc =
                CtrlCGuard::install_with_timeout(Arc::clone(&flag), Duration::from_secs(2));

            let teardown_completed = Arc::new(AtomicBool::new(false));
            let teardown_clone = Arc::clone(&teardown_completed);

            let handler_thread = std::thread::spawn(move || {
                let handled = unsafe { console_ctrl_handler(event) };
                assert!(handled.as_bool());
                // Handler must not have returned before guard dropped (teardown finished)
                assert!(
                    teardown_clone.load(Ordering::SeqCst),
                    "ctrl event {} returned before teardown completed!",
                    event
                );
            });

            // Wait until the handler sets the cancel flag
            let wait_start = Instant::now();
            while !flag.load(Ordering::SeqCst) {
                assert!(
                    wait_start.elapsed() < Duration::from_secs(1),
                    "handler did not set cancel flag for event {}",
                    event
                );
                std::thread::sleep(Duration::from_millis(5));
            }

            // Simulate fan-restore teardown before dropping CtrlCGuard
            std::thread::sleep(Duration::from_millis(40));
            teardown_completed.store(true, Ordering::SeqCst);
            drop(ctrlc);

            handler_thread.join().unwrap();
        }
    }
}
