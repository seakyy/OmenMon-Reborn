use crate::args::ProgArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table;
use comfy_table::Cell;
use omenmon_core::hw::fan_program::FanProgramRunner;
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

pub fn execute_prog_command(ctx: &mut CliContext, args: &ProgArgs) -> CliResult<Value> {
    if args.args.is_empty() {
        return list_programs(ctx);
    }

    let first = args.args[0].trim();
    let lower = first.to_ascii_lowercase();

    if lower == "list" {
        return list_programs(ctx);
    }

    if let Some(path) = first
        .strip_prefix("import=")
        .or_else(|| first.strip_prefix("Import="))
        .or_else(|| first.strip_prefix("IMPORT="))
    {
        return import_program(ctx, path.trim());
    }

    if lower == "import" {
        let path = args.args.get(1).ok_or_else(|| {
            CliError::Usage("Usage: omenmon prog import <PATH_TO_PROFILE_XML>".into())
        })?;
        return import_program(ctx, path.trim());
    }

    if let Some(spec) = first
        .strip_prefix("export=")
        .or_else(|| first.strip_prefix("Export="))
        .or_else(|| first.strip_prefix("EXPORT="))
    {
        let (name, path) = split_export_spec(spec)?;
        return export_program(ctx, name, path);
    }

    if lower == "export" {
        let name = args.args.get(1).ok_or_else(|| {
            CliError::Usage("Usage: omenmon prog export <PROGRAM_NAME> <OUTPUT_XML>".into())
        })?;
        let path = args.args.get(2).ok_or_else(|| {
            CliError::Usage("Usage: omenmon prog export <PROGRAM_NAME> <OUTPUT_XML>".into())
        })?;
        return export_program(ctx, name.trim(), path.trim());
    }

    if lower == "activate" || lower == "run" || lower == "start" {
        let name = args.args.get(1).ok_or_else(|| {
            CliError::Usage("Usage: omenmon prog activate <PROGRAM_NAME>".into())
        })?;
        return activate_program(ctx, name.trim());
    }

    // Legacy `-Prog <Name>` activates the named program directly
    activate_program(ctx, first)
}

fn split_export_spec(spec: &str) -> CliResult<(&str, &str)> {
    // Support `<name>:<path>` while preserving Windows drive letters like `C:\...`
    if let Some(idx) = spec.find(':') {
        let name = spec[..idx].trim();
        let path = spec[idx + 1..].trim();
        if !name.is_empty() && !path.is_empty() {
            return Ok((name, path));
        }
    }
    Err(CliError::Usage(format!(
        "Invalid export specification '{}'. Expected 'export=<Name>:<Path>'",
        spec
    )))
}

fn list_programs(ctx: &mut CliContext) -> CliResult<Value> {
    let mut table = create_styled_table(&["Program", "Role", "Fan Mode", "GPU Power", "Curve Points"]);
    let mut list_json = Vec::new();

    for (name, prog) in &ctx.config.fan_programs {
        let role = if name.eq_ignore_ascii_case(&ctx.config.fan_program_default) {
            "Default (AC)"
        } else if name.eq_ignore_ascii_case(&ctx.config.fan_program_default_alt) {
            "Alternate (Battery)"
        } else {
            ""
        };
        let points_summary: Vec<String> = prog
            .levels
            .iter()
            .map(|l| format!("{}°C:{}/{}", l.temperature, l.cpu_level, l.gpu_level))
            .collect();

        table.add_row(vec![
            Cell::new(name),
            Cell::new(role),
            Cell::new(format!("{:?}", prog.fan_mode)),
            Cell::new(format!("{:?}", prog.gpu_power)),
            Cell::new(points_summary.join(", ")),
        ]);

        list_json.push(json!({
            "name": name,
            "is_default": name.eq_ignore_ascii_case(&ctx.config.fan_program_default),
            "is_alternate": name.eq_ignore_ascii_case(&ctx.config.fan_program_default_alt),
            "fan_mode": prog.fan_mode,
            "gpu_power": prog.gpu_power,
            "levels": prog.levels,
        }));
    }

    if !ctx.json {
        writeln!(ctx.out, "\n=== Fan Programs ===\n")?;
        writeln!(ctx.out, "{}", table)?;
    }

    Ok(json!({
        "default_program": ctx.config.fan_program_default,
        "alternate_program": ctx.config.fan_program_default_alt,
        "programs": list_json,
    }))
}

pub fn activate_program(ctx: &mut CliContext, name: &str) -> CliResult<Value> {
    let matched_name = ctx
        .config
        .fan_programs
        .keys()
        .find(|k| k.eq_ignore_ascii_case(name))
        .cloned()
        .ok_or_else(|| {
            CliError::Config(format!(
                "Fan program '{}' not found in configuration",
                name
            ))
        })?;

    let platform = ctx.build_platform();
    if platform.bios.is_none() && platform.ec.is_none() {
        return Err(CliError::Bios(
            "Cannot activate fan program: neither BIOS nor EC interface is available.".into(),
        ));
    }

    let mut runner = FanProgramRunner::new(ctx.config.clone(), ctx.clock.clone());
    let started = runner.run(&platform, &matched_name, false)?;
    if !started {
        return Err(CliError::Config(format!(
            "Fan program '{}' has no valid curve points and could not be activated",
            matched_name
        )));
    }

    let outcome = runner.update(&platform)?;
    let status_msg = runner
        .last_status()
        .map(|s| s.message.clone())
        .unwrap_or_else(|| format!("Fan program '{}' applied", matched_name));

    if !ctx.json {
        writeln!(
            ctx.out,
            "Activated fan program '{}' (CPU={}°C -> L{}, GPU={}°C -> L{}).",
            matched_name,
            outcome.effective_cpu_temp,
            outcome.cpu_level,
            outcome.effective_gpu_temp,
            outcome.gpu_level
        )?;
    }

    Ok(json!({
        "action": "activate",
        "program": matched_name,
        "applied": outcome.applied,
        "cpu_temp_c": outcome.effective_cpu_temp,
        "gpu_temp_c": outcome.effective_gpu_temp,
        "cpu_level": outcome.cpu_level,
        "gpu_level": outcome.gpu_level,
        "status": status_msg,
    }))
}

fn import_program(ctx: &mut CliContext, path_str: &str) -> CliResult<Value> {
    let path = Path::new(path_str);
    let imported_name = ctx.config.import_fan_program(path)?;
    ctx.save_config()?;

    if !ctx.json {
        writeln!(
            ctx.out,
            "Imported fan program '{}' from {}.",
            imported_name,
            path.display()
        )?;
    }

    Ok(json!({
        "action": "import",
        "program": imported_name,
        "source": path.display().to_string(),
    }))
}

fn export_program(ctx: &mut CliContext, name: &str, path_str: &str) -> CliResult<Value> {
    let path = Path::new(path_str);
    ctx.config.export_fan_program(name, path)?;

    if !ctx.json {
        writeln!(
            ctx.out,
            "Exported fan program '{}' to {}.",
            name,
            path.display()
        )?;
    }

    Ok(json!({
        "action": "export",
        "program": name,
        "destination": path.display().to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{
        InstantClock, MockBios, MockEc, MockTaskBackend, MockWmi, SharedBuffer,
    };
    use tempfile::TempDir;

    #[test]
    fn test_prog_list_contains_power_and_silent() {
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        );
        let val = execute_prog_command(&mut ctx, &ProgArgs::default()).unwrap();
        let text = out.as_string();
        assert!(text.contains("Power"));
        assert!(text.contains("Silent"));
        assert!(!val["programs"].as_array().unwrap().is_empty());
    }

    #[test]
    fn test_prog_export_import_and_activate() {
        let dir = TempDir::new().unwrap();
        let export_path = dir.path().join("Power.xml");
        let cfg_path = dir.path().join("OmenMon.xml");

        let mut regs = [0u8; 256];
        regs[0x57] = 65;
        regs[0xB7] = 60;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let wmi = MockWmi::new("8BCD", "SER");

        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios))
        .with_ec(Some(ec))
        .with_wmi(Some(wmi))
        .with_clock(InstantClock::new())
        .with_config_path(Some(cfg_path.clone()));

        // Export Power
        execute_prog_command(
            &mut ctx,
            &ProgArgs {
                args: vec![
                    "export".into(),
                    "Power".into(),
                    export_path.to_string_lossy().into_owned(),
                ],
            },
        )
        .unwrap();
        assert!(export_path.exists());

        // Import back (deduplicated to "Power (1)")
        let imported = execute_prog_command(
            &mut ctx,
            &ProgArgs {
                args: vec![format!("import={}", export_path.display())],
            },
        )
        .unwrap();
        assert_eq!(imported["program"], "Power (1)");
        assert!(cfg_path.exists());

        // Activate Power
        let activated = execute_prog_command(
            &mut ctx,
            &ProgArgs {
                args: vec!["Power".into()],
            },
        )
        .unwrap();
        assert_eq!(activated["program"], "Power");
    }
}
