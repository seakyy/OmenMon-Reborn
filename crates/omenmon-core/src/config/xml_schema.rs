use crate::config::{
    AppConfig, CustomPresetConfig, FanProgramConfig, FanProgramLevelConfig, KeyCustomActionConfig,
    MAX_CONFIG_XML_BYTES, SensorSource, TEMPERATURE_SENSOR_MAX, TemperatureSensorConfig,
    default_temperature_sensors,
};
use crate::error::{ConfigError, Result};
use crate::hw::bios_types::{FanMode, GpuPowerLevel};
use crate::hw::preset::{PlatformPreset, RpmEncoding, TempPolicy};
use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::{BytesDecl, BytesEnd, BytesRef, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer, XmlVersion};
use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;

/// Maximum permitted XML byte length accepted by `parse_omenmon_xml`, `parse_models_quick_xml`,
/// and `parse_fan_profile_xml` (4 MiB).
pub const MAX_XML_BYTES: usize = MAX_CONFIG_XML_BYTES;

/// Maximum permitted XML element nesting depth to guard against deeply nested DoS payloads.
pub const MAX_XML_DEPTH: usize = 64;

fn check_xml_size(xml: &str, label: &str) -> Result<()> {
    if xml.len() > MAX_XML_BYTES {
        return Err(ConfigError::Parse(format!(
            "{} exceeds maximum allowed size of {} bytes ({} bytes)",
            label,
            MAX_XML_BYTES,
            xml.len()
        ))
        .into());
    }
    Ok(())
}

pub fn parse_bool_conv(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

pub fn parse_u8_conv(s: &str) -> Option<u8> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u8::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        u8::from_str_radix(bin, 2).ok()
    } else {
        t.parse::<u8>().ok()
    }
}

pub fn parse_u16_conv(s: &str) -> Option<u16> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u16::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        u16::from_str_radix(bin, 2).ok()
    } else {
        t.parse::<u16>().ok()
    }
}

pub fn parse_u32_conv(s: &str) -> Option<u32> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        u32::from_str_radix(bin, 2).ok()
    } else {
        t.parse::<u32>().ok()
    }
}

pub fn parse_u64_conv(s: &str) -> Option<u64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        u64::from_str_radix(bin, 2).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

pub fn default_ec_sensor_reg(name: &str) -> Option<u8> {
    match name.trim().to_ascii_uppercase().as_str() {
        "CPUT" => Some(0x57),
        "GPTM" => Some(0xB7),
        "RTMP" => Some(0x58),
        "TMP1" => Some(0x59),
        "TNT2" => Some(0x47),
        "TNT3" => Some(0x48),
        "TNT4" => Some(0x49),
        "TNT5" => Some(0x4B),
        _ => None,
    }
}

#[derive(Default)]
struct ModelBuilder {
    product_id: String,
    display_name: String,
    rpm_encoding: Option<RpmEncoding>,
    max_fan_level_safe: Option<u8>,
    single_fan: Option<bool>,
    temp_policy: Option<TempPolicy>,
    capabilities: Vec<String>,
    required: BTreeMap<String, u8>,
    manual_value_on: Option<u8>,
    manual_value_off: Option<u8>,
    temp_cpu_reg: Option<u8>,
    temp_gpu_reg: Option<u8>,
}

const REQUIRED_MODEL_TAGS: [&str; 12] = [
    "FanLevelReg0",
    "FanLevelReg1",
    "FanRateReadReg0",
    "FanRateReadReg1",
    "FanRateWriteReg0",
    "FanRateWriteReg1",
    "FanSpeedReg0",
    "FanSpeedReg1",
    "CountdownReg",
    "ManualReg",
    "ModeReg",
    "SwitchReg",
];

impl ModelBuilder {
    fn set_field(&mut self, tag: &str, val_str: &str) -> Result<()> {
        let val = parse_u8_conv(val_str).ok_or_else(|| {
            ConfigError::Parse(format!(
                "Invalid byte value '{}' for <{}> in model '{}'",
                val_str, tag, self.product_id
            ))
        })?;
        if REQUIRED_MODEL_TAGS.contains(&tag) {
            if self.required.insert(tag.to_string(), val).is_some() {
                return Err(ConfigError::Parse(format!(
                    "Duplicate <{}> in model '{}'",
                    tag, self.product_id
                ))
                .into());
            }
            return Ok(());
        }
        match tag {
            "ManualValueOn" => {
                if self.manual_value_on.replace(val).is_some() {
                    return Err(ConfigError::Parse(format!(
                        "Duplicate <ManualValueOn> in model '{}'",
                        self.product_id
                    ))
                    .into());
                }
            }
            "ManualValueOff" => {
                if self.manual_value_off.replace(val).is_some() {
                    return Err(ConfigError::Parse(format!(
                        "Duplicate <ManualValueOff> in model '{}'",
                        self.product_id
                    ))
                    .into());
                }
            }
            "TempCpuReg" => {
                if self.temp_cpu_reg.replace(val).is_some() {
                    return Err(ConfigError::Parse(format!(
                        "Duplicate <TempCpuReg> in model '{}'",
                        self.product_id
                    ))
                    .into());
                }
            }
            "TempGpuReg" => {
                if self.temp_gpu_reg.is_some() {
                    return Err(ConfigError::Parse(format!(
                        "Duplicate <TempGpuReg> in model '{}'",
                        self.product_id
                    ))
                    .into());
                }
                self.temp_gpu_reg = Some(val);
            }
            _ => {}
        }
        Ok(())
    }

    fn build(self) -> Result<PlatformPreset> {
        if self.product_id.trim().is_empty() {
            return Err(
                ConfigError::Parse("Model <Model> missing non-empty ProductId".into()).into(),
            );
        }
        if self.display_name.trim().is_empty() {
            return Err(ConfigError::Parse(format!(
                "Model '{}' missing non-empty DisplayName",
                self.product_id
            ))
            .into());
        }
        for req in REQUIRED_MODEL_TAGS {
            if !self.required.contains_key(req) {
                return Err(ConfigError::Parse(format!(
                    "Model '{}' missing required element <{}>",
                    self.product_id, req
                ))
                .into());
            }
        }
        if self.manual_value_on.is_some() != self.manual_value_off.is_some() {
            return Err(ConfigError::Parse(format!(
                "Model '{}' must specify ManualValueOn and ManualValueOff together",
                self.product_id
            ))
            .into());
        }

        Ok(PlatformPreset {
            product_id: self.product_id,
            display_name: self.display_name,
            fan_level_reg0: self.required["FanLevelReg0"],
            fan_level_reg1: self.required["FanLevelReg1"],
            fan_rate_read_reg0: self.required["FanRateReadReg0"],
            fan_rate_read_reg1: self.required["FanRateReadReg1"],
            fan_rate_write_reg0: self.required["FanRateWriteReg0"],
            fan_rate_write_reg1: self.required["FanRateWriteReg1"],
            fan_speed_reg0: self.required["FanSpeedReg0"],
            fan_speed_reg1: self.required["FanSpeedReg1"],
            countdown_reg: self.required["CountdownReg"],
            manual_reg: self.required["ManualReg"],
            mode_reg: self.required["ModeReg"],
            switch_reg: self.required["SwitchReg"],
            manual_value_on: self.manual_value_on.unwrap_or(0x06),
            manual_value_off: self.manual_value_off.unwrap_or(0x00),
            temp_cpu_reg: self.temp_cpu_reg.unwrap_or(0),
            temp_gpu_reg: self.temp_gpu_reg.unwrap_or(0),
            rpm_encoding: self.rpm_encoding,
            max_fan_level_safe: self.max_fan_level_safe,
            single_fan: self.single_fan,
            temp_policy: self.temp_policy,
            capabilities: self.capabilities,
        })
    }
}

fn read_attr(tag: &BytesStart<'_>, name: &str) -> Result<Option<String>> {
    for attr in tag.attributes() {
        let attr = attr.map_err(|e| ConfigError::Parse(format!("Invalid XML attribute: {}", e)))?;
        if attr.key.as_ref() == name.as_bytes() {
            let val = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|e| ConfigError::Parse(format!("Invalid XML attribute value: {}", e)))?;
            return Ok(Some(val.into_owned()));
        }
    }
    Ok(None)
}

fn append_general_ref(buf: &mut String, e: &BytesRef<'_>) -> Result<()> {
    if let Some(ch) = e
        .resolve_char_ref()
        .map_err(|err| ConfigError::Parse(format!("Invalid XML character reference: {}", err)))?
    {
        buf.push(ch);
        return Ok(());
    }
    let name = e
        .xml10_content()
        .map_err(|err| ConfigError::Parse(format!("Invalid XML entity reference: {}", err)))?;
    let resolved = resolve_xml_entity(&name).ok_or_else(|| {
        ConfigError::Parse(format!("Unrecognized XML entity reference '&{};'", name))
    })?;
    buf.push_str(resolved);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParseContext {
    Root,
    OmenMon,
    Config,
    ColorPresets,
    ColorPreset(String),
    FanPrograms,
    FanProgram,
    FanProgramLevel,
    KeyCustomAction,
    Temperature,
    Sensor,
    Models,
    Model,
    CustomPreset,
    Messages,
    MessageString(String),
    Other(String),
}

pub fn parse_omenmon_xml(xml: &str) -> Result<AppConfig> {
    check_xml_size(xml, "OmenMon XML")?;
    let mut reader = Reader::from_str(xml);

    let mut cfg = AppConfig::code_defaults();
    let mut stack: Vec<ParseContext> = vec![ParseContext::Root];
    let mut active_leaf_tag: Option<String> = None;
    let mut text_buf = String::new();
    let mut saw_omenmon = false;

    let mut parsed_color_presets: BTreeMap<String, String> = BTreeMap::new();
    let mut parsed_fan_programs: BTreeMap<String, FanProgramConfig> = BTreeMap::new();
    let mut parsed_sensors: Vec<TemperatureSensorConfig> = Vec::new();
    let mut parsed_models: HashMap<String, PlatformPreset> = HashMap::new();
    let mut seen_models_upper: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut saw_models_section = false;

    let mut cur_program: Option<FanProgramConfig> = None;
    let mut cur_level: Option<FanProgramLevelConfig> = None;
    let mut cur_model: Option<ModelBuilder> = None;
    let mut cur_sensor: Option<TemperatureSensorConfig> = None;
    let mut cur_key_action = KeyCustomActionConfig::default();
    let mut saw_key_action = false;
    let mut cur_custom_preset = CustomPresetConfig::default();
    let mut saw_custom_preset = false;
    let mut saw_update_monitor_interval = false;
    let mut saw_update_monitor_interval_ms = false;

    loop {
        match reader.read_event() {
            Ok(Event::DocType(_)) => {
                return Err(ConfigError::Parse(
                    "DTD/DOCTYPE declarations are prohibited for XXE safety".into(),
                )
                .into());
            }
            Ok(Event::Start(e)) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(ConfigError::Parse(format!(
                        "XML nesting depth exceeds safety limit ({})",
                        MAX_XML_DEPTH
                    ))
                    .into());
                }
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                text_buf.clear();
                let parent = stack.last().cloned().unwrap_or(ParseContext::Root);
                let next_ctx = match (&parent, name.as_str()) {
                    (ParseContext::Root, "OmenMon") => {
                        saw_omenmon = true;
                        ParseContext::OmenMon
                    }
                    (ParseContext::OmenMon, "Config") => ParseContext::Config,
                    (ParseContext::OmenMon, "CustomPreset") => {
                        saw_custom_preset = true;
                        ParseContext::CustomPreset
                    }
                    (ParseContext::OmenMon, "Messages") => ParseContext::Messages,
                    (ParseContext::Messages, "String") => {
                        let key = read_attr(&e, "Key")?.unwrap_or_default();
                        ParseContext::MessageString(key)
                    }
                    (ParseContext::Config, "ColorPresets") => ParseContext::ColorPresets,
                    (ParseContext::ColorPresets, "Preset") => {
                        let pname = read_attr(&e, "Name")?.unwrap_or_default();
                        ParseContext::ColorPreset(pname)
                    }
                    (ParseContext::Config, "FanPrograms") => ParseContext::FanPrograms,
                    (ParseContext::FanPrograms, "Program") => {
                        let pname = read_attr(&e, "Name")?.unwrap_or_default();
                        cur_program = Some(FanProgramConfig {
                            name: pname,
                            ..Default::default()
                        });
                        ParseContext::FanProgram
                    }
                    (ParseContext::FanProgram, "Level") => {
                        let temp = match read_attr(&e, "Temperature")? {
                            Some(raw) => match parse_u8_conv(&raw) {
                                Some(v) => v,
                                None => {
                                    tracing::warn!(
                                        "Invalid <Level Temperature=\"{}\"> in OmenMon.xml; defaulting to 0",
                                        raw
                                    );
                                    0
                                }
                            },
                            None => 0,
                        };
                        cur_level = Some(FanProgramLevelConfig {
                            temperature: temp,
                            cpu_level: 0,
                            gpu_level: 0,
                        });
                        ParseContext::FanProgramLevel
                    }
                    (ParseContext::Config, "KeyCustomAction") => {
                        saw_key_action = true;
                        ParseContext::KeyCustomAction
                    }
                    (ParseContext::Config, "Temperature") => ParseContext::Temperature,
                    (ParseContext::Temperature, "Sensor") => {
                        cur_sensor = parse_sensor_attrs(&e)?;
                        ParseContext::Sensor
                    }
                    (ParseContext::Config, "Models") => {
                        saw_models_section = true;
                        ParseContext::Models
                    }
                    (ParseContext::Models, "Model") => {
                        let product_id = read_attr(&e, "ProductId")?.unwrap_or_default();
                        let display_name = read_attr(&e, "DisplayName")?.unwrap_or_default();
                        let rpm_encoding =
                            read_attr(&e, "RpmEncoding")?.and_then(|s| RpmEncoding::parse_str(&s));
                        let max_fan_level_safe =
                            read_attr(&e, "MaxFanLevelSafe")?.and_then(|s| parse_u8_conv(&s));
                        let single_fan =
                            read_attr(&e, "SingleFan")?.and_then(|s| parse_bool_conv(&s));
                        let temp_policy =
                            read_attr(&e, "TempPolicy")?.and_then(|s| TempPolicy::parse_str(&s));
                        let capabilities = read_attr(&e, "Capabilities")?
                            .map(|s| {
                                s.split(',')
                                    .map(|part| part.trim().to_string())
                                    .filter(|part| !part.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        cur_model = Some(ModelBuilder {
                            product_id,
                            display_name,
                            rpm_encoding,
                            max_fan_level_safe,
                            single_fan,
                            temp_policy,
                            capabilities,
                            ..Default::default()
                        });
                        ParseContext::Model
                    }
                    _ => {
                        active_leaf_tag = Some(name.clone());
                        ParseContext::Other(name)
                    }
                };
                stack.push(next_ctx);
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let parent = stack.last().cloned().unwrap_or(ParseContext::Root);
                match (&parent, name.as_str()) {
                    (ParseContext::Root, "OmenMon") => {
                        saw_omenmon = true;
                    }
                    (ParseContext::Config, "Models") => {
                        saw_models_section = true;
                    }
                    (ParseContext::Temperature, "Sensor")
                        if parsed_sensors.len() < TEMPERATURE_SENSOR_MAX =>
                    {
                        if let Some(sensor) = parse_sensor_attrs(&e)? {
                            parsed_sensors.push(sensor);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                let txt = e
                    .xml10_content()
                    .map_err(|err| ConfigError::Parse(format!("Invalid XML text: {}", err)))?;
                text_buf.push_str(&txt);
            }
            Ok(Event::GeneralRef(e)) => {
                append_general_ref(&mut text_buf, &e)?;
            }
            Ok(Event::CData(e)) => {
                let txt = String::from_utf8_lossy(e.as_ref());
                text_buf.push_str(&txt);
            }
            Ok(Event::End(e)) => {
                if stack.len() <= 1 {
                    return Err(ConfigError::Parse("Unexpected closing XML tag".into()).into());
                }
                let end_name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let popped = stack.pop().unwrap_or(ParseContext::Root);
                let expected_tag = match &popped {
                    ParseContext::Root => "",
                    ParseContext::OmenMon => "OmenMon",
                    ParseContext::Config => "Config",
                    ParseContext::ColorPresets => "ColorPresets",
                    ParseContext::ColorPreset(_) => "Preset",
                    ParseContext::FanPrograms => "FanPrograms",
                    ParseContext::FanProgram => "Program",
                    ParseContext::FanProgramLevel => "Level",
                    ParseContext::KeyCustomAction => "KeyCustomAction",
                    ParseContext::Temperature => "Temperature",
                    ParseContext::Sensor => "Sensor",
                    ParseContext::Models => "Models",
                    ParseContext::Model => "Model",
                    ParseContext::CustomPreset => "CustomPreset",
                    ParseContext::Messages => "Messages",
                    ParseContext::MessageString(_) => "String",
                    ParseContext::Other(t) => t.as_str(),
                };
                if end_name != expected_tag {
                    return Err(ConfigError::Parse(format!(
                        "Mismatched closing tag </{}> (expected </{}>)",
                        end_name, expected_tag
                    ))
                    .into());
                }
                let parent = stack.last().cloned().unwrap_or(ParseContext::Root);
                let val = text_buf.trim().to_string();

                match popped {
                    ParseContext::ColorPreset(pname) => {
                        if !pname.is_empty() && !val.is_empty() {
                            parsed_color_presets.insert(pname, val);
                        }
                    }
                    ParseContext::MessageString(key) => {
                        if !key.is_empty() {
                            cfg.messages.insert(key, val);
                        }
                    }
                    ParseContext::FanProgramLevel => {
                        if let (Some(prog), Some(lvl)) = (cur_program.as_mut(), cur_level.take()) {
                            prog.levels.push(lvl);
                        }
                    }
                    ParseContext::FanProgram => {
                        if let Some(prog) = cur_program.take()
                            && !prog.name.trim().is_empty()
                            && !prog.levels.is_empty()
                        {
                            parsed_fan_programs.insert(prog.name.clone(), prog);
                        }
                    }
                    ParseContext::Sensor => {
                        if let Some(sensor) = cur_sensor.take()
                            && parsed_sensors.len() < TEMPERATURE_SENSOR_MAX
                        {
                            parsed_sensors.push(sensor);
                        }
                    }
                    ParseContext::Model => {
                        if let Some(builder) = cur_model.take() {
                            let model = builder.build()?;
                            let upper = model.product_id.trim().to_ascii_uppercase();
                            if !seen_models_upper.insert(upper) {
                                return Err(ConfigError::Parse(format!(
                                    "Duplicate <Model ProductId=\"{}\"> in XML",
                                    model.product_id
                                ))
                                .into());
                            }
                            parsed_models.insert(model.product_id.clone(), model);
                        }
                    }
                    ParseContext::Other(tag) => {
                        match parent {
                            ParseContext::Config => {
                                if tag == "UpdateMonitorInterval" {
                                    saw_update_monitor_interval = true;
                                } else if tag == "UpdateMonitorIntervalMs" {
                                    saw_update_monitor_interval_ms = true;
                                }
                                apply_config_scalar(&mut cfg, &tag, &val);
                            }
                            ParseContext::KeyCustomAction => {
                                apply_key_action_field(&mut cur_key_action, &tag, &val);
                            }
                            ParseContext::FanProgram => {
                                if let Some(prog) = cur_program.as_mut() {
                                    apply_fan_program_field(prog, &tag, &val);
                                }
                            }
                            ParseContext::FanProgramLevel => {
                                if let Some(lvl) = cur_level.as_mut() {
                                    apply_fan_level_field(lvl, &tag, &val);
                                }
                            }
                            ParseContext::Model => {
                                if let Some(builder) = cur_model.as_mut() {
                                    builder.set_field(&tag, &val)?;
                                }
                            }
                            ParseContext::CustomPreset => {
                                apply_custom_preset_field(&mut cur_custom_preset, &tag, &val);
                            }
                            _ => {}
                        }
                        active_leaf_tag = None;
                    }
                    _ => {}
                }
                let _ = active_leaf_tag;
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ConfigError::Parse(format!("XML parse error: {}", e)).into());
            }
            _ => {}
        }
    }

    if stack.len() != 1 || stack[0] != ParseContext::Root {
        return Err(ConfigError::Parse("Unexpected EOF: unclosed XML element(s)".into()).into());
    }
    if !saw_omenmon {
        return Err(ConfigError::Parse("Missing <OmenMon> root element".into()).into());
    }
    if cur_model.is_some() || cur_program.is_some() || cur_level.is_some() || cur_sensor.is_some() {
        return Err(ConfigError::Parse("Unexpected EOF: incomplete XML element".into()).into());
    }

    if !parsed_color_presets.is_empty() {
        cfg.color_presets = parsed_color_presets;
    }
    if !parsed_fan_programs.is_empty() {
        cfg.fan_programs = parsed_fan_programs;
    }
    if !parsed_sensors.is_empty() && parsed_sensors.iter().any(|s| s.use_flag) {
        cfg.temperature_sensors = parsed_sensors;
    }
    if saw_models_section {
        cfg.models = parsed_models;
    }
    if saw_key_action {
        cfg.key_custom_action = cur_key_action;
    }
    if saw_custom_preset {
        cfg.custom_preset = cur_custom_preset;
    }
    // Backward compatibility: existing OmenMon.xml files specifying only legacy
    // <UpdateMonitorInterval> (seconds) without <UpdateMonitorIntervalMs> derive ms from seconds.
    if !saw_update_monitor_interval_ms && saw_update_monitor_interval {
        cfg.update_monitor_interval_ms =
            u32::from(cfg.update_monitor_interval).saturating_mul(1000);
    }

    cfg.sanitize_bounds();
    Ok(cfg)
}

fn parse_sensor_attrs(tag: &BytesStart<'_>) -> Result<Option<TemperatureSensorConfig>> {
    let name = read_attr(tag, "Name")?
        .unwrap_or_default()
        .trim()
        .to_string();
    let source_str = read_attr(tag, "Source")?.unwrap_or_default();
    let use_attr = read_attr(tag, "Use")?.and_then(|s| parse_bool_conv(&s));

    if name.is_empty() {
        return Ok(None);
    }

    match source_str.trim().to_ascii_uppercase().as_str() {
        "BIOS" => {
            if !name.eq_ignore_ascii_case("BIOS") {
                return Ok(None);
            }
            Ok(Some(TemperatureSensorConfig {
                name: "BIOS".to_string(),
                source: SensorSource::Bios,
                reg: 0,
                use_flag: use_attr.unwrap_or(false),
            }))
        }
        "EC" => {
            let Some(reg) = default_ec_sensor_reg(&name) else {
                return Ok(None);
            };
            let default_use = !matches!(
                name.to_ascii_uppercase().as_str(),
                "TNT2" | "TNT3" | "TNT4" | "TNT5"
            );
            Ok(Some(TemperatureSensorConfig {
                name: name.to_ascii_uppercase(),
                source: SensorSource::Ec,
                reg,
                use_flag: use_attr.unwrap_or(default_use),
            }))
        }
        _ => Ok(None),
    }
}

fn warn_invalid_xml_value(tag: &str, val: &str) {
    tracing::warn!("Ignoring invalid XML value '{}' for <{}>", val, tag);
}

fn apply_config_scalar(cfg: &mut AppConfig, tag: &str, val: &str) {
    macro_rules! parse_bool {
        ($field:expr) => {
            if let Some(b) = parse_bool_conv(val) {
                $field = b;
            } else {
                warn_invalid_xml_value(tag, val);
            }
        };
    }
    macro_rules! parse_u8 {
        ($field:expr) => {
            if let Some(v) = parse_u8_conv(val) {
                $field = v;
            } else {
                warn_invalid_xml_value(tag, val);
            }
        };
    }
    macro_rules! parse_u16 {
        ($field:expr) => {
            if let Some(v) = parse_u16_conv(val) {
                $field = v;
            } else {
                warn_invalid_xml_value(tag, val);
            }
        };
    }
    macro_rules! parse_u32 {
        ($field:expr) => {
            if let Some(v) = parse_u32_conv(val) {
                $field = v;
            } else {
                warn_invalid_xml_value(tag, val);
            }
        };
    }
    macro_rules! parse_u64 {
        ($field:expr) => {
            if let Some(v) = parse_u64_conv(val) {
                $field = v;
            } else {
                warn_invalid_xml_value(tag, val);
            }
        };
    }

    match tag {
        "AutoConfig" => parse_bool!(cfg.auto_config),
        "AutoStartup" => parse_bool!(cfg.auto_startup),
        "BiosErrorReporting" => parse_bool!(cfg.bios_error_reporting),
        "BiosHeartbeatIntervalMs" => parse_u32!(cfg.bios_heartbeat_interval_ms),
        "BiosHeartbeatPauseOnBattery" => parse_bool!(cfg.bios_heartbeat_pause_on_battery),
        "AcFlickerGuard" => parse_bool!(cfg.ac_flicker_guard),
        "AcFlickerHoldMs" => parse_u32!(cfg.ac_flicker_hold_ms),
        "AcFlickerConfirmSamples" => {
            if let Some(v) = parse_u16_conv(val)
                && (1..=20).contains(&v)
            {
                cfg.ac_flicker_confirm_samples = v;
            } else {
                warn_invalid_xml_value(tag, val);
            }
        }
        "AcFlickerConfirmIntervalMs" => {
            if let Some(v) = parse_u16_conv(val)
                && (10..=2000).contains(&v)
            {
                cfg.ac_flicker_confirm_interval_ms = v;
            } else {
                warn_invalid_xml_value(tag, val);
            }
        }
        "AcFlickerMaxDeferralMs" => parse_u32!(cfg.ac_flicker_max_deferral_ms),
        "AcFlickerPassivePoll" => parse_bool!(cfg.ac_flicker_passive_poll),
        "BatteryGlitchGuard" => parse_bool!(cfg.battery_glitch_guard),
        "BatteryGlitchDropPercent" => {
            if let Some(v) = parse_u8_conv(val)
                && (1..=100).contains(&v)
            {
                cfg.battery_glitch_drop_percent = v;
            } else {
                warn_invalid_xml_value(tag, val);
            }
        }
        "BatteryGlitchWindowMs" => parse_u32!(cfg.battery_glitch_window_ms),
        "BatteryGlitchHoldMs" => parse_u32!(cfg.battery_glitch_hold_ms),
        "BatteryGlitchGuardOnBattery" => parse_bool!(cfg.battery_glitch_guard_on_battery),
        "BatteryGlitchGuardDisableTimeout" => {
            parse_bool!(cfg.battery_glitch_guard_disable_timeout)
        }
        "BatteryGlitchGuardHoldAlways" => parse_bool!(cfg.battery_glitch_guard_hold_always),
        "DisplayOffKeepAwake" => parse_bool!(cfg.display_off_keep_awake),
        "FanDataPipeServer" => parse_bool!(cfg.fan_data_pipe_server),
        "TemperatureUseFahrenheit" => parse_bool!(cfg.temperature_use_fahrenheit),
        "ThermalPanicEnabled" => parse_bool!(cfg.thermal_panic_enabled),
        "ThermalPanicTemperature" => parse_u8!(cfg.thermal_panic_temperature),
        "ThermalPanicHysteresis" => parse_u8!(cfg.thermal_panic_hysteresis),
        "EcFailLimit" => parse_u16!(cfg.ec_fail_limit),
        "EcMonInterval" => parse_u16!(cfg.ec_mon_interval),
        "EcMutexTimeout" => parse_u16!(cfg.ec_mutex_timeout),
        "EcRetryLimit" => parse_u16!(cfg.ec_retry_limit),
        "EcWaitLimit" => parse_u16!(cfg.ec_wait_limit),
        "EcWaitSpinCount" => parse_u16!(cfg.ec_wait_spin_count),
        "EcWaitYieldCount" => parse_u16!(cfg.ec_wait_yield_count),
        "FanCountdownExtendAlways" => parse_bool!(cfg.fan_countdown_extend_always),
        "FanCountdownExtendInterval" => parse_u16!(cfg.fan_countdown_extend_interval),
        "FanCountdownExtendThreshold" => parse_u16!(cfg.fan_countdown_extend_threshold),
        "FanLevelMax" => parse_u16!(cfg.fan_level_max),
        "FanLevelMin" => parse_u16!(cfg.fan_level_min),
        "FanLevelNeedManual" => parse_bool!(cfg.fan_level_need_manual),
        "FanLevelUseEc" => parse_bool!(cfg.fan_level_use_ec),
        "FanProgramDefault" => {
            cfg.fan_program_default = val.to_string();
        }
        "FanProgramDefaultAlt" => {
            cfg.fan_program_default_alt = val.to_string();
        }
        "FanProgramModeCheckFirst" => parse_bool!(cfg.fan_program_mode_check_first),
        "FanProgramSharedTemperature" => parse_bool!(cfg.fan_program_shared_temperature),
        "FanProgramSuspend" => parse_bool!(cfg.fan_program_suspend),
        "GpuPowerDefault" => {
            if GpuPowerLevel::parse_str(val).is_some() {
                cfg.gpu_power_default = val.to_string();
            } else {
                warn_invalid_xml_value(tag, val);
            }
        }
        "GpuPowerSetInterval" => parse_u16!(cfg.gpu_power_set_interval),
        "GuiCloseWindowExit" => parse_bool!(cfg.gui_close_window_exit),
        "GuiDpiChangeResize" => parse_bool!(cfg.gui_dpi_change_resize),
        "GuiDynamicIcon" => parse_bool!(cfg.gui_dynamic_icon),
        "GuiDynamicIconHasBackground" => parse_bool!(cfg.gui_dynamic_icon_has_background),
        "GuiStayOnTop" => parse_bool!(cfg.gui_stay_on_top),
        "GuiSysInfoFontSize" => parse_u16!(cfg.gui_sys_info_font_size),
        "GuiTipDuration" => parse_u16!(cfg.gui_tip_duration),
        "KeyToggleColorPreset" => parse_bool!(cfg.key_toggle_color_preset),
        "KeyToggleColorPresetSilent" => parse_bool!(cfg.key_toggle_color_preset_silent),
        "KeyToggleFanProgram" => parse_bool!(cfg.key_toggle_fan_program),
        "KeyToggleFanProgramCycleAll" => parse_bool!(cfg.key_toggle_fan_program_cycle_all),
        "KeyToggleFanProgramShowGuiFirst" => parse_bool!(cfg.key_toggle_fan_program_show_gui_first),
        "KeyToggleFanProgramSilent" => parse_bool!(cfg.key_toggle_fan_program_silent),
        "PresetRefreshRateHigh" => parse_u16!(cfg.preset_refresh_rate_high),
        "PresetRefreshRateLow" => parse_u16!(cfg.preset_refresh_rate_low),
        "UpdateIconInterval" => parse_u16!(cfg.update_icon_interval),
        "UpdateMonitorInterval" => parse_u16!(cfg.update_monitor_interval),
        "UpdateMonitorIntervalMs" => parse_u32!(cfg.update_monitor_interval_ms),
        "UpdateProgramInterval" => parse_u16!(cfg.update_program_interval),
        "AdvancedMode" => parse_bool!(cfg.advanced_mode),
        "NetworkOfflineMode" => parse_bool!(cfg.network_offline_mode),
        "AutoUpdateEnabled" => parse_bool!(cfg.auto_update_enabled),
        "AutoUpdateIntervalHours" => parse_u32!(cfg.auto_update_interval_hours),
        "AutoUpdateIncludePrerelease" => parse_bool!(cfg.auto_update_include_prerelease),
        "AutoUpdateLastCheckUnix" => parse_u64!(cfg.auto_update_last_check_unix),
        "AutoUpdateSkippedTag" => {
            cfg.auto_update_skipped_tag = val.trim().to_string();
        }
        _ => {}
    }
}

fn apply_key_action_field(act: &mut KeyCustomActionConfig, tag: &str, val: &str) {
    match tag {
        "Enabled" => {
            if let Some(b) = parse_bool_conv(val) {
                act.enabled = b;
            } else {
                warn_invalid_xml_value("KeyCustomAction.Enabled", val);
            }
        }
        "ExecCmd" => act.exec_cmd = val.to_string(),
        "ExecArgs" => act.exec_args = val.to_string(),
        "Minimized" => {
            if let Some(b) = parse_bool_conv(val) {
                act.minimized = b;
            } else {
                warn_invalid_xml_value("KeyCustomAction.Minimized", val);
            }
        }
        _ => {}
    }
}

fn apply_fan_program_field(prog: &mut FanProgramConfig, tag: &str, val: &str) {
    match tag {
        "FanMode" => {
            if let Some(m) = FanMode::parse_str(val) {
                prog.fan_mode = m;
            } else {
                warn_invalid_xml_value("FanProgram.FanMode", val);
            }
        }
        "GpuPower" => {
            if let Some(g) = GpuPowerLevel::parse_str(val) {
                prog.gpu_power = g;
            } else {
                warn_invalid_xml_value("FanProgram.GpuPower", val);
            }
        }
        _ => {}
    }
}

fn apply_fan_level_field(lvl: &mut FanProgramLevelConfig, tag: &str, val: &str) {
    match tag {
        "Cpu" => {
            if let Some(v) = parse_u8_conv(val) {
                lvl.cpu_level = v;
            } else {
                warn_invalid_xml_value("Level.Cpu", val);
            }
        }
        "Gpu" => {
            if let Some(v) = parse_u8_conv(val) {
                lvl.gpu_level = v;
            } else {
                warn_invalid_xml_value("Level.Gpu", val);
            }
        }
        _ => {}
    }
}

fn apply_custom_preset_field(cp: &mut CustomPresetConfig, tag: &str, val: &str) {
    match tag {
        "Mode" => {
            if let Some(m) = FanMode::parse_str(val) {
                cp.mode = m;
            } else {
                warn_invalid_xml_value("CustomPreset.Mode", val);
            }
        }
        "GpuPower" => {
            if let Some(g) = GpuPowerLevel::parse_str(val) {
                cp.gpu_power = g;
            } else {
                warn_invalid_xml_value("CustomPreset.GpuPower", val);
            }
        }
        "MaxRpm" => {
            if let Some(b) = parse_bool_conv(val) {
                cp.max_rpm = b;
            } else {
                warn_invalid_xml_value("CustomPreset.MaxRpm", val);
            }
        }
        "Fan0Level" => {
            if let Some(v) = parse_u8_conv(val) {
                cp.fan0_level = v;
            } else {
                warn_invalid_xml_value("CustomPreset.Fan0Level", val);
            }
        }
        "Fan1Level" => {
            if let Some(v) = parse_u8_conv(val) {
                cp.fan1_level = v;
            } else {
                warn_invalid_xml_value("CustomPreset.Fan1Level", val);
            }
        }
        _ => {}
    }
}

pub fn parse_models_quick_xml(xml: &str) -> Result<HashMap<String, PlatformPreset>> {
    check_xml_size(xml, "Models XML")?;
    let mut reader = Reader::from_str(xml);

    let mut models = HashMap::new();
    let mut seen_upper = std::collections::HashSet::new();
    let mut cur_model: Option<ModelBuilder> = None;
    let mut active_tag: Option<String> = None;
    let mut text_buf = String::new();
    let mut open_tags: Vec<String> = Vec::new();
    let mut saw_any_element = false;

    loop {
        match reader.read_event() {
            Ok(Event::DocType(_)) => {
                return Err(ConfigError::Parse(
                    "DTD/DOCTYPE declarations are prohibited for XXE safety".into(),
                )
                .into());
            }
            Ok(Event::Start(e)) => {
                if open_tags.len() >= MAX_XML_DEPTH {
                    return Err(ConfigError::Parse(format!(
                        "Models XML nesting depth exceeds safety limit ({})",
                        MAX_XML_DEPTH
                    ))
                    .into());
                }
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                saw_any_element = true;
                text_buf.clear();
                let parent_is_model = open_tags.last().map(|s| s.as_str()) == Some("Model");
                open_tags.push(name.clone());
                if name == "Model" {
                    if cur_model.is_some() {
                        return Err(ConfigError::Parse(
                            "Nested <Model> element is not allowed".into(),
                        )
                        .into());
                    }
                    let product_id = read_attr(&e, "ProductId")?.unwrap_or_default();
                    let display_name = read_attr(&e, "DisplayName")?.unwrap_or_default();
                    let rpm_encoding =
                        read_attr(&e, "RpmEncoding")?.and_then(|s| RpmEncoding::parse_str(&s));
                    let max_fan_level_safe =
                        read_attr(&e, "MaxFanLevelSafe")?.and_then(|s| parse_u8_conv(&s));
                    let single_fan = read_attr(&e, "SingleFan")?.and_then(|s| parse_bool_conv(&s));
                    let temp_policy =
                        read_attr(&e, "TempPolicy")?.and_then(|s| TempPolicy::parse_str(&s));
                    let capabilities = read_attr(&e, "Capabilities")?
                        .map(|s| {
                            s.split(',')
                                .map(|p| p.trim().to_string())
                                .filter(|p| !p.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    cur_model = Some(ModelBuilder {
                        product_id,
                        display_name,
                        rpm_encoding,
                        max_fan_level_safe,
                        single_fan,
                        temp_policy,
                        capabilities,
                        ..Default::default()
                    });
                } else if cur_model.is_some() && parent_is_model {
                    active_tag = Some(name);
                }
            }
            Ok(Event::Empty(_)) => {
                saw_any_element = true;
            }
            Ok(Event::Text(e)) => {
                let txt = e
                    .xml10_content()
                    .map_err(|err| ConfigError::Parse(format!("Invalid XML text: {}", err)))?;
                text_buf.push_str(&txt);
            }
            Ok(Event::GeneralRef(e)) => {
                append_general_ref(&mut text_buf, &e)?;
            }
            Ok(Event::CData(e)) => {
                text_buf.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                match open_tags.pop() {
                    Some(expected) if expected == name => {}
                    _ => {
                        return Err(ConfigError::Parse(format!(
                            "Unexpected closing tag </{}>",
                            name
                        ))
                        .into());
                    }
                }
                if name == "Model" {
                    if let Some(builder) = cur_model.take() {
                        let model = builder.build()?;
                        let upper = model.product_id.trim().to_ascii_uppercase();
                        if !seen_upper.insert(upper) {
                            return Err(ConfigError::Parse(format!(
                                "Duplicate <Model ProductId=\"{}\">",
                                model.product_id
                            ))
                            .into());
                        }
                        models.insert(model.product_id.clone(), model);
                    }
                } else if let (Some(builder), Some(tag)) = (cur_model.as_mut(), active_tag.take())
                    && tag == name
                {
                    builder.set_field(&tag, text_buf.trim())?;
                }
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ConfigError::Parse(format!("XML parse error: {}", e)).into());
            }
            _ => {}
        }
    }

    if !open_tags.is_empty() || cur_model.is_some() || active_tag.is_some() {
        return Err(
            ConfigError::Parse("Unexpected EOF: unclosed XML element(s) in models".into()).into(),
        );
    }
    if !saw_any_element {
        return Err(ConfigError::Parse("Empty XML document".into()).into());
    }

    Ok(models)
}

pub fn serialize_omenmon_xml(cfg: &AppConfig) -> Result<String> {
    let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 4);
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
        .map_err(xml_io_err)?;

    writer
        .write_event(Event::Start(BytesStart::new("OmenMon")))
        .map_err(xml_io_err)?;

    writer
        .write_event(Event::Start(BytesStart::new("Config")))
        .map_err(xml_io_err)?;

    write_bool_elem(&mut writer, "AutoConfig", cfg.auto_config)?;
    write_bool_elem(&mut writer, "AutoStartup", cfg.auto_startup)?;
    write_bool_elem(&mut writer, "BiosErrorReporting", cfg.bios_error_reporting)?;
    write_text_elem(
        &mut writer,
        "BiosHeartbeatIntervalMs",
        &cfg.bios_heartbeat_interval_ms.to_string(),
    )?;
    write_bool_elem(
        &mut writer,
        "BiosHeartbeatPauseOnBattery",
        cfg.bios_heartbeat_pause_on_battery,
    )?;

    write_bool_elem(&mut writer, "AcFlickerGuard", cfg.ac_flicker_guard)?;
    write_text_elem(
        &mut writer,
        "AcFlickerHoldMs",
        &cfg.ac_flicker_hold_ms.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "AcFlickerConfirmSamples",
        &cfg.ac_flicker_confirm_samples.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "AcFlickerConfirmIntervalMs",
        &cfg.ac_flicker_confirm_interval_ms.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "AcFlickerMaxDeferralMs",
        &cfg.ac_flicker_max_deferral_ms.to_string(),
    )?;
    write_bool_elem(
        &mut writer,
        "AcFlickerPassivePoll",
        cfg.ac_flicker_passive_poll,
    )?;

    write_bool_elem(&mut writer, "BatteryGlitchGuard", cfg.battery_glitch_guard)?;
    write_text_elem(
        &mut writer,
        "BatteryGlitchDropPercent",
        &cfg.battery_glitch_drop_percent.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "BatteryGlitchWindowMs",
        &cfg.battery_glitch_window_ms.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "BatteryGlitchHoldMs",
        &cfg.battery_glitch_hold_ms.to_string(),
    )?;
    write_bool_elem(
        &mut writer,
        "BatteryGlitchGuardOnBattery",
        cfg.battery_glitch_guard_on_battery,
    )?;
    write_bool_elem(
        &mut writer,
        "BatteryGlitchGuardDisableTimeout",
        cfg.battery_glitch_guard_disable_timeout,
    )?;
    write_bool_elem(
        &mut writer,
        "BatteryGlitchGuardHoldAlways",
        cfg.battery_glitch_guard_hold_always,
    )?;

    write_bool_elem(
        &mut writer,
        "DisplayOffKeepAwake",
        cfg.display_off_keep_awake,
    )?;
    write_bool_elem(&mut writer, "FanDataPipeServer", cfg.fan_data_pipe_server)?;
    write_bool_elem(
        &mut writer,
        "TemperatureUseFahrenheit",
        cfg.temperature_use_fahrenheit,
    )?;
    write_bool_elem(
        &mut writer,
        "ThermalPanicEnabled",
        cfg.thermal_panic_enabled,
    )?;
    write_text_elem(
        &mut writer,
        "ThermalPanicTemperature",
        &cfg.thermal_panic_temperature.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "ThermalPanicHysteresis",
        &cfg.thermal_panic_hysteresis.to_string(),
    )?;

    // <ColorPresets>
    writer
        .write_event(Event::Start(BytesStart::new("ColorPresets")))
        .map_err(xml_io_err)?;
    for (name, value) in &cfg.color_presets {
        let mut el = BytesStart::new("Preset");
        el.push_attribute(("Name", name.as_str()));
        writer.write_event(Event::Start(el)).map_err(xml_io_err)?;
        writer
            .write_event(Event::Text(BytesText::new(value)))
            .map_err(xml_io_err)?;
        writer
            .write_event(Event::End(BytesEnd::new("Preset")))
            .map_err(xml_io_err)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("ColorPresets")))
        .map_err(xml_io_err)?;

    write_text_elem(&mut writer, "EcFailLimit", &cfg.ec_fail_limit.to_string())?;
    write_text_elem(
        &mut writer,
        "EcMonInterval",
        &cfg.ec_mon_interval.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "EcMutexTimeout",
        &cfg.ec_mutex_timeout.to_string(),
    )?;
    write_text_elem(&mut writer, "EcRetryLimit", &cfg.ec_retry_limit.to_string())?;
    write_text_elem(&mut writer, "EcWaitLimit", &cfg.ec_wait_limit.to_string())?;
    write_text_elem(
        &mut writer,
        "EcWaitSpinCount",
        &cfg.ec_wait_spin_count.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "EcWaitYieldCount",
        &cfg.ec_wait_yield_count.to_string(),
    )?;

    write_bool_elem(
        &mut writer,
        "FanCountdownExtendAlways",
        cfg.fan_countdown_extend_always,
    )?;
    write_text_elem(
        &mut writer,
        "FanCountdownExtendInterval",
        &cfg.fan_countdown_extend_interval.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "FanCountdownExtendThreshold",
        &cfg.fan_countdown_extend_threshold.to_string(),
    )?;
    write_text_elem(&mut writer, "FanLevelMax", &cfg.fan_level_max.to_string())?;
    write_text_elem(&mut writer, "FanLevelMin", &cfg.fan_level_min.to_string())?;
    write_bool_elem(&mut writer, "FanLevelNeedManual", cfg.fan_level_need_manual)?;
    write_bool_elem(&mut writer, "FanLevelUseEc", cfg.fan_level_use_ec)?;
    write_text_elem(&mut writer, "FanProgramDefault", &cfg.fan_program_default)?;
    write_text_elem(
        &mut writer,
        "FanProgramDefaultAlt",
        &cfg.fan_program_default_alt,
    )?;
    write_bool_elem(
        &mut writer,
        "FanProgramModeCheckFirst",
        cfg.fan_program_mode_check_first,
    )?;
    write_bool_elem(
        &mut writer,
        "FanProgramSharedTemperature",
        cfg.fan_program_shared_temperature,
    )?;
    write_bool_elem(&mut writer, "FanProgramSuspend", cfg.fan_program_suspend)?;

    // <FanPrograms>
    writer
        .write_event(Event::Start(BytesStart::new("FanPrograms")))
        .map_err(xml_io_err)?;
    for prog in cfg.fan_programs.values() {
        write_program_elem(&mut writer, prog)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("FanPrograms")))
        .map_err(xml_io_err)?;

    write_text_elem(&mut writer, "GpuPowerDefault", &cfg.gpu_power_default)?;
    write_text_elem(
        &mut writer,
        "GpuPowerSetInterval",
        &cfg.gpu_power_set_interval.to_string(),
    )?;

    write_bool_elem(&mut writer, "GuiCloseWindowExit", cfg.gui_close_window_exit)?;
    write_bool_elem(&mut writer, "GuiDpiChangeResize", cfg.gui_dpi_change_resize)?;
    write_bool_elem(&mut writer, "GuiDynamicIcon", cfg.gui_dynamic_icon)?;
    write_bool_elem(
        &mut writer,
        "GuiDynamicIconHasBackground",
        cfg.gui_dynamic_icon_has_background,
    )?;
    write_bool_elem(&mut writer, "GuiStayOnTop", cfg.gui_stay_on_top)?;
    write_text_elem(
        &mut writer,
        "GuiSysInfoFontSize",
        &cfg.gui_sys_info_font_size.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "GuiTipDuration",
        &cfg.gui_tip_duration.to_string(),
    )?;

    // <KeyCustomAction>
    writer
        .write_event(Event::Start(BytesStart::new("KeyCustomAction")))
        .map_err(xml_io_err)?;
    write_bool_elem(&mut writer, "Enabled", cfg.key_custom_action.enabled)?;
    write_text_elem(&mut writer, "ExecCmd", &cfg.key_custom_action.exec_cmd)?;
    write_text_elem(&mut writer, "ExecArgs", &cfg.key_custom_action.exec_args)?;
    write_bool_elem(&mut writer, "Minimized", cfg.key_custom_action.minimized)?;
    writer
        .write_event(Event::End(BytesEnd::new("KeyCustomAction")))
        .map_err(xml_io_err)?;

    write_bool_elem(
        &mut writer,
        "KeyToggleColorPreset",
        cfg.key_toggle_color_preset,
    )?;
    write_bool_elem(
        &mut writer,
        "KeyToggleColorPresetSilent",
        cfg.key_toggle_color_preset_silent,
    )?;
    write_bool_elem(
        &mut writer,
        "KeyToggleFanProgram",
        cfg.key_toggle_fan_program,
    )?;
    write_bool_elem(
        &mut writer,
        "KeyToggleFanProgramCycleAll",
        cfg.key_toggle_fan_program_cycle_all,
    )?;
    write_bool_elem(
        &mut writer,
        "KeyToggleFanProgramShowGuiFirst",
        cfg.key_toggle_fan_program_show_gui_first,
    )?;
    write_bool_elem(
        &mut writer,
        "KeyToggleFanProgramSilent",
        cfg.key_toggle_fan_program_silent,
    )?;

    write_text_elem(
        &mut writer,
        "PresetRefreshRateHigh",
        &cfg.preset_refresh_rate_high.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "PresetRefreshRateLow",
        &cfg.preset_refresh_rate_low.to_string(),
    )?;

    // <Temperature>
    writer
        .write_event(Event::Start(BytesStart::new("Temperature")))
        .map_err(xml_io_err)?;
    let sensors = if cfg.temperature_sensors.is_empty() {
        default_temperature_sensors()
    } else {
        cfg.temperature_sensors.clone()
    };
    for sensor in sensors.iter().take(TEMPERATURE_SENSOR_MAX) {
        let mut el = BytesStart::new("Sensor");
        el.push_attribute(("Name", sensor.name.as_str()));
        el.push_attribute(("Source", sensor.source.as_str()));
        if !sensor.use_flag {
            el.push_attribute(("Use", "false"));
        } else if sensor.source == SensorSource::Bios
            || matches!(
                sensor.name.to_ascii_uppercase().as_str(),
                "TNT2" | "TNT3" | "TNT4" | "TNT5"
            )
        {
            el.push_attribute(("Use", "true"));
        }
        writer.write_event(Event::Empty(el)).map_err(xml_io_err)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("Temperature")))
        .map_err(xml_io_err)?;

    // <Models> (sorted deterministically by ProductId)
    writer
        .write_event(Event::Start(BytesStart::new("Models")))
        .map_err(xml_io_err)?;
    let sorted_models: BTreeMap<&String, &PlatformPreset> = cfg.models.iter().collect();
    for model in sorted_models.values() {
        let mut el = BytesStart::new("Model");
        el.push_attribute(("ProductId", model.product_id.as_str()));
        el.push_attribute(("DisplayName", model.display_name.as_str()));
        if let Some(enc) = model.rpm_encoding {
            el.push_attribute(("RpmEncoding", enc.as_str()));
        }
        if let Some(max_safe) = model.max_fan_level_safe {
            let s = max_safe.to_string();
            el.push_attribute(("MaxFanLevelSafe", s.as_str()));
        }
        if let Some(sf) = model.single_fan {
            el.push_attribute(("SingleFan", if sf { "true" } else { "false" }));
        }
        if let Some(tp) = model.temp_policy {
            el.push_attribute(("TempPolicy", tp.as_str()));
        }
        if !model.capabilities.is_empty() {
            let joined = model.capabilities.join(",");
            el.push_attribute(("Capabilities", joined.as_str()));
        }
        writer.write_event(Event::Start(el)).map_err(xml_io_err)?;

        write_text_elem(
            &mut writer,
            "FanLevelReg0",
            &model.fan_level_reg0.to_string(),
        )?;
        write_text_elem(
            &mut writer,
            "FanLevelReg1",
            &model.fan_level_reg1.to_string(),
        )?;
        write_text_elem(
            &mut writer,
            "FanRateReadReg0",
            &model.fan_rate_read_reg0.to_string(),
        )?;
        write_text_elem(
            &mut writer,
            "FanRateReadReg1",
            &model.fan_rate_read_reg1.to_string(),
        )?;
        write_text_elem(
            &mut writer,
            "FanRateWriteReg0",
            &model.fan_rate_write_reg0.to_string(),
        )?;
        write_text_elem(
            &mut writer,
            "FanRateWriteReg1",
            &model.fan_rate_write_reg1.to_string(),
        )?;
        write_text_elem(
            &mut writer,
            "FanSpeedReg0",
            &model.fan_speed_reg0.to_string(),
        )?;
        write_text_elem(
            &mut writer,
            "FanSpeedReg1",
            &model.fan_speed_reg1.to_string(),
        )?;
        write_text_elem(
            &mut writer,
            "CountdownReg",
            &model.countdown_reg.to_string(),
        )?;
        write_text_elem(&mut writer, "ManualReg", &model.manual_reg.to_string())?;
        write_text_elem(&mut writer, "ModeReg", &model.mode_reg.to_string())?;
        write_text_elem(&mut writer, "SwitchReg", &model.switch_reg.to_string())?;
        if model.manual_value_on != 0x06 || model.manual_value_off != 0x00 {
            write_text_elem(
                &mut writer,
                "ManualValueOn",
                &model.manual_value_on.to_string(),
            )?;
            write_text_elem(
                &mut writer,
                "ManualValueOff",
                &model.manual_value_off.to_string(),
            )?;
        }
        if model.temp_cpu_reg != 0 {
            write_text_elem(&mut writer, "TempCpuReg", &model.temp_cpu_reg.to_string())?;
        }
        if model.temp_gpu_reg != 0 {
            write_text_elem(&mut writer, "TempGpuReg", &model.temp_gpu_reg.to_string())?;
        }
        writer
            .write_event(Event::End(BytesEnd::new("Model")))
            .map_err(xml_io_err)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("Models")))
        .map_err(xml_io_err)?;

    write_text_elem(
        &mut writer,
        "UpdateIconInterval",
        &cfg.update_icon_interval.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "UpdateMonitorInterval",
        &cfg.update_monitor_interval.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "UpdateMonitorIntervalMs",
        &cfg.update_monitor_interval_ms.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "UpdateProgramInterval",
        &cfg.update_program_interval.to_string(),
    )?;
    write_bool_elem(&mut writer, "AdvancedMode", cfg.advanced_mode)?;
    write_bool_elem(&mut writer, "NetworkOfflineMode", cfg.network_offline_mode)?;
    write_bool_elem(&mut writer, "AutoUpdateEnabled", cfg.auto_update_enabled)?;
    write_text_elem(
        &mut writer,
        "AutoUpdateIntervalHours",
        &cfg.auto_update_interval_hours.to_string(),
    )?;
    write_bool_elem(
        &mut writer,
        "AutoUpdateIncludePrerelease",
        cfg.auto_update_include_prerelease,
    )?;
    write_text_elem(
        &mut writer,
        "AutoUpdateLastCheckUnix",
        &cfg.auto_update_last_check_unix.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "AutoUpdateSkippedTag",
        &cfg.auto_update_skipped_tag,
    )?;

    writer
        .write_event(Event::End(BytesEnd::new("Config")))
        .map_err(xml_io_err)?;

    // <CustomPreset>
    writer
        .write_event(Event::Start(BytesStart::new("CustomPreset")))
        .map_err(xml_io_err)?;
    write_text_elem(
        &mut writer,
        "Mode",
        &format!("{:?}", cfg.custom_preset.mode),
    )?;
    write_text_elem(
        &mut writer,
        "GpuPower",
        &format!("{:?}", cfg.custom_preset.gpu_power),
    )?;
    write_text_elem(
        &mut writer,
        "MaxRpm",
        if cfg.custom_preset.max_rpm { "1" } else { "0" },
    )?;
    write_text_elem(
        &mut writer,
        "Fan0Level",
        &cfg.custom_preset.fan0_level.to_string(),
    )?;
    write_text_elem(
        &mut writer,
        "Fan1Level",
        &cfg.custom_preset.fan1_level.to_string(),
    )?;
    writer
        .write_event(Event::End(BytesEnd::new("CustomPreset")))
        .map_err(xml_io_err)?;

    // <Messages>
    writer
        .write_event(Event::Start(BytesStart::new("Messages")))
        .map_err(xml_io_err)?;
    for (k, v) in &cfg.messages {
        let mut el = BytesStart::new("String");
        el.push_attribute(("Key", k.as_str()));
        writer.write_event(Event::Start(el)).map_err(xml_io_err)?;
        writer
            .write_event(Event::Text(BytesText::new(v)))
            .map_err(xml_io_err)?;
        writer
            .write_event(Event::End(BytesEnd::new("String")))
            .map_err(xml_io_err)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("Messages")))
        .map_err(xml_io_err)?;

    writer
        .write_event(Event::End(BytesEnd::new("OmenMon")))
        .map_err(xml_io_err)?;

    let bytes = writer.into_inner().into_inner();
    String::from_utf8(bytes)
        .map_err(|e| ConfigError::Parse(format!("UTF-8 serialization error: {}", e)).into())
}

pub fn serialize_fan_profile_xml(prog: &FanProgramConfig) -> Result<String> {
    let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 4);
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
        .map_err(xml_io_err)?;
    writer
        .write_event(Event::Start(BytesStart::new("OmenMonFanProfile")))
        .map_err(xml_io_err)?;
    write_program_elem(&mut writer, prog)?;
    writer
        .write_event(Event::End(BytesEnd::new("OmenMonFanProfile")))
        .map_err(xml_io_err)?;
    let bytes = writer.into_inner().into_inner();
    String::from_utf8(bytes)
        .map_err(|e| ConfigError::Parse(format!("UTF-8 serialization error: {}", e)).into())
}

pub fn parse_fan_profile_xml(xml: &str) -> Result<FanProgramConfig> {
    check_xml_size(xml, "Fan profile XML")?;
    let mut reader = Reader::from_str(xml);

    let mut open_tags: Vec<String> = Vec::new();
    let mut saw_root = false;
    let mut cur_prog: Option<FanProgramConfig> = None;
    let mut cur_level: Option<FanProgramLevelConfig> = None;
    let mut active_tag: Option<String> = None;
    let mut text_buf = String::new();
    let mut finished_prog: Option<FanProgramConfig> = None;

    loop {
        match reader.read_event() {
            Ok(Event::DocType(_)) => {
                return Err(ConfigError::Parse(
                    "DTD/DOCTYPE declarations are prohibited for XXE safety".into(),
                )
                .into());
            }
            Ok(Event::Start(e)) => {
                if open_tags.len() >= MAX_XML_DEPTH {
                    return Err(ConfigError::Parse(format!(
                        "Fan profile XML nesting depth exceeds safety limit ({})",
                        MAX_XML_DEPTH
                    ))
                    .into());
                }
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                text_buf.clear();
                let parent = open_tags.last().map(|s| s.as_str());
                match (parent, name.as_str()) {
                    (None, "OmenMonFanProfile") => {
                        saw_root = true;
                    }
                    (Some("OmenMonFanProfile"), "Program") => {
                        let pname = read_attr(&e, "Name")?.unwrap_or_default();
                        if pname.trim().is_empty() {
                            return Err(ConfigError::Parse(
                                "Fan profile <Program> missing Name attribute".into(),
                            )
                            .into());
                        }
                        cur_prog = Some(FanProgramConfig {
                            name: pname,
                            ..Default::default()
                        });
                    }
                    (Some("Program"), "Level") if cur_prog.is_some() => {
                        let temp = read_attr(&e, "Temperature")?
                            .and_then(|s| parse_u8_conv(&s))
                            .ok_or_else(|| {
                                ConfigError::Parse(
                                    "Fan profile <Level> missing valid Temperature attribute"
                                        .into(),
                                )
                            })?;
                        cur_level = Some(FanProgramLevelConfig {
                            temperature: temp,
                            cpu_level: 0,
                            gpu_level: 0,
                        });
                    }
                    _ => {
                        active_tag = Some(name.clone());
                    }
                }
                open_tags.push(name);
            }
            Ok(Event::Text(e)) => {
                let txt = e
                    .xml10_content()
                    .map_err(|err| ConfigError::Parse(format!("Invalid XML text: {}", err)))?;
                text_buf.push_str(&txt);
            }
            Ok(Event::GeneralRef(e)) => {
                append_general_ref(&mut text_buf, &e)?;
            }
            Ok(Event::CData(e)) => {
                text_buf.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                match open_tags.pop() {
                    Some(expected) if expected == name => {}
                    _ => {
                        return Err(ConfigError::Parse(format!(
                            "Unexpected closing tag </{}>",
                            name
                        ))
                        .into());
                    }
                }
                let val = text_buf.trim().to_string();
                match name.as_str() {
                    "Level" => {
                        if let (Some(prog), Some(lvl)) = (cur_prog.as_mut(), cur_level.take()) {
                            prog.levels.push(lvl);
                        }
                    }
                    "Program" => {
                        if let Some(prog) = cur_prog.take() {
                            if prog.levels.is_empty() {
                                return Err(ConfigError::Parse(format!(
                                    "Fan profile '{}' contains no <Level> entries",
                                    prog.name
                                ))
                                .into());
                            }
                            finished_prog = Some(prog);
                        }
                    }
                    _ => {
                        if let Some(tag) = active_tag.take()
                            && tag == name
                        {
                            if let Some(lvl) = cur_level.as_mut() {
                                apply_fan_level_field(lvl, &tag, &val);
                            } else if let Some(prog) = cur_prog.as_mut() {
                                apply_fan_program_field(prog, &tag, &val);
                            }
                        }
                    }
                }
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ConfigError::Parse(format!("XML parse error: {}", e)).into());
            }
            _ => {}
        }
    }

    if !open_tags.is_empty() || cur_prog.is_some() || cur_level.is_some() || active_tag.is_some() {
        return Err(ConfigError::Parse(
            "Unexpected EOF: unclosed XML element(s) in fan profile".into(),
        )
        .into());
    }
    if !saw_root {
        return Err(ConfigError::Parse(
            "Fan profile XML missing <OmenMonFanProfile> root element".into(),
        )
        .into());
    }

    finished_prog.ok_or_else(|| {
        ConfigError::Parse("Fan profile XML missing <Program> element".into()).into()
    })
}

fn write_program_elem(writer: &mut Writer<Cursor<Vec<u8>>>, prog: &FanProgramConfig) -> Result<()> {
    let mut el = BytesStart::new("Program");
    el.push_attribute(("Name", prog.name.as_str()));
    writer.write_event(Event::Start(el)).map_err(xml_io_err)?;

    write_text_elem(writer, "FanMode", &format!("{:?}", prog.fan_mode))?;
    write_text_elem(writer, "GpuPower", &format!("{:?}", prog.gpu_power))?;

    for lvl in &prog.levels {
        let mut lvl_el = BytesStart::new("Level");
        let temp_str = format!("{:02}", lvl.temperature);
        lvl_el.push_attribute(("Temperature", temp_str.as_str()));
        writer
            .write_event(Event::Start(lvl_el))
            .map_err(xml_io_err)?;
        write_text_elem(writer, "Cpu", &format!("{:02}", lvl.cpu_level))?;
        write_text_elem(writer, "Gpu", &format!("{:02}", lvl.gpu_level))?;
        writer
            .write_event(Event::End(BytesEnd::new("Level")))
            .map_err(xml_io_err)?;
    }

    writer
        .write_event(Event::End(BytesEnd::new("Program")))
        .map_err(xml_io_err)?;
    Ok(())
}

fn write_bool_elem(writer: &mut Writer<Cursor<Vec<u8>>>, tag: &str, val: bool) -> Result<()> {
    write_text_elem(writer, tag, if val { "true" } else { "false" })
}

fn write_text_elem(writer: &mut Writer<Cursor<Vec<u8>>>, tag: &str, text: &str) -> Result<()> {
    writer
        .write_event(Event::Start(BytesStart::new(tag)))
        .map_err(xml_io_err)?;
    if !text.is_empty() {
        writer
            .write_event(Event::Text(BytesText::new(text)))
            .map_err(xml_io_err)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new(tag)))
        .map_err(xml_io_err)?;
    Ok(())
}

fn xml_io_err(e: std::io::Error) -> crate::error::OmenError {
    ConfigError::Parse(format!("XML write error: {}", e)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bios_heartbeat_interval_ms_u32_roundtrip() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<OmenMon>
  <Config>
    <BiosHeartbeatIntervalMs>120000</BiosHeartbeatIntervalMs>
  </Config>
</OmenMon>"#;

        let parsed = parse_omenmon_xml(xml).expect("parse u32 BiosHeartbeatIntervalMs");
        assert_eq!(parsed.bios_heartbeat_interval_ms, 120_000);

        let serialized = serialize_omenmon_xml(&parsed).expect("serialize config");
        assert!(
            serialized.contains("<BiosHeartbeatIntervalMs>120000</BiosHeartbeatIntervalMs>"),
            "serialized XML must preserve u32 BiosHeartbeatIntervalMs"
        );

        let reparsed = parse_omenmon_xml(&serialized).expect("reparse serialized XML");
        assert_eq!(reparsed.bios_heartbeat_interval_ms, 120_000);
    }

    #[test]
    fn test_tnt2_through_tnt5_opt_in_and_bios_survive_save_load_roundtrip() {
        let mut cfg = AppConfig::default();
        for name in ["TNT2", "TNT3", "TNT4", "TNT5"] {
            let sensor = cfg
                .temperature_sensors
                .iter_mut()
                .find(|s| s.name == name)
                .expect(name);
            assert!(!sensor.use_flag, "{} must start disabled by default", name);
            sensor.use_flag = true;
        }

        let serialized = serialize_omenmon_xml(&cfg).expect("serialize XML");
        for name in ["TNT2", "TNT3", "TNT4", "TNT5"] {
            assert!(
                serialized.contains(&format!(
                    "<Sensor Name=\"{}\" Source=\"EC\" Use=\"true\"/>",
                    name
                )),
                "serialized XML must explicitly emit Use=\"true\" for opted-in {}: {}",
                name,
                serialized
            );
        }
        assert!(serialized.contains("<Sensor Name=\"BIOS\" Source=\"BIOS\" Use=\"true\"/>"));

        let reloaded = parse_omenmon_xml(&serialized).expect("reparse XML");
        for name in ["TNT2", "TNT3", "TNT4", "TNT5", "BIOS"] {
            let sensor = reloaded
                .temperature_sensors
                .iter()
                .find(|s| s.name == name)
                .expect(name);
            assert!(
                sensor.use_flag,
                "Opted-in sensor {} must remain enabled after save/load roundtrip",
                name
            );
        }
    }

    #[test]
    fn test_quick_xml_041_entities_spaces_char_refs_and_xxe_safety() {
        // Verify Event::GeneralRef + Attribute::normalized_value preserve interior spaces
        // around predefined XML entities and decode numeric character references cleanly.
        let mut cfg = AppConfig::default();
        cfg.key_custom_action.exec_cmd = r#"C:\Program Files\Omen & Mon\app "v2".exe"#.to_string();
        cfg.key_custom_action.exec_args = "--mode <fast> & 'safe'".to_string();
        cfg.messages.insert(
            "Key & \"Attr\"".to_string(),
            "CPU & GPU < 90'C > \"ok\"".to_string(),
        );

        let serialized = serialize_omenmon_xml(&cfg).expect("serialize XML with special chars");
        assert!(serialized.contains("Omen &amp; Mon"));
        assert!(serialized.contains("&lt;fast&gt; &amp; &apos;safe&apos;"));

        let reparsed = parse_omenmon_xml(&serialized).expect("reparse XML with special chars");
        assert_eq!(
            reparsed.key_custom_action.exec_cmd,
            cfg.key_custom_action.exec_cmd
        );
        assert_eq!(
            reparsed.key_custom_action.exec_args,
            cfg.key_custom_action.exec_args
        );
        assert_eq!(
            reparsed.messages.get("Key & \"Attr\""),
            Some(&"CPU & GPU < 90'C > \"ok\"".to_string())
        );

        // Numeric character references in text and attributes
        let char_ref_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<OmenMon>
  <Config>
    <KeyCustomAction>
      <ExecCmd>  &#65; &amp; &#x42;  </ExecCmd>
    </KeyCustomAction>
  </Config>
  <Messages>
    <String Key="&#65;&amp;&#x42;">  &lt;A &amp; B&gt;  </String>
  </Messages>
</OmenMon>"#;
        let parsed_refs = parse_omenmon_xml(char_ref_xml).expect("parse numeric char refs");
        assert_eq!(parsed_refs.key_custom_action.exec_cmd, "A & B");
        assert_eq!(
            parsed_refs.messages.get("A&B"),
            Some(&"<A & B>".to_string())
        );

        // Unrecognized entities (even without DOCTYPE) and NUL char refs must be rejected
        let unknown_entity_cfg = r#"<?xml version="1.0"?><OmenMon><Config><FanProgramDefault>&xxe;</FanProgramDefault></Config></OmenMon>"#;
        assert!(parse_omenmon_xml(unknown_entity_cfg).is_err());

        let nul_char_ref = r#"<?xml version="1.0"?><OmenMon><Config><FanProgramDefault>&#0;</FanProgramDefault></Config></OmenMon>"#;
        assert!(parse_omenmon_xml(nul_char_ref).is_err());

        let unknown_entity_profile = r#"<?xml version="1.0"?><OmenMonFanProfile><Program Name="P"><FanMode>&xxe;</FanMode><Level Temperature="50"><Cpu>20</Cpu><Gpu>20</Gpu></Level></Program></OmenMonFanProfile>"#;
        assert!(parse_fan_profile_xml(unknown_entity_profile).is_err());

        let unknown_entity_autocal =
            r#"<?xml version="1.0"?><AutoCalibration ProductId="8BCD">&xxe;</AutoCalibration>"#;
        assert!(crate::hw::autocal::parse_autocal_xml(unknown_entity_autocal).is_err());

        // Task Scheduler XML enabled parser handles char refs safely
        assert!(!crate::os::task_scheduler::parse_task_enabled_from_xml(
            "<Task><Settings><Enabled>&#102;alse</Enabled></Settings></Task>"
        ));
    }

    #[test]
    fn test_xml_size_and_depth_caps_rejected() {
        // 1. Oversized XML (> MAX_XML_BYTES) rejected immediately across all parsers.
        let oversized = " ".repeat(MAX_XML_BYTES + 1);
        assert!(parse_omenmon_xml(&oversized).is_err());
        assert!(parse_models_quick_xml(&oversized).is_err());
        assert!(parse_fan_profile_xml(&oversized).is_err());

        // 2. Excessively nested XML (> MAX_XML_DEPTH) rejected across all parsers.
        let open: String = (0..=MAX_XML_DEPTH).map(|_| "<a>").collect();
        let close: String = (0..=MAX_XML_DEPTH).map(|_| "</a>").collect();
        let deep_omenmon = format!("<OmenMon>{}{}</OmenMon>", open, close);
        let deep_profile = format!("<OmenMonFanProfile>{}{}</OmenMonFanProfile>", open, close);

        assert!(parse_omenmon_xml(&deep_omenmon).is_err());
        assert!(parse_models_quick_xml(&deep_omenmon).is_err());
        assert!(parse_fan_profile_xml(&deep_profile).is_err());
    }
}
