use crate::hw::preset::PlatformPreset;

pub struct AutoDetector;

impl AutoDetector {
    /// Heuristically matches a 256-byte EC dump against known register layouts
    /// Strictly read-only: performs safe analysis without writing to any EC register
    pub fn detect_heuristic(ec: &[u8; 256], product_id: &str) -> Option<PlatformPreset> {
        let cput = ec[0x57];
        let rpm1_lo = ec[0xB0];
        let rpm1_hi = ec[0xB1];
        let rpm1 = ((rpm1_hi as u16) << 8) | (rpm1_lo as u16);

        let default_2022 = PlatformPreset::default_2022();
        let default_2023 = PlatformPreset::default_2023();

        let fan_level_2022 = ec[default_2022.fan_level_reg0 as usize];
        let fan_level_2023 = ec[default_2023.fan_level_reg0 as usize];

        let level_2022_plausible = fan_level_2022 <= 55;
        let level_2023_plausible = fan_level_2023 <= 55;
        let rpm1_strong = rpm1 > 0 && rpm1 <= 7000;

        // Layout A — standard 2022 (Omen 16 b1xxx/k0xxx): FanLevel at 0x34/0x35
        // CPUT at 0x57 returns plausible temperature (20-95 °C) and level is plausible
        if (20..=95).contains(&cput) && level_2022_plausible {
            return Some(Self::from_template(product_id, default_2022, "2022 layout"));
        }

        // Layout B — 2023+ (Victus/Omen 16 2023+): FanLevel at 0x11/0x12
        // CPUT at 0x57 is 0xFF or 0x0F (firmware string overlap) and level at 0x11 is plausible
        if (cput == 0xFF || cput == 0x0F) && level_2023_plausible {
            return Some(Self::from_template(product_id, default_2023, "2023+ layout"));
        }

        // Layout C — CPUT ambiguous: disambiguate on which setpoint register is plausible
        if level_2022_plausible != level_2023_plausible {
            if level_2022_plausible {
                return Some(Self::from_template(product_id, default_2022, "2022 layout (fan-level inferred)"));
            } else {
                return Some(Self::from_template(product_id, default_2023, "2023+ layout (fan-level inferred)"));
            }
        }

        // Both plausible and live tach present at 0xB0 -> lean 2022
        if level_2022_plausible && level_2023_plausible && rpm1_strong {
            return Some(Self::from_template(product_id, default_2022, "2022 layout (tach inferred)"));
        }

        None
    }

    fn from_template(product_id: &str, mut t: PlatformPreset, label: &str) -> PlatformPreset {
        t.product_id = product_id.to_string();
        t.display_name = format!("Auto-detected {} ({})", label, product_id);
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_2022_layout() {
        let mut dump = [0u8; 256];
        dump[0x57] = 52; // CPUT = 52°C
        dump[0x34] = 20; // FanLevel at 0x34 <= 55
        dump[0xB0] = 0x58; // 2400 RPM (0x0958)
        dump[0xB1] = 0x09;

        let detected = AutoDetector::detect_heuristic(&dump, "8A4C");
        assert!(detected.is_some());
        let preset = detected.unwrap();
        assert_eq!(preset.product_id, "8A4C");
        assert_eq!(preset.fan_level_reg0, 0x34);
        assert_eq!(preset.fan_speed_reg0, 0xB0);
    }

    #[test]
    fn test_detect_2023_layout() {
        let mut dump = [0u8; 256];
        dump[0x57] = 0xFF; // CPUT overlapping firmware string
        dump[0x11] = 18;   // FanLevel at 0x11 <= 55

        let detected = AutoDetector::detect_heuristic(&dump, "8B00");
        assert!(detected.is_some());
        let preset = detected.unwrap();
        assert_eq!(preset.product_id, "8B00");
        assert_eq!(preset.fan_level_reg0, 0x11);
        assert_eq!(preset.fan_speed_reg0, 0xB0);
    }

    #[test]
    fn test_detect_ambiguous_cput_fallback() {
        let mut dump = [0u8; 256];
        dump[0x57] = 110;  // Implausible CPUT > 95°C
        dump[0x34] = 25;   // 2022 level plausible
        dump[0x11] = 90;   // 2023 level implausible (>55)

        let detected = AutoDetector::detect_heuristic(&dump, "8999");
        assert!(detected.is_some());
        let preset = detected.unwrap();
        assert_eq!(preset.fan_level_reg0, 0x34);
    }

    #[test]
    fn test_reject_garbage_dump() {
        let mut dump = [0u8; 256];
        dump[0x57] = 0;   // Inactive sensor
        dump[0x34] = 100; // Implausible level
        dump[0x11] = 100; // Implausible level

        let detected = AutoDetector::detect_heuristic(&dump, "8999");
        assert!(detected.is_none(), "Garbage EC dump should not produce a match");
    }

    #[test]
    fn test_temperature_boundary_conditions() {
        let mut dump = [0u8; 256];
        dump[0x34] = 20;

        // Exactly 20 °C (min valid)
        dump[0x57] = 20;
        assert!(AutoDetector::detect_heuristic(&dump, "TEST").is_some());

        // Exactly 95 °C (max valid)
        dump[0x57] = 95;
        assert!(AutoDetector::detect_heuristic(&dump, "TEST").is_some());

        // 19 °C (below minimum)
        dump[0x57] = 19;
        dump[0x11] = 100; // make 2023 implausible
        assert!(AutoDetector::detect_heuristic(&dump, "TEST").is_some()); // disambiguated on level_2022

        // When both levels implausible and CPUT out of range -> None
        dump[0x34] = 100;
        dump[0x11] = 100;
        assert!(AutoDetector::detect_heuristic(&dump, "TEST").is_none());
    }
}
