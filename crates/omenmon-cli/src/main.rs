mod args;
mod commands;
mod ctrlc;
mod error;
mod format;

use crate::args::{Commands, FanArgs, ParseOutcome, ParsedInvocation, parse_invocation};
use crate::commands::CliContext;
use crate::commands::batcare::execute_batcare_command;
use crate::commands::bios::execute_bios_command;
use crate::commands::cal::execute_cal_command;
use crate::commands::completions::execute_completions_command;
use crate::commands::config::execute_config_command;
use crate::commands::diag::execute_diag_command;
use crate::commands::display::execute_display_command;
use crate::commands::ec::execute_ec_command;
use crate::commands::ecmon::execute_ecmon_command;
use crate::commands::fan::execute_fan_command;
use crate::commands::gui::{execute_gui_command, try_launch_or_wake_gui};
use crate::commands::man::execute_man_command;
use crate::commands::probe::execute_probe_command;
use crate::commands::prog::execute_prog_command;
use crate::commands::run::execute_run_command;
use crate::commands::task::execute_task_command;
use crate::commands::update::execute_update_command;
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
        Commands::Man(a) => execute_man_command(ctx, a),
        Commands::Update(a) => execute_update_command(ctx, a),
        Commands::Config(a) => execute_config_command(ctx, a),
        Commands::Display(a) => execute_display_command(ctx, a),
        Commands::Completions(a) => execute_completions_command(ctx, a),
    }
}

pub fn dispatch_invocation(ctx: &mut CliContext, inv: &ParsedInvocation) -> CliResult<()> {
    ctx.json = inv.json;
    ctx.verbose = inv.verbose;
    if inv.no_color {
        ctx.color = false;
    }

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

    let mut ctx = match CliContext::live(
        invocation.json,
        invocation.verbose,
        invocation.no_color,
        invocation.config.clone(),
    ) {
        Ok(ctx) => ctx,
        Err(err) => {
            let code = err.exit_code();
            let _ = writeln!(std::io::stderr(), "Error: {}", err);
            std::process::exit(code);
        }
    };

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
        let mut ctx =
            CliContext::mock(MockTaskBackend::new(), Box::new(out.clone()), Box::new(err))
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

    #[test]
    fn test_dispatch_man_json_and_ecmon_unbounded_ctrlc_valid_json() {
        use omenmon_core::error::EcResult;
        use omenmon_core::hw::ec_trace::EcTraceEntry;
        use omenmon_core::hw::traits::EcIo;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        // 1. `omenmon man fan --json` works cleanly without any hardware
        let out_man = SharedBuffer::new();
        let mut ctx_man = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out_man.clone()),
            Box::new(SharedBuffer::new()),
        );
        let inv_man = match parse_invocation(["omenmon", "man", "fan", "--json"]) {
            ParseOutcome::Run(i) => i,
            ParseOutcome::ClapExit(e) => panic!("{}", e),
        };
        dispatch_invocation(&mut ctx_man, &inv_man).unwrap();
        let man_json: Value = serde_json::from_str(&out_man.as_string()).expect("valid man JSON");
        assert_eq!(man_json["topic"], "fan");

        // 2. Unbounded `omenmon ecmon --json` cancelled via Ctrl+C produces ONE valid JSON doc
        struct CancelAfterTwoEc {
            n: AtomicUsize,
            cancel: Arc<AtomicBool>,
        }
        impl EcIo for CancelAfterTwoEc {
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
                let step = self.n.fetch_add(1, Ordering::SeqCst);
                let mut regs = [0u8; 256];
                regs[0x57] = 50 + step as u8;
                if step + 1 >= 2 {
                    self.cancel.store(true, Ordering::SeqCst);
                }
                Ok(regs)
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

        let cancel = Arc::new(AtomicBool::new(false));
        let ec = Arc::new(CancelAfterTwoEc {
            n: AtomicUsize::new(0),
            cancel: Arc::clone(&cancel),
        });
        let out_ecmon = SharedBuffer::new();
        let mut ctx_ecmon = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out_ecmon.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec))
        .with_cancel_flag(cancel)
        .with_clock(InstantClock::new());

        let inv_ecmon = match parse_invocation(["omenmon", "ecmon", "--interval", "50", "--json"]) {
            ParseOutcome::Run(i) => i,
            ParseOutcome::ClapExit(e) => panic!("{}", e),
        };
        dispatch_invocation(&mut ctx_ecmon, &inv_ecmon).unwrap();

        let raw = out_ecmon.as_string();
        let parsed: Value = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("ecmon --json emitted invalid JSON ({}):\n{}", e, raw));
        assert_eq!(parsed["stop_reason"], "cancelled");
        assert_eq!(parsed["iterations"], 2);
        assert_eq!(parsed["samples"].as_array().unwrap().len(), 2);
    }
}
