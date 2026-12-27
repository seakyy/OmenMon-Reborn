use crate::Result;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Returns the repository root (`C:\...\OmenMon-master`).
pub fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/omenmon-e2e must sit two levels below repo root")
        .to_path_buf()
}

pub fn read_shipped_omenmon_xml() -> Result<String> {
    let path = repo_root().join("OmenMon.xml");
    std::fs::read_to_string(&path).map_err(|e| format!("Reading {}: {}", path.display(), e))
}

pub fn read_shipped_omenmon_xml_bytes() -> Result<Vec<u8>> {
    let path = repo_root().join("OmenMon.xml");
    std::fs::read(&path).map_err(|e| format!("Reading bytes {}: {}", path.display(), e))
}

pub fn read_shipped_manifest() -> Result<String> {
    let path = repo_root().join("OmenMon.manifest");
    std::fs::read_to_string(&path).map_err(|e| format!("Reading {}: {}", path.display(), e))
}

/// Isolated `tempfile::TempDir` workspace for XML/TOML round-trip and persistence tests.
pub struct TempWorkspace {
    dir: TempDir,
}

impl TempWorkspace {
    pub fn new() -> Result<Self> {
        Ok(Self {
            dir: TempDir::new().map_err(|e| format!("Creating TempWorkspace: {}", e))?,
        })
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn file_path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    pub fn write_file(&self, rel: &str, contents: &str) -> Result<PathBuf> {
        let p = self.file_path(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Creating parent dir {}: {}", parent.display(), e))?;
        }
        std::fs::write(&p, contents.as_bytes())
            .map_err(|e| format!("Writing {}: {}", p.display(), e))?;
        Ok(p)
    }

    pub fn read_file(&self, rel: &str) -> Result<String> {
        let p = self.file_path(rel);
        std::fs::read_to_string(&p).map_err(|e| format!("Reading {}: {}", p.display(), e))
    }

    pub fn read_bytes(&self, rel: &str) -> Result<Vec<u8>> {
        let p = self.file_path(rel);
        std::fs::read(&p).map_err(|e| format!("Reading bytes {}: {}", p.display(), e))
    }
}

/// Builds a synthetic 256-byte EC dump matching the 2022 layout (FanLevel at 0x34/0x35, RPM1 at 0xB0).
pub fn ec_dump_2022_layout(cput: u8, fan_lvl0: u8, rpm1: u16) -> [u8; 256] {
    let mut dump = [0u8; 256];
    dump[0x57] = cput;
    dump[0x34] = fan_lvl0;
    dump[0x35] = fan_lvl0;
    dump[0xB0] = (rpm1 & 0xFF) as u8;
    dump[0xB1] = ((rpm1 >> 8) & 0xFF) as u8;
    dump
}

/// Builds a synthetic 256-byte EC dump matching the 2023+ layout (FanLevel at 0x11/0x12).
pub fn ec_dump_2023_layout(cput_marker: u8, fan_lvl0: u8, rpm1: u16) -> [u8; 256] {
    let mut dump = [0u8; 256];
    dump[0x57] = cput_marker;
    dump[0x11] = fan_lvl0;
    dump[0x12] = fan_lvl0;
    dump[0x34] = 0x99;
    dump[0xB0] = (rpm1 & 0xFF) as u8;
    dump[0xB1] = ((rpm1 >> 8) & 0xFF) as u8;
    dump
}

/// Builds an implausible / garbage 256-byte EC dump that `AutoDetector` must reject.
pub fn ec_dump_garbage() -> [u8; 256] {
    let mut dump = [0u8; 256];
    dump[0x57] = 0x00;
    dump[0x34] = 100;
    dump[0x11] = 100;
    dump[0xB0] = 0xFF;
    dump[0xB1] = 0xFF;
    dump
}

/// Builds an arbitrary deterministic 256-byte dump from a seed for fuzz/invariant checks.
pub fn ec_dump_seeded(seed: u8) -> [u8; 256] {
    let mut dump = [0u8; 256];
    for (idx, b) in dump.iter_mut().enumerate() {
        *b = seed
            .wrapping_mul(31)
            .wrapping_add((idx as u8).wrapping_mul(17));
    }
    dump
}

pub fn sample_xxe_xml() -> &'static str {
    r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE foo [
  <!ENTITY xxe SYSTEM "file:///C:/Windows/win.ini">
]>
<OmenMon><Config><AutoConfig>&xxe;</AutoConfig></Config></OmenMon>"#
}

pub fn sample_fan_profile_xml(name: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<OmenMonFanProfile>
    <Program Name="{name}">
        <FanMode>Performance</FanMode>
        <GpuPower>Maximum</GpuPower>
        <Level Temperature="0">
            <Cpu>20</Cpu>
            <Gpu>20</Gpu>
        </Level>
        <Level Temperature="65">
            <Cpu>36</Cpu>
            <Gpu>40</Gpu>
        </Level>
        <Level Temperature="85">
            <Cpu>54</Cpu>
            <Gpu>54</Gpu>
        </Level>
    </Program>
</OmenMonFanProfile>"#
    )
}

pub fn sample_autocal_xml(product_id: &str, cpu_offset: &str, cpu_mode: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<AutoCalibration ProductId="{product_id}">
    <CpuFan offset="{cpu_offset}" mode="{cpu_mode}" />
</AutoCalibration>"#
    )
}

pub fn sample_legacy_omenmon_toml() -> &'static str {
    r#"auto_config = true
auto_startup = false
bios_error_reporting = true
bios_heartbeat_interval_ms = 25000
bios_heartbeat_pause_on_battery = true
ac_flicker_guard = true
ac_flicker_hold_ms = 8000
battery_glitch_guard = true
battery_glitch_drop_percent = 25
battery_glitch_window_ms = 4000
battery_glitch_hold_ms = 35000
fan_data_pipe_server = true

[color_presets]
"All Amber" = "FF8800:FF8800:FF8800:FF8800"
"#
}
