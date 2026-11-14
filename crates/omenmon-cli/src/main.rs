mod args;
mod commands;
mod format;

use clap::Parser;
use crate::args::{Cli, Commands};
use crate::commands::bios::execute_bios_command;
use crate::commands::diag::execute_diag_command;
use crate::commands::ec::execute_ec_command;
use crate::commands::ecmon::execute_ecmon_command;
use crate::commands::fan::execute_fan_command;
use crate::commands::probe::execute_probe_command;

fn main() -> anyhow::Result<()> {
    // Check if arguments contain legacy leading hyphens (e.g. -bios, -ec, -fan) and normalize them
    let mut raw_args: Vec<String> = std::env::args().collect();
    if raw_args.len() > 1 && raw_args[1].starts_with('-') && !raw_args[1].starts_with("--") {
        let normalized = raw_args[1].trim_start_matches('-').to_lowercase();
        match normalized.as_str() {
            "bios" | "ec" | "ecmon" | "fan" | "probe" | "diag" | "gui" => {
                raw_args[1] = normalized;
            }
            _ => {}
        }
    }

    let cli = Cli::parse_from(raw_args);

    if cli.verbose {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .init();
    }

    match cli.command {
        Some(Commands::Bios(args)) => {
            // Handle legacy op argument (e.g. "fanmode=performance")
            let mut fanmode = args.fanmode;
            let mut fanmax = args.fanmax;
            let mut fanlevel = args.fanlevel;
            let mut gpumode = args.gpumode;
            let mut backlight = args.backlight;
            let mut color = args.color;
            let mut pl1 = args.pl1;
            let mut pl4 = args.pl4;
            let mut xmp = args.xmp;
            let mut idle = args.idle;

            if let Some(op) = args.op {
                if let Some((k, v)) = op.split_once('=') {
                    match k.to_lowercase().as_str() {
                        "fanmode" | "performance" => fanmode = Some(v.to_string()),
                        "fanmax" => fanmax = Some(v.eq_ignore_ascii_case("on") || v == "1" || v.eq_ignore_ascii_case("true")),
                        "fanlevel" => fanlevel = Some(v.to_string()),
                        "gpumode" => gpumode = Some(v.to_string()),
                        "backlight" => backlight = Some(v.eq_ignore_ascii_case("on") || v == "1" || v.eq_ignore_ascii_case("true")),
                        "color" => color = Some(v.to_string()),
                        "cpu:pl1" | "pl1" => pl1 = v.parse::<u8>().ok(),
                        "cpu:pl4" | "pl4" => pl4 = v.parse::<u8>().ok(),
                        "xmp" => xmp = Some(v.eq_ignore_ascii_case("on") || v == "1" || v.eq_ignore_ascii_case("true")),
                        "idle" => idle = Some(v.eq_ignore_ascii_case("on") || v == "1" || v.eq_ignore_ascii_case("true")),
                        _ => eprintln!("Unrecognized operation: {}", op),
                    }
                }
            }

            execute_bios_command(fanmode, fanmax, fanlevel, gpumode, backlight, color, pl1, pl4, xmp, idle)?;
        }
        Some(Commands::Ec(args)) => {
            execute_ec_command(args.register, args.word)?;
        }
        Some(Commands::Ecmon(args)) => {
            execute_ecmon_command(args.interval)?;
        }
        Some(Commands::Fan(args)) => {
            execute_fan_command(args.mode, args.max, args.level)?;
        }
        Some(Commands::Probe) => {
            execute_probe_command()?;
        }
        Some(Commands::Diag) => {
            execute_diag_command()?;
        }
        Some(Commands::Gui(args)) => {
            println!("OmenMon GUI launcher:");
            println!("  Minimize to tray: {}", args.minimize);
            println!("  Toggle window: {}", args.toggle);
            println!("Launching OmenMon GUI...");
            // GUI launcher will connect to omenmon-gui binary in Phase 5
        }
        None => {
            // Default when run with no arguments: show current cooling & hardware status
            execute_fan_command(None, None, None)?;
        }
    }

    Ok(())
}
