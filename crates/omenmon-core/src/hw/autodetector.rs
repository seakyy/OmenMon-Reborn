use crate::config::AppConfig;
use crate::error::{OmenError, Result};
use crate::hw::preset::PlatformPreset;
use crate::hw::traits::EcIo;
use std::path::Path;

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
            return Some(Self::from_template(
                product_id,
                default_2023,
                "2023+ layout",
            ));
        }

        // Layout C — CPUT ambiguous: disambiguate on which setpoint register is plausible
        if level_2022_plausible != level_2023_plausible {
            if level_2022_plausible {
                return Some(Self::from_template(
                    product_id,
                    default_2022,
                    "2022 layout (fan-level inferred)",
                ));
            } else {
                return Some(Self::from_template(
                    product_id,
                    default_2023,
                    "2023+ layout (fan-level inferred)",
                ));
            }
        }

        // Both plausible and live tach present at 0xB0 -> lean 2022
        if level_2022_plausible && level_2023_plausible && rpm1_strong {
            return Some(Self::from_template(
                product_id,
                default_2022,
                "2022 layout (tach inferred)",
            ));
        }

        None
    }

    /// Performs a single read-only `ec.dump()` (zero EC/BIOS writes) and runs heuristic detection.
    pub fn detect_from_ec(ec: &dyn EcIo, product_id: &str) -> Result<Option<PlatformPreset>> {
        let dump = ec.dump()?;
        Ok(Self::detect_heuristic(&dump, product_id))
    }

    /// Runs read-only `detect_from_ec`, rejects empty or `"?"` ProductIds, inserts the
    /// detected preset into `config`, and persists to `save_path` (`OmenMon.xml`).
    pub fn detect_and_persist(
        ec: &dyn EcIo,
        product_id: &str,
        config: &mut AppConfig,
        save_path: &Path,
    ) -> Result<Option<PlatformPreset>> {
        let pid = product_id.trim();
        if pid.is_empty() || pid == "?" {
            return Err(OmenError::Platform(
                "Cannot persist auto-detected model for empty or '?' ProductId".into(),
            ));
        }

        let Some(preset) = Self::detect_from_ec(ec, pid)? else {
            return Ok(None);
        };

        config.upsert_model(preset.clone());
        config.save_to_path(save_path)?;
        Ok(Some(preset))
    }

    fn from_template(product_id: &str, mut t: PlatformPreset, label: &str) -> PlatformPreset {
        t.product_id = product_id.trim().to_string();
        t.display_name = format!("Auto-detected {} ({})", label, t.product_id);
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
        dump[0x11] = 18; // FanLevel at 0x11 <= 55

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
        dump[0x57] = 110; // Implausible CPUT > 95°C
        dump[0x34] = 25; // 2022 level plausible
        dump[0x11] = 90; // 2023 level implausible (>55)

        let detected = AutoDetector::detect_heuristic(&dump, "8999");
        assert!(detected.is_some());
        let preset = detected.unwrap();
        assert_eq!(preset.fan_level_reg0, 0x34);
    }

    #[test]
    fn test_reject_garbage_dump() {
        let mut dump = [0u8; 256];
        dump[0x57] = 0; // Inactive sensor
        dump[0x34] = 100; // Implausible level
        dump[0x11] = 100; // Implausible level

        let detected = AutoDetector::detect_heuristic(&dump, "8999");
        assert!(
            detected.is_none(),
            "Garbage EC dump should not produce a match"
        );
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

    #[test]
    fn test_detect_from_ec_is_strictly_read_only_and_persists_valid_product_id() {
        use crate::error::EcResult;
        use crate::hw::ec_trace::EcTraceEntry;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tempfile::TempDir;

        struct MockReadOnlyEc {
            dump_data: [u8; 256],
            dumps: AtomicUsize,
            writes: AtomicUsize,
        }

        impl EcIo for MockReadOnlyEc {
            fn read_byte(&self, reg: u8) -> EcResult<u8> {
                Ok(self.dump_data[reg as usize])
            }
            fn read_word(&self, reg: u8) -> EcResult<u16> {
                let lo = self.dump_data[reg as usize] as u16;
                let hi = self.dump_data[reg.wrapping_add(1) as usize] as u16;
                Ok(lo | (hi << 8))
            }
            fn write_byte(&self, _reg: u8, _val: u8) -> EcResult<()> {
                self.writes.fetch_add(1, Ordering::SeqCst);
                panic!("AutoDetector MUST NOT write EC bytes");
            }
            fn write_word(&self, _reg: u8, _val: u16) -> EcResult<()> {
                self.writes.fetch_add(1, Ordering::SeqCst);
                panic!("AutoDetector MUST NOT write EC words");
            }
            fn dump(&self) -> EcResult<[u8; 256]> {
                self.dumps.fetch_add(1, Ordering::SeqCst);
                Ok(self.dump_data)
            }
            fn trace_snapshot(&self) -> Vec<EcTraceEntry> {
                Vec::new()
            }
            fn is_in_resume_grace(&self) -> bool {
                false
            }
            fn notify_resume(&self, _secs: u64) {}
            fn lock_timeout_count(&self) -> u64 {
                0
            }
        }

        let mut dump = [0u8; 256];
        dump[0x57] = 0xFF;
        dump[0x11] = 22;
        let ec = MockReadOnlyEc {
            dump_data: dump,
            dumps: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
        };

        let dir = TempDir::new().unwrap();
        let save_path = dir.path().join("OmenMon.xml");
        let mut cfg = AppConfig::default();

        // Rejects "?" and empty ProductId without writing or saving
        assert!(AutoDetector::detect_and_persist(&ec, "?", &mut cfg, &save_path).is_err());
        assert!(AutoDetector::detect_and_persist(&ec, "", &mut cfg, &save_path).is_err());
        assert!(!save_path.exists());
        assert_eq!(ec.dumps.load(Ordering::SeqCst), 0);

        // Valid ProductId runs exactly 1 dump, 0 writes, and saves into XML
        let detected = AutoDetector::detect_and_persist(&ec, "9A01", &mut cfg, &save_path)
            .unwrap()
            .expect("should detect 2023+ layout");
        assert_eq!(detected.fan_level_reg0, 0x11);
        assert_eq!(ec.dumps.load(Ordering::SeqCst), 1);
        assert_eq!(ec.writes.load(Ordering::SeqCst), 0);
        assert!(save_path.exists());

        let reloaded = AppConfig::load_from_path(&save_path).unwrap();
        let model = reloaded
            .find_model("9a01")
            .expect("saved model must reload");
        assert_eq!(model.fan_level_reg0, 0x11);
    }
}
