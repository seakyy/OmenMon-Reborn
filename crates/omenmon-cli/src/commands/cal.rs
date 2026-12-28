use crate::args::CalArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use omenmon_core::hw::autocal::{AUTOCAL_FILENAME, AutoCalStore};
use omenmon_core::hw::ec_diff_scanner::{
    EcDiffScanner, PersistOutcome, SweepConfig, format_markdown_report, persist_to_autocal,
};
use omenmon_core::hw::fan_curve::LEVEL_MAX_DEFAULT;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

pub fn execute_cal_command(ctx: &mut CliContext, args: &CalArgs) -> CliResult<Value> {
    let ec = ctx.ec().ok_or_else(|| {
        let detail = ctx
            .ec_init_error()
            .map(|e| format!(" ({})", e))
            .unwrap_or_default();
        CliError::Ec(format!(
            "Embedded Controller unavailable{}. Ensure PawnIO is installed and run as Administrator.",
            detail
        ))
    })?;
    let bios = ctx.bios().ok_or_else(|| {
        let detail = ctx
            .bios_init_error()
            .map(|e| format!(" ({})", e))
            .unwrap_or_default();
        CliError::Bios(format!(
            "BIOS WMI interface unavailable{}. Running as Administrator is required for auto-calibration.",
            detail
        ))
    })?;

    let platform = ctx.build_platform();
    let mut sweep_cfg = SweepConfig {
        configured_max_level: ctx.config.fan_level_max.min(LEVEL_MAX_DEFAULT as u16) as u8,
        fan_level_use_ec: ctx.config.fan_level_use_ec,
        fan_rpm_sources: Some(platform.fan_rpm_sources),
        ..Default::default()
    };
    if let Some(ms) = args.settle_ms {
        sweep_cfg.settle_duration = Duration::from_millis(ms);
        if ms > 0 {
            sweep_cfg.tick_interval = Duration::from_millis(ms.min(1000));
        }
    }

    let scanner =
        EcDiffScanner::new(ec, bios, ctx.clock.clone(), &platform.preset).with_config(sweep_cfg);

    // Wire Ctrl+C console handler -> AtomicBool cancel token so mid-sweep interrupts
    // cleanly run EcDiffScanner's RAII FanStateGuard teardown and restore fan state.
    let (cancel, _ctrlc_guard) = ctx.install_cancel_handler();

    let mut progress_cb = |phase: &str, detail: &str, pct: u8| {
        let _ = writeln!(ctx.err, "[cal {:>3}%] ({}) {}", pct, phase, detail);
    };

    let mut outcome = scanner.run_sweep(Some(cancel.as_ref()), Some(&mut progress_cb))?;

    let mut persisted_path: Option<String> = None;
    let mut persist_status = "skipped".to_string();

    if !args.no_save {
        let target_path = resolve_autocal_save_path(ctx, args);
        match persist_to_autocal(
            &outcome.scan,
            &outcome.product_id,
            &ctx.config.models,
            &target_path,
        ) {
            Ok(PersistOutcome::Saved(_)) => {
                persisted_path = Some(target_path.display().to_string());
                persist_status = "saved".to_string();
            }
            Ok(PersistOutcome::NoPlausibleCandidates) => {
                persist_status = "no_plausible_candidates".to_string();
            }
            Ok(PersistOutcome::RejectedMirrorCollision(note)) => {
                outcome.override_rejected_note = Some(note);
                persist_status = "rejected_mirror_collision".to_string();
            }
            Err(e) => {
                outcome.sidecar_error = Some(e.to_string());
                persist_status = "error".to_string();
            }
        }
        outcome.markdown = format_markdown_report(&outcome);
    }

    if !ctx.json {
        write!(ctx.out, "{}", outcome.markdown)?;
        if let Some(ref saved) = persisted_path {
            writeln!(ctx.out, "\nSaved auto-calibration sidecar to {}", saved)?;
        }
    }

    Ok(json!({
        "product_id": outcome.product_id,
        "bios_born_date": outcome.bios_born_date,
        "scan": outcome.scan,
        "live_speeds": outcome.live_speeds,
        "plateau_reached": outcome.plateau_reached,
        "plateau_step_percent": outcome.plateau_step_percent,
        "plateau_note": outcome.plateau_note,
        "max_step_skipped_for_freeze": outcome.max_step_skipped_for_freeze,
        "top_step_no_gain_note": outcome.top_step_no_gain_note,
        "persist_status": persist_status,
        "persisted_path": persisted_path,
        "sidecar_error": outcome.sidecar_error,
        "override_rejected_note": outcome.override_rejected_note,
    }))
}

fn resolve_autocal_save_path(ctx: &CliContext, args: &CalArgs) -> PathBuf {
    if let Some(ref custom) = args.save
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    if let Some(ref injected) = ctx.autocal_path {
        return injected.clone();
    }
    AutoCalStore::default_sidecar_path().unwrap_or_else(|| PathBuf::from(AUTOCAL_FILENAME))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{InstantClock, MockBios, MockTaskBackend, MockWmi, SharedBuffer};
    use omenmon_core::error::EcResult;
    use omenmon_core::hw::ec_trace::EcTraceEntry;
    use omenmon_core::hw::traits::EcIo;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    /// Synthetic EC whose LE16 tachometer registers 0x70 / 0x72 track fan rate register 0x2C.
    struct SynthCalEc {
        regs: Mutex<[u8; 256]>,
        cancel_on_rate_write: Option<Arc<AtomicBool>>,
    }

    impl SynthCalEc {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new([0u8; 256]),
                cancel_on_rate_write: None,
            })
        }

        fn with_cancel_trigger(flag: Arc<AtomicBool>) -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new([0u8; 256]),
                cancel_on_rate_write: Some(flag),
            })
        }
    }

    impl EcIo for SynthCalEc {
        fn read_byte(&self, reg: u8) -> EcResult<u8> {
            Ok(self.regs.lock().unwrap()[reg as usize])
        }
        fn read_word(&self, reg: u8) -> EcResult<u16> {
            let g = self.regs.lock().unwrap();
            Ok((g[reg as usize] as u16) | ((g[reg.wrapping_add(1) as usize] as u16) << 8))
        }
        fn write_byte(&self, reg: u8, val: u8) -> EcResult<()> {
            let mut g = self.regs.lock().unwrap();
            g[reg as usize] = val;
            if reg == 0x2C || reg == 0x3A {
                if let Some(ref flag) = self.cancel_on_rate_write
                    && val > 0
                {
                    flag.store(true, Ordering::SeqCst);
                }
                let rpm_cpu: u16 = 1200 + (val as u16) * 40;
                let rpm_gpu: u16 = 1100 + (val as u16) * 38;
                g[0x70] = (rpm_cpu & 0xFF) as u8;
                g[0x71] = (rpm_cpu >> 8) as u8;
                g[0x72] = (rpm_gpu & 0xFF) as u8;
                g[0x73] = (rpm_gpu >> 8) as u8;
            }
            Ok(())
        }
        fn write_word(&self, reg: u8, val: u16) -> EcResult<()> {
            self.write_byte(reg, (val & 0xFF) as u8)?;
            self.write_byte(reg.wrapping_add(1), ((val >> 8) & 0xFF) as u8)
        }
        fn dump(&self) -> EcResult<[u8; 256]> {
            Ok(*self.regs.lock().unwrap())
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
    fn test_cal_freeze_safe_sweep_saves_autocal_xml_and_json() {
        let dir = TempDir::new().unwrap();
        let save_path = dir.path().join(AUTOCAL_FILENAME);
        let ec = SynthCalEc::new();
        let bios = MockBios::new("8D3F"); // freeze board: 100% step must be skipped to 95%
        let wmi = MockWmi::new("8D3F", "SER");

        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec))
        .with_bios(Some(bios))
        .with_wmi(Some(wmi))
        .with_clock(InstantClock::new())
        .with_autocal_path(Some(save_path.clone()));

        let val = execute_cal_command(
            &mut ctx,
            &CalArgs {
                save: None,
                no_save: false,
                settle_ms: Some(0),
            },
        )
        .unwrap();

        assert_eq!(val["max_step_skipped_for_freeze"], true);
        assert_eq!(val["persist_status"], "saved");
        assert!(save_path.exists());
        assert!(
            out.as_string()
                .contains("# OmenMon Auto-Calibration Report")
        );
    }

    #[test]
    fn test_cal_ctrlc_cancellation_restores_fan_state_and_skips_save() {
        let dir = TempDir::new().unwrap();
        let save_path = dir.path().join(AUTOCAL_FILENAME);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let ec = SynthCalEc::with_cancel_trigger(Arc::clone(&cancel_flag));
        let bios = MockBios::new("8BCD");
        let wmi = MockWmi::new("8BCD", "SER");

        // Prior state: auto mode (manual_reg == 0x00)
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x00);

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec.clone()))
        .with_bios(Some(bios.clone()))
        .with_wmi(Some(wmi))
        .with_cancel_flag(cancel_flag)
        .with_clock(InstantClock::new())
        .with_autocal_path(Some(save_path.clone()));

        let err = execute_cal_command(
            &mut ctx,
            &CalArgs {
                save: None,
                no_save: false,
                settle_ms: Some(1000),
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.to_string().to_ascii_lowercase().contains("cancel"),
            "err={}",
            err
        );
        // RAII FanStateGuard restored manual mode OFF and released BIOS fan levels to 0xFF
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x00);
        assert_eq!(*bios.fan_levels.lock().unwrap(), (0xFF, 0xFF));
        assert!(!save_path.exists());
    }
}
