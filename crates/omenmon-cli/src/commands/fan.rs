use crate::args::FanArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table_with_color;
use comfy_table::Cell;
use omenmon_core::hw::bios_types::FanMode;
use omenmon_core::hw::fan_curve::{LEVEL_MAX_DEFAULT, resolve_writable_ceiling};
use serde_json::{Map, Value, json};
use std::io::Write;

fn celsius_to_fahrenheit(temp_c: u8) -> i32 {
    ((f64::from(temp_c) * 9.0 / 5.0) + 32.0).round() as i32
}

fn format_temperature(temp_c: u8, use_fahrenheit: bool) -> String {
    if use_fahrenheit {
        format!("{} °F", celsius_to_fahrenheit(temp_c))
    } else {
        format!("{} °C", temp_c)
    }
}

pub fn execute_fan_command(ctx: &mut CliContext, args: &FanArgs) -> CliResult<Value> {
    // Parse mode and level syntax before touching hardware
    let parsed_mode = match &args.mode {
        Some(mode_str) => Some(FanMode::parse_str(mode_str).ok_or_else(|| {
            CliError::Usage(format!(
                "Unknown fan mode '{}'. Valid modes: default, performance, cool, quiet, boot, eco, l0..l8",
                mode_str
            ))
        })?),
        None => None,
    };

    let parsed_level_raw = match &args.level {
        Some(level_str) => Some(parse_level_pair_raw(level_str)?),
        None => None,
    };

    let mut platform = ctx.build_platform();
    let bios_init_error = platform
        .bios_init_error()
        .or_else(|| ctx.bios_init_error())
        .map(str::to_string);
    let ec_init_error = platform
        .ec_init_error()
        .or_else(|| ctx.ec_init_error())
        .map(str::to_string);

    let configured_max = ctx.config.fan_level_max.min(LEVEL_MAX_DEFAULT as u16) as u8;
    let ceiling = resolve_writable_ceiling(&platform.preset, configured_max);
    let max_allowed_level = if args.force && platform.has_max_fan_freeze() {
        configured_max
    } else {
        ceiling
    };

    // Enforce/warn HasMaxFanFreeze safety guard before issuing max fan or forced high levels
    let mut freeze_warning: Option<String> = None;

    // Strict --level bounds validation against resolved board/config ceiling (0..=55, or 0..=54 on freeze boards unless --force)
    let parsed_level = if let Some((l0, l1)) = parsed_level_raw {
        if l0 > u16::from(max_allowed_level) || l1 > u16::from(max_allowed_level) {
            let hint = if !args.force
                && platform.has_max_fan_freeze()
                && l0 <= u16::from(configured_max)
                && l1 <= u16::from(configured_max)
            {
                " Pass --force to override the HasMaxFanFreeze ceiling."
            } else {
                ""
            };
            return Err(CliError::Usage(format!(
                "Fan level ({}, {}) out of bounds: valid range for board '{}' is 0..={} (0.0..={:.1} krpm).{}",
                l0,
                l1,
                platform.product_id,
                max_allowed_level,
                f64::from(max_allowed_level) / 10.0,
                hint
            )));
        }
        if args.force
            && platform.has_max_fan_freeze()
            && (l0 > u16::from(ceiling) || l1 > u16::from(ceiling))
        {
            let msg = format!(
                "Board '{}' is on the HasMaxFanFreeze list: forcing fan level ({}, {}) above safe ceiling {} can lock the EC fan controller until reboot.",
                platform.product_id, l0, l1, ceiling
            );
            writeln!(
                ctx.err,
                "WARNING: {} Proceeding because --force was set.",
                msg
            )?;
            freeze_warning = Some(msg);
        }
        Some((l0 as u8, l1 as u8))
    } else {
        None
    };

    if args.max == Some(true) && platform.has_max_fan_freeze() {
        let msg = format!(
            "Board '{}' is on the HasMaxFanFreeze list: enabling 100% max fan can lock the EC fan controller until reboot (safe manual ceiling is {}).",
            platform.product_id, ceiling
        );
        if !args.force {
            return Err(CliError::Usage(format!(
                "{} Pass --force to override.",
                msg
            )));
        }
        writeln!(
            ctx.err,
            "WARNING: {} Proceeding because --force was set.",
            msg
        )?;
        freeze_warning = Some(msg);
    }

    let mut applied = Map::new();

    if let Some(mode) = parsed_mode {
        platform.set_fan_mode(mode)?;
        applied.insert("fan_mode".into(), json!(format!("{:?}", mode)));
        if !ctx.json {
            writeln!(ctx.out, "Fan performance mode updated to {:?}.", mode)?;
        }
    }

    if let Some(enable_max) = args.max {
        if enable_max && args.force {
            platform.set_max_fan_forced(true)?;
        } else {
            platform.set_max_fan(enable_max)?;
        }
        applied.insert("max_fan".into(), json!(enable_max));
        if !ctx.json {
            writeln!(ctx.out, "Max fan mode set to {}.", enable_max)?;
        }
    }

    if let Some(off) = args.off {
        platform.set_fan_off(off)?;
        applied.insert("fan_off".into(), json!(off));
        if !ctx.json {
            writeln!(ctx.out, "Fan-off switch (SFAN) set to {}.", off)?;
        }
    }

    if let Some(manual) = args.manual {
        platform.set_manual(manual)?;
        applied.insert("manual_mode".into(), json!(manual));
        if !ctx.json {
            writeln!(ctx.out, "Manual fan mode (OMCC) set to {}.", manual)?;
        }
    }

    if let Some(secs) = args.countdown {
        platform.set_countdown(secs)?;
        applied.insert("countdown_secs".into(), json!(secs));
        if !ctx.json {
            writeln!(ctx.out, "Manual fan countdown (XFCD) set to {} s.", secs)?;
        }
    }

    if let Some((f1, f2)) = parsed_level {
        if args.force {
            platform.set_fan_levels_forced(f1, f2)?;
        } else {
            platform.set_fan_levels(f1, f2)?;
        }
        applied.insert("fan_levels".into(), json!([f1, f2]));
        if !ctx.json {
            writeln!(
                ctx.out,
                "Fan levels updated: CPU={} ({:.1} krpm), GPU={} ({:.1} krpm).",
                f1,
                f64::from(f1) / 10.0,
                f2,
                f64::from(f2) / 10.0
            )?;
        }
    }

    // Display live fan status
    let use_f = ctx.config.temperature_use_fahrenheit;
    let cpu_temp = platform.get_cpu_temperature();
    let gpu_temp_raw = platform.get_gpu_temperature();
    let gpu_observed = platform.has_observed_gpu_temperature();
    let gpu_temp_opt = if gpu_observed {
        Some(gpu_temp_raw)
    } else {
        None
    };

    let (fan0_rpm, fan1_rpm) = platform.get_fan_speeds();
    let (fan0_lvl, fan1_lvl) = platform.get_fan_levels();
    let fan0_krpm = f64::from(fan0_lvl) / 10.0;
    let fan1_krpm = f64::from(fan1_lvl) / 10.0;

    let fan_mode = platform.get_fan_mode().ok().map(|m| format!("{:?}", m));
    let manual_mode = platform.get_manual().ok();
    let countdown_secs = platform.get_countdown().ok();
    let max_fan = platform.get_max_fan().ok();

    if !ctx.json {
        if platform.bios.is_none()
            && let Some(ref err) = bios_init_error
        {
            writeln!(ctx.err, "Note: BIOS WMI interface unavailable ({}).", err)?;
        }
        if platform.ec.is_none()
            && let Some(ref err) = ec_init_error
        {
            writeln!(
                ctx.err,
                "Note: Embedded Controller unavailable ({}). Ensure PawnIO is installed and run as Administrator.",
                err
            )?;
        }

        let mut table = create_styled_table_with_color(
            &["Component", "RPM", "Speed Level", "Temperature"],
            ctx.color,
        );

        table.add_row(vec![
            Cell::new("Fan 1 (CPU)"),
            Cell::new(format!("{} RPM", fan0_rpm)),
            Cell::new(format!("0x{:02X} ({:.1} krpm)", fan0_lvl, fan0_krpm)),
            Cell::new(format_temperature(cpu_temp, use_f)),
        ]);

        let gpu_temp_display = match gpu_temp_opt {
            Some(t) => format_temperature(t, use_f),
            None => "N/A".to_string(),
        };
        table.add_row(vec![
            Cell::new("Fan 2 (GPU)"),
            Cell::new(format!("{} RPM", fan1_rpm)),
            Cell::new(format!("0x{:02X} ({:.1} krpm)", fan1_lvl, fan1_krpm)),
            Cell::new(gpu_temp_display),
        ]);

        writeln!(ctx.out, "\n=== Cooling & Fan Status ===\n")?;
        writeln!(
            ctx.out,
            "Platform Model Preset: {}",
            platform.preset.display_name
        )?;
        writeln!(ctx.out, "Motherboard ID: {}", platform.product_id)?;
        writeln!(
            ctx.out,
            "Fan Mode: {} | Manual: {} | Max Fan: {} | XFCD Countdown: {}\n",
            fan_mode.as_deref().unwrap_or("N/A"),
            manual_mode
                .map(|b| if b { "On" } else { "Off" })
                .unwrap_or("N/A"),
            max_fan
                .map(|b| if b { "On" } else { "Off" })
                .unwrap_or("N/A"),
            countdown_secs
                .map(|c| format!("{} s", c))
                .unwrap_or_else(|| "N/A".to_string()),
        )?;
        writeln!(ctx.out, "{}", table)?;
    }

    Ok(json!({
        "product_id": platform.product_id,
        "preset": platform.preset.display_name,
        "fan_mode": fan_mode,
        "manual_mode": manual_mode,
        "max_fan": max_fan,
        "countdown_secs": countdown_secs,
        "temperature_unit": if use_f { "F" } else { "C" },
        "cpu_temp_c": cpu_temp,
        "cpu_temp_f": celsius_to_fahrenheit(cpu_temp),
        "gpu_temp_c": gpu_temp_opt,
        "gpu_temp_f": gpu_temp_opt.map(celsius_to_fahrenheit),
        "gpu_temp_observed": gpu_observed,
        "bios_init_error": bios_init_error,
        "ec_init_error": ec_init_error,
        "freeze_warning": freeze_warning,
        "fans": {
            "cpu": {
                "rpm": fan0_rpm,
                "level": fan0_lvl,
                "krpm": fan0_krpm,
            },
            "gpu": {
                "rpm": fan1_rpm,
                "level": fan1_lvl,
                "krpm": fan1_krpm,
            }
        },
        "applied": Value::Object(applied),
    }))
}

fn parse_level_pair_raw(level_str: &str) -> CliResult<(u16, u16)> {
    let trimmed = level_str.trim();
    if let Some((a, b)) = trimmed.split_once(',') {
        if b.contains(',') {
            return Err(CliError::Usage(format!(
                "Invalid fan level '{}'. Expected 'cpu,gpu' (e.g. '35,40')",
                level_str
            )));
        }
        let f1 = a
            .trim()
            .parse::<u16>()
            .map_err(|_| CliError::Usage(format!("Invalid CPU fan level '{}'", a.trim())))?;
        let f2 = b
            .trim()
            .parse::<u16>()
            .map_err(|_| CliError::Usage(format!("Invalid GPU fan level '{}'", b.trim())))?;
        Ok((f1, f2))
    } else {
        let single = trimmed.parse::<u16>().map_err(|_| {
            CliError::Usage(format!(
                "Invalid fan level '{}'. Expected 'cpu,gpu' (e.g. '35,40') or single level",
                level_str
            ))
        })?;
        Ok((single, single))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockBios, MockEc, MockTaskBackend, MockWmi, SharedBuffer};

    #[test]
    fn test_fan_fixes_10x_krpm_bug_and_displays_gpu_na_and_xfcd() {
        let mut regs = [0u8; 256];
        regs[0x57] = 61; // CPUT = 61 C
        regs[0xB7] = 0; // GPTM = 0 (unobserved/parked!)
        regs[0xB0] = 0xAC;
        regs[0xB1] = 0x0D; // 3500 RPM
        regs[0xB2] = 0xA0;
        regs[0xB3] = 0x0F; // 4000 RPM
        regs[0x62] = 0x06; // OMCC manual on
        regs[0x63] = 95; // XFCD countdown = 95 s
        regs[0x95] = 49; // FanMode::Performance

        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD"); // fan_levels = (35, 40)
        let wmi = MockWmi::new("8BCD", "SER123");
        let out = SharedBuffer::new();

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios))
        .with_ec(Some(ec))
        .with_wmi(Some(wmi));

        let val = execute_fan_command(&mut ctx, &FanArgs::default()).unwrap();
        let text = out.as_string();

        // Must be 3.5 krpm & 4.0 krpm, NOT 35 krpm & 40 krpm!
        assert!(text.contains("3.5 krpm"), "stdout={}", text);
        assert!(text.contains("4.0 krpm"), "stdout={}", text);
        assert!(
            !text.contains("35 krpm"),
            "10x krpm bug still present: {}",
            text
        );
        // Unobserved GPU temperature must show N/A!
        assert!(
            text.contains("N/A"),
            "Expected N/A for unobserved GPU temp: {}",
            text
        );
        // XFCD countdown shown
        assert!(
            text.contains("95 s"),
            "Expected XFCD countdown 95 s: {}",
            text
        );

        assert_eq!(val["gpu_temp_c"], Value::Null);
        assert_eq!(val["gpu_temp_observed"], false);
        assert_eq!(val["countdown_secs"], 95);
        assert_eq!(val["manual_mode"], true);
        assert_eq!(val["fans"]["cpu"]["krpm"], 3.5);
    }

    #[test]
    fn test_fan_strict_level_bounds_and_freeze_board_ceiling() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8D3F");
        let wmi = MockWmi::new("8D3F", "SER"); // 8D3F is a MAX_FAN_FREEZE board (max safe = 54)
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios))
        .with_ec(Some(ec))
        .with_wmi(Some(wmi));

        // 55 exceeds freeze-safe ceiling 54 on 8D3F
        let err = execute_fan_command(
            &mut ctx,
            &FanArgs {
                level: Some("55,55".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("0..=54"));

        // 54 succeeds on 8D3F
        let ok = execute_fan_command(
            &mut ctx,
            &FanArgs {
                level: Some("54,40".into()),
                ..Default::default()
            },
        );
        assert!(ok.is_ok());

        // 56 exceeds standard ceiling 55 too
        let err56 = execute_fan_command(
            &mut ctx,
            &FanArgs {
                level: Some("56,40".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err56.to_string().contains("out of bounds"));
    }

    #[test]
    fn test_fan_max_freeze_guard_and_force_override() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8C30"); // HasMaxFanFreeze board
        let wmi = MockWmi::new("8C30", "SER");
        let err_buf = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(err_buf.clone()),
        )
        .with_bios(Some(bios.clone()))
        .with_ec(Some(ec))
        .with_wmi(Some(wmi))
        .with_json(true);

        // Blocked without --force
        let err = execute_fan_command(
            &mut ctx,
            &FanArgs {
                max: Some(true),
                force: false,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("HasMaxFanFreeze"));
        assert!(!*bios.max_fan.lock().unwrap());

        // Allowed with --force (emits warning)
        let val = execute_fan_command(
            &mut ctx,
            &FanArgs {
                max: Some(true),
                force: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(val["applied"]["max_fan"], true);
        assert!(val["freeze_warning"].as_str().unwrap().contains("8C30"));
        assert!(err_buf.as_string().contains("WARNING:"));
        assert!(*bios.max_fan.lock().unwrap());
    }

    #[test]
    fn test_fan_fahrenheit_display_and_init_errors_surfaced() {
        let mut regs = [0u8; 256];
        regs[0x57] = 60; // 60 C = 140 F
        regs[0xB7] = 50; // 50 C = 122 F
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let wmi = MockWmi::new("8BCD", "SER");
        let out = SharedBuffer::new();
        let cfg = omenmon_core::config::AppConfig {
            temperature_use_fahrenheit: true,
            ..Default::default()
        };

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios))
        .with_ec(Some(ec))
        .with_wmi(Some(wmi))
        .with_config(cfg);

        let val = execute_fan_command(&mut ctx, &FanArgs::default()).unwrap();
        let text = out.as_string();
        assert!(text.contains("140 °F"), "stdout={}", text);
        assert!(text.contains("122 °F"), "stdout={}", text);
        assert_eq!(val["temperature_unit"], "F");
        assert_eq!(val["cpu_temp_f"], 140);
        assert_eq!(val["gpu_temp_f"], 122);

        // Missing EC & BIOS surfaces init errors clearly
        let err_out = SharedBuffer::new();
        let mut ctx_no_hw = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(err_out.clone()),
        )
        .with_init_errors(Some("WMI access denied"), Some("PawnIOLib.dll not found"));

        let val_no_hw = execute_fan_command(&mut ctx_no_hw, &FanArgs::default()).unwrap();
        let stderr_str = err_out.as_string();
        assert!(stderr_str.contains("WMI access denied"));
        assert!(stderr_str.contains("PawnIOLib.dll not found"));
        assert_eq!(val_no_hw["bios_init_error"], "WMI access denied");
        assert_eq!(val_no_hw["ec_init_error"], "PawnIOLib.dll not found");
    }

    #[test]
    fn test_fan_off_manual_and_countdown_controls() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8A4C");
        let wmi = MockWmi::new("8A4C", "SER");
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios))
        .with_ec(Some(ec.clone()))
        .with_wmi(Some(wmi))
        .with_json(true);

        let val = execute_fan_command(
            &mut ctx,
            &FanArgs {
                off: Some(true),
                manual: Some(true),
                countdown: Some(120),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(val["applied"]["fan_off"], true);
        assert_eq!(val["applied"]["manual_mode"], true);
        assert_eq!(val["applied"]["countdown_secs"], 120);
        assert_eq!(ec.regs.lock().unwrap()[0x63], 120);
    }

    #[test]
    fn test_fan_force_level_overrides_freeze_board_ceiling_via_forced_api() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8D3F"); // HasMaxFanFreeze board (safe ceiling = 54)
        let wmi = MockWmi::new("8D3F", "SER");
        let err_buf = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(err_buf.clone()),
        )
        .with_bios(Some(bios.clone()))
        .with_ec(Some(ec))
        .with_wmi(Some(wmi))
        .with_json(true);

        // Without --force, 55,55 is rejected on 8D3F
        let err = execute_fan_command(
            &mut ctx,
            &FanArgs {
                level: Some("55,55".into()),
                force: false,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("--force"), "err={}", err);

        // With --force, 55,55 is applied via set_fan_levels_forced without clamping to 54
        let val = execute_fan_command(
            &mut ctx,
            &FanArgs {
                level: Some("55,55".into()),
                force: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(val["applied"]["fan_levels"], json!([55, 55]));
        assert!(val["freeze_warning"].as_str().unwrap().contains("8D3F"));
        assert!(err_buf.as_string().contains("WARNING:"));
        assert_eq!(*bios.fan_levels.lock().unwrap(), (55, 55));
    }
}
