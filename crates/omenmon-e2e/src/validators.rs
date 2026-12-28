use crate::Result;
use omenmon_core::config::AppConfig;
use omenmon_core::hw::bios_types::{FanMode, GpuPowerLevel};
use omenmon_core::hw::preset::RpmEncoding;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone)]
pub struct XmlModelEntry {
    pub product_id: String,
    pub display_name: String,
    pub registers: BTreeMap<String, u8>,
}

#[derive(Debug, Clone)]
pub struct XmlSensorEntry {
    pub name: String,
    pub source: String,
    pub use_flag: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct XmlFanCurveLevel {
    pub temperature: u8,
    pub cpu: u8,
    pub gpu: u8,
}

#[derive(Debug, Clone)]
pub struct XmlFanProgramEntry {
    pub name: String,
    pub fan_mode: FanMode,
    pub gpu_power: GpuPowerLevel,
    pub levels: Vec<XmlFanCurveLevel>,
}

#[derive(Debug, Clone)]
pub struct OmenMonXmlSummary {
    pub config_scalars: BTreeMap<String, String>,
    pub color_presets: BTreeMap<String, String>,
    pub fan_programs: Vec<XmlFanProgramEntry>,
    pub sensors: Vec<XmlSensorEntry>,
    pub models: Vec<XmlModelEntry>,
}

const REQUIRED_MODEL_REGS: [&str; 12] = [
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

const OPTIONAL_MODEL_REGS: [&str; 4] = [
    "ManualValueOn",
    "ManualValueOff",
    "TempCpuReg",
    "TempGpuReg",
];

#[derive(Debug)]
enum XmlToken {
    Start {
        name: String,
        attrs: BTreeMap<String, String>,
        self_closing: bool,
    },
    End(String),
    Text(String),
}

fn tokenize_xml(xml: &str) -> Result<Vec<XmlToken>> {
    let trimmed = xml.strip_prefix('\u{FEFF}').unwrap_or(xml);
    let upper = trimmed.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err("XXE / DTD declaration is forbidden in XML input".into());
    }

    let mut tokens = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if trimmed[i..].starts_with("<!--") {
                if let Some(end) = trimmed[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                } else {
                    return Err("Unterminated XML comment".into());
                }
            }
            if trimmed[i..].starts_with("<?") {
                if let Some(end) = trimmed[i + 2..].find("?>") {
                    i += 2 + end + 2;
                    continue;
                } else {
                    return Err("Unterminated XML processing instruction".into());
                }
            }
            let end_rel = trimmed[i + 1..]
                .find('>')
                .ok_or_else(|| "Unterminated XML tag '<'".to_string())?;
            let raw_tag = trimmed[i + 1..i + 1 + end_rel].trim();
            i += 1 + end_rel + 1;

            if let Some(end_name) = raw_tag.strip_prefix('/') {
                tokens.push(XmlToken::End(end_name.trim().to_string()));
            } else {
                let (inner, self_closing) = if let Some(stripped) = raw_tag.strip_suffix('/') {
                    (stripped.trim(), true)
                } else {
                    (raw_tag, false)
                };
                let (name, attrs) = parse_tag_and_attrs(inner)?;
                tokens.push(XmlToken::Start {
                    name,
                    attrs,
                    self_closing,
                });
            }
        } else {
            let next_lt = trimmed[i..]
                .find('<')
                .map(|p| i + p)
                .unwrap_or(trimmed.len());
            let txt = trimmed[i..next_lt].trim();
            if !txt.is_empty() {
                tokens.push(XmlToken::Text(txt.to_string()));
            }
            i = next_lt;
        }
    }

    Ok(tokens)
}

fn parse_tag_and_attrs(raw: &str) -> Result<(String, BTreeMap<String, String>)> {
    let mut name_end = raw.len();
    for (idx, ch) in raw.char_indices() {
        if ch.is_whitespace() {
            name_end = idx;
            break;
        }
    }
    let name = raw[..name_end].to_string();
    if name.is_empty() {
        return Err("Empty XML tag name".into());
    }

    let mut attrs = BTreeMap::new();
    let rest = raw[name_end..].trim();
    if rest.is_empty() {
        return Ok((name, attrs));
    }

    let mut pos = 0usize;
    let rbytes = rest.as_bytes();
    while pos < rbytes.len() {
        while pos < rbytes.len() && rbytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= rbytes.len() {
            break;
        }
        let key_start = pos;
        while pos < rbytes.len() && rbytes[pos] != b'=' && !rbytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let key = rest[key_start..pos].to_string();
        while pos < rbytes.len() && rbytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= rbytes.len() || rbytes[pos] != b'=' {
            return Err(format!("Malformed attribute near '{}' in <{}>", key, name));
        }
        pos += 1;
        while pos < rbytes.len() && rbytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= rbytes.len() || (rbytes[pos] != b'"' && rbytes[pos] != b'\'') {
            return Err(format!("Expected quoted value for '{}' in <{}>", key, name));
        }
        let quote = rbytes[pos];
        pos += 1;
        let val_start = pos;
        while pos < rbytes.len() && rbytes[pos] != quote {
            pos += 1;
        }
        if pos >= rbytes.len() {
            return Err(format!("Unterminated attribute '{}' in <{}>", key, name));
        }
        let val = rest[val_start..pos].to_string();
        pos += 1;
        attrs.insert(key, val);
    }

    Ok((name, attrs))
}

/// Validates `OmenMon.xml` schema using XXE-safe tokenization, enforcing uniqueness,
/// required 12 `u8` registers, paired `ManualValueOn`/`ManualValueOff`, and valid `<FanPrograms>`.
pub fn validate_omenmon_xml(xml: &str) -> Result<OmenMonXmlSummary> {
    let tokens = tokenize_xml(xml)?;

    let mut summary = OmenMonXmlSummary {
        config_scalars: BTreeMap::new(),
        color_presets: BTreeMap::new(),
        fan_programs: Vec::new(),
        sensors: Vec::new(),
        models: Vec::new(),
    };

    let mut seen_products: HashSet<String> = HashSet::new();
    let mut stack: Vec<String> = Vec::new();
    let mut current_model: Option<XmlModelEntry> = None;
    let mut current_program: Option<XmlFanProgramEntry> = None;
    let mut current_program_mode_str: Option<String> = None;
    let mut current_program_gpu_str: Option<String> = None;
    let mut current_level: Option<(u8, Option<u8>, Option<u8>)> = None;
    let mut current_preset_name: Option<String> = None;
    let mut current_text = String::new();

    for tok in tokens {
        match tok {
            XmlToken::Start {
                name,
                attrs,
                self_closing,
            } => {
                current_text.clear();
                if name == "Sensor" && stack.iter().any(|s| s == "Temperature") {
                    let sname = attrs.get("Name").cloned().unwrap_or_default();
                    let source = attrs.get("Source").cloned().unwrap_or_default();
                    let use_flag =
                        attrs
                            .get("Use")
                            .and_then(|v| match v.to_ascii_lowercase().as_str() {
                                "true" => Some(true),
                                "false" => Some(false),
                                _ => None,
                            });
                    summary.sensors.push(XmlSensorEntry {
                        name: sname,
                        source,
                        use_flag,
                    });
                } else if name == "Model" && !self_closing {
                    let pid = attrs.get("ProductId").cloned().unwrap_or_default();
                    let dname = attrs.get("DisplayName").cloned().unwrap_or_default();
                    if pid.trim().is_empty() {
                        return Err("<Model> missing non-empty ProductId attribute".into());
                    }
                    let key = pid.trim().to_ascii_uppercase();
                    if !seen_products.insert(key) {
                        return Err(format!("Duplicate <Model ProductId=\"{}\"> detected", pid));
                    }
                    current_model = Some(XmlModelEntry {
                        product_id: pid,
                        display_name: dname,
                        registers: BTreeMap::new(),
                    });
                } else if name == "Program"
                    && stack.iter().any(|s| s == "FanPrograms")
                    && !self_closing
                {
                    let pname = attrs.get("Name").cloned().unwrap_or_default();
                    current_program = Some(XmlFanProgramEntry {
                        name: pname,
                        fan_mode: FanMode::Default,
                        gpu_power: GpuPowerLevel::Minimum,
                        levels: Vec::new(),
                    });
                    current_program_mode_str = None;
                    current_program_gpu_str = None;
                } else if name == "Level" && current_program.is_some() && !self_closing {
                    let t_str = attrs
                        .get("Temperature")
                        .ok_or_else(|| "<Level> missing Temperature attribute".to_string())?;
                    let t = t_str
                        .trim()
                        .parse::<u8>()
                        .map_err(|e| format!("Invalid <Level Temperature=\"{}\">: {}", t_str, e))?;
                    current_level = Some((t, None, None));
                } else if name == "Preset"
                    && stack.iter().any(|s| s == "ColorPresets")
                    && !self_closing
                {
                    current_preset_name = attrs.get("Name").cloned();
                }

                if !self_closing {
                    stack.push(name);
                }
            }
            XmlToken::Text(t) => {
                current_text.push_str(&t);
            }
            XmlToken::End(tag) => {
                let popped = stack.pop();
                if popped.as_deref() != Some(tag.as_str()) {
                    return Err(format!(
                        "Mismatched XML end tag </{}> (expected {:?})",
                        tag, popped
                    ));
                }
                let text = current_text.trim().to_string();

                if let Some(ref mut model) = current_model {
                    if tag == "Model" {
                        let m = current_model.take().unwrap();
                        for req in REQUIRED_MODEL_REGS {
                            if !m.registers.contains_key(req) {
                                return Err(format!(
                                    "Model '{}' missing required register <{}>",
                                    m.product_id, req
                                ));
                            }
                        }
                        let has_on = m.registers.contains_key("ManualValueOn");
                        let has_off = m.registers.contains_key("ManualValueOff");
                        if has_on != has_off {
                            return Err(format!(
                                "Model '{}' has incomplete manual override (ManualValueOn/ManualValueOff must be paired)",
                                m.product_id
                            ));
                        }
                        summary.models.push(m);
                    } else if REQUIRED_MODEL_REGS.contains(&tag.as_str())
                        || OPTIONAL_MODEL_REGS.contains(&tag.as_str())
                    {
                        let val = text.parse::<u8>().map_err(|e| {
                            format!(
                                "Model '{}' invalid u8 register <{}>{}</{}>: {}",
                                model.product_id, tag, text, tag, e
                            )
                        })?;
                        model.registers.insert(tag.clone(), val);
                    }
                } else if let Some(ref mut prog) = current_program {
                    if tag == "Program" {
                        let mut p = current_program.take().unwrap();
                        let fm_str = current_program_mode_str
                            .take()
                            .ok_or_else(|| format!("Program '{}' missing <FanMode>", p.name))?;
                        p.fan_mode = FanMode::parse_str(&fm_str).ok_or_else(|| {
                            format!("Invalid FanMode '{}' in '{}'", fm_str, p.name)
                        })?;
                        let gp_str = current_program_gpu_str
                            .take()
                            .ok_or_else(|| format!("Program '{}' missing <GpuPower>", p.name))?;
                        p.gpu_power = GpuPowerLevel::parse_str(&gp_str).ok_or_else(|| {
                            format!("Invalid GpuPower '{}' in '{}'", gp_str, p.name)
                        })?;
                        summary.fan_programs.push(p);
                    } else if tag == "FanMode" {
                        current_program_mode_str = Some(text);
                    } else if tag == "GpuPower" {
                        current_program_gpu_str = Some(text);
                    } else if tag == "Cpu" {
                        if let Some(ref mut lvl) = current_level {
                            lvl.1 = Some(
                                text.parse::<u8>()
                                    .map_err(|e| format!("Invalid <Cpu>: {}", e))?,
                            );
                        }
                    } else if tag == "Gpu" {
                        if let Some(ref mut lvl) = current_level {
                            lvl.2 = Some(
                                text.parse::<u8>()
                                    .map_err(|e| format!("Invalid <Gpu>: {}", e))?,
                            );
                        }
                    } else if tag == "Level" {
                        let (temp, cpu, gpu) = current_level.take().unwrap();
                        prog.levels.push(XmlFanCurveLevel {
                            temperature: temp,
                            cpu: cpu.ok_or_else(|| "<Level> missing <Cpu>".to_string())?,
                            gpu: gpu.ok_or_else(|| "<Level> missing <Gpu>".to_string())?,
                        });
                    }
                } else if tag == "Preset" {
                    if let Some(name) = current_preset_name.take() {
                        summary.color_presets.insert(name, text);
                    }
                } else if stack.last().map(|s| s.as_str()) == Some("Config") && !text.is_empty() {
                    summary.config_scalars.insert(tag, text);
                }

                current_text.clear();
            }
        }
    }

    if !stack.is_empty() {
        return Err(format!("Unclosed XML tags remaining: {:?}", stack));
    }

    Ok(summary)
}

#[derive(Debug, Clone)]
pub struct AutoCalXmlEntry {
    pub role: String,
    pub offset: u8,
    pub mode: RpmEncoding,
}

#[derive(Debug, Clone)]
pub struct AutoCalXmlSummary {
    pub product_id: String,
    pub entries: Vec<AutoCalXmlEntry>,
}

fn parse_ec_offset(raw: &str) -> Result<u8> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u8::from_str_radix(hex, 16).map_err(|e| format!("Invalid hex EC offset '{}': {}", raw, e))
    } else {
        trimmed
            .parse::<u8>()
            .map_err(|e| format!("Invalid decimal EC offset '{}': {}", raw, e))
    }
}

/// Validates an `OmenMon-AutoCal.xml` document using `RpmEncoding::parse_str`.
pub fn validate_autocal_xml(xml: &str) -> Result<AutoCalXmlSummary> {
    let tokens = tokenize_xml(xml)?;
    let mut product_id = None;
    let mut entries = Vec::new();

    for tok in tokens {
        if let XmlToken::Start { name, attrs, .. } = tok {
            if name == "AutoCalibration" {
                product_id = attrs.get("ProductId").cloned();
            } else if name == "CpuFan" || name == "GpuFan" {
                let off_str = attrs
                    .get("offset")
                    .ok_or_else(|| format!("<{}> missing offset attribute", name))?;
                let mode_str = attrs
                    .get("mode")
                    .ok_or_else(|| format!("<{}> missing mode attribute", name))?;
                let offset = parse_ec_offset(off_str)?;
                let mode = RpmEncoding::parse_str(mode_str)
                    .ok_or_else(|| format!("Invalid RpmEncoding mode '{}'", mode_str))?;
                entries.push(AutoCalXmlEntry {
                    role: name,
                    offset,
                    mode,
                });
            }
        }
    }

    let pid = product_id.ok_or_else(|| "Missing <AutoCalibration> root element".to_string())?;
    Ok(AutoCalXmlSummary {
        product_id: pid,
        entries,
    })
}

/// Validates standalone `<OmenMonFanProfile>` or bare `<Program>` XML files using
/// `FanMode::parse_str` / `GpuPowerLevel::parse_str`.
pub fn validate_fan_profile_xml(xml: &str) -> Result<Vec<XmlFanProgramEntry>> {
    let tokens = tokenize_xml(xml)?;
    let mut programs = Vec::new();
    let mut current: Option<XmlFanProgramEntry> = None;
    let mut mode_str: Option<String> = None;
    let mut gpu_str: Option<String> = None;
    let mut cur_level: Option<(u8, Option<u8>, Option<u8>)> = None;
    let mut text = String::new();

    for tok in tokens {
        match tok {
            XmlToken::Start {
                name,
                attrs,
                self_closing,
            } => {
                text.clear();
                if name == "Program" && !self_closing {
                    let pname = attrs.get("Name").cloned().unwrap_or_default();
                    if pname.trim().is_empty() {
                        return Err("<Program> missing non-empty Name attribute".into());
                    }
                    current = Some(XmlFanProgramEntry {
                        name: pname,
                        fan_mode: FanMode::Default,
                        gpu_power: GpuPowerLevel::Minimum,
                        levels: Vec::new(),
                    });
                    mode_str = None;
                    gpu_str = None;
                } else if name == "Level" && current.is_some() && !self_closing {
                    let t_str = attrs
                        .get("Temperature")
                        .ok_or_else(|| "<Level> missing Temperature attribute".to_string())?;
                    let t = t_str
                        .trim()
                        .parse::<u8>()
                        .map_err(|e| format!("Invalid Temperature '{}': {}", t_str, e))?;
                    cur_level = Some((t, None, None));
                }
            }
            XmlToken::Text(t) => text.push_str(&t),
            XmlToken::End(tag) => {
                let val = text.trim().to_string();
                if let Some(ref mut prog) = current {
                    if tag == "Program" {
                        let mut p = current.take().unwrap();
                        let fm = mode_str
                            .take()
                            .ok_or_else(|| format!("<Program> '{}' missing <FanMode>", p.name))?;
                        p.fan_mode = FanMode::parse_str(&fm)
                            .ok_or_else(|| format!("Invalid FanMode '{}'", fm))?;
                        let gp = gpu_str
                            .take()
                            .ok_or_else(|| format!("<Program> '{}' missing <GpuPower>", p.name))?;
                        p.gpu_power = GpuPowerLevel::parse_str(&gp)
                            .ok_or_else(|| format!("Invalid GpuPower '{}'", gp))?;
                        if p.levels.is_empty() {
                            return Err(format!(
                                "<Program> '{}' must have at least one <Level>",
                                p.name
                            ));
                        }
                        programs.push(p);
                    } else if tag == "FanMode" {
                        mode_str = Some(val);
                    } else if tag == "GpuPower" {
                        gpu_str = Some(val);
                    } else if tag == "Cpu" {
                        if let Some(ref mut lvl) = cur_level {
                            lvl.1 = Some(
                                val.parse::<u8>()
                                    .map_err(|e| format!("Invalid <Cpu>: {}", e))?,
                            );
                        }
                    } else if tag == "Gpu" {
                        if let Some(ref mut lvl) = cur_level {
                            lvl.2 = Some(
                                val.parse::<u8>()
                                    .map_err(|e| format!("Invalid <Gpu>: {}", e))?,
                            );
                        }
                    } else if tag == "Level" {
                        let (t, c, g) = cur_level.take().unwrap();
                        prog.levels.push(XmlFanCurveLevel {
                            temperature: t,
                            cpu: c.ok_or_else(|| "Missing <Cpu>".to_string())?,
                            gpu: g.ok_or_else(|| "Missing <Gpu>".to_string())?,
                        });
                    }
                }
                text.clear();
            }
        }
    }

    if programs.is_empty() {
        return Err("No <Program> definitions found in FanProfile XML".into());
    }
    Ok(programs)
}

/// Validates `OmenMon.manifest` declares `requireAdministrator` and `PerMonitorV2`.
pub fn validate_manifest(xml: &str) -> Result<()> {
    let tokens = tokenize_xml(xml)?;
    let mut has_admin = false;
    let mut has_per_monitor_v2 = false;
    let mut in_dpi = false;
    let mut text = String::new();

    for tok in tokens {
        match tok {
            XmlToken::Start { name, attrs, .. } => {
                text.clear();
                if name.ends_with("requestedExecutionLevel") {
                    if attrs.get("level").map(|s| s.as_str()) == Some("requireAdministrator") {
                        has_admin = true;
                    }
                } else if name.ends_with("dpiAwareness") {
                    in_dpi = true;
                }
            }
            XmlToken::Text(t) => {
                if in_dpi {
                    text.push_str(&t);
                }
            }
            XmlToken::End(tag) => {
                if tag.ends_with("dpiAwareness") {
                    if text.trim() == "PerMonitorV2" {
                        has_per_monitor_v2 = true;
                    }
                    in_dpi = false;
                }
            }
        }
    }

    if !has_admin {
        return Err("OmenMon.manifest missing requireAdministrator execution level".into());
    }
    if !has_per_monitor_v2 {
        return Err("OmenMon.manifest missing PerMonitorV2 dpiAwareness".into());
    }
    Ok(())
}

/// JSON round-trip validation for `omenmon_core::config::AppConfig`.
pub fn roundtrip_app_config_json(cfg: &AppConfig) -> Result<AppConfig> {
    let json = serde_json::to_string(cfg).map_err(|e| format!("Serialize AppConfig: {}", e))?;
    serde_json::from_str::<AppConfig>(&json).map_err(|e| format!("Deserialize AppConfig: {}", e))
}
