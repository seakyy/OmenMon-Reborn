use crate::args::{GuiArgs, RunArgs};
use crate::commands::{gui, prog, CliContext};
use crate::error::{CliError, CliResult};
use omenmon_core::hw::bios_types::{ColorTable, RgbColor};
use omenmon_core::os::display::{DisplayController, Win32DisplayController};
use omenmon_core::os::wmi_event::{read_nv_mux_state, NvMuxState};
use serde_json::{json, Value};
use std::io::Write;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadlessTask {
    Gui,
    Key,
    Mux,
    Prog,
}

impl HeadlessTask {
    pub fn parse(raw: &str) -> CliResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gui" => Ok(Self::Gui),
            "key" => Ok(Self::Key),
            "mux" => Ok(Self::Mux),
            "prog" | "program" => Ok(Self::Prog),
            other => Err(CliError::Task(format!(
                "Unknown run task '{}'. Valid tasks: Gui, Key, Mux, Prog",
                other
            ))),
        }
    }
}

pub fn execute_run_command(ctx: &mut CliContext, args: &RunArgs) -> CliResult<Value> {
    let task = HeadlessTask::parse(&args.task)?;
    match task {
        HeadlessTask::Gui => gui::execute_gui_command(
            ctx,
            &GuiArgs {
                show: true,
                ..Default::default()
            },
        ),
        HeadlessTask::Key => run_omen_key_action(ctx),
        HeadlessTask::Mux => run_mux_refresh_action(ctx),
        HeadlessTask::Prog => {
            let target = args
                .args
                .first()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let def = ctx.config.fan_program_default.trim();
                    if def.is_empty() {
                        None
                    } else {
                        Some(def.to_string())
                    }
                })
                .ok_or_else(|| {
                    CliError::Task(
                        "No fan program specified and FanProgramDefault is empty in OmenMon.xml"
                            .into(),
                    )
                })?;
            prog::activate_program(ctx, &target)
        }
    }
}

fn run_omen_key_action(ctx: &mut CliContext) -> CliResult<Value> {
    // Priority 1: Custom executable action from OmenMon.xml
    if ctx.config.key_custom_action.enabled
        && !ctx.config.key_custom_action.exec_cmd.trim().is_empty()
    {
        let cmd_str = ctx.config.key_custom_action.exec_cmd.trim().to_string();
        let args_str = ctx.config.key_custom_action.exec_args.trim().to_string();
        let mut proc = Command::new(&cmd_str);
        if !args_str.is_empty() {
            proc.args(args_str.split_whitespace());
        }
        proc.spawn().map_err(|e| {
            CliError::Task(format!("Failed to launch custom Omen Key command '{}': {}", cmd_str, e))
        })?;
        if !ctx.json {
            writeln!(ctx.out, "Executed custom Omen Key action: {}", cmd_str)?;
        }
        return Ok(json!({
            "task": "Key",
            "action": "custom",
            "command": cmd_str,
        }));
    }

    // Priority 2: Cycle keyboard RGB color preset via BIOS
    if ctx.config.key_toggle_color_preset && !ctx.config.color_presets.is_empty() {
        let bios = ctx.bios().ok_or_else(|| {
            CliError::Bios("BIOS interface unavailable for keyboard color preset toggle".into())
        })?;
        let (preset_name, preset_hex) = ctx
            .config
            .color_presets
            .iter()
            .next()
            .map(|(k, v)| (k.clone(), v.clone()))
            .unwrap();
        let parts: Vec<&str> = preset_hex.split(':').collect();
        if parts.len() == 4 {
            let mut table = ColorTable::default();
            for (i, p) in parts.iter().enumerate() {
                if let Some(c) = RgbColor::from_hex(p) {
                    table.zones[i] = c;
                }
            }
            bios.set_color_table(&table)?;
        }
        if !ctx.json {
            writeln!(ctx.out, "Applied color preset '{}'.", preset_name)?;
        }
        return Ok(json!({
            "task": "Key",
            "action": "color_preset",
            "preset": preset_name,
        }));
    }

    // Priority 3: Toggle default fan program
    if ctx.config.key_toggle_fan_program && !ctx.config.fan_program_default.trim().is_empty() {
        let name = ctx.config.fan_program_default.clone();
        return prog::activate_program(ctx, &name);
    }

    // Default fallback: toggle GUI visibility
    gui::execute_gui_command(
        ctx,
        &GuiArgs {
            toggle: true,
            ..Default::default()
        },
    )
}

fn run_mux_refresh_action(ctx: &mut CliContext) -> CliResult<Value> {
    let mux_state = read_nv_mux_state();
    let applied_hz = match mux_state {
        Some(NvMuxState::Discrete) => {
            let display = Win32DisplayController::new();
            display.set_refresh_rate_high(&ctx.config).ok()
        }
        Some(NvMuxState::Optimus) => {
            let display = Win32DisplayController::new();
            display.set_refresh_rate_low(&ctx.config).ok()
        }
        None => None,
    };

    if !ctx.json {
        match mux_state {
            Some(state) => {
                writeln!(
                    ctx.out,
                    "NVIDIA Advanced Optimus Mux state: {:?} (refresh rate applied: {})",
                    state,
                    applied_hz
                        .map(|hz| format!("{} Hz", hz))
                        .unwrap_or_else(|| "unchanged".into())
                )?;
            }
            None => {
                writeln!(
                    ctx.out,
                    "NVIDIA Advanced Optimus InternalMuxState not present on this system."
                )?;
            }
        }
    }

    Ok(json!({
        "task": "Mux",
        "mux_state": mux_state,
        "applied_refresh_rate_hz": applied_hz,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{
        InstantClock, MockBios, MockEc, MockTaskBackend, MockWmi, SharedBuffer,
    };

    #[test]
    fn test_run_invalid_task_returns_exit_code_4() {
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        );

        let err = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "InvalidTask".into(),
                args: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 4);
    }

    #[test]
    fn test_run_prog_activates_default_program() {
        let mut regs = [0u8; 256];
        regs[0x57] = 60;
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(MockBios::new("8BCD")))
        .with_ec(Some(MockEc::new(regs)))
        .with_wmi(Some(MockWmi::new("8BCD", "SER")))
        .with_clock(InstantClock::new());

        let val = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Prog".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(val["program"], "Power");
    }

    #[test]
    fn test_run_key_color_preset_toggle() {
        let bios = MockBios::new("8BCD");
        let cfg = omenmon_core::config::AppConfig {
            key_toggle_color_preset: true,
            ..Default::default()
        };
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios))
        .with_config(cfg)
        .with_json(true);

        let val = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Key".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(val["action"], "color_preset");
    }
}
