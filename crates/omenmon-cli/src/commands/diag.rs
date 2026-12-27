use crate::args::DiagArgs;
use crate::commands::CliContext;
use crate::error::CliResult;
use omenmon_core::diag::{
    DiagEnvOptions, DiagReport, ProbeOptions, REDACTED_SERIAL, default_diag_filename,
};
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;

pub fn format_diag_markdown(report: &DiagReport) -> String {
    let core_md = report.to_markdown();
    let body = core_md
        .strip_prefix("# OmenMon-Reborn Diagnostic Report")
        .unwrap_or(&core_md);

    // Preserve both `# OmenMon Diagnostic Bundle` and `# Hardware Probe Report` headings
    // for downstream scripts & E2E parity gates while keeping full core diagnostic detail.
    let body_with_probe_heading = body.replacen(
        "\n---\n\n## WMI Baseboard",
        "\n---\n\n# Hardware Probe Report\n\n## WMI Baseboard",
        1,
    );

    let mut out = String::with_capacity(body_with_probe_heading.len() + 128);
    out.push_str("# OmenMon Diagnostic Bundle");
    out.push_str(&body_with_probe_heading);
    if !out.contains("# Hardware Probe Report") {
        out.push_str("\n# Hardware Probe Report\n");
    }
    if !report.probe.options.include_serial && !out.contains(REDACTED_SERIAL) {
        out.push_str(&format!(
            "\n> **Serial Redaction:** `{}` (pass `--with-serial` / `-WithSerial` to include)\n",
            REDACTED_SERIAL
        ));
    }

    out
}

pub fn execute_diag_command(ctx: &mut CliContext, args: &DiagArgs) -> CliResult<Value> {
    let opts = ProbeOptions {
        include_serial: args.with_serial,
        include_ec_diff: args.ec_diff,
        ec_diff_duration_ms: args.diff_ms,
    };

    let wmi = ctx.wmi();
    let bios = ctx.bios();
    let ec = ctx.ec();
    let platform = ctx.build_platform();

    let env_opts = if ctx.live_host_diag {
        let mut live = DiagEnvOptions::from_live_host_with_ec(ec.as_deref());
        if ctx.autocal_path.is_some() {
            live.autocal_path = ctx.autocal_path.clone();
        }
        live
    } else {
        DiagEnvOptions {
            autocal_path: ctx.autocal_path.clone(),
            ..Default::default()
        }
    };

    let report = DiagReport::build_with_env(
        bios.as_deref(),
        ec.as_deref(),
        wmi.as_deref(),
        Some(&platform),
        &ctx.config,
        opts,
        env_opts,
        ctx.clock.as_ref(),
    );

    let json_val = serde_json::to_value(&report)?;
    let md = format_diag_markdown(&report);

    if let Some(ref save_arg) = args.save {
        let path = if save_arg.trim().is_empty() {
            PathBuf::from(default_diag_filename())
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
            writeln!(ctx.err, "Saved diagnostic bundle to {}", path.display())?;
        } else {
            writeln!(ctx.out, "Saved diagnostic bundle to {}\n", path.display())?;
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
    use tempfile::TempDir;

    #[test]
    fn test_diag_markdown_contains_bundle_and_probe_headings_and_saves_file() {
        let dir = TempDir::new().unwrap();
        let save_path = dir.path().join(default_diag_filename());
        assert!(
            save_path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("OmenMon-Diag-")
        );

        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_wmi(Some(MockWmi::new("8BCD", "SECRET999")))
        .with_bios(Some(MockBios::new("8BCD")))
        .with_ec(Some(MockEc::new([0u8; 256])))
        .with_clock(InstantClock::new());

        let val = execute_diag_command(
            &mut ctx,
            &DiagArgs {
                save: Some(save_path.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap();

        let md = out.as_string();
        assert!(md.contains("# OmenMon Diagnostic Bundle"));
        assert!(md.contains("# Hardware Probe Report"));
        assert!(md.contains("[REDACTED]"));
        assert!(!md.contains("SECRET999"));
        assert!(save_path.exists());
        let saved = std::fs::read_to_string(&save_path).unwrap();
        assert!(saved.contains("# OmenMon Diagnostic Bundle"));
        assert!(val["probe"].is_object());
    }

    #[test]
    fn test_diag_save_creates_nested_parent_dirs_atomically() {
        let dir = TempDir::new().unwrap();
        let save_path = dir.path().join("sub").join("bundle").join("diag.json");
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_clock(InstantClock::new())
        .with_json(true);

        execute_diag_command(
            &mut ctx,
            &DiagArgs {
                save: Some(save_path.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(save_path.exists());
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&save_path).unwrap()).unwrap();
        assert!(saved["probe"].is_object());
        let entries: Vec<_> = std::fs::read_dir(save_path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(entries.len(), 1);
    }
}
