use crate::args::ProgArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table;
use comfy_table::Cell;
use omenmon_core::config::AppConfig;
use omenmon_core::hw::fan_program::FanProgramRunner;
use omenmon_core::hw::platform::Platform;
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Resolves a configured fan program name case-insensitively, falling back to
/// C# `_` -> ` ` substitution (e.g. `My_Custom_Curve` -> `My Custom Curve`).
pub fn resolve_program_name(cfg: &AppConfig, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(exact) = cfg
        .fan_programs
        .keys()
        .find(|k| k.eq_ignore_ascii_case(trimmed))
    {
        return Some(exact.clone());
    }
    let spaced = trimmed.replace('_', " ");
    cfg.fan_programs
        .keys()
        .find(|k| k.eq_ignore_ascii_case(&spaced))
        .cloned()
}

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
            CliError::Usage("Usage: omenmon prog activate <PROGRAM_NAME> [--once]".into())
        })?;
        return if args.once {
            activate_program(ctx, name.trim())
        } else {
            run_program_continuous(ctx, name.trim())
        };
    }

    // Legacy `-Prog <Name>`: runs continuously until Ctrl+C (with clean fan-restore),
    // or applies a single tick when `--once` is passed.
    if args.once {
        activate_program(ctx, first)
    } else {
        run_program_continuous(ctx, first)
    }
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

/// Applies a single tick of the named fan program (`--once` or headless `-Run Prog`).
pub fn activate_program(ctx: &mut CliContext, name: &str) -> CliResult<Value> {
    let matched_name = resolve_program_name(&ctx.config, name).ok_or_else(|| {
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

/// RAII guard guaranteeing `runner.terminate(platform)` runs on exit, Ctrl+C, or error
/// so fans are never left latched in manual control.
struct ProgramTerminateGuard<'a> {
    runner: FanProgramRunner,
    platform: &'a Platform,
    terminated: bool,
}

impl<'a> ProgramTerminateGuard<'a> {
    fn terminate_now(&mut self) -> CliResult<bool> {
        self.terminated = true;
        Ok(self.runner.terminate(self.platform)?)
    }
}

impl Drop for ProgramTerminateGuard<'_> {
    fn drop(&mut self) {
        if !self.terminated {
            let _ = self.runner.terminate(self.platform);
        }
    }
}

/// Runs a fan program continuously (matching C# `CliOpProg.cs::ProgRun`), updating every
/// `<UpdateProgramInterval>` seconds and cleanly restoring hardware defaults on Ctrl+C.
pub fn run_program_continuous(ctx: &mut CliContext, name: &str) -> CliResult<Value> {
    let matched_name = resolve_program_name(&ctx.config, name).ok_or_else(|| {
        CliError::Config(format!(
            "Fan program '{}' not found in configuration",
            name
        ))
    })?;

    let platform = ctx.build_platform();
    if platform.bios.is_none() && platform.ec.is_none() {
        return Err(CliError::Bios(
            "Cannot run fan program: neither BIOS nor EC interface is available.".into(),
        ));
    }

    let interval_secs = u64::from(ctx.config.update_program_interval).max(1);
    let (cancel, _ctrlc_guard) = ctx.install_cancel_handler();

    let mut guard = ProgramTerminateGuard {
        runner: FanProgramRunner::new(ctx.config.clone(), ctx.clock.clone()),
        platform: &platform,
        terminated: false,
    };

    let started = guard.runner.run(&platform, &matched_name, false)?;
    if !started {
        return Err(CliError::Config(format!(
            "Fan program '{}' has no valid curve points and could not be started",
            matched_name
        )));
    }

    let mut last_outcome = guard.runner.update(&platform)?;
    let mut updates: u64 = 1;

    if !ctx.json {
        writeln!(
            ctx.out,
            "Running fan program '{}' (interval: {} s). Press Ctrl+C to stop and restore fan control.",
            matched_name, interval_secs
        )?;
        writeln!(
            ctx.out,
            "  [tick {}] CPU={}°C -> L{}, GPU={}°C -> L{}",
            updates,
            last_outcome.effective_cpu_temp,
            last_outcome.cpu_level,
            last_outcome.effective_gpu_temp,
            last_outcome.gpu_level
        )?;
        let _ = ctx.out.flush();
    }

    while !cancel.load(Ordering::SeqCst) {
        for _ in 0..interval_secs {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            ctx.clock.sleep(Duration::from_secs(1));
        }
        if cancel.load(Ordering::SeqCst) {
            break;
        }

        last_outcome = guard.runner.update(&platform)?;
        updates += 1;
        if !ctx.json {
            writeln!(
                ctx.out,
                "  [tick {}] CPU={}°C -> L{}, GPU={}°C -> L{}",
                updates,
                last_outcome.effective_cpu_temp,
                last_outcome.cpu_level,
                last_outcome.effective_gpu_temp,
                last_outcome.gpu_level
            )?;
            let _ = ctx.out.flush();
        }
    }

    let restored = guard.terminate_now()?;
    let status_msg = guard
        .runner
        .last_status()
        .map(|s| s.message.clone())
        .unwrap_or_else(|| format!("Fan program '{}' terminated and restored", matched_name));

    if !ctx.json {
        writeln!(
            ctx.out,
            "Stopped fan program '{}' after {} update(s); hardware defaults restored.",
            matched_name, updates
        )?;
    }

    Ok(json!({
        "action": "run",
        "program": matched_name,
        "updates": updates,
        "restored": restored,
        "applied": last_outcome.applied,
        "cpu_temp_c": last_outcome.effective_cpu_temp,
        "gpu_temp_c": last_outcome.effective_gpu_temp,
        "cpu_level": last_outcome.cpu_level,
        "gpu_level": last_outcome.gpu_level,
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
    let resolved = resolve_program_name(&ctx.config, name).unwrap_or_else(|| name.to_string());
    let path = Path::new(path_str);
    ctx.config.export_fan_program(&resolved, path)?;

    if !ctx.json {
        writeln!(
            ctx.out,
            "Exported fan program '{}' to {}.",
            resolved,
            path.display()
        )?;
    }

    Ok(json!({
        "action": "export",
        "program": resolved,
        "destination": path.display().to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{
        InstantClock, MockBios, MockEc, MockTaskBackend, MockWmi, SharedBuffer,
    };
    use omenmon_core::config::{FanProgramConfig, FanProgramLevelConfig};
    use omenmon_core::hw::bios_types::{FanMode, GpuPowerLevel};
    use omenmon_core::hw::traits::Clock;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;
    use tempfile::TempDir;

    struct CancelAfterTicksClock {
        now: Mutex<Instant>,
        ticks: AtomicUsize,
        cancel_after_ticks: usize,
        cancel_flag: Arc<AtomicBool>,
    }

    impl Clock for CancelAfterTicksClock {
        fn now(&self) -> Instant {
            *self.now.lock().unwrap()
        }
        fn sleep(&self, dur: Duration) {
            *self.now.lock().unwrap() += dur;
            let n = self.ticks.fetch_add(1, Ordering::SeqCst) + 1;
            if n >= self.cancel_after_ticks {
                self.cancel_flag.store(true, Ordering::SeqCst);
            }
        }
    }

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
    fn test_prog_export_import_and_activate_once() {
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
                once: false,
            },
        )
        .unwrap();
        assert!(export_path.exists());

        // Import back (deduplicated to "Power (1)")
        let imported = execute_prog_command(
            &mut ctx,
            &ProgArgs {
                args: vec![format!("import={}", export_path.display())],
                once: false,
            },
        )
        .unwrap();
        assert_eq!(imported["program"], "Power (1)");
        assert!(cfg_path.exists());

        // Activate Power with --once
        let activated = execute_prog_command(
            &mut ctx,
            &ProgArgs {
                args: vec!["Power".into()],
                once: true,
            },
        )
        .unwrap();
        assert_eq!(activated["program"], "Power");
        assert_eq!(activated["action"], "activate");
    }

    #[test]
    fn test_prog_underscore_name_substitution_and_continuous_ctrlc_restore() {
        let mut regs = [0u8; 256];
        regs[0x57] = 68;
        regs[0x95] = FanMode::Cool as u8; // Prior mode before program started
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        *bios.fan_mode.lock().unwrap() = FanMode::Cool;
        let wmi = MockWmi::new("8BCD", "SER");

        let mut cfg = AppConfig {
            update_program_interval: 2,
            fan_level_need_manual: true,
            ..Default::default()
        };
        cfg.fan_programs.insert(
            "My Custom Curve".into(),
            FanProgramConfig {
                name: "My Custom Curve".into(),
                fan_mode: FanMode::Performance,
                gpu_power: GpuPowerLevel::Maximum,
                levels: vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: 20,
                        gpu_level: 20,
                    },
                    FanProgramLevelConfig {
                        temperature: 60,
                        cpu_level: 40,
                        gpu_level: 42,
                    },
                ],
            },
        );

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let clock = Arc::new(CancelAfterTicksClock {
            now: Mutex::new(Instant::now()),
            ticks: AtomicUsize::new(0),
            cancel_after_ticks: 4, // 2s interval -> 2 full update ticks before Ctrl+C
            cancel_flag: Arc::clone(&cancel_flag),
        });

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios.clone()))
        .with_ec(Some(ec.clone()))
        .with_wmi(Some(wmi))
        .with_config(cfg)
        .with_cancel_flag(cancel_flag)
        .with_clock(clock)
        .with_json(true);

        // Invoke using C# underscore substitution ("My_Custom_Curve" -> "My Custom Curve")
        let val = execute_prog_command(
            &mut ctx,
            &ProgArgs {
                args: vec!["My_Custom_Curve".into()],
                once: false,
            },
        )
        .unwrap();

        assert_eq!(val["action"], "run");
        assert_eq!(val["program"], "My Custom Curve");
        assert_eq!(val["restored"], true);
        assert!(val["updates"].as_u64().unwrap() >= 2);

        // Verify hardware was cleanly restored on Ctrl+C termination
        assert_eq!(*bios.fan_mode.lock().unwrap(), FanMode::Cool);
        assert_eq!(*bios.fan_levels.lock().unwrap(), (0xFF, 0xFF));
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x00); // Manual mode OFF
    }
}
