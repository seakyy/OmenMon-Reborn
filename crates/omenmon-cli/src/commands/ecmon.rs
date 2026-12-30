use crate::args::EcmonArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::format_ec_grid_with_color;
use omenmon_core::hw::traits::Clock;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Enables `ENABLE_VIRTUAL_TERMINAL_PROCESSING` on the Windows stdout console handle
/// so ANSI cursor/clear sequences (`\x1B[2J\x1B[1;1H`) render cleanly on legacy conhost.
fn enable_stdout_vt_processing() {
    use windows::Win32::System::Console::{
        CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle,
        STD_OUTPUT_HANDLE, SetConsoleMode,
    };
    unsafe {
        if let Ok(handle) = GetStdHandle(STD_OUTPUT_HANDLE)
            && !handle.is_invalid()
        {
            let mut mode = CONSOLE_MODE(0);
            if GetConsoleMode(handle, &mut mode).is_ok()
                && (mode.0 & ENABLE_VIRTUAL_TERMINAL_PROCESSING.0) == 0
            {
                let _ = SetConsoleMode(
                    handle,
                    CONSOLE_MODE(mode.0 | ENABLE_VIRTUAL_TERMINAL_PROCESSING.0),
                );
            }
        }
    }
}

/// Upper bound on in-memory EC snapshots retained for `--save` and `--json` output
/// so long-running monitoring sessions cannot exhaust memory.
pub const MAX_ECMON_HISTORY: usize = 10_000;

/// Maximum sleep slice between Ctrl+C / shutdown cancellation checks.
const CTRL_C_SLEEP_SLICE: Duration = Duration::from_millis(50);

fn sleep_interruptible(
    clock: &dyn Clock,
    cancel: &AtomicBool,
    total: Duration,
    deadline: Option<Instant>,
) {
    let mut remaining = total;
    while !remaining.is_zero() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let mut slice = remaining.min(CTRL_C_SLEEP_SLICE);
        if let Some(end) = deadline {
            let now = clock.now();
            if now >= end {
                break;
            }
            let until_end = end.saturating_duration_since(now);
            if until_end.is_zero() {
                break;
            }
            slice = slice.min(until_end);
        }
        clock.sleep(slice);
        remaining = remaining.saturating_sub(slice);
    }
}

fn push_capped<T>(buf: &mut VecDeque<T>, item: T, cap: usize) -> bool {
    let mut truncated = false;
    if cap == 0 {
        return true;
    }
    if buf.len() >= cap {
        buf.pop_front();
        truncated = true;
    }
    buf.push_back(item);
    truncated
}

pub fn execute_ecmon_command(ctx: &mut CliContext, args: &EcmonArgs) -> CliResult<Value> {
    execute_ecmon_with_cap(ctx, args, MAX_ECMON_HISTORY)
}

fn execute_ecmon_with_cap(
    ctx: &mut CliContext,
    args: &EcmonArgs,
    history_cap: usize,
) -> CliResult<Value> {
    let interval_ms = args
        .interval
        .unwrap_or_else(|| u64::from(ctx.config.ec_mon_interval));
    if interval_ms == 0 {
        return Err(CliError::Usage(
            "EC monitor interval must be greater than 0 ms".into(),
        ));
    }
    if matches!(args.timeout, Some(0)) {
        return Err(CliError::Usage(
            "EC monitor timeout must be greater than 0 seconds".into(),
        ));
    }
    if let Some(secs) = args.timeout
        && ctx
            .clock
            .now()
            .checked_add(Duration::from_secs(secs))
            .is_none()
    {
        return Err(CliError::Usage(format!(
            "EC monitor timeout {} seconds overflows system clock",
            secs
        )));
    }

    let ec = ctx.ec().ok_or_else(|| {
        let detail = ctx
            .ec_init_error()
            .map(|e| format!(" ({})", e))
            .unwrap_or_default();
        CliError::Ec(format!(
            "Error opening Embedded Controller interface{}. Ensure PawnIO is installed and run with Administrator privileges.",
            detail
        ))
    })?;

    let save_path = args
        .save
        .as_deref()
        .or(args.file.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let (cancel, _ctrlc_guard) = ctx.install_cancel_handler();
    let start = ctx.clock.now();
    let deadline = match args.timeout {
        Some(secs) => Some(
            start
                .checked_add(Duration::from_secs(secs))
                .ok_or_else(|| {
                    CliError::Usage(format!(
                        "EC monitor timeout {} seconds overflows system clock",
                        secs
                    ))
                })?,
        ),
        None => None,
    };

    if !ctx.json {
        enable_stdout_vt_processing();
        writeln!(
            ctx.out,
            "Starting live Embedded Controller monitor (interval: {} ms). Press Ctrl+C to exit.\n",
            interval_ms
        )?;
    }

    let mut first_dump: Option<[u8; 256]> = None;
    let mut previous_dump: Option<[u8; 256]> = None;
    let mut history: VecDeque<[u8; 256]> = VecDeque::new();
    let mut history_truncated = false;
    let mut changed_ever = [false; 256];
    let mut samples: VecDeque<Value> = VecDeque::new();
    let mut samples_truncated = false;
    let mut iteration: u64 = 0;

    let stop_reason = loop {
        if cancel.load(Ordering::SeqCst) {
            break "cancelled";
        }
        if let Some(limit) = args.count
            && iteration >= limit
        {
            break "count";
        }
        if let Some(end) = deadline
            && iteration > 0
            && ctx.clock.now() >= end
        {
            break "timeout";
        }

        iteration += 1;

        match ec.dump() {
            Ok(current_dump) => {
                if let Some(first) = first_dump {
                    for idx in 0..256 {
                        if current_dump[idx] != first[idx] {
                            changed_ever[idx] = true;
                        }
                    }
                } else {
                    first_dump = Some(current_dump);
                }

                if save_path.is_some() && push_capped(&mut history, current_dump, history_cap) {
                    history_truncated = true;
                }

                let mut changed = Vec::new();
                if let Some(prev) = previous_dump {
                    for idx in 0..256 {
                        if prev[idx] != current_dump[idx] {
                            changed.push(json!({
                                "register": idx,
                                "register_hex": format!("0x{:02X}", idx),
                                "before": prev[idx],
                                "after": current_dump[idx],
                            }));
                        }
                    }
                }

                if ctx.json {
                    // Always collect bounded structured samples so stdout emits ONE clean valid
                    // JSON document (never mixing streaming NDJSON with the final JSON summary).
                    let sample = json!({
                        "iteration": iteration,
                        "changed": changed,
                        "dump": current_dump.to_vec(),
                    });
                    if push_capped(&mut samples, sample, history_cap) {
                        samples_truncated = true;
                    }
                } else {
                    write!(ctx.out, "\x1B[2J\x1B[1;1H")?;
                    writeln!(
                        ctx.out,
                        "=== Embedded Controller Live Monitor === (Updated every {} ms)\n",
                        interval_ms
                    )?;
                    writeln!(
                        ctx.out,
                        "{}",
                        format_ec_grid_with_color(&current_dump, previous_dump.as_ref(), ctx.color)
                    )?;
                    let _ = ctx.out.flush();
                }

                previous_dump = Some(current_dump);
            }
            Err(e) => {
                if args.count.is_some() || args.timeout.is_some() {
                    return Err(CliError::from(e));
                }
                writeln!(ctx.err, "Error reading EC: {}", e)?;
            }
        }

        if cancel.load(Ordering::SeqCst) {
            break "cancelled";
        }
        if let Some(limit) = args.count
            && iteration >= limit
        {
            break "count";
        }
        if let Some(end) = deadline {
            if ctx.clock.now() >= end {
                break "timeout";
            }
            sleep_interruptible(
                ctx.clock.as_ref(),
                cancel.as_ref(),
                Duration::from_millis(interval_ms),
                Some(end),
            );
            if cancel.load(Ordering::SeqCst) {
                break "cancelled";
            }
            if ctx.clock.now() >= end {
                break "timeout";
            }
        } else {
            sleep_interruptible(
                ctx.clock.as_ref(),
                cancel.as_ref(),
                Duration::from_millis(interval_ms),
                None,
            );
        }
    };

    let saved_report = if let Some(ref path_str) = save_path {
        let contiguous = history.make_contiguous();
        let report_text = format_ecmon_report(contiguous, &changed_ever);
        save_ecmon_report(Path::new(path_str), &report_text)?;
        if !ctx.json {
            writeln!(ctx.out, "\nSaved EC monitor report to {}", path_str)?;
        }
        Some(path_str.clone())
    } else {
        None
    };

    Ok(json!({
        "interval_ms": interval_ms,
        "iterations": iteration,
        "stop_reason": stop_reason,
        "saved_report": saved_report,
        "history_truncated": history_truncated,
        "samples_truncated": samples_truncated,
        "samples": Vec::from(samples),
    }))
}

/// Formats changed-register history matching C# `CliOpEc.cs::SaveEcReport`.
pub fn format_ecmon_report(history: &[[u8; 256]], changed_ever: &[bool; 256]) -> String {
    let changed_regs: Vec<usize> = (0..256).filter(|&r| changed_ever[r]).collect();
    let mut out = String::new();

    if changed_regs.is_empty() {
        out.push_str("#\\Reg\n");
        out.push_str("# No EC registers changed during monitoring.\n");
        return out;
    }

    out.push_str("#\\Reg  ");
    for (idx, &reg) in changed_regs.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let _ = write!(out, "{:02x}", reg);
    }
    out.push('\n');

    for (row_idx, snap) in history.iter().enumerate() {
        let _ = write!(out, "{:05}  ", row_idx);
        for (idx, &reg) in changed_regs.iter().enumerate() {
            if idx > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{:02x}", snap[reg]);
        }
        out.push('\n');
    }

    out
}

fn save_ecmon_report(path: &Path, content: &str) -> CliResult<()> {
    omenmon_core::atomic_write_file(path, content.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{InstantClock, MockEc, MockTaskBackend, SharedBuffer};
    use omenmon_core::error::EcResult;
    use omenmon_core::hw::ec_trace::EcTraceEntry;
    use omenmon_core::hw::traits::EcIo;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    struct SteppingCancelEc {
        step: AtomicUsize,
        cancel_after: Option<usize>,
        cancel_flag: Option<Arc<AtomicBool>>,
    }

    impl EcIo for SteppingCancelEc {
        fn read_byte(&self, _reg: u8) -> EcResult<u8> {
            Ok(0)
        }
        fn read_word(&self, _reg: u8) -> EcResult<u16> {
            Ok(0)
        }
        fn write_byte(&self, _reg: u8, _val: u8) -> EcResult<()> {
            Ok(())
        }
        fn write_word(&self, _reg: u8, _val: u16) -> EcResult<()> {
            Ok(())
        }
        fn dump(&self) -> EcResult<[u8; 256]> {
            let n = self.step.fetch_add(1, Ordering::SeqCst);
            let mut d = [0u8; 256];
            d[0x57] = 50u8.saturating_add(n as u8);
            d[0xB0] = (n as u8).wrapping_mul(10);
            if let (Some(limit), Some(flag)) = (self.cancel_after, self.cancel_flag.as_ref())
                && n + 1 >= limit
            {
                flag.store(true, Ordering::SeqCst);
            }
            Ok(d)
        }
        fn trace_snapshot(&self) -> Vec<EcTraceEntry> {
            Vec::new()
        }
        fn is_in_resume_grace(&self) -> bool {
            false
        }
        fn notify_resume(&self, _secs: u64) {}
        fn lock_timeout_count(&self) -> u64 {
            0
        }
    }

    #[test]
    fn test_ecmon_bounded_iterations_and_json() {
        let mut regs = [0u8; 256];
        regs[0x57] = 55;
        let ec = MockEc::new(regs);
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec))
        .with_clock(InstantClock::new())
        .with_json(true);

        let val = execute_ecmon_command(
            &mut ctx,
            &EcmonArgs {
                interval: Some(250),
                count: Some(2),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(
            out.as_string().is_empty(),
            "JSON mode must not emit raw NDJSON lines directly to stdout"
        );
        assert_eq!(val["iterations"], 2);
        assert_eq!(val["interval_ms"], 250);
        assert_eq!(val["samples"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn test_ecmon_uses_config_default_interval_and_rejects_zero() {
        let ec = MockEc::new([0u8; 256]);
        let cfg = omenmon_core::config::AppConfig {
            ec_mon_interval: 750,
            ..Default::default()
        };

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec.clone()))
        .with_config(cfg)
        .with_clock(InstantClock::new())
        .with_json(true);

        let val = execute_ecmon_command(
            &mut ctx,
            &EcmonArgs {
                interval: None,
                count: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(val["interval_ms"], 750);

        // Zero interval (explicit or from config) rejected
        let err = execute_ecmon_command(
            &mut ctx,
            &EcmonArgs {
                interval: Some(0),
                count: Some(1),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn test_ecmon_u64_max_timeout_returns_usage_error_without_panic() {
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(MockEc::new([0u8; 256])))
        .with_clock(InstantClock::new());

        let err = execute_ecmon_command(
            &mut ctx,
            &EcmonArgs {
                interval: Some(100),
                timeout: Some(u64::MAX),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("overflows"), "err={}", err);
    }

    #[test]
    fn test_ecmon_sleep_is_interruptible_in_50ms_slices() {
        struct RecordingCancelClock {
            now: Mutex<Instant>,
            sleeps: Mutex<Vec<Duration>>,
            cancel: Arc<AtomicBool>,
        }
        impl Clock for RecordingCancelClock {
            fn now(&self) -> Instant {
                *self.now.lock().unwrap()
            }
            fn sleep(&self, dur: Duration) {
                *self.now.lock().unwrap() += dur;
                let mut log = self.sleeps.lock().unwrap();
                log.push(dur);
                if log.len() >= 2 {
                    self.cancel.store(true, Ordering::SeqCst);
                }
            }
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let clock = Arc::new(RecordingCancelClock {
            now: Mutex::new(Instant::now()),
            sleeps: Mutex::new(Vec::new()),
            cancel: Arc::clone(&cancel),
        });
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(MockEc::new([0u8; 256])))
        .with_cancel_flag(cancel)
        .with_clock(clock.clone())
        .with_json(true);

        // 5000ms interval cancelled on the 2nd 50ms slice -> exits after only 100ms, never sleeps 5000ms!
        let val = execute_ecmon_command(
            &mut ctx,
            &EcmonArgs {
                interval: Some(5000),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(val["stop_reason"], "cancelled");
        assert_eq!(val["iterations"], 1);
        let sleeps = clock.sleeps.lock().unwrap().clone();
        assert_eq!(sleeps.len(), 2);
        assert!(sleeps.iter().all(|d| *d <= CTRL_C_SLEEP_SLICE));
    }

    #[test]
    fn test_ecmon_history_and_samples_capped_at_max_ecmon_history() {
        assert_eq!(MAX_ECMON_HISTORY, 10_000);
        let dir = TempDir::new().unwrap();
        let report_path = dir.path().join("nested").join("capped.txt");

        let ec = Arc::new(SteppingCancelEc {
            step: AtomicUsize::new(0),
            cancel_after: None,
            cancel_flag: None,
        });
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec))
        .with_clock(InstantClock::new())
        .with_json(true);

        let val = execute_ecmon_with_cap(
            &mut ctx,
            &EcmonArgs {
                interval: Some(10),
                count: Some(8),
                save: Some(report_path.to_string_lossy().into_owned()),
                ..Default::default()
            },
            3,
        )
        .unwrap();

        assert_eq!(val["iterations"], 8);
        assert_eq!(val["history_truncated"], true);
        assert_eq!(val["samples_truncated"], true);
        assert_eq!(val["samples"].as_array().unwrap().len(), 3);
        assert!(report_path.exists());
        let saved = std::fs::read_to_string(&report_path).unwrap();
        // Header + 3 capped snapshot rows
        assert_eq!(saved.lines().count(), 4, "saved:\n{}", saved);
    }

    #[test]
    fn test_ecmon_timeout_and_ctrlc_report_file_save() {
        let dir = TempDir::new().unwrap();
        let report_path = dir.path().join("ecmon_dump.txt");

        // 1. Timeout stops cleanly after 3 seconds with 1000ms interval
        let ec_timeout = Arc::new(SteppingCancelEc {
            step: AtomicUsize::new(0),
            cancel_after: None,
            cancel_flag: None,
        });
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec_timeout))
        .with_clock(InstantClock::new())
        .with_json(true);

        let val = execute_ecmon_command(
            &mut ctx,
            &EcmonArgs {
                interval: Some(1000),
                timeout: Some(3),
                file: Some(report_path.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(val["stop_reason"], "timeout");
        assert!(val["iterations"].as_u64().unwrap() >= 3);
        assert!(report_path.exists());
        let saved = std::fs::read_to_string(&report_path).unwrap();
        assert!(saved.contains("#\\Reg  57 b0"));
        assert!(saved.contains("00000  32 00"));
        assert!(saved.contains("00001  33 0a"));

        // 2. Ctrl+C cancel flag exits cleanly and flushes report file
        let report_path_2 = dir.path().join("ecmon_ctrlc.txt");
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let ec_ctrlc = Arc::new(SteppingCancelEc {
            step: AtomicUsize::new(0),
            cancel_after: Some(2),
            cancel_flag: Some(Arc::clone(&cancel_flag)),
        });
        let mut ctx2 = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec_ctrlc))
        .with_cancel_flag(cancel_flag)
        .with_clock(InstantClock::new())
        .with_json(true);

        let val2 = execute_ecmon_command(
            &mut ctx2,
            &EcmonArgs {
                interval: Some(500),
                save: Some(report_path_2.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(val2["stop_reason"], "cancelled");
        assert_eq!(val2["iterations"], 2);
        assert!(report_path_2.exists());
    }
}
