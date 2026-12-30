use crate::args::{ConfigArgs, parse_cli_bool};
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table_with_color;
use comfy_table::Cell;
use omenmon_core::config::{AppConfig, ConfigPathSource};
use omenmon_core::hw::bios_types::{FanMode, GpuPowerLevel};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::Path;

/// Canonical list of CLI-manageable enterprise configuration keys.
pub const SUPPORTED_CONFIG_KEYS: &[&str] = &[
    "offline-mode",
    "auto-update-enabled",
    "auto-update-interval-hours",
    "auto-update-include-prerelease",
    "auto-config",
    "auto-startup",
    "temperature-unit",
    "temperature-use-fahrenheit",
    "fan-mode",
    "fan-program-default",
    "fan-program-default-alt",
    "fan-level-max",
    "fan-level-min",
    "fan-level-use-ec",
    "fan-level-need-manual",
    "fan-program-shared-temperature",
    "gpu-power-default",
    "ec-fail-limit",
    "ec-mon-interval",
    "ec-mutex-timeout",
    "ec-retry-limit",
    "ec-wait-limit",
    "bios-error-reporting",
    "bios-heartbeat-pause-on-battery",
    "bios-heartbeat-interval-ms",
    "ac-flicker-guard",
    "ac-flicker-hold-ms",
    "battery-glitch-guard",
    "battery-glitch-drop-percent",
    "battery-glitch-hold-ms",
    "thermal-panic-enabled",
    "thermal-panic-temperature",
    "thermal-panic-hysteresis",
    "display-off-keep-awake",
    "fan-data-pipe-server",
    "preset-refresh-rate-high",
    "preset-refresh-rate-low",
    "update-monitor-interval-ms",
    "advanced-mode",
    "gui-close-window-exit",
    "gui-dynamic-icon",
    "gui-stay-on-top",
];

fn normalize_key(raw: &str) -> Option<&'static str> {
    let compact: String = raw
        .trim()
        .chars()
        .filter(|c| *c != '-' && *c != '_' && !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match compact.as_str() {
        "offlinemode" | "networkofflinemode" => Some("offline-mode"),
        "autoupdate" | "autoupdateenabled" => Some("auto-update-enabled"),
        "autoupdateintervalhours" => Some("auto-update-interval-hours"),
        "autoupdateincludeprerelease" => Some("auto-update-include-prerelease"),
        "autoconfig" => Some("auto-config"),
        "autostartup" => Some("auto-startup"),
        "temperatureunit" | "tempunit" => Some("temperature-unit"),
        "temperatureusefahrenheit" | "fahrenheit" => Some("temperature-use-fahrenheit"),
        "fanmode" | "custompresetmode" => Some("fan-mode"),
        "fanprogramdefault" => Some("fan-program-default"),
        "fanprogramdefaultalt" => Some("fan-program-default-alt"),
        "fanlevelmax" => Some("fan-level-max"),
        "fanlevelmin" => Some("fan-level-min"),
        "fanleveluseec" => Some("fan-level-use-ec"),
        "fanlevelneedmanual" => Some("fan-level-need-manual"),
        "fanprogramsharedtemperature" | "sharedtemperature" => {
            Some("fan-program-shared-temperature")
        }
        "gpupowerdefault" => Some("gpu-power-default"),
        "ecfaillimit" => Some("ec-fail-limit"),
        "ecmoninterval" => Some("ec-mon-interval"),
        "ecmutextimeout" => Some("ec-mutex-timeout"),
        "ecretrylimit" => Some("ec-retry-limit"),
        "ecwaitlimit" => Some("ec-wait-limit"),
        "bioserrorreporting" => Some("bios-error-reporting"),
        "biosheartbeatpauseonbattery" => Some("bios-heartbeat-pause-on-battery"),
        "biosheartbeatintervalms" => Some("bios-heartbeat-interval-ms"),
        "acflickerguard" => Some("ac-flicker-guard"),
        "acflickerholdms" => Some("ac-flicker-hold-ms"),
        "batteryglitchguard" => Some("battery-glitch-guard"),
        "batteryglitchdroppercent" => Some("battery-glitch-drop-percent"),
        "batteryglitchholdms" => Some("battery-glitch-hold-ms"),
        "thermalpanicenabled" | "thermalpanic" => Some("thermal-panic-enabled"),
        "thermalpanictemperature" => Some("thermal-panic-temperature"),
        "thermalpanichysteresis" => Some("thermal-panic-hysteresis"),
        "displayoffkeepawake" => Some("display-off-keep-awake"),
        "fandatapipeserver" => Some("fan-data-pipe-server"),
        "presetrefreshratehigh" | "refreshhigh" => Some("preset-refresh-rate-high"),
        "presetrefreshratelow" | "refreshlow" => Some("preset-refresh-rate-low"),
        "updatemonitorintervalms" => Some("update-monitor-interval-ms"),
        "advancedmode" => Some("advanced-mode"),
        "guiclosewindowexit" => Some("gui-close-window-exit"),
        "guidynamicicon" => Some("gui-dynamic-icon"),
        "guistayontop" => Some("gui-stay-on-top"),
        _ => None,
    }
}

fn get_config_value(cfg: &AppConfig, canonical: &str) -> Value {
    match canonical {
        "offline-mode" => json!(cfg.network_offline_mode),
        "auto-update-enabled" => json!(cfg.auto_update_enabled),
        "auto-update-interval-hours" => json!(cfg.auto_update_interval_hours),
        "auto-update-include-prerelease" => json!(cfg.auto_update_include_prerelease),
        "auto-config" => json!(cfg.auto_config),
        "auto-startup" => json!(cfg.auto_startup),
        "temperature-unit" => json!(if cfg.temperature_use_fahrenheit {
            "F"
        } else {
            "C"
        }),
        "temperature-use-fahrenheit" => json!(cfg.temperature_use_fahrenheit),
        "fan-mode" => json!(format!("{:?}", cfg.custom_preset.mode)),
        "fan-program-default" => json!(cfg.fan_program_default),
        "fan-program-default-alt" => json!(cfg.fan_program_default_alt),
        "fan-level-max" => json!(cfg.fan_level_max),
        "fan-level-min" => json!(cfg.fan_level_min),
        "fan-level-use-ec" => json!(cfg.fan_level_use_ec),
        "fan-level-need-manual" => json!(cfg.fan_level_need_manual),
        "fan-program-shared-temperature" => json!(cfg.fan_program_shared_temperature),
        "gpu-power-default" => json!(cfg.gpu_power_default),
        "ec-fail-limit" => json!(cfg.ec_fail_limit),
        "ec-mon-interval" => json!(cfg.ec_mon_interval),
        "ec-mutex-timeout" => json!(cfg.ec_mutex_timeout),
        "ec-retry-limit" => json!(cfg.ec_retry_limit),
        "ec-wait-limit" => json!(cfg.ec_wait_limit),
        "bios-error-reporting" => json!(cfg.bios_error_reporting),
        "bios-heartbeat-pause-on-battery" => json!(cfg.bios_heartbeat_pause_on_battery),
        "bios-heartbeat-interval-ms" => json!(cfg.bios_heartbeat_interval_ms),
        "ac-flicker-guard" => json!(cfg.ac_flicker_guard),
        "ac-flicker-hold-ms" => json!(cfg.ac_flicker_hold_ms),
        "battery-glitch-guard" => json!(cfg.battery_glitch_guard),
        "battery-glitch-drop-percent" => json!(cfg.battery_glitch_drop_percent),
        "battery-glitch-hold-ms" => json!(cfg.battery_glitch_hold_ms),
        "thermal-panic-enabled" => json!(cfg.thermal_panic_enabled),
        "thermal-panic-temperature" => json!(cfg.thermal_panic_temperature),
        "thermal-panic-hysteresis" => json!(cfg.thermal_panic_hysteresis),
        "display-off-keep-awake" => json!(cfg.display_off_keep_awake),
        "fan-data-pipe-server" => json!(cfg.fan_data_pipe_server),
        "preset-refresh-rate-high" => json!(cfg.preset_refresh_rate_high),
        "preset-refresh-rate-low" => json!(cfg.preset_refresh_rate_low),
        "update-monitor-interval-ms" => json!(cfg.update_monitor_interval_ms),
        "advanced-mode" => json!(cfg.advanced_mode),
        "gui-close-window-exit" => json!(cfg.gui_close_window_exit),
        "gui-dynamic-icon" => json!(cfg.gui_dynamic_icon),
        "gui-stay-on-top" => json!(cfg.gui_stay_on_top),
        _ => Value::Null,
    }
}

fn format_json_scalar(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn parse_u8(raw: &str, key: &str) -> CliResult<u8> {
    raw.trim().parse::<u8>().map_err(|_| {
        CliError::Usage(format!(
            "Invalid integer for '{}' (expected 0..=255): '{}'",
            key, raw
        ))
    })
}

fn parse_u16(raw: &str, key: &str) -> CliResult<u16> {
    raw.trim()
        .parse::<u16>()
        .map_err(|_| CliError::Usage(format!("Invalid integer for '{}': '{}'", key, raw)))
}

fn parse_u32(raw: &str, key: &str) -> CliResult<u32> {
    raw.trim()
        .parse::<u32>()
        .map_err(|_| CliError::Usage(format!("Invalid integer for '{}': '{}'", key, raw)))
}

fn set_config_value(cfg: &mut AppConfig, canonical: &str, raw_val: &str) -> CliResult<()> {
    let val = raw_val.trim();
    match canonical {
        "offline-mode" => {
            cfg.network_offline_mode = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "auto-update-enabled" => {
            cfg.auto_update_enabled = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "auto-update-interval-hours" => cfg.auto_update_interval_hours = parse_u32(val, canonical)?,
        "auto-update-include-prerelease" => {
            cfg.auto_update_include_prerelease = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "auto-config" => cfg.auto_config = parse_cli_bool(val).map_err(CliError::Usage)?,
        "auto-startup" => cfg.auto_startup = parse_cli_bool(val).map_err(CliError::Usage)?,
        "temperature-unit" => match val.to_ascii_lowercase().as_str() {
            "c" | "celsius" | "°c" => cfg.temperature_use_fahrenheit = false,
            "f" | "fahrenheit" | "°f" => cfg.temperature_use_fahrenheit = true,
            _ => {
                return Err(CliError::Usage(format!(
                    "Invalid temperature-unit '{}': expected C/Celsius or F/Fahrenheit",
                    val
                )));
            }
        },
        "temperature-use-fahrenheit" => {
            cfg.temperature_use_fahrenheit = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "fan-mode" => {
            let mode = FanMode::parse_str(val).ok_or_else(|| {
                CliError::Usage(format!(
                    "Unknown fan-mode '{}'. Valid modes: default, performance, cool, quiet, boot, eco, l0..l8",
                    val
                ))
            })?;
            cfg.custom_preset.mode = mode;
        }
        "fan-program-default" => cfg.fan_program_default = val.to_string(),
        "fan-program-default-alt" => cfg.fan_program_default_alt = val.to_string(),
        "fan-level-max" => cfg.fan_level_max = parse_u16(val, canonical)?,
        "fan-level-min" => cfg.fan_level_min = parse_u16(val, canonical)?,
        "fan-level-use-ec" => {
            cfg.fan_level_use_ec = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "fan-level-need-manual" => {
            cfg.fan_level_need_manual = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "fan-program-shared-temperature" => {
            cfg.fan_program_shared_temperature = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "gpu-power-default" => {
            let lvl = GpuPowerLevel::parse_str(val).ok_or_else(|| {
                CliError::Usage(format!(
                    "Invalid gpu-power-default '{}': expected min, med, or max",
                    val
                ))
            })?;
            cfg.gpu_power_default = format!("{:?}", lvl);
        }
        "ec-fail-limit" => cfg.ec_fail_limit = parse_u16(val, canonical)?,
        "ec-mon-interval" => cfg.ec_mon_interval = parse_u16(val, canonical)?,
        "ec-mutex-timeout" => cfg.ec_mutex_timeout = parse_u16(val, canonical)?,
        "ec-retry-limit" => cfg.ec_retry_limit = parse_u16(val, canonical)?,
        "ec-wait-limit" => cfg.ec_wait_limit = parse_u16(val, canonical)?,
        "bios-error-reporting" => {
            cfg.bios_error_reporting = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "bios-heartbeat-pause-on-battery" => {
            cfg.bios_heartbeat_pause_on_battery = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "bios-heartbeat-interval-ms" => cfg.bios_heartbeat_interval_ms = parse_u32(val, canonical)?,
        "ac-flicker-guard" => {
            cfg.ac_flicker_guard = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "ac-flicker-hold-ms" => cfg.ac_flicker_hold_ms = parse_u32(val, canonical)?,
        "battery-glitch-guard" => {
            cfg.battery_glitch_guard = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "battery-glitch-drop-percent" => {
            cfg.battery_glitch_drop_percent = parse_u8(val, canonical)?
        }
        "battery-glitch-hold-ms" => cfg.battery_glitch_hold_ms = parse_u32(val, canonical)?,
        "thermal-panic-enabled" => {
            cfg.thermal_panic_enabled = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "thermal-panic-temperature" => cfg.thermal_panic_temperature = parse_u8(val, canonical)?,
        "thermal-panic-hysteresis" => cfg.thermal_panic_hysteresis = parse_u8(val, canonical)?,
        "display-off-keep-awake" => {
            cfg.display_off_keep_awake = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "fan-data-pipe-server" => {
            cfg.fan_data_pipe_server = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "preset-refresh-rate-high" => cfg.preset_refresh_rate_high = parse_u16(val, canonical)?,
        "preset-refresh-rate-low" => cfg.preset_refresh_rate_low = parse_u16(val, canonical)?,
        "update-monitor-interval-ms" => cfg.update_monitor_interval_ms = parse_u32(val, canonical)?,
        "advanced-mode" => cfg.advanced_mode = parse_cli_bool(val).map_err(CliError::Usage)?,
        "gui-close-window-exit" => {
            cfg.gui_close_window_exit = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "gui-dynamic-icon" => {
            cfg.gui_dynamic_icon = parse_cli_bool(val).map_err(CliError::Usage)?
        }
        "gui-stay-on-top" => cfg.gui_stay_on_top = parse_cli_bool(val).map_err(CliError::Usage)?,
        other => {
            return Err(CliError::Config(format!("Unknown config key '{}'", other)));
        }
    }
    cfg.sanitize_bounds();
    Ok(())
}

fn check_config_path_writable(path: &Path) -> bool {
    if path.exists() {
        return std::fs::OpenOptions::new().append(true).open(path).is_ok();
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        if parent.is_dir() {
            let probe = parent.join(format!(".omenmon-cfg-probe.{}.tmp", std::process::id()));
            return match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe)
            {
                Ok(f) => {
                    drop(f);
                    let _ = std::fs::remove_file(&probe);
                    true
                }
                Err(_) => false,
            };
        }
        // Directory does not exist yet: check nearest existing ancestor for writeability
        let mut cur = parent;
        while let Some(anc) = cur.parent() {
            if anc.is_dir() {
                let probe = anc.join(format!(".omenmon-cfg-probe.{}.tmp", std::process::id()));
                return match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&probe)
                {
                    Ok(f) => {
                        drop(f);
                        let _ = std::fs::remove_file(&probe);
                        true
                    }
                    Err(_) => false,
                };
            }
            cur = anc;
        }
    }
    false
}

fn source_label(source: Option<ConfigPathSource>) -> &'static str {
    match source {
        Some(ConfigPathSource::EnvVar) => "Env",
        Some(ConfigPathSource::PortableExeDir) => "Portable",
        Some(ConfigPathSource::ProgramData) => "ProgramData",
        Some(ConfigPathSource::AppData) => "AppData",
        None => "CliFlag",
    }
}

pub fn execute_config_command(ctx: &mut CliContext, args: &ConfigArgs) -> CliResult<Value> {
    let sub = args
        .args
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "path".to_string());

    match sub.as_str() {
        "path" => execute_config_path(ctx),
        "get" | "list" => execute_config_get(ctx, args.args.get(1).map(String::as_str)),
        "set" => execute_config_set(ctx, &args.args[1..]),
        "reset" => execute_config_reset(ctx, args.yes),
        other => Err(CliError::Usage(format!(
            "Unknown config action '{}'. Valid actions: path, get [KEY], set <KEY> <VALUE>, reset [--yes]",
            other
        ))),
    }
}

fn execute_config_path(ctx: &mut CliContext) -> CliResult<Value> {
    let (resolved_path, source_str) = if let Some(ref p) = ctx.config_path {
        (p.clone(), source_label(ctx.config_path_source))
    } else if let Some(resolved) = omenmon_core::resolve_default_config_path() {
        (resolved.path, source_label(Some(resolved.source)))
    } else {
        return Err(CliError::Config(
            "Unable to resolve default OmenMon.xml configuration path".into(),
        ));
    };

    let exists = resolved_path.is_file();
    let writable = check_config_path_writable(&resolved_path);

    if !ctx.json {
        let mut table = create_styled_table_with_color(&["Property", "Value"], ctx.color);
        table.add_row(vec![
            Cell::new("Config Path"),
            Cell::new(resolved_path.display().to_string()),
        ]);
        table.add_row(vec![Cell::new("Source"), Cell::new(source_str)]);
        table.add_row(vec![
            Cell::new("Exists"),
            Cell::new(if exists { "Yes" } else { "No" }),
        ]);
        table.add_row(vec![
            Cell::new("Writable"),
            Cell::new(if writable { "Yes" } else { "No" }),
        ]);
        writeln!(ctx.out, "{}", table)?;
    }

    Ok(json!({
        "action": "path",
        "path": resolved_path.display().to_string(),
        "source": source_str,
        "exists": exists,
        "writable": writable,
    }))
}

fn execute_config_get(ctx: &mut CliContext, key_opt: Option<&str>) -> CliResult<Value> {
    if let Some(raw_key) = key_opt {
        let canonical = normalize_key(raw_key).ok_or_else(|| {
            CliError::Config(format!(
                "Unknown configuration key '{}'. Run 'omenmon config get' to list all keys.",
                raw_key
            ))
        })?;
        let val = get_config_value(&ctx.config, canonical);
        if !ctx.json {
            writeln!(ctx.out, "{} = {}", canonical, format_json_scalar(&val))?;
        }
        return Ok(json!({
            "action": "get",
            "key": canonical,
            "value": val,
        }));
    }

    let mut table = create_styled_table_with_color(&["Key", "Value"], ctx.color);
    let mut map = Map::new();
    for &key in SUPPORTED_CONFIG_KEYS {
        let val = get_config_value(&ctx.config, key);
        table.add_row(vec![Cell::new(key), Cell::new(format_json_scalar(&val))]);
        map.insert(key.to_string(), val);
    }

    if !ctx.json {
        writeln!(ctx.out, "\n=== OmenMon Configuration ===\n")?;
        writeln!(ctx.out, "{}", table)?;
    }

    Ok(json!({
        "action": "get",
        "values": Value::Object(map),
    }))
}

fn execute_config_set(ctx: &mut CliContext, rest: &[String]) -> CliResult<Value> {
    let (raw_key, raw_val) = match rest {
        [pair] => pair.split_once('=').ok_or_else(|| {
            CliError::Usage("Usage: omenmon config set <KEY> <VALUE> (or <KEY>=<VALUE>)".into())
        })?,
        [k, v] => (k.as_str(), v.as_str()),
        _ => {
            return Err(CliError::Usage(
                "Usage: omenmon config set <KEY> <VALUE>".into(),
            ));
        }
    };

    let canonical = normalize_key(raw_key).ok_or_else(|| {
        CliError::Config(format!(
            "Unknown configuration key '{}'. Run 'omenmon config get' to list all keys.",
            raw_key
        ))
    })?;

    let previous = get_config_value(&ctx.config, canonical);
    set_config_value(&mut ctx.config, canonical, raw_val)?;
    let updated = get_config_value(&ctx.config, canonical);
    ctx.save_config()?;

    let path_str = ctx
        .config_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "OmenMon.xml".into());

    if !ctx.json {
        writeln!(
            ctx.out,
            "Updated '{}' = {} (was: {}); saved to {}.",
            canonical,
            format_json_scalar(&updated),
            format_json_scalar(&previous),
            path_str
        )?;
    }

    Ok(json!({
        "action": "set",
        "key": canonical,
        "previous": previous,
        "value": updated,
        "path": path_str,
    }))
}

fn execute_config_reset(ctx: &mut CliContext, yes: bool) -> CliResult<Value> {
    if !yes {
        if ctx.json {
            return Err(CliError::Usage(
                "Pass --yes to confirm configuration reset in --json mode.".into(),
            ));
        }
        write!(
            ctx.err,
            "Reset OmenMon.xml settings to safe defaults (preserving motherboard database)? [y/N]: "
        )?;
        let _ = ctx.err.flush();
        let reply = ctx.read_stdin_line()?;
        if !matches!(reply.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            writeln!(ctx.out, "Configuration reset cancelled.")?;
            return Ok(json!({
                "action": "reset",
                "reset": false,
                "cancelled": true,
            }));
        }
    }

    let preserved_models = ctx.config.models.len();
    ctx.config.reset_safe_defaults();
    ctx.save_config()?;

    let path_str = ctx
        .config_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "OmenMon.xml".into());

    if !ctx.json {
        writeln!(
            ctx.out,
            "Configuration reset to safe defaults ({} motherboard models preserved) and saved to {}.",
            preserved_models, path_str
        )?;
    }

    Ok(json!({
        "action": "reset",
        "reset": true,
        "models_preserved": preserved_models,
        "path": path_str,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockTaskBackend, SharedBuffer};
    use tempfile::TempDir;

    #[test]
    fn test_config_path_get_set_and_reset_roundtrip() {
        let dir = TempDir::new().unwrap();
        let cfg_path = dir.path().join("OmenMon.xml");

        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_config_path(Some(cfg_path.clone()))
        .with_config_path_source(Some(ConfigPathSource::ProgramData));

        // 1. config path
        let path_val = execute_config_command(
            &mut ctx,
            &ConfigArgs {
                args: vec!["path".into()],
                yes: false,
            },
        )
        .unwrap();
        assert_eq!(path_val["source"], "ProgramData");
        assert_eq!(path_val["writable"], true);
        assert!(out.as_string().contains("ProgramData"));

        // 2. config set offline-mode true & temperature-unit F & ec-fail-limit 25
        let set_off = execute_config_command(
            &mut ctx,
            &ConfigArgs {
                args: vec!["set".into(), "offline-mode".into(), "true".into()],
                yes: false,
            },
        )
        .unwrap();
        assert_eq!(set_off["key"], "offline-mode");
        assert_eq!(set_off["value"], true);
        assert!(cfg_path.exists());

        execute_config_command(
            &mut ctx,
            &ConfigArgs {
                args: vec!["set".into(), "temperature-unit".into(), "F".into()],
                yes: false,
            },
        )
        .unwrap();
        execute_config_command(
            &mut ctx,
            &ConfigArgs {
                args: vec!["set".into(), "ec-fail-limit=25".into()],
                yes: false,
            },
        )
        .unwrap();

        // Reload from disk to verify persistence
        let reloaded = AppConfig::load_from_path(&cfg_path).unwrap();
        assert!(reloaded.network_offline_mode);
        assert!(reloaded.temperature_use_fahrenheit);
        assert_eq!(reloaded.ec_fail_limit, 25);

        // 3. config get
        let get_val = execute_config_command(
            &mut ctx,
            &ConfigArgs {
                args: vec!["get".into(), "network-offline-mode".into()],
                yes: false,
            },
        )
        .unwrap();
        assert_eq!(get_val["key"], "offline-mode");
        assert_eq!(get_val["value"], true);

        // 4. config reset --yes restores defaults while preserving model DB
        let reset_val = execute_config_command(
            &mut ctx,
            &ConfigArgs {
                args: vec!["reset".into()],
                yes: true,
            },
        )
        .unwrap();
        assert_eq!(reset_val["reset"], true);
        assert!(!ctx.config.network_offline_mode);
        assert!(!ctx.config.temperature_use_fahrenheit);
        assert!(ctx.config.models.len() >= 60);
    }

    #[test]
    fn test_config_unknown_key_returns_exit_3_and_json_reset_requires_yes() {
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_json(true);

        let err = execute_config_command(
            &mut ctx,
            &ConfigArgs {
                args: vec!["get".into(), "nonexistent-setting".into()],
                yes: false,
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 3);

        let err_reset = execute_config_command(
            &mut ctx,
            &ConfigArgs {
                args: vec!["reset".into()],
                yes: false,
            },
        )
        .unwrap_err();
        assert_eq!(err_reset.exit_code(), 2);
    }
}
