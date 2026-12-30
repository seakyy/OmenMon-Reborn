use crate::args::DisplayArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table_with_color;
use comfy_table::Cell;
use serde_json::{Value, json};
use std::io::Write;

pub fn execute_display_command(ctx: &mut CliContext, args: &DisplayArgs) -> CliResult<Value> {
    let sub = args
        .args
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "status".to_string());

    let display = ctx.display();

    match sub.as_str() {
        "status" => {
            let current = display.current_refresh_rate()?;
            let available = display.available_refresh_rates().unwrap_or_default();
            if !ctx.json {
                let mut table = create_styled_table_with_color(&["Property", "Value"], ctx.color);
                table.add_row(vec![
                    Cell::new("Current Refresh Rate"),
                    Cell::new(format!("{} Hz", current)),
                ]);
                let avail_str = if available.is_empty() {
                    "Unknown".to_string()
                } else {
                    available
                        .iter()
                        .map(|r| format!("{} Hz", r))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                table.add_row(vec![Cell::new("Available Rates"), Cell::new(avail_str)]);
                table.add_row(vec![
                    Cell::new("Configured High / Low"),
                    Cell::new(format!(
                        "{} Hz / {} Hz",
                        ctx.config.preset_refresh_rate_high, ctx.config.preset_refresh_rate_low
                    )),
                ]);
                writeln!(ctx.out, "\n=== Display Status ===\n")?;
                writeln!(ctx.out, "{}", table)?;
            }
            Ok(json!({
                "action": "status",
                "current_refresh_rate_hz": current,
                "available_refresh_rates_hz": available,
                "preset_high_hz": ctx.config.preset_refresh_rate_high,
                "preset_low_hz": ctx.config.preset_refresh_rate_low,
            }))
        }
        "refresh" => {
            let target_raw = args.args.get(1).map(|s| s.trim()).ok_or_else(|| {
                CliError::Usage("Usage: omenmon display refresh <high|low|toggle|HZ>".into())
            })?;
            let applied_hz = match target_raw.to_ascii_lowercase().as_str() {
                "high" => display.set_refresh_rate_high(&ctx.config)?,
                "low" => display.set_refresh_rate_low(&ctx.config)?,
                "toggle" => display.toggle_refresh_rate(
                    u32::from(ctx.config.preset_refresh_rate_low),
                    u32::from(ctx.config.preset_refresh_rate_high),
                )?,
                other => {
                    let hz = other.parse::<u32>().map_err(|_| {
                        CliError::Usage(format!(
                            "Invalid refresh rate target '{}': expected high, low, toggle, or positive integer Hz",
                            target_raw
                        ))
                    })?;
                    if hz == 0 {
                        return Err(CliError::Usage(
                            "Refresh rate must be greater than 0 Hz".into(),
                        ));
                    }
                    display.set_refresh_rate(hz)?;
                    hz
                }
            };
            if !ctx.json {
                writeln!(ctx.out, "Display refresh rate set to {} Hz.", applied_hz)?;
            }
            Ok(json!({
                "action": "refresh",
                "target": target_raw,
                "refresh_rate_hz": applied_hz,
            }))
        }
        "off" => {
            let keep_awake = args.keep_awake.unwrap_or(ctx.config.display_off_keep_awake);
            display.set_display_off(keep_awake)?;
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "Display turned off (keep-awake: {}).",
                    if keep_awake { "enabled" } else { "disabled" }
                )?;
            }
            Ok(json!({
                "action": "off",
                "keep_awake": keep_awake,
            }))
        }
        "reload-color" | "reloadcolor" | "color" => {
            display.reload_color_settings()?;
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "Reloaded Windows Color System (WCS) display calibration."
                )?;
            }
            Ok(json!({
                "action": "reload-color",
                "reloaded": true,
            }))
        }
        other => Err(CliError::Usage(format!(
            "Unknown display action '{}'. Valid actions: status, refresh <high|low|toggle|HZ>, off, reload-color",
            other
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockDisplayController, MockTaskBackend, SharedBuffer};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    #[test]
    fn test_display_status_refresh_off_and_reload_color() {
        let disp = Arc::new(MockDisplayController::new(vec![60, 120, 165], 60));
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_display(disp.clone());

        // 1. status
        let st = execute_display_command(&mut ctx, &DisplayArgs::default()).unwrap();
        assert_eq!(st["current_refresh_rate_hz"], 60);
        assert!(out.as_string().contains("165 Hz"));

        // 2. refresh high
        let hi = execute_display_command(
            &mut ctx,
            &DisplayArgs {
                args: vec!["refresh".into(), "high".into()],
                keep_awake: None,
            },
        )
        .unwrap();
        assert_eq!(hi["refresh_rate_hz"], 165);
        assert_eq!(*disp.current.lock().unwrap(), 165);

        // 3. refresh explicit Hz
        let mid = execute_display_command(
            &mut ctx,
            &DisplayArgs {
                args: vec!["refresh".into(), "120".into()],
                keep_awake: None,
            },
        )
        .unwrap();
        assert_eq!(mid["refresh_rate_hz"], 120);

        // 4. off with keep-awake override
        let off = execute_display_command(
            &mut ctx,
            &DisplayArgs {
                args: vec!["off".into()],
                keep_awake: Some(false),
            },
        )
        .unwrap();
        assert_eq!(off["keep_awake"], false);
        assert_eq!(*disp.off_calls.lock().unwrap(), vec![false]);

        // 5. reload-color
        let rc = execute_display_command(
            &mut ctx,
            &DisplayArgs {
                args: vec!["reload-color".into()],
                keep_awake: None,
            },
        )
        .unwrap();
        assert_eq!(rc["reloaded"], true);
        assert_eq!(disp.reload_color_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_display_rejects_zero_hz_and_unknown_action() {
        let disp = Arc::new(MockDisplayController::new(vec![60, 165], 60));
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_display(disp);

        let err0 = execute_display_command(
            &mut ctx,
            &DisplayArgs {
                args: vec!["refresh".into(), "0".into()],
                keep_awake: None,
            },
        )
        .unwrap_err();
        assert_eq!(err0.exit_code(), 2);

        let err_bad = execute_display_command(
            &mut ctx,
            &DisplayArgs {
                args: vec!["bogus".into()],
                keep_awake: None,
            },
        )
        .unwrap_err();
        assert_eq!(err_bad.exit_code(), 2);
    }
}
