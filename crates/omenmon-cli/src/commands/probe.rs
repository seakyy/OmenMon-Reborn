use crate::args::ProbeArgs;
use crate::commands::CliContext;
use crate::error::CliResult;
use omenmon_core::diag::{default_probe_filename, ProbeOptions, ProbeReport, REDACTED_SERIAL};
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;

pub fn format_probe_markdown(report: &ProbeReport) -> String {
    let core_md = report.to_markdown();
    let body = core_md
        .strip_prefix("# OmenMon-Reborn Hardware Probe")
        .unwrap_or(&core_md);

    let mut out = String::with_capacity(core_md.len() + 128);
    out.push_str("# Hardware Probe Report");
    out.push_str(body);

    // Ensure default serial redaction is explicitly surfaced even in sandboxed/headless
    // environments where live WMI `root\cimv2` is unavailable.
    if !report.options.include_serial && !out.contains(REDACTED_SERIAL) {
        out.push_str(&format!(
            "\n> **Serial Redaction:** `{}` (pass `--with-serial` / `-WithSerial` to include)\n",
            REDACTED_SERIAL
        ));
    }

    out
}

pub fn execute_probe_command(ctx: &mut CliContext, args: &ProbeArgs) -> CliResult<Value> {
    let opts = ProbeOptions {
        include_serial: args.with_serial,
        include_ec_diff: args.ec_diff,
        ec_diff_duration_ms: args.diff_ms,
    };

    let wmi = ctx.wmi();
    let bios = ctx.bios();
    let ec = ctx.ec();
    let platform = ctx.build_platform();

    let report = ProbeReport::build_with_env(
        bios.as_deref(),
        ec.as_deref(),
        wmi.as_deref(),
        Some(&platform),
        &ctx.config,
        opts,
        ctx.autocal_path.as_deref(),
        ctx.clock.as_ref(),
    );

    let json_val = serde_json::to_value(&report)?;
    let md = format_probe_markdown(&report);

    if let Some(ref save_arg) = args.save {
        let path = if save_arg.trim().is_empty() {
            PathBuf::from(default_probe_filename())
        } else {
            PathBuf::from(save_arg)
        };
        let payload = if ctx.json {
            serde_json::to_string_pretty(&report)?
        } else {
            md.clone()
        };
        omenmon_core::atomic_write_file(&path, payload.as_bytes())?;
        if ctx.json {
            writeln!(ctx.err, "Saved probe report to {}", path.display())?;
        } else {
            writeln!(ctx.out, "Saved probe report to {}\n", path.display())?;
        }
    }

    if !ctx.json {
        write!(ctx.out, "{}", md)?;
    }

    Ok(json_val)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{
        InstantClock, MockBios, MockEc, MockTaskBackend, MockWmi, SharedBuffer,
    };

    #[test]
    fn test_probe_redacts_serial_by_default_and_allows_with_serial() {
        let wmi = MockWmi::new("8BCD", "CND1234567");
        let bios = MockBios::new("8BCD");
        let ec = MockEc::new([0u8; 256]);
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_wmi(Some(wmi.clone()))
        .with_bios(Some(bios.clone()))
        .with_ec(Some(ec.clone()))
        .with_clock(InstantClock::new());

        let val = execute_probe_command(&mut ctx, &ProbeArgs::default()).unwrap();
        let md = out.as_string();
        assert!(md.contains("# Hardware Probe Report"));
        assert!(md.contains("[REDACTED]"));
        assert!(!md.contains("CND1234567"));
        assert_eq!(val["baseboard"]["serial_number"], "[REDACTED]");

        let out2 = SharedBuffer::new();
        let mut ctx2 = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out2.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_wmi(Some(wmi))
        .with_bios(Some(bios))
        .with_ec(Some(ec))
        .with_clock(InstantClock::new());

        let val2 = execute_probe_command(
            &mut ctx2,
            &ProbeArgs {
                with_serial: true,
                ..Default::default()
            },
        )
        .unwrap();
        let md2 = out2.as_string();
        assert!(md2.contains("CND1234567"));
        assert!(!md2.contains("[REDACTED]"));
        assert_eq!(val2["baseboard"]["serial_number"], "CND1234567");
    }

    #[test]
    fn test_probe_headless_without_wmi_still_reports_redaction_and_valid_json() {
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_clock(InstantClock::new());

        let val = execute_probe_command(&mut ctx, &ProbeArgs::default()).unwrap();
        let md = out.as_string();
        assert!(md.contains("# Hardware Probe Report"));
        assert!(md.contains("[REDACTED]"));
        assert!(val.is_object());
    }

    #[test]
    fn test_probe_save_uses_atomic_write_and_creates_parent_dirs() {
        let dir = tempfile::TempDir::new().unwrap();
        let save_path = dir.path().join("nested").join("dir").join("probe.md");
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_clock(InstantClock::new());

        execute_probe_command(
            &mut ctx,
            &ProbeArgs {
                save: Some(save_path.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(save_path.exists());
        let content = std::fs::read_to_string(&save_path).unwrap();
        assert!(content.contains("# Hardware Probe Report"));
        // Verify no leftover temp files remain alongside target
        let entries: Vec<_> = std::fs::read_dir(save_path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(entries.len(), 1);
    }
}
