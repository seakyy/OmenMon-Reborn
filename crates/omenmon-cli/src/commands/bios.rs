use crate::args::{BiosArgs, parse_cli_bool};
use crate::commands::CliContext;
use crate::commands::ec::parse_u64_literal;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table_with_color;
use comfy_table::Cell;
use omenmon_core::diag::REDACTED_SERIAL;
use omenmon_core::hw::bios_types::*;
use omenmon_core::hw::fan_curve::{LEVEL_MAX_DEFAULT, resolve_writable_ceiling};
use omenmon_core::hw::preset::PlatformPreset;
use omenmon_core::hw::traits::{BiosClient, WmiSysInfo};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

/// Resolved BIOS parameters built from modern flags and positional `ops` (fixes `too_many_arguments`).
#[derive(Debug, Default)]
pub struct BiosParams {
    pub fan_mode: Option<String>,
    pub fan_max: Option<bool>,
    pub force: bool,
    pub fan_level: Option<String>,
    pub fan_table: Option<String>,
    pub gpu_mode: Option<String>,
    pub gpu_power: Option<String>,
    pub backlight: Option<bool>,
    pub color: Option<String>,
    pub anim: Option<String>,
    pub pl1: Option<u8>,
    pub pl4: Option<u8>,
    pub plgpu: Option<u8>,
    pub xmp: Option<bool>,
    pub idle: Option<bool>,
    pub with_serial: bool,
    pub queries: Vec<String>,
}

fn parse_u8_cli_value(raw: &str, label: &str) -> CliResult<u8> {
    let parsed = parse_u64_literal(raw).map_err(|_| {
        CliError::Usage(format!(
            "Invalid {} value '{}' (expected 0..=255)",
            label, raw
        ))
    })?;
    u8::try_from(parsed).map_err(|_| {
        CliError::Usage(format!(
            "Invalid {} value '{}' (expected 0..=255)",
            label, raw
        ))
    })
}

impl BiosParams {
    pub fn from_args(args: &BiosArgs) -> CliResult<Self> {
        let mut p = Self {
            fan_mode: args.fanmode.clone(),
            fan_max: args.fanmax,
            force: args.force,
            fan_level: args.fanlevel.clone(),
            fan_table: args.fantable.clone(),
            gpu_mode: args.gpumode.clone(),
            gpu_power: args.gpupower.clone(),
            backlight: args.backlight,
            color: args.color.clone(),
            anim: args.anim.clone(),
            pl1: args.pl1,
            pl4: args.pl4,
            plgpu: args.plgpu,
            xmp: args.xmp,
            idle: args.idle,
            with_serial: args.with_serial,
            queries: Vec::new(),
        };

        for op in &args.ops {
            if let Some((k, v)) = op.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                match key.as_str() {
                    "fanmode" | "performance" | "performancemode" => {
                        p.fan_mode = Some(val.to_string());
                    }
                    "fanmax" | "maxfan" => {
                        p.fan_max = Some(parse_cli_bool(val).map_err(CliError::Usage)?);
                    }
                    "fanlevel" => p.fan_level = Some(val.to_string()),
                    "fantable" => p.fan_table = Some(val.to_string()),
                    "gpumode" => p.gpu_mode = Some(val.to_string()),
                    "gpu" | "gpupower" => p.gpu_power = Some(val.to_string()),
                    "backlight" => {
                        p.backlight = Some(parse_cli_bool(val).map_err(CliError::Usage)?);
                    }
                    "color" | "colortable" => p.color = Some(val.to_string()),
                    "anim" | "animtable" => p.anim = Some(val.to_string()),
                    "cpu:pl1" | "pl1" => {
                        p.pl1 = Some(parse_u8_cli_value(val, "CPU PL1")?);
                    }
                    "cpu:pl4" | "pl4" => {
                        p.pl4 = Some(parse_u8_cli_value(val, "CPU PL4")?);
                    }
                    "cpu:plgpu" | "plgpu" => {
                        p.plgpu = Some(parse_u8_cli_value(val, "CPU PLGPU")?);
                    }
                    "xmp" | "memoryxmp" => {
                        p.xmp = Some(parse_cli_bool(val).map_err(CliError::Usage)?);
                    }
                    "idle" => {
                        p.idle = Some(parse_cli_bool(val).map_err(CliError::Usage)?);
                    }
                    _ => {
                        return Err(CliError::Usage(format!(
                            "Unrecognized BIOS operation: '{}'",
                            op
                        )));
                    }
                }
            } else {
                p.queries.push(op.trim().to_string());
            }
        }

        Ok(p)
    }

    fn has_writes(&self) -> bool {
        self.fan_mode.is_some()
            || self.fan_max.is_some()
            || self.fan_level.is_some()
            || self.fan_table.is_some()
            || self.gpu_mode.is_some()
            || self.gpu_power.is_some()
            || self.backlight.is_some()
            || self.color.is_some()
            || self.anim.is_some()
            || self.pl1.is_some()
            || self.pl4.is_some()
            || self.plgpu.is_some()
            || self.xmp.is_some()
            || self.idle.is_some()
    }
}

fn resolve_preset_for_board(ctx: &CliContext, board_id: &str) -> PlatformPreset {
    if let Some(found) = ctx.config.find_model(board_id) {
        found.clone()
    } else {
        let mut preset = PlatformPreset::default_2022();
        if !board_id.trim().is_empty() {
            preset.product_id = board_id.trim().to_string();
        }
        preset
    }
}

pub fn execute_bios_command(ctx: &mut CliContext, args: &BiosArgs) -> CliResult<Value> {
    let params = BiosParams::from_args(args)?;

    // Validate write inputs before connecting to hardware
    let parsed_fan_mode = match &params.fan_mode {
        Some(s) => Some(FanMode::parse_str(s).ok_or_else(|| {
            CliError::Usage(format!(
                "Unknown fan mode '{}'. Valid modes: default, performance, cool, quiet, boot, eco, l0..l8",
                s
            ))
        })?),
        None => None,
    };
    let parsed_fan_level = match &params.fan_level {
        Some(s) => Some(parse_fan_level_pair(s)?),
        None => None,
    };
    let parsed_fan_table = match &params.fan_table {
        Some(s) => Some(parse_fan_table(s)?),
        None => None,
    };
    let parsed_gpu_mode = match &params.gpu_mode {
        Some(s) => Some(GpuMode::parse_str(s).ok_or_else(|| {
            CliError::Usage(format!(
                "Unknown GPU mode '{}'. Valid modes: hybrid, discrete, optimus",
                s
            ))
        })?),
        None => None,
    };
    let parsed_gpu_power = match &params.gpu_power {
        Some(s) => Some(GpuPowerLevel::parse_str(s).ok_or_else(|| {
            CliError::Usage(format!(
                "Unknown GPU power level '{}'. Valid levels: min, med, max",
                s
            ))
        })?),
        None => None,
    };
    let parsed_color_table = match &params.color {
        Some(s) => Some(parse_color_table(s, &ctx.config.color_presets)?),
        None => None,
    };
    let parsed_anim_table = match &params.anim {
        Some(s) => Some(parse_anim_table(s)?),
        None => None,
    };

    // Validate query names before touching hardware
    for q in &params.queries {
        validate_query_field(q)?;
    }

    let bios = ctx.bios().ok_or_else(|| {
        let detail = ctx
            .bios_init_error()
            .map(|e| format!(" ({})", e))
            .unwrap_or_default();
        CliError::Bios(format!(
            "Error connecting to BIOS WMI interface{}. Running as Administrator is required for low-level WMI BIOS methods.",
            detail
        ))
    })?;
    let wmi = ctx.wmi();

    let board_id = wmi
        .as_ref()
        .and_then(|w| w.get_baseboard().ok())
        .map(|b| b.product)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| bios.board_id().to_string());
    let preset = resolve_preset_for_board(ctx, &board_id);
    let configured_max = ctx.config.fan_level_max.min(LEVEL_MAX_DEFAULT as u16) as u8;
    let ceiling = resolve_writable_ceiling(&preset, configured_max);

    // Enforce board-aware writable fan ceiling before issuing any hardware writes
    if let Some((f1, f2)) = parsed_fan_level
        && (f1 > ceiling || f2 > ceiling)
    {
        return Err(CliError::Usage(format!(
            "Fan level ({}, {}) out of bounds: valid range for board '{}' is 0..={} (0.0..={:.1} krpm)",
            f1,
            f2,
            board_id,
            ceiling,
            f64::from(ceiling) / 10.0
        )));
    }

    // Enforce board-aware writable ceiling (0..=55, or 0..=54 on freeze boards) on every --fantable row
    if let Some(ref table) = parsed_fan_table {
        if table.levels.is_empty() {
            return Err(CliError::Usage(
                "Fan table must contain at least one level entry".into(),
            ));
        }
        if table.levels.len() > 42 {
            return Err(CliError::Usage(format!(
                "Fan table has {} entries (max 42)",
                table.levels.len()
            )));
        }
        for (idx, entry) in table.levels.iter().enumerate() {
            if entry.fan1_level > ceiling || entry.fan2_level > ceiling {
                return Err(CliError::Usage(format!(
                    "Fan table entry #{} level ({}, {}) out of bounds: valid range for board '{}' is 0..={} (0.0..={:.1} krpm)",
                    idx + 1,
                    entry.fan1_level,
                    entry.fan2_level,
                    board_id,
                    ceiling,
                    f64::from(ceiling) / 10.0
                )));
            }
        }
    }

    // Enforce/warn HasMaxFanFreeze safety guard on affected boards when enabling Max Fan
    let mut freeze_warning: Option<String> = None;
    if params.fan_max == Some(true) && preset.has_max_fan_freeze() {
        let msg = format!(
            "Board '{}' is on the HasMaxFanFreeze list: enabling 100% max fan can lock the EC fan controller until reboot (safe manual ceiling is {}).",
            board_id, ceiling
        );
        if !params.force {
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

    if let Some(mode) = parsed_fan_mode {
        bios.set_fan_mode(mode)?;
        applied.insert("fan_mode".into(), json!(format!("{:?}", mode)));
        if !ctx.json {
            writeln!(ctx.out, "Fan performance mode set to {:?}.", mode)?;
        }
    }

    if let Some(enable) = params.fan_max {
        bios.set_max_fan(enable)?;
        applied.insert("fan_max".into(), json!(enable));
        if !ctx.json {
            writeln!(ctx.out, "Max fan mode set to {}.", enable)?;
        }
    }

    if let Some((f1, f2)) = parsed_fan_level {
        bios.set_fan_level(f1, f2)?;
        applied.insert("fan_level".into(), json!([f1, f2]));
        if !ctx.json {
            writeln!(ctx.out, "Fan levels set to CPU={}, GPU={}.", f1, f2)?;
        }
    }

    if let Some(ref table) = parsed_fan_table {
        bios.set_fan_table(table)?;
        applied.insert("fan_table".into(), serde_json::to_value(table)?);
        if !ctx.json {
            writeln!(
                ctx.out,
                "Fan table updated ({} fans, {} levels).",
                table.fan_count, table.level_count
            )?;
        }
    }

    if let Some(mode) = parsed_gpu_mode {
        bios.set_gpu_mode(mode)?;
        applied.insert("gpu_mode".into(), json!(format!("{:?}", mode)));
        if !ctx.json {
            writeln!(
                ctx.out,
                "Graphics mode set to {:?}. Reboot required for changes to take effect.",
                mode
            )?;
        }
    }

    if let Some(level) = parsed_gpu_power {
        let power = GpuPowerData::from_level(level);
        let interval = Duration::from_millis(u64::from(ctx.config.gpu_power_set_interval));
        bios.set_gpu_power_with_interval(&power, interval)?;
        applied.insert("gpu_power".into(), json!(format!("{:?}", level)));
        if !ctx.json {
            writeln!(ctx.out, "GPU power level set to {:?}.", level)?;
        }
    }

    if let Some(enable) = params.backlight {
        let b = if enable {
            Backlight::On
        } else {
            Backlight::Off
        };
        bios.set_backlight(b)?;
        applied.insert("backlight".into(), json!(format!("{:?}", b)));
        if !ctx.json {
            writeln!(ctx.out, "Keyboard backlight set to {:?}.", b)?;
        }
    }

    if let Some(ref table) = parsed_color_table {
        bios.set_color_table(table)?;
        let hexes: Vec<String> = table
            .zones
            .iter()
            .map(|z| format!("#{}", z.to_hex()))
            .collect();
        applied.insert("color_table".into(), json!(hexes));
        if !ctx.json {
            writeln!(ctx.out, "Keyboard RGB zones set to {}.", hexes.join(" | "))?;
        }
    }

    if let Some(ref anim) = parsed_anim_table {
        bios.set_anim_table(anim)?;
        applied.insert("anim_bytes".into(), json!(anim.raw.len()));
        if !ctx.json {
            writeln!(
                ctx.out,
                "Keyboard animation table updated ({} bytes).",
                anim.raw.len()
            )?;
        }
    }

    if let Some(val) = params.pl1 {
        bios.set_cpu_power1(val)?;
        applied.insert("cpu_pl1".into(), json!(val));
        if !ctx.json {
            writeln!(ctx.out, "CPU PL1 limit set to {} W.", val)?;
        }
    }

    if let Some(val) = params.pl4 {
        bios.set_cpu_power4(val)?;
        applied.insert("cpu_pl4".into(), json!(val));
        if !ctx.json {
            writeln!(ctx.out, "CPU PL4 limit set to {} W.", val)?;
        }
    }

    if let Some(val) = params.plgpu {
        bios.set_cpu_power_with_gpu(val)?;
        applied.insert("cpu_plgpu".into(), json!(val));
        if !ctx.json {
            writeln!(ctx.out, "CPU PL with GPU limit set to {} W.", val)?;
        }
    }

    if let Some(enable) = params.xmp {
        bios.set_memory_xmp(enable)?;
        applied.insert("xmp".into(), json!(enable));
        if !ctx.json {
            writeln!(ctx.out, "Memory XMP set to {}.", enable)?;
        }
    }

    if let Some(enable) = params.idle {
        bios.set_idle(enable)?;
        applied.insert("idle".into(), json!(enable));
        if !ctx.json {
            writeln!(ctx.out, "Idle mode set to {}.", enable)?;
        }
    }

    let warning = bios.last_warning();
    if let Some(ref w) = warning
        && !ctx.json
        && params.has_writes()
    {
        writeln!(ctx.err, "BIOS Warning: {}", w)?;
    }

    // Single-field or multi-field targeted queries
    if !params.queries.is_empty() {
        let mut queried = Map::new();
        for q in &params.queries {
            let (key, val, display) =
                query_single_field(bios.as_ref(), wmi.as_deref(), q, params.with_serial)?;
            queried.insert(key.to_string(), val);
            if !ctx.json {
                writeln!(ctx.out, "{}: {}", key, display)?;
            }
        }
        if !params.has_writes() {
            if let Some(ref w) = warning {
                queried.insert("last_warning".into(), json!(w));
                if !ctx.json {
                    writeln!(ctx.err, "BIOS Warning: {}", w)?;
                }
            }
            return Ok(Value::Object(queried));
        }
        return Ok(json!({
            "applied": Value::Object(applied),
            "queried": Value::Object(queried),
            "last_warning": warning,
            "freeze_warning": freeze_warning,
        }));
    }

    if params.has_writes() {
        return Ok(json!({
            "applied": Value::Object(applied),
            "last_warning": warning,
            "freeze_warning": freeze_warning,
        }));
    }

    // No writes and no targeted queries -> full BIOS status report
    query_full_bios_status(ctx, bios.as_ref(), wmi.as_deref())
}

fn parse_fan_level_pair(s: &str) -> CliResult<(u8, u8)> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 2 {
        return Err(CliError::Usage(format!(
            "Invalid format for fanlevel '{}'. Expected 'cpu,gpu' e.g. '35,40'",
            s
        )));
    }
    let f1 = parse_u8_cli_value(parts[0].trim(), "CPU fan level")?;
    let f2 = parse_u8_cli_value(parts[1].trim(), "GPU fan level")?;
    Ok((f1, f2))
}

/// Resolves a named preset from `<ColorPresets>` (with `_` -> ` ` fallback) or parses
/// a single `RRGGBB` / 4-zone `Z1:Z2:Z3:Z4` hex color table strictly.
pub(crate) fn parse_color_table(
    input: &str,
    presets: &BTreeMap<String, String>,
) -> CliResult<ColorTable> {
    let trimmed = input.trim();
    let spaced = trimmed.replace('_', " ");
    let resolved = presets
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(trimmed) || k.eq_ignore_ascii_case(&spaced))
        .map(|(_, v)| v.as_str())
        .unwrap_or(trimmed);

    let parts: Vec<&str> = resolved.split(':').collect();
    let mut table = ColorTable::default();
    if parts.len() == 1 {
        let c = RgbColor::from_hex(parts[0]).ok_or_else(|| {
            CliError::Usage(format!(
                "Invalid hex color or preset '{}'. Expected preset name, 6-digit RRGGBB (e.g. FF8800), or 'Z1:Z2:Z3:Z4'",
                input
            ))
        })?;
        table.zones = [c; 4];
        Ok(table)
    } else if parts.len() == 4 {
        for (idx, part) in parts.iter().enumerate() {
            let c = RgbColor::from_hex(part).ok_or_else(|| {
                CliError::Usage(format!(
                    "Invalid hex color '{}' in zone {}. Expected 6-digit RRGGBB for all 4 zones",
                    part,
                    idx + 1
                ))
            })?;
            table.zones[idx] = c;
        }
        Ok(table)
    } else {
        Err(CliError::Usage(format!(
            "Invalid color format '{}'. Expected preset name, 'RRGGBB', or 4 colon-separated zones 'Z1:Z2:Z3:Z4'",
            input
        )))
    }
}

fn parse_anim_table(hex_str: &str) -> CliResult<AnimTable> {
    let cleaned: String = hex_str
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':' && *c != ',' && *c != '-')
        .collect();
    let stripped = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
        .unwrap_or(&cleaned);
    if !stripped.is_ascii() || stripped.is_empty() || !stripped.len().is_multiple_of(2) {
        return Err(CliError::Usage(format!(
            "Invalid anim hex payload '{}': expected even number of ASCII hex digits",
            hex_str
        )));
    }
    let byte_len = stripped.len() / 2;
    if byte_len > 128 {
        return Err(CliError::Usage(format!(
            "Anim table payload too large ({} bytes, max 128)",
            byte_len
        )));
    }
    let mut bytes = Vec::with_capacity(byte_len);
    for i in (0..stripped.len()).step_by(2) {
        let b = u8::from_str_radix(&stripped[i..i + 2], 16).map_err(|_| {
            CliError::Usage(format!(
                "Invalid hex byte '{}' in anim table",
                &stripped[i..i + 2]
            ))
        })?;
        bytes.push(b);
    }
    Ok(AnimTable::from_bytes(&bytes))
}

fn parse_fan_table_triples<'a>(entries: impl Iterator<Item = &'a str>) -> CliResult<Vec<FanLevel>> {
    let mut levels = Vec::new();
    for entry in entries.filter(|e| !e.trim().is_empty()) {
        let nums: Vec<&str> = entry.split(',').collect();
        if nums.len() != 3 {
            return Err(CliError::Usage(format!(
                "Invalid fantable entry '{}': expected 'fan1,fan2,temp'",
                entry
            )));
        }
        let fan1_level = parse_u8_cli_value(nums[0].trim(), "fan1 level in fantable")?;
        let fan2_level = parse_u8_cli_value(nums[1].trim(), "fan2 level in fantable")?;
        let temperature = parse_u8_cli_value(nums[2].trim(), "temperature in fantable")?;
        levels.push(FanLevel {
            fan1_level,
            fan2_level,
            temperature,
        });
    }
    if levels.is_empty() {
        return Err(CliError::Usage(
            "Fan table must contain at least one 'fan1,fan2,temp' entry".into(),
        ));
    }
    if levels.len() > 42 {
        return Err(CliError::Usage(format!(
            "Fan table has {} entries (max 42)",
            levels.len()
        )));
    }
    Ok(levels)
}

fn parse_fan_table(raw: &str) -> CliResult<FanTable> {
    let trimmed = raw.trim();
    if trimmed.contains(',') {
        // Distinguish modern `<fanCount>:<f1,f2,temp>;...` vs C# `<f1,f2,temp>[:<f1,f2,temp>...]`
        if let Some((head, tail)) = trimmed.split_once(':')
            && !head.contains(',')
        {
            let fan_count = parse_u8_cli_value(head.trim(), "fan_count in fantable")?;
            let levels = parse_fan_table_triples(tail.split([';', ':']))?;
            return Ok(FanTable {
                fan_count,
                level_count: levels.len() as u8,
                levels,
            });
        }

        // C# v1.6.2 format: `f1,f2,temp[:f1,f2,temp...]` (or semicolon-separated triples)
        let levels = parse_fan_table_triples(trimmed.split([':', ';']))?;
        return Ok(FanTable {
            fan_count: 2,
            level_count: levels.len() as u8,
            levels,
        });
    }

    // Otherwise parse hex bytes directly into FanTable::from_bytes
    let cleaned: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    let stripped = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
        .unwrap_or(&cleaned);
    if !stripped.is_ascii()
        || stripped.len() < 4
        || !stripped.len().is_multiple_of(2)
        || stripped.len() > 256
    {
        return Err(CliError::Usage(format!(
            "Invalid fantable '{}'. Expected 'f1,f2,temp:...', 'fanCount:f1,f2,temp;...', or ASCII hex bytes",
            raw
        )));
    }
    let mut bytes = Vec::with_capacity(stripped.len() / 2);
    for i in (0..stripped.len()).step_by(2) {
        let b = u8::from_str_radix(&stripped[i..i + 2], 16)
            .map_err(|_| CliError::Usage(format!("Invalid hex byte in fantable '{}'", raw)))?;
        bytes.push(b);
    }
    Ok(FanTable::from_bytes(&bytes))
}

fn validate_query_field(field: &str) -> CliResult<()> {
    match field.trim().to_ascii_lowercase().as_str() {
        "adapter" | "anim" | "animtable" | "backlight" | "hasbacklight" | "board" | "baseboard"
        | "borndate" | "bod" | "color" | "colortable" | "fancount" | "fanlevel" | "fanmax"
        | "maxfan" | "fantable" | "fantype" | "gpumode" | "gpu" | "gpupower" | "hasoverclock"
        | "overclock" | "hasmemoryoverclock" | "memoryoverclock" | "xmp" | "hasundervolt"
        | "hasundervoltbios" | "undervolt" | "kbdtype" | "system" | "systemdata" | "temp"
        | "temperature" | "throttling" => Ok(()),
        other => Err(CliError::Usage(format!(
            "Unknown BIOS query field '{}'",
            other
        ))),
    }
}

fn fan_type_nibble_name(n: u8) -> &'static str {
    match n {
        0 => "Unsupported",
        1 => "CPU",
        2 => "GPU",
        3 => "Exhaust",
        4 => "Pump",
        5 => "Intake",
        _ => "Unknown",
    }
}

fn query_single_field(
    bios: &dyn BiosClient,
    wmi: Option<&dyn WmiSysInfo>,
    field: &str,
    with_serial: bool,
) -> CliResult<(&'static str, Value, String)> {
    match field.trim().to_ascii_lowercase().as_str() {
        "adapter" => {
            let v = bios.get_adapter()?;
            Ok((
                "adapter",
                serde_json::to_value(v)?,
                format!("{:?} (0x{:02X})", v, v as u8),
            ))
        }
        "anim" | "animtable" => {
            let v = bios.get_anim_table()?;
            let hex: String = v.raw.iter().map(|b| format!("{:02X}", b)).collect();
            Ok((
                "anim_table",
                json!({ "bytes": v.raw.len(), "hex": hex }),
                format!("{} bytes ({}...)", v.raw.len(), &hex[..hex.len().min(32)]),
            ))
        }
        "backlight" | "hasbacklight" => {
            let supported = bios.has_backlight()?;
            let state = bios.get_backlight().ok();
            let disp = format!(
                "Supported: {}, State: {:?}",
                supported,
                state.unwrap_or(Backlight::Off)
            );
            Ok((
                "backlight",
                json!({ "supported": supported, "state": state }),
                disp,
            ))
        }
        "board" | "baseboard" => {
            if let Some(w) = wmi
                && let Ok(mut bb) = w.get_baseboard()
            {
                if !with_serial {
                    bb.serial_number = REDACTED_SERIAL.to_string();
                }
                let disp = format!(
                    "{} {} (ver {}, S/N {})",
                    bb.manufacturer, bb.product, bb.version, bb.serial_number
                );
                return Ok(("baseboard", serde_json::to_value(bb)?, disp));
            }
            let id = bios.board_id().to_string();
            Ok(("board_id", json!(id), id))
        }
        "borndate" | "bod" => {
            let v = bios.get_born_date()?;
            Ok(("born_date", json!(v), v))
        }
        "color" | "colortable" => {
            let v = bios.get_color_table()?;
            let hexes: Vec<String> = v.zones.iter().map(|z| format!("#{}", z.to_hex())).collect();
            let disp = format!(
                "Z1: {} | Z2: {} | Z3: {} | Z4: {}",
                hexes[0], hexes[1], hexes[2], hexes[3]
            );
            Ok(("color_table", serde_json::to_value(&v)?, disp))
        }
        "fancount" => {
            let v = bios.get_fan_count()?;
            Ok(("fan_count", json!(v), v.to_string()))
        }
        "fanlevel" => {
            let (f1, f2) = bios.get_fan_level()?;
            Ok((
                "fan_level",
                json!([f1, f2]),
                format!(
                    "CPU: 0x{:02X} ({:.1} krpm), GPU: 0x{:02X} ({:.1} krpm)",
                    f1,
                    f64::from(f1) / 10.0,
                    f2,
                    f64::from(f2) / 10.0
                ),
            ))
        }
        "fanmax" | "maxfan" => {
            let v = bios.get_max_fan()?;
            Ok((
                "max_fan",
                json!(v),
                if v { "Enabled" } else { "Disabled" }.into(),
            ))
        }
        "fantable" => {
            let v = bios.get_fan_table()?;
            let summary = format!("{} fans, {} levels", v.fan_count, v.level_count);
            Ok(("fan_table", serde_json::to_value(&v)?, summary))
        }
        "fantype" => {
            let v = bios.get_fan_type()?;
            let f1 = fan_type_nibble_name(v & 0x0F);
            let f2 = fan_type_nibble_name(v >> 4);
            Ok((
                "fan_type",
                json!({ "raw": v, "fan1": f1, "fan2": f2 }),
                format!("0x{:02X} (Fan1={}, Fan2={})", v, f1, f2),
            ))
        }
        "gpumode" => {
            let v = bios.get_gpu_mode()?;
            Ok(("gpu_mode", serde_json::to_value(v)?, format!("{:?}", v)))
        }
        "gpu" | "gpupower" => {
            let v = bios.get_gpu_power()?;
            let disp = format!(
                "Custom TGP: {}, PPAB: {}, State: D{}, PeakTemp: {}",
                v.custom_tgp, v.ppab, v.d_state, v.peak_temperature
            );
            Ok(("gpu_power", serde_json::to_value(v)?, disp))
        }
        "hasoverclock" | "overclock" => {
            let v = bios.has_overclock()?;
            Ok(("has_overclock", json!(v), format!("0x{:02X}", v)))
        }
        "hasmemoryoverclock" | "memoryoverclock" | "xmp" => {
            let v = bios.has_memory_overclock()?;
            Ok(("has_memory_overclock", json!(v), format!("0x{:02X}", v)))
        }
        "hasundervolt" | "hasundervoltbios" | "undervolt" => {
            let v = bios.has_undervolt_bios()?;
            Ok(("has_undervolt_bios", json!(v), format!("0x{:02X}", v)))
        }
        "kbdtype" => {
            let v = bios.get_kbd_type()?;
            Ok((
                "kbd_type",
                serde_json::to_value(v)?,
                format!("{:?} (0x{:02X})", v, v as u8),
            ))
        }
        "system" | "systemdata" => {
            let v = bios.get_system_data()?;
            let disp = format!(
                "ThermalPolicy={}, GpuModeSwitch=0x{:02X} (supported={}), DefaultPL4={}W, BiosOC={}, SupportFlags=0x{:02X}, DefaultPLWithGpu={}W",
                v.thermal_policy,
                v.gpu_mode_switch,
                v.gpu_mode_switch_flags().is_supported(),
                v.default_cpu_power_limit4,
                v.bios_oc,
                v.support_flags,
                v.default_cpu_power_limit_with_gpu
            );
            Ok(("system_data", serde_json::to_value(&v)?, disp))
        }
        "temp" | "temperature" => {
            let v = bios.get_temperature()?;
            Ok(("temperature", json!(v), format!("{} °C", v)))
        }
        "throttling" => {
            let v = bios.get_throttling()?;
            Ok(("throttling", serde_json::to_value(v)?, format!("{:?}", v)))
        }
        other => Err(CliError::Usage(format!(
            "Unknown BIOS query field '{}'",
            other
        ))),
    }
}

fn query_full_bios_status(
    ctx: &mut CliContext,
    bios: &dyn BiosClient,
    wmi: Option<&dyn WmiSysInfo>,
) -> CliResult<Value> {
    let mut table = create_styled_table_with_color(&["Property", "Value", "Notes"], ctx.color);
    let mut obj = Map::new();

    obj.insert("board_id".into(), json!(bios.board_id()));

    if let Some(w) = wmi
        && let Ok(bb) = w.get_baseboard()
    {
        table.add_row(vec![
            Cell::new("Baseboard Product"),
            Cell::new(&bb.product),
            Cell::new("Motherboard model identifier"),
        ]);
        table.add_row(vec![
            Cell::new("Manufacturer"),
            Cell::new(&bb.manufacturer),
            Cell::new(""),
        ]);
        obj.insert("baseboard_product".into(), json!(bb.product));
        obj.insert("baseboard_manufacturer".into(), json!(bb.manufacturer));
    }

    if let Ok(date) = bios.get_born_date() {
        table.add_row(vec![
            Cell::new("Born-on Date (BOD)"),
            Cell::new(&date),
            Cell::new("Factory manufacturing date"),
        ]);
        obj.insert("born_date".into(), json!(date));
    }

    if let Ok(adapter) = bios.get_adapter() {
        table.add_row(vec![
            Cell::new("AC Adapter"),
            Cell::new(format!("{:?} (0x{:02X})", adapter, adapter as u8)),
            Cell::new("Power adapter status"),
        ]);
        obj.insert("adapter".into(), serde_json::to_value(adapter)?);
    }

    if let Ok(count) = bios.get_fan_count() {
        table.add_row(vec![
            Cell::new("Fan Count"),
            Cell::new(count.to_string()),
            Cell::new("Total cooling fans"),
        ]);
        obj.insert("fan_count".into(), json!(count));
    }

    if let Ok(ft) = bios.get_fan_type() {
        let f1 = fan_type_nibble_name(ft & 0x0F);
        let f2 = fan_type_nibble_name(ft >> 4);
        table.add_row(vec![
            Cell::new("Fan Type"),
            Cell::new(format!("0x{:02X} (Fan1={}, Fan2={})", ft, f1, f2)),
            Cell::new("BIOS fan type descriptors"),
        ]);
        obj.insert(
            "fan_type".into(),
            json!({ "raw": ft, "fan1": f1, "fan2": f2 }),
        );
    }

    if let Ok((f1, f2)) = bios.get_fan_level() {
        table.add_row(vec![
            Cell::new("Fan Speed Levels"),
            Cell::new(format!(
                "CPU: 0x{:02X} ({:.1} krpm), GPU: 0x{:02X} ({:.1} krpm)",
                f1,
                f64::from(f1) / 10.0,
                f2,
                f64::from(f2) / 10.0
            )),
            Cell::new("Current active speed setpoints"),
        ]);
        obj.insert("fan_level".into(), json!([f1, f2]));
    }

    if let Ok(ftbl) = bios.get_fan_table() {
        table.add_row(vec![
            Cell::new("Fan Table"),
            Cell::new(format!(
                "{} fans, {} levels",
                ftbl.fan_count, ftbl.level_count
            )),
            Cell::new("Firmware fan curve entries"),
        ]);
        obj.insert("fan_table".into(), serde_json::to_value(&ftbl)?);
    }

    if let Ok(max) = bios.get_max_fan() {
        table.add_row(vec![
            Cell::new("Max Fan Mode"),
            Cell::new(if max { "Enabled" } else { "Disabled" }),
            Cell::new("100% full-throttle override"),
        ]);
        obj.insert("max_fan".into(), json!(max));
    }

    if let Ok(temp) = bios.get_temperature() {
        table.add_row(vec![
            Cell::new("Thermal Sensor"),
            Cell::new(format!("{} °C", temp)),
            Cell::new("BIOS package temperature"),
        ]);
        obj.insert("temperature".into(), json!(temp));
    }

    if let Ok(throttling) = bios.get_throttling() {
        table.add_row(vec![
            Cell::new("Throttling"),
            Cell::new(format!("{:?}", throttling)),
            Cell::new("Performance thermal throttling state"),
        ]);
        obj.insert("throttling".into(), serde_json::to_value(throttling)?);
    }

    if let Ok(gpu_mode) = bios.get_gpu_mode() {
        table.add_row(vec![
            Cell::new("Graphics Mode"),
            Cell::new(format!("{:?}", gpu_mode)),
            Cell::new("Hybrid / Discrete GPU switcher"),
        ]);
        obj.insert("gpu_mode".into(), serde_json::to_value(gpu_mode)?);
    }

    if let Ok(gpu_power) = bios.get_gpu_power() {
        table.add_row(vec![
            Cell::new("GPU Power Profile"),
            Cell::new(format!(
                "Custom TGP: {}, PPAB: {}, State: D{}",
                gpu_power.custom_tgp, gpu_power.ppab, gpu_power.d_state
            )),
            Cell::new("Dynamic boost power configuration"),
        ]);
        obj.insert("gpu_power".into(), serde_json::to_value(gpu_power)?);
    }

    if let Ok(kbd_type) = bios.get_kbd_type() {
        table.add_row(vec![
            Cell::new("Keyboard Type"),
            Cell::new(format!("{:?} (0x{:02X})", kbd_type, kbd_type as u8)),
            Cell::new("BIOS keyboard form factor"),
        ]);
        obj.insert("kbd_type".into(), serde_json::to_value(kbd_type)?);
    }

    if let Ok(has_bl) = bios.has_backlight() {
        let bl_status = bios.get_backlight().unwrap_or(Backlight::Off);
        table.add_row(vec![
            Cell::new("Keyboard Backlight"),
            Cell::new(format!("Supported: {}, State: {:?}", has_bl, bl_status)),
            Cell::new(""),
        ]);
        obj.insert(
            "backlight".into(),
            json!({ "supported": has_bl, "state": bl_status }),
        );
    }

    if let Ok(colors) = bios.get_color_table() {
        let color_summary = format!(
            "Z1: #{:06X} | Z2: #{:06X} | Z3: #{:06X} | Z4: #{:06X}",
            colors.zones[0].to_u32_rgb(),
            colors.zones[1].to_u32_rgb(),
            colors.zones[2].to_u32_rgb(),
            colors.zones[3].to_u32_rgb()
        );
        table.add_row(vec![
            Cell::new("RGB Color Zones"),
            Cell::new(color_summary),
            Cell::new("4-zone keyboard backlight colors"),
        ]);
        obj.insert("color_table".into(), serde_json::to_value(&colors)?);
    }

    if let Ok(anim) = bios.get_anim_table() {
        let nonzero = anim.raw.iter().filter(|&&b| b != 0).count();
        table.add_row(vec![
            Cell::new("Animation Table"),
            Cell::new(format!("{} bytes ({} non-zero)", anim.raw.len(), nonzero)),
            Cell::new("BIOS keyboard animation table"),
        ]);
        obj.insert(
            "anim_table".into(),
            json!({ "bytes": anim.raw.len(), "nonzero_bytes": nonzero }),
        );
    }

    if let Ok(sys) = bios.get_system_data() {
        table.add_row(vec![
            Cell::new("System Data"),
            Cell::new(format!(
                "Policy={}, Mux=0x{:02X}, PL4={}W, PLGpu={}W, OC={}",
                sys.thermal_policy,
                sys.gpu_mode_switch,
                sys.default_cpu_power_limit4,
                sys.default_cpu_power_limit_with_gpu,
                sys.bios_oc
            )),
            Cell::new("BIOS system capability table"),
        ]);
        obj.insert("system_data".into(), serde_json::to_value(&sys)?);
    }

    if let Ok(oc) = bios.has_overclock() {
        table.add_row(vec![
            Cell::new("Has Overclock"),
            Cell::new(format!("0x{:02X}", oc)),
            Cell::new("BIOS CPU overclocking flag"),
        ]);
        obj.insert("has_overclock".into(), json!(oc));
    }

    if let Ok(moc) = bios.has_memory_overclock() {
        table.add_row(vec![
            Cell::new("Has Memory Overclock"),
            Cell::new(format!("0x{:02X}", moc)),
            Cell::new("BIOS memory XMP/overclocking flag"),
        ]);
        obj.insert("has_memory_overclock".into(), json!(moc));
    }

    if let Ok(uv) = bios.has_undervolt_bios() {
        table.add_row(vec![
            Cell::new("Has Undervolt BIOS"),
            Cell::new(format!("0x{:02X}", uv)),
            Cell::new("BIOS CPU undervolt support flag"),
        ]);
        obj.insert("has_undervolt_bios".into(), json!(uv));
    }

    let warning = bios.last_warning();
    if let Some(ref w) = warning {
        table.add_row(vec![
            Cell::new("BIOS Warning"),
            Cell::new(w),
            Cell::new("Firmware safety / readback notice"),
        ]);
    }
    obj.insert("last_warning".into(), json!(warning));

    if !ctx.json {
        writeln!(ctx.out, "\n=== HP Omen / Victus BIOS Hardware Status ===\n")?;
        writeln!(ctx.out, "{}", table)?;
    }

    Ok(Value::Object(obj))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockBios, MockTaskBackend, MockWmi, SharedBuffer};

    #[test]
    fn test_bios_full_query_includes_missing_fields_and_last_warning() {
        let bios = MockBios::new("8BCD");
        *bios.last_warning.lock().unwrap() = Some("Firmware readback mismatch on fan level".into());
        let wmi = MockWmi::new("8BCD", "SECRET123");
        let out = SharedBuffer::new();
        let err = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(err.clone()),
        )
        .with_bios(Some(bios))
        .with_wmi(Some(wmi));

        let val = execute_bios_command(&mut ctx, &BiosArgs::default()).unwrap();
        let text = out.as_string();
        assert!(text.contains("AC Adapter"));
        assert!(text.contains("Fan Type"));
        assert!(text.contains("Fan Table"));
        assert!(text.contains("Keyboard Type"));
        assert!(text.contains("Animation Table"));
        assert!(text.contains("System Data"));
        assert!(text.contains("Has Overclock"));
        assert!(text.contains("Has Memory Overclock"));
        assert!(text.contains("Has Undervolt BIOS"));
        assert!(text.contains("Firmware readback mismatch on fan level"));
        assert_eq!(
            val["last_warning"].as_str(),
            Some("Firmware readback mismatch on fan level")
        );
    }

    #[test]
    fn test_bios_rgb_validation_rejects_bad_zone() {
        let bios = MockBios::new("8BCD");
        let out = SharedBuffer::new();
        let err = SharedBuffer::new();
        let mut ctx = CliContext::mock(MockTaskBackend::new(), Box::new(out), Box::new(err))
            .with_bios(Some(bios));

        let bad_args = BiosArgs {
            color: Some("FF0000:00FF00:NOTHEX:FFFFFF".into()),
            ..Default::default()
        };
        let err = execute_bios_command(&mut ctx, &bad_args).unwrap_err();
        assert!(err.to_string().contains("zone 3"));
    }

    #[test]
    fn test_bios_writes_anim_fantable_gpu_plgpu_and_single_query() {
        let bios = MockBios::new("8BCD");
        let out = SharedBuffer::new();
        let err = SharedBuffer::new();
        let cfg = omenmon_core::config::AppConfig {
            gpu_power_set_interval: 350,
            ..Default::default()
        };
        let mut ctx =
            CliContext::mock(MockTaskBackend::new(), Box::new(out.clone()), Box::new(err))
                .with_bios(Some(bios.clone()))
                .with_config(cfg)
                .with_json(true);

        let args = BiosArgs {
            ops: vec![
                "gpu=max".into(),
                "cpu:plgpu=55".into(),
                "anim=DEADBEEF".into(),
                "fantable=2:20,20,40;50,50,80".into(),
                "Adapter".into(),
            ],
            ..Default::default()
        };
        let val = execute_bios_command(&mut ctx, &args).unwrap();
        assert_eq!(val["applied"]["gpu_power"], "Maximum");
        assert_eq!(val["applied"]["cpu_plgpu"], 55);
        assert_eq!(val["queried"]["adapter"], "MeetsRequirement");
        assert_eq!(bios.gpu_power.lock().unwrap().ppab, 1);
        assert_eq!(
            *bios.last_gpu_power_interval.lock().unwrap(),
            Some(Duration::from_millis(350))
        );
        assert_eq!(bios.cpu_power_calls.lock().unwrap()[0].limit_with_gpu, 55);
        assert_eq!(bios.anim_table.lock().unwrap().raw[0], 0xDE);
        assert_eq!(bios.fan_table.lock().unwrap().level_count, 2);
    }

    #[test]
    fn test_bios_performancemode_color_preset_and_csharp_fantable() {
        let bios = MockBios::new("8BCD");
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios.clone()))
        .with_json(true);

        let args = BiosArgs {
            ops: vec![
                "performancemode=performance".into(),
                "color=All_Amber".into(),
                "fantable=20,20,40:35,40,65:50,52,85".into(),
            ],
            ..Default::default()
        };
        let val = execute_bios_command(&mut ctx, &args).unwrap();
        assert_eq!(val["applied"]["fan_mode"], "Performance");
        assert_eq!(*bios.fan_mode.lock().unwrap(), FanMode::Performance);

        let ct = bios.color_table.lock().unwrap().clone();
        assert_eq!(ct.zones[0], RgbColor::new(0xFF, 0x88, 0x00));
        assert_eq!(ct.zones[3], RgbColor::new(0xFF, 0x88, 0x00));

        let ft = bios.fan_table.lock().unwrap().clone();
        assert_eq!(ft.fan_count, 2);
        assert_eq!(ft.level_count, 3);
        assert_eq!(
            ft.levels[1],
            FanLevel {
                fan1_level: 35,
                fan2_level: 40,
                temperature: 65
            }
        );
    }

    #[test]
    fn test_bios_fanlevel_ceiling_and_freeze_board_fanmax_guard() {
        let bios = MockBios::new("8D3F"); // HasMaxFanFreeze board (ceiling = 54)
        let err_buf = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(err_buf.clone()),
        )
        .with_bios(Some(bios.clone()))
        .with_json(true);

        // Fan level 55 rejected on freeze board 8D3F
        let e_lvl = execute_bios_command(
            &mut ctx,
            &BiosArgs {
                fanlevel: Some("55,40".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(e_lvl.to_string().contains("0..=54"));

        // Fan max true blocked without --force
        let e_max = execute_bios_command(
            &mut ctx,
            &BiosArgs {
                fanmax: Some(true),
                force: false,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(e_max.to_string().contains("HasMaxFanFreeze"));
        assert!(e_max.to_string().contains("--force"));
        assert!(!*bios.max_fan.lock().unwrap());

        // Fan max false always allowed without --force
        execute_bios_command(
            &mut ctx,
            &BiosArgs {
                fanmax: Some(false),
                force: false,
                ..Default::default()
            },
        )
        .unwrap();

        // Fan max true succeeds with --force and emits warning
        let forced = execute_bios_command(
            &mut ctx,
            &BiosArgs {
                fanmax: Some(true),
                force: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(forced["applied"]["fan_max"], true);
        assert!(forced["freeze_warning"].as_str().unwrap().contains("8D3F"));
        assert!(err_buf.as_string().contains("WARNING:"));
        assert!(*bios.max_fan.lock().unwrap());
    }

    #[test]
    fn test_bios_missing_hardware_returns_exit_code_1() {
        let out = SharedBuffer::new();
        let err = SharedBuffer::new();
        let mut ctx = CliContext::mock(MockTaskBackend::new(), Box::new(out), Box::new(err));
        let e = execute_bios_command(&mut ctx, &BiosArgs::default()).unwrap_err();
        assert_eq!(e.exit_code(), 1);
    }

    #[test]
    fn test_bios_utf8_anim_and_fantable_never_panic() {
        for bad in ["日本", "ééé", "🦀🦀", "0x日本", "日本語テスト"] {
            let err_anim = parse_anim_table(bad).unwrap_err();
            assert_eq!(err_anim.exit_code(), 2, "anim input: {}", bad);
            let err_ft = parse_fan_table(bad).unwrap_err();
            assert_eq!(err_ft.exit_code(), 2, "fantable input: {}", bad);
        }
    }

    #[test]
    fn test_bios_baseboard_redacts_serial_in_text_and_json_unless_with_serial() {
        let bios = MockBios::new("8BCD");
        let wmi = MockWmi::new("8BCD", "CND9876543");

        // Default text mode redacts serial
        let out_txt = SharedBuffer::new();
        let mut ctx_txt = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out_txt.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios.clone()))
        .with_wmi(Some(wmi.clone()));

        let val_default = execute_bios_command(
            &mut ctx_txt,
            &BiosArgs {
                ops: vec!["baseboard".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let rendered = out_txt.as_string();
        assert!(rendered.contains(REDACTED_SERIAL), "stdout={}", rendered);
        assert!(
            !rendered.contains("CND9876543"),
            "serial leaked in text: {}",
            rendered
        );
        assert_eq!(val_default["baseboard"]["serial_number"], REDACTED_SERIAL);

        // Explicit --with-serial reveals serial in both text and JSON
        let out_with = SharedBuffer::new();
        let mut ctx_with = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out_with.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios))
        .with_wmi(Some(wmi));

        let val_with = execute_bios_command(
            &mut ctx_with,
            &BiosArgs {
                with_serial: true,
                ops: vec!["baseboard".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(out_with.as_string().contains("CND9876543"));
        assert_eq!(val_with["baseboard"]["serial_number"], "CND9876543");
    }

    #[test]
    fn test_bios_fantable_enforces_standard_55_and_freeze_54_ceilings() {
        // Standard board (8BCD): 55 allowed, 56 rejected
        let mut ctx_std = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(MockBios::new("8BCD")))
        .with_json(true);

        execute_bios_command(
            &mut ctx_std,
            &BiosArgs {
                fantable: Some("20,20,40:55,55,85".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let err_56 = execute_bios_command(
            &mut ctx_std,
            &BiosArgs {
                fantable: Some("20,20,40:56,50,85".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_56.exit_code(), 2);
        assert!(err_56.to_string().contains("0..=55"));

        // Freeze board (8D3F): 54 allowed, 55 rejected (both triple and hex formats)
        let mut ctx_freeze = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(MockBios::new("8D3F")))
        .with_json(true);

        execute_bios_command(
            &mut ctx_freeze,
            &BiosArgs {
                fantable: Some("20,20,40:54,54,85".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let err_55 = execute_bios_command(
            &mut ctx_freeze,
            &BiosArgs {
                fantable: Some("20,20,40:55,50,85".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_55.exit_code(), 2);
        assert!(err_55.to_string().contains("0..=54"));

        // Raw hex fantable with fan1_level = 0x37 (55) also rejected on freeze board
        let err_hex = execute_bios_command(
            &mut ctx_freeze,
            &BiosArgs {
                fantable: Some("0201373255".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_hex.exit_code(), 2);
        assert!(err_hex.to_string().contains("0..=54"));
    }
}
