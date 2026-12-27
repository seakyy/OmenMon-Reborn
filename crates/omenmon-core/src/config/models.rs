use crate::config::xml_schema;
use crate::error::Result;
use crate::hw::preset::PlatformPreset;
use std::collections::HashMap;

pub const EMBEDDED_XML: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../OmenMon.xml"));

pub fn load_builtin_models() -> HashMap<String, PlatformPreset> {
    parse_models_from_xml(EMBEDDED_XML)
}

pub fn try_parse_models_from_xml(xml: &str) -> Result<HashMap<String, PlatformPreset>> {
    xml_schema::parse_models_quick_xml(xml)
}

pub fn parse_models_from_xml(xml: &str) -> HashMap<String, PlatformPreset> {
    try_parse_models_from_xml(xml).unwrap_or_default()
}

pub fn find_model_case_insensitive<'a>(
    models: &'a HashMap<String, PlatformPreset>,
    product: &str,
) -> Option<&'a PlatformPreset> {
    let target = product.trim();
    if target.is_empty() {
        return None;
    }
    if let Some(exact) = models.get(target) {
        return Some(exact);
    }
    models
        .iter()
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(target))
        .map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_builtin_models_exact_69_entries() {
        let models = try_parse_models_from_xml(EMBEDDED_XML)
            .expect("Embedded OmenMon.xml must parse cleanly");
        assert_eq!(
            models.len(),
            69,
            "Expected exactly 69 <Model> entries in embedded OmenMon.xml, found {}",
            models.len()
        );
        assert!(models.contains_key("8600"), "Model 8600 should be present");
        assert!(models.contains_key("8A14"), "Model 8A14 should be present");
        assert!(models.contains_key("8E41"), "Model 8E41 should be present");
        assert!(models.contains_key("8E9A"), "Model 8E9A should be present");
        assert_eq!(
            find_model_case_insensitive(&models, "8e9a")
                .map(|m| (m.fan_speed_reg0, m.fan_speed_reg1)),
            Some((0x70, 0x7E))
        );
    }
}
