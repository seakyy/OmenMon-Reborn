use crate::hw::preset::PlatformPreset;
use std::collections::HashMap;

const EMBEDDED_XML: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../OmenMon.xml"));

pub fn load_builtin_models() -> HashMap<String, PlatformPreset> {
    parse_models_from_xml(EMBEDDED_XML)
}

pub fn parse_models_from_xml(xml: &str) -> HashMap<String, PlatformPreset> {
    let mut models = HashMap::new();

    let mut current_model: Option<PlatformPreset> = None;

    for line in xml.lines() {
        let trimmed = line.trim();

        if trimmed.starts_with("<Model ") {
            let product_id = extract_attr(trimmed, "ProductId").unwrap_or_default();
            let display_name = extract_attr(trimmed, "DisplayName").unwrap_or_default();

            let mut preset = PlatformPreset::default_2022();
            preset.product_id = product_id.clone();
            preset.display_name = display_name;
            current_model = Some(preset);
            continue;
        }

        if trimmed.starts_with("</Model>") {
            if let Some(model) = current_model.take() {
                if !model.product_id.is_empty() {
                    models.insert(model.product_id.clone(), model);
                }
            }
            continue;
        }

        if let Some(ref mut model) = current_model {
            if let Some(val) = extract_tag_value(trimmed, "FanLevelReg0") {
                if let Ok(v) = val.parse::<u8>() { model.fan_level_reg0 = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "FanLevelReg1") {
                if let Ok(v) = val.parse::<u8>() { model.fan_level_reg1 = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "FanRateReadReg0") {
                if let Ok(v) = val.parse::<u8>() { model.fan_rate_read_reg0 = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "FanRateReadReg1") {
                if let Ok(v) = val.parse::<u8>() { model.fan_rate_read_reg1 = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "FanRateWriteReg0") {
                if let Ok(v) = val.parse::<u8>() { model.fan_rate_write_reg0 = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "FanRateWriteReg1") {
                if let Ok(v) = val.parse::<u8>() { model.fan_rate_write_reg1 = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "FanSpeedReg0") {
                if let Ok(v) = val.parse::<u8>() { model.fan_speed_reg0 = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "FanSpeedReg1") {
                if let Ok(v) = val.parse::<u8>() { model.fan_speed_reg1 = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "CountdownReg") {
                if let Ok(v) = val.parse::<u8>() { model.countdown_reg = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "ManualReg") {
                if let Ok(v) = val.parse::<u8>() { model.manual_reg = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "ModeReg") {
                if let Ok(v) = val.parse::<u8>() { model.mode_reg = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "SwitchReg") {
                if let Ok(v) = val.parse::<u8>() { model.switch_reg = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "ManualValueOn") {
                if let Ok(v) = val.parse::<u8>() { model.manual_value_on = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "ManualValueOff") {
                if let Ok(v) = val.parse::<u8>() { model.manual_value_off = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "TempCpuReg") {
                if let Ok(v) = val.parse::<u8>() { model.temp_cpu_reg = v; }
            } else if let Some(val) = extract_tag_value(trimmed, "TempGpuReg") {
                if let Ok(v) = val.parse::<u8>() { model.temp_gpu_reg = v; }
            }
        }
    }

    models
}

fn extract_attr<'a>(line: &'a str, attr_name: &str) -> Option<String> {
    let pattern = format!("{}=\"", attr_name);
    let start_idx = line.find(&pattern)? + pattern.len();
    let end_idx = line[start_idx..].find('"')? + start_idx;
    Some(line[start_idx..end_idx].to_string())
}

fn extract_tag_value<'a>(line: &'a str, tag_name: &str) -> Option<&'a str> {
    let open_tag = format!("<{}>", tag_name);
    let close_tag = format!("</{}>", tag_name);

    if let Some(start_idx) = line.find(&open_tag) {
        let val_start = start_idx + open_tag.len();
        if let Some(end_idx) = line[val_start..].find(&close_tag) {
            return Some(&line[val_start..val_start + end_idx]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_builtin_models() {
        let models = load_builtin_models();
        assert!(models.len() >= 60, "Expected at least 60 models, found {}", models.len());
        assert!(models.contains_key("8600"), "Model 8600 should be present");
        assert!(models.contains_key("8A14"), "Model 8A14 should be present");
    }
}
