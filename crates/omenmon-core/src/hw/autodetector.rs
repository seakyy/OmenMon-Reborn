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
