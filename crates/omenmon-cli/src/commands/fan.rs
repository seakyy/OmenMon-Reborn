use crate::args::FanArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table;
use comfy_table::Cell;
use omenmon_core::hw::bios_types::FanMode;
use omenmon_core::hw::fan_curve::{resolve_writable_ceiling, LEVEL_MAX_DEFAULT};
use serde_json::{json, Map, Value};
use std::io::Write;

pub fn execute_fan_command(ctx: &mut CliContext, args: &FanArgs) -> CliResult<Value> {
    // Parse mode and level syntax before touching hardware
    let parsed_mode = match &args.mode {
        Some(mode_str) => Some(FanMode::parse_str(mode_str).ok_or_else(|| {
            CliError::Usage(format!(
                "Unknown fan mode '{}'. Valid modes: default, performance, cool, quiet, l0..l8",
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

    // Strict --level bounds validation against resolved board/config ceiling (0..=55, or 0..=54 on freeze boards)
    let parsed_level = if let Some((l0, l1)) = parsed_level_raw {
        let configured_max = ctx.config.fan_level_max.min(LEVEL_MAX_DEFAULT as u16) as u8;
        let ceiling = resolve_writable_ceiling(&platform.preset, configured_max);
        if l0 > ceiling as u16 || l1 > ceiling as u16 {
            return Err(CliError::Usage(format!(
                "Fan level ({}, {}) out of bounds: valid range for board '{}' is 0..={} (0.0..={:.1} krpm)",
                l0,
                l1,
                platform.product_id,
                ceiling,
                ceiling as f64 / 10.0
            )));
        }
        Some((l0 as u8, l1 as u8))
    } else {
        None
    };

    let mut applied = Map::new();

    if let Some(mode) = parsed_mode {
        platform.set_fan_mode(mode)?;
        applied.insert("fan_mode".into(), json!(format!("{:?}", mode)));
        if !ctx.json {
            writeln!(ctx.out, "Fan performance mode updated to {:?}.", mode)?;
        }
    }

    if let Some(enable_max) = args.max {
        platform.set_max_fan(enable_max)?;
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
        platform.set_fan_levels(f1, f2)?;
        applied.insert("fan_levels".into(), json!([f1, f2]));
        if !ctx.json {
            writeln!(
                ctx.out,
                "Fan levels updated: CPU={} ({:.1} krpm), GPU={} ({:.1} krpm).",
                f1,
                f1 as f64 / 10.0,
                f2,
                f2 as f64 / 10.0
            )?;
        }
    }

    // Display live fan status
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
    let fan0_krpm = (fan0_lvl as f64) / 10.0;
    let fan1_krpm = (fan1_lvl as f64) / 10.0;

    let fan_mode = platform.get_fan_mode().ok().map(|m| format!("{:?}", m));
    let manual_mode = platform.get_manual().ok();
    let countdown_secs = platform.get_countdown().ok();
    let max_fan = platform
        .bios
        .as_ref()
        .and_then(|b| b.get_max_fan().ok());

    if !ctx.json {
        let mut table = create_styled_table(&["Component", "RPM", "Speed Level", "Temperature"]);

        table.add_row(vec![
            Cell::new("Fan 1 (CPU)"),
            Cell::new(format!("{} RPM", fan0_rpm)),
            Cell::new(format!("0x{:02X} ({:.1} krpm)", fan0_lvl, fan0_krpm)),
            Cell::new(format!("{} °C", cpu_temp)),
        ]);

        let gpu_temp_display = match gpu_temp_opt {
            Some(t) => format!("{} °C", t),
            None => "N/A".to_string(),
        };
        table.add_row(vec![
            Cell::new("Fan 2 (GPU)"),
            Cell::new(format!("{} RPM", fan1_rpm)),
            Cell::new(format!("0x{:02X} ({:.1} krpm)", fan1_lvl, fan1_krpm)),
            Cell::new(gpu_temp_display),
        ]);

        writeln!(ctx.out, "\n=== Cooling & Fan Status ===\n")?;
        writeln!(ctx.out, "Platform Model Preset: {}", platform.preset.display_name)?;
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
        "cpu_temp_c": cpu_temp,
        "gpu_temp_c": gpu_temp_opt,
        "gpu_temp_observed": gpu_observed,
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
        let f1 = a.trim().parse::<u16>().map_err(|_| {
            CliError::Usage(format!("Invalid CPU fan level '{}'", a.trim()))
        })?;
        let f2 = b.trim().parse::<u16>().map_err(|_| {
            CliError::Usage(format!("Invalid GPU fan level '{}'", b.trim()))
        })?;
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
        regs[0xB7] = 0;  // GPTM = 0 (unobserved/parked!)
        regs[0xB0] = 0xAC;
        regs[0xB1] = 0x0D; // 3500 RPM
        regs[0xB2] = 0xA0;
        regs[0xB3] = 0x0F; // 4000 RPM
        regs[0x62] = 0x06; // OMCC manual on
        regs[0x63] = 95;   // XFCD countdown = 95 s
        regs[0x95] = 49;   // FanMode::Performance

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
        assert!(!text.contains("35 krpm"), "10x krpm bug still present: {}", text);
        // Unobserved GPU temperature must show N/A!
        assert!(text.contains("N/A"), "Expected N/A for unobserved GPU temp: {}", text);
        // XFCD countdown shown
        assert!(text.contains("95 s"), "Expected XFCD countdown 95 s: {}", text);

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
}
