mod args;
mod commands;
mod ctrlc;
mod error;
mod format;

use crate::args::{parse_invocation, Commands, FanArgs, ParseOutcome, ParsedInvocation};
use crate::commands::batcare::execute_batcare_command;
use crate::commands::bios::execute_bios_command;
use crate::commands::cal::execute_cal_command;
use crate::commands::diag::execute_diag_command;
use crate::commands::ec::execute_ec_command;
use crate::commands::ecmon::execute_ecmon_command;
use crate::commands::fan::execute_fan_command;
use crate::commands::gui::{execute_gui_command, try_launch_or_wake_gui};
use crate::commands::probe::execute_probe_command;
use crate::commands::prog::execute_prog_command;
use crate::commands::run::execute_run_command;
use crate::commands::task::execute_task_command;
use crate::commands::CliContext;
use crate::error::{CliResult, EXIT_OK};
use serde_json::Value;
use std::io::Write;

fn execute_single(ctx: &mut CliContext, cmd: &Commands) -> CliResult<Value> {
    match cmd {
        Commands::Bios(a) => execute_bios_command(ctx, a),
        Commands::Ec(a) => execute_ec_command(ctx, a),
        Commands::Ecmon(a) => execute_ecmon_command(ctx, a),
        Commands::Fan(a) => execute_fan_command(ctx, a),
        Commands::Probe(a) => execute_probe_command(ctx, a),
        Commands::Diag(a) => execute_diag_command(ctx, a),
        Commands::Prog(a) => execute_prog_command(ctx, a),
        Commands::Task(a) => execute_task_command(ctx, a),
        Commands::Run(a) => execute_run_command(ctx, a),
        Commands::Cal(a) => execute_cal_command(ctx, a),
        Commands::Batcare(a) => execute_batcare_command(ctx, a),
        Commands::Gui(a) => execute_gui_command(ctx, a),
    }
}

pub fn dispatch_invocation(ctx: &mut CliContext, inv: &ParsedInvocation) -> CliResult<()> {
    ctx.json = inv.json;
    ctx.verbose = inv.verbose;

    if inv.commands.is_empty() {
        // C# v1.6.2 no-args parity: wake running GUI via IPC or launch sibling omenmon-gui.exe;
        // fall back gracefully to printing fan status when GUI is absent/headless.
        if !ctx.json && try_launch_or_wake_gui(ctx) {
            return Ok(());
        }
        let val = execute_fan_command(ctx, &FanArgs::default())?;
        if ctx.json {
            writeln!(ctx.out, "{}", serde_json::to_string_pretty(&val)?)?;
        }
        return Ok(());
    }

    if inv.commands.len() == 1 {
        let val = execute_single(ctx, &inv.commands[0])?;
        if ctx.json {
            writeln!(ctx.out, "{}", serde_json::to_string_pretty(&val)?)?;
        }
        return Ok(());
    }

    let mut results = Vec::with_capacity(inv.commands.len());
    for cmd in &inv.commands {
        let val = execute_single(ctx, cmd)?;
        results.push(val);
    }
    if ctx.json {
        writeln!(
            ctx.out,
            "{}",
            serde_json::to_string_pretty(&Value::Array(results))?
        )?;
    }

    Ok(())
}

fn main() {
    let invocation = match parse_invocation(std::env::args()) {
        ParseOutcome::Run(inv) => inv,
        ParseOutcome::ClapExit(err) => {
            let code = err.exit_code();
            let _ = err.print();
            std::process::exit(code);
        }
    };

    // Route tracing to stderr so stdout stays strictly clean for Markdown and --json output.
    let level = if invocation.verbose {
        tracing::Level::DEBUG
    } else {
        tracing::Level::WARN
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .try_init();

    let mut ctx = CliContext::live(invocation.json, invocation.verbose);

    match dispatch_invocation(&mut ctx, &invocation) {
        Ok(()) => std::process::exit(EXIT_OK),
        Err(err) => {
            let code = err.exit_code();
            let _ = writeln!(ctx.err, "Error: {}", err);
            std::process::exit(code);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{
        InstantClock, MockBios, MockEc, MockTaskBackend, MockWmi, SharedBuffer,
    };

    #[test]
    fn test_dispatch_chained_verbs_with_json_outputs_valid_json_array() {
        let mut regs = [0u8; 256];
        regs[0x57] = 58;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let wmi = MockWmi::new("8BCD", "SER999");

        let out = SharedBuffer::new();
        let err = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(err),
        )
        .with_bios(Some(bios.clone()))
        .with_ec(Some(ec))
        .with_wmi(Some(wmi))
        .with_clock(InstantClock::new());

        let inv = match parse_invocation([
            "omenmon",
            "-Bios",
            "FanMode=Performance",
            "-Ec",
            "0x57",
            "-Prog",
            "-j",
        ]) {
            ParseOutcome::Run(i) => i,
            ParseOutcome::ClapExit(e) => panic!("Unexpected parse failure: {}", e),
        };

        dispatch_invocation(&mut ctx, &inv).unwrap();
        let parsed: Value = serde_json::from_str(&out.as_string()).expect("valid chained JSON");
        let arr = parsed.as_array().expect("JSON array for chained verbs");
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["applied"]["fan_mode"], "Performance");
        assert_eq!(arr[1]["operations"][0]["value"], 58);
        assert!(!arr[2]["programs"].as_array().unwrap().is_empty());
        assert_eq!(
            *bios.fan_mode.lock().unwrap(),
            omenmon_core::hw::bios_types::FanMode::Performance
        );
    }

    #[test]
    fn test_dispatch_single_probe_json_outputs_json_object() {
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_wmi(Some(MockWmi::new("8BCD", "SECRET")))
        .with_clock(InstantClock::new());

        let inv = match parse_invocation(["omenmon", "probe", "--json"]) {
            ParseOutcome::Run(i) => i,
            ParseOutcome::ClapExit(e) => panic!("{}", e),
        };
        dispatch_invocation(&mut ctx, &inv).unwrap();
        let parsed: Value = serde_json::from_str(&out.as_string()).expect("valid JSON");
        assert!(parsed.is_object());
        assert_eq!(parsed["baseboard"]["serial_number"], "[REDACTED]");
    }
}
