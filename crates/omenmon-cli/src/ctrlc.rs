use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::BOOL;
use windows::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT,
};

fn active_flag_slot() -> &'static Mutex<Option<Arc<AtomicBool>>> {
    static SLOT: OnceLock<Mutex<Option<Arc<AtomicBool>>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    if matches!(ctrl_type, CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT) {
        if let Ok(guard) = active_flag_slot().lock()
            && let Some(ref flag) = *guard
        {
            flag.store(true, Ordering::SeqCst);
        }
        BOOL(1)
    } else {
        BOOL(0)
    }
}

/// RAII Win32 `SetConsoleCtrlHandler` registration that sets an `AtomicBool` on
/// Ctrl+C / Ctrl+Break / console close and cleanly unregisters on `Drop`.
pub struct CtrlCGuard {
    registered: bool,
    previous: Option<Arc<AtomicBool>>,
}

impl CtrlCGuard {
    pub fn install(flag: Arc<AtomicBool>) -> Self {
        let previous = {
            let mut slot = active_flag_slot()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            slot.replace(flag)
        };
        let registered = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), true).is_ok() };
        Self {
            registered,
            previous,
        }
    }
}

impl Drop for CtrlCGuard {
    fn drop(&mut self) {
        if self.registered {
            let _ = unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), false) };
        }
        let mut slot = active_flag_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = self.previous.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ctrlc_guard_install_and_handler_sets_flag() {
        let flag = Arc::new(AtomicBool::new(false));
        let guard = CtrlCGuard::install(Arc::clone(&flag));
        let handled = unsafe { console_ctrl_handler(CTRL_C_EVENT) };
        assert!(handled.as_bool());
        assert!(flag.load(Ordering::SeqCst));
        drop(guard);
    }
}
