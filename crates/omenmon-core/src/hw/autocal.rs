use crate::config::models::find_model_case_insensitive;
use crate::config::xml_schema::{parse_u8_conv, parse_u16_conv};
use crate::error::{OmenError, Result};
use crate::hw::preset::{FanRpmSource, PlatformPreset, RpmEncoding};
use crate::hw::traits::EcIo;
use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, Event};
use quick_xml::{Reader, Writer, XmlVersion};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub const AUTOCAL_FILENAME: &str = "OmenMon-AutoCal.xml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanOverride {
    pub reg: u8,
    pub mode: RpmEncoding,
    pub multiplier: u16,
}

impl FanOverride {
    pub const fn new(reg: u8, mode: RpmEncoding, multiplier: u16) -> Self {
        Self {
            reg,
            mode,
            multiplier,
        }
    }

    pub const fn to_rpm_source(self) -> FanRpmSource {
        FanRpmSource::new(self.reg, self.mode, self.multiplier)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownBoardEntry {
    pub product_id: &'static str,
    pub cpu_reg: u8,
    pub cpu_mode: RpmEncoding,
    pub cpu_mul: u16,
    pub gpu_reg: u8,
    pub gpu_mode: RpmEncoding,
    pub gpu_mul: u16,
    pub single_fan: bool,
}

#[allow(clippy::too_many_arguments)]
const fn kb(
    product_id: &'static str,
    cpu_reg: u8,
    cpu_mode: RpmEncoding,
    cpu_mul: u16,
    gpu_reg: u8,
    gpu_mode: RpmEncoding,
    gpu_mul: u16,
    single_fan: bool,
) -> KnownBoardEntry {
    KnownBoardEntry {
        product_id,
        cpu_reg,
        cpu_mode,
        cpu_mul,
        gpu_reg,
        gpu_mode,
        gpu_mul,
        single_fan,
    }
}

/// Complete 60 unique runtime entries corresponding to the 61 C# AutoCal.KnownBoards entries.
/// Note: C# AutoCal.cs:494 declared "8E9A" as (0xC5 LE16, SingleFan=true) and AutoCal.cs:805
/// overwrote it with (0x70/0x7E LE16, SingleFan=false), matching OmenMon.xml:1513.
pub const KNOWN_BOARDS: [KnownBoardEntry; 60] = [
    kb(
        "8600",
        0x45,
        RpmEncoding::LittleEndian16,
        0,
        0x47,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8D87",
        0x70,
        RpmEncoding::LittleEndian16,
        0,
        0x9F,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8BD4",
        0x11,
        RpmEncoding::DirectMultiplier8,
        0,
        0x14,
        RpmEncoding::DirectMultiplier8,
        0,
        false,
    ),
    kb(
        "8DD0",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8C9C",
        0x00,
        RpmEncoding::BiosLevelMirror,
        100,
        0x00,
        RpmEncoding::BiosLevelMirror,
        100,
        false,
    ),
    kb(
        "8BB3",
        0xF1,
        RpmEncoding::DirectMultiplier8,
        0,
        0x00,
        RpmEncoding::LittleEndian16,
        0,
        true,
    ),
    kb(
        "8BA9",
        0xF1,
        RpmEncoding::LittleEndian16,
        0,
        0x00,
        RpmEncoding::LittleEndian16,
        0,
        true,
    ),
    kb(
        "8D41",
        0x5C,
        RpmEncoding::LittleEndian16,
        0,
        0x70,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8A18",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8A3E",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8A50",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0x00,
        RpmEncoding::LittleEndian16,
        0,
        true,
    ),
    kb(
        "8C99",
        0x11,
        RpmEncoding::DirectMultiplier8,
        0,
        0x14,
        RpmEncoding::DirectMultiplier8,
        0,
        false,
    ),
    kb(
        "8BCA",
        0x11,
        RpmEncoding::DirectMultiplier8,
        0,
        0x14,
        RpmEncoding::DirectMultiplier8,
        0,
        false,
    ),
    kb(
        "8DD2",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8BCD",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8787",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8788",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8C2E",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8D88",
        0x60,
        RpmEncoding::LittleEndian16,
        0,
        0x70,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8BB1",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "88D2",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8DCD",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8E10",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "88EE",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8A4F",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8746",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8D3F",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8BC2",
        0x11,
        RpmEncoding::DirectMultiplier8,
        0,
        0x14,
        RpmEncoding::DirectMultiplier8,
        0,
        false,
    ),
    kb(
        "8C58",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8E41",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8BBE",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8A44",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8BC1",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8572",
        0xC3,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8575",
        0xC3,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "88F4",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8BAB",
        0x11,
        RpmEncoding::DirectMultiplier8,
        0,
        0x14,
        RpmEncoding::DirectMultiplier8,
        0,
        false,
    ),
    kb(
        "8BAC",
        0x00,
        RpmEncoding::BiosLevelMirror,
        100,
        0x00,
        RpmEncoding::BiosLevelMirror,
        100,
        false,
    ),
    kb(
        "8C2F",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8C75",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8D2D",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8EEC",
        0x70,
        RpmEncoding::LittleEndian16,
        0,
        0x89,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8ED6",
        0x5C,
        RpmEncoding::LittleEndian16,
        0,
        0x70,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8EDC",
        0x5C,
        RpmEncoding::LittleEndian16,
        0,
        0x70,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8D24",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8902",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "88FD",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "878A",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8A3D",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8C3F",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8C9D",
        0x11,
        RpmEncoding::DirectMultiplier8,
        0,
        0x14,
        RpmEncoding::DirectMultiplier8,
        0,
        false,
    ),
    kb(
        "8BB0",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "88C8",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8DD6",
        0x58,
        RpmEncoding::LittleEndian16,
        0,
        0x70,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8E9A",
        0x70,
        RpmEncoding::LittleEndian16,
        0,
        0x7E,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "88EC",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8E5C",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8A3C",
        0xB0,
        RpmEncoding::LittleEndian16,
        0,
        0xB2,
        RpmEncoding::LittleEndian16,
        0,
        false,
    ),
    kb(
        "8C4D",
        0x11,
        RpmEncoding::DirectMultiplier8,
        0,
        0x14,
        RpmEncoding::DirectMultiplier8,
        0,
        false,
    ),
    kb(
        "8CC0",
        0x11,
        RpmEncoding::DirectMultiplier8,
        0,
        0x14,
        RpmEncoding::DirectMultiplier8,
        0,
        false,
    ),
];

pub fn find_known_board(product_id: &str) -> Option<&'static KnownBoardEntry> {
    let pid = product_id.trim();
    if pid.is_empty() {
        return None;
    }
    KNOWN_BOARDS
        .iter()
        .find(|b| b.product_id.eq_ignore_ascii_case(pid))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutoCalData {
    pub product_id: String,
    pub cpu: Option<FanOverride>,
    pub gpu: Option<FanOverride>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutoCalStore {
    pub cpu: Option<FanOverride>,
    pub gpu: Option<FanOverride>,
}

impl AutoCalStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.cpu = None;
        self.gpu = None;
    }

    pub fn default_sidecar_path() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let parent = exe.parent()?;
        Some(parent.join(AUTOCAL_FILENAME))
    }

    pub fn load_default(
        &mut self,
        product_id: &str,
        models: &HashMap<String, PlatformPreset>,
    ) -> Result<bool> {
        if let Some(path) = Self::default_sidecar_path() {
            self.load_from_path(&path, product_id, models)
        } else {
            Ok(false)
        }
    }

    pub fn load_from_path(
        &mut self,
        path: &Path,
        current_product_id: &str,
        models: &HashMap<String, PlatformPreset>,
    ) -> Result<bool> {
        self.clear();
        let cur_pid = current_product_id.trim();
        // Reject transient "?" or empty ProductIds WITHOUT deleting OmenMon-AutoCal.xml
        if cur_pid.is_empty() || cur_pid == "?" {
            return Ok(false);
        }
        if !path.exists() {
            return Ok(false);
        }

        let xml = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                tracing::warn!(
                    "Deleting corrupt non-UTF-8 AutoCal sidecar {}: {}",
                    path.display(),
                    e
                );
                let _ = std::fs::remove_file(path);
                return Ok(false);
            }
            Err(e) => return Err(e.into()),
        };
        let parsed = match parse_autocal_xml(&xml) {
            Ok(data) => data,
            Err(e) => {
                tracing::warn!(
                    "Deleting corrupt/unparseable AutoCal sidecar {}: {}",
                    path.display(),
                    e
                );
                let _ = std::fs::remove_file(path);
                return Ok(false);
            }
        };

        // (a) ProductId mismatch -> auto-delete
        let file_pid = parsed.product_id.trim();
        if file_pid.is_empty() || !file_pid.eq_ignore_ascii_case(cur_pid) {
            let _ = std::fs::remove_file(path);
            return Ok(false);
        }

        let native_preset = find_model_case_insensitive(models, cur_pid);
        let known_board = find_known_board(cur_pid);

        // (b) KnownBoards agreement check runs BEFORE the >16B heuristic so valid wide-spaced
        // known boards (8D87, 8EEC, 8DD6, 8D41, 8ED6, 8EDC, 8572, 8575) are not auto-deleted.
        if let Some(known) = known_board {
            let cpu_bad = parsed
                .cpu
                .map(|c| c.reg != known.cpu_reg || c.mode != known.cpu_mode)
                .unwrap_or(false);
            // Single-fan known boards (e.g. 8BB3, 8BA9, 8A50) mirror CPU onto GPU on prime/save.
            let (expected_gpu_reg, expected_gpu_mode) = if known.single_fan {
                (known.cpu_reg, known.cpu_mode)
            } else {
                (known.gpu_reg, known.gpu_mode)
            };
            let gpu_bad = parsed
                .gpu
                .map(|g| g.reg != expected_gpu_reg || g.mode != expected_gpu_mode)
                .unwrap_or(false);
            if cpu_bad || gpu_bad {
                let _ = std::fs::remove_file(path);
                return Ok(false);
            }
        } else if let Some(native) = native_preset
            && let (Some(c), Some(g)) = (parsed.cpu, parsed.gpu)
            && (c.reg as i32 - g.reg as i32).abs() > 16
            && !(native.fan_speed_reg0 == c.reg && native.fan_speed_reg1 == g.reg)
        {
            // (c) >16B offset collision on non-KnownBoards native boards whose preset doesn't
            // already declare those wide-spaced registers -> auto-delete
            let _ = std::fs::remove_file(path);
            return Ok(false);
        }

        self.cpu = parsed.cpu;
        self.gpu = parsed.gpu;

        // (d) CollidesWithNativePreset -> clear & auto-delete
        if self.collides_with_native_preset(cur_pid, models) {
            self.clear();
            let _ = std::fs::remove_file(path);
            return Ok(false);
        }

        Ok(self.cpu.is_some() || self.gpu.is_some())
    }

    pub fn collides_with_native_preset(
        &self,
        product_id: &str,
        models: &HashMap<String, PlatformPreset>,
    ) -> bool {
        let Some(preset) = find_model_case_insensitive(models, product_id) else {
            return false;
        };
        if preset.fan_speed_reg0 == preset.fan_speed_reg1 {
            return false;
        }
        if self
            .cpu
            .map(|c| c.mode == RpmEncoding::BiosLevelMirror)
            .unwrap_or(false)
            || self
                .gpu
                .map(|g| g.mode == RpmEncoding::BiosLevelMirror)
                .unwrap_or(false)
        {
            return false;
        }
        let eff_cpu = self.cpu.map(|c| c.reg).unwrap_or(preset.fan_speed_reg0);
        let eff_gpu = self.gpu.map(|g| g.reg).unwrap_or(preset.fan_speed_reg1);
        eff_cpu == eff_gpu
    }

    pub fn prime(&mut self, product_id: &str) {
        let Some(known) = find_known_board(product_id) else {
            return;
        };
        if self.cpu.is_none()
            && (known.cpu_reg != 0 || known.cpu_mode == RpmEncoding::BiosLevelMirror)
        {
            self.cpu = Some(FanOverride::new(
                known.cpu_reg,
                known.cpu_mode,
                known.cpu_mul,
            ));
        }
        if self.gpu.is_none()
            && (known.gpu_reg != 0 || known.gpu_mode == RpmEncoding::BiosLevelMirror)
        {
            self.gpu = Some(FanOverride::new(
                known.gpu_reg,
                known.gpu_mode,
                known.gpu_mul,
            ));
        }
        if known.single_fan
            && self.gpu.is_none()
            && let Some(cpu) = self.cpu
        {
            self.gpu = Some(cpu);
        }
    }

    pub fn resolve_rpm_sources(&self, preset: &PlatformPreset) -> [FanRpmSource; 2] {
        let default_enc = preset.rpm_encoding.unwrap_or(RpmEncoding::LittleEndian16);
        let cpu = self
            .cpu
            .map(|o| o.to_rpm_source())
            .unwrap_or_else(|| FanRpmSource::new(preset.fan_speed_reg0, default_enc, 0));
        let gpu = if let Some(g) = self.gpu {
            g.to_rpm_source()
        } else if preset.single_fan.unwrap_or(false) {
            cpu
        } else {
            FanRpmSource::new(preset.fan_speed_reg1, default_enc, 0)
        };
        [cpu, gpu]
    }

    pub fn save_to_path(&self, path: &Path, product_id: &str) -> Result<()> {
        let data = AutoCalData {
            product_id: product_id.trim().to_string(),
            cpu: self.cpu,
            gpu: self.gpu,
        };
        let xml = serialize_autocal_xml(&data)?;
        crate::config::atomic_write_bytes(path, xml.as_bytes())
    }
}

pub fn read_rpm_from_ec(ec: &dyn EcIo, ov: FanOverride) -> Option<u16> {
    match ov.mode {
        RpmEncoding::LittleEndian16 => ec.read_word(ov.reg).ok(),
        RpmEncoding::DirectMultiplier8 => ec.read_byte(ov.reg).ok().map(|b| {
            let mul = if ov.multiplier > 0 {
                ov.multiplier
            } else {
                100
            };
            (b as u16).saturating_mul(mul)
        }),
        RpmEncoding::PeriodEncoded8 => ec.read_byte(ov.reg).ok().and_then(|p| {
            if p == 0 {
                None
            } else {
                Some((60_000_000u32 / ((p as u32) * 256)).min(u16::MAX as u32) as u16)
            }
        }),
        RpmEncoding::BiosLevelMirror => None,
    }
}

fn parse_autocal_root_attrs(e: &BytesStart<'_>, data: &mut AutoCalData) -> Result<()> {
    for attr in e.attributes() {
        let attr =
            attr.map_err(|err| OmenError::Calibration(format!("Invalid XML attribute: {}", err)))?;
        if attr.key.as_ref() == b"ProductId" {
            data.product_id = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|err| OmenError::Calibration(format!("Attribute error: {}", err)))?
                .into_owned();
        }
    }
    Ok(())
}

pub fn parse_autocal_xml(xml: &str) -> Result<AutoCalData> {
    let mut reader = Reader::from_str(xml);

    let mut data = AutoCalData::default();
    let mut saw_root = false;
    let mut open_tags: Vec<String> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::DocType(_)) => {
                return Err(OmenError::Calibration(
                    "DTD/DOCTYPE declarations are prohibited for XXE safety".into(),
                ));
            }
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let parent = open_tags.last().map(|s| s.as_str());
                match (parent, name.as_str()) {
                    (None, "AutoCalibration") if !saw_root => {
                        saw_root = true;
                        parse_autocal_root_attrs(&e, &mut data)?;
                    }
                    (Some("AutoCalibration"), "CpuFan") if saw_root => {
                        if let Some(ov) = parse_fan_entry(&e)? {
                            data.cpu = Some(ov);
                        }
                    }
                    (Some("AutoCalibration"), "GpuFan") if saw_root => {
                        if let Some(ov) = parse_fan_entry(&e)? {
                            data.gpu = Some(ov);
                        }
                    }
                    _ => {}
                }
                open_tags.push(name);
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let parent = open_tags.last().map(|s| s.as_str());
                match (parent, name.as_str()) {
                    (None, "AutoCalibration") if !saw_root => {
                        saw_root = true;
                        parse_autocal_root_attrs(&e, &mut data)?;
                    }
                    (Some("AutoCalibration"), "CpuFan") if saw_root => {
                        if let Some(ov) = parse_fan_entry(&e)? {
                            data.cpu = Some(ov);
                        }
                    }
                    (Some("AutoCalibration"), "GpuFan") if saw_root => {
                        if let Some(ov) = parse_fan_entry(&e)? {
                            data.gpu = Some(ov);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                match open_tags.pop() {
                    Some(expected) if expected == name => {}
                    _ => {
                        return Err(OmenError::Calibration(format!(
                            "AutoCal XML unexpected closing tag </{}>",
                            name
                        )));
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                let is_char_ref = e
                    .resolve_char_ref()
                    .map_err(|err| {
                        OmenError::Calibration(format!("Invalid XML character reference: {}", err))
                    })?
                    .is_some();
                if !is_char_ref {
                    let name = e.xml10_content().map_err(|err| {
                        OmenError::Calibration(format!("Invalid XML entity reference: {}", err))
                    })?;
                    if resolve_xml_entity(&name).is_none() {
                        return Err(OmenError::Calibration(format!(
                            "Unrecognized XML entity reference '&{};'",
                            name
                        )));
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(OmenError::Calibration(format!(
                    "AutoCal XML parse error: {}",
                    e
                )));
            }
            _ => {}
        }
    }

    if !open_tags.is_empty() {
        return Err(OmenError::Calibration(
            "Unexpected EOF: unclosed XML element(s) in AutoCal XML".into(),
        ));
    }

    if !saw_root {
        return Err(OmenError::Calibration(
            "Missing <AutoCalibration> root element".into(),
        ));
    }

    Ok(data)
}

fn parse_fan_entry(tag: &BytesStart<'_>) -> Result<Option<FanOverride>> {
    let mut offset_str: Option<String> = None;
    let mut mode_str: Option<String> = None;
    let mut mul_str: Option<String> = None;

    for attr in tag.attributes() {
        let attr =
            attr.map_err(|e| OmenError::Calibration(format!("Invalid AutoCal attribute: {}", e)))?;
        let val = attr
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|e| OmenError::Calibration(format!("Invalid AutoCal value: {}", e)))?
            .into_owned();
        match attr.key.as_ref() {
            b"offset" => offset_str = Some(val),
            b"mode" => mode_str = Some(val),
            b"multiplier" => mul_str = Some(val),
            _ => {}
        }
    }

    let Some(reg) = offset_str.as_deref().and_then(parse_u8_conv) else {
        return Ok(None);
    };
    let Some(mode) = mode_str.as_deref().and_then(RpmEncoding::parse_str) else {
        return Ok(None);
    };
    let multiplier = mul_str.as_deref().and_then(parse_u16_conv).unwrap_or(0);

    Ok(Some(FanOverride::new(reg, mode, multiplier)))
}

pub fn serialize_autocal_xml(data: &AutoCalData) -> Result<String> {
    if data.product_id.trim().is_empty() || data.product_id.trim() == "?" {
        return Err(OmenError::Calibration(
            "Cannot serialize AutoCal XML with empty or '?' ProductId".into(),
        ));
    }

    let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 4);
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
        .map_err(|e| OmenError::Calibration(e.to_string()))?;

    let mut root = BytesStart::new("AutoCalibration");
    root.push_attribute(("ProductId", data.product_id.trim()));
    writer
        .write_event(Event::Start(root))
        .map_err(|e| OmenError::Calibration(e.to_string()))?;

    if let Some(cpu) = data.cpu {
        write_fan_entry(&mut writer, "CpuFan", cpu)?;
    }
    if let Some(gpu) = data.gpu {
        write_fan_entry(&mut writer, "GpuFan", gpu)?;
    }

    writer
        .write_event(Event::End(BytesEnd::new("AutoCalibration")))
        .map_err(|e| OmenError::Calibration(e.to_string()))?;

    let bytes = writer.into_inner().into_inner();
    String::from_utf8(bytes).map_err(|e| OmenError::Calibration(e.to_string()))
}

fn write_fan_entry(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag_name: &str,
    ov: FanOverride,
) -> Result<()> {
    let mut el = BytesStart::new(tag_name);
    let offset = format!("0x{:02X}", ov.reg);
    el.push_attribute(("offset", offset.as_str()));
    el.push_attribute(("mode", ov.mode.as_str()));
    if ov.multiplier > 0 {
        let mul = ov.multiplier.to_string();
        el.push_attribute(("multiplier", mul.as_str()));
    }
    writer
        .write_event(Event::Empty(el))
        .map_err(|e| OmenError::Calibration(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::models::load_builtin_models;
    use tempfile::TempDir;

    #[test]
    fn test_known_boards_60_unique_and_8e9a_overwritten_entry() {
        assert_eq!(KNOWN_BOARDS.len(), 60);
        let mut seen = std::collections::HashSet::new();
        for b in KNOWN_BOARDS {
            assert!(
                seen.insert(b.product_id.to_ascii_uppercase()),
                "Duplicate ProductId in KNOWN_BOARDS: {}",
                b.product_id
            );
        }

        // 8E9A must resolve to 0x70 / 0x7E LE16, SingleFan=false (per C# runtime & OmenMon.xml:1513)
        let e = find_known_board("8e9a").expect("8E9A must exist");
        assert_eq!(e.cpu_reg, 0x70);
        assert_eq!(e.cpu_mode, RpmEncoding::LittleEndian16);
        assert_eq!(e.gpu_reg, 0x7E);
        assert_eq!(e.gpu_mode, RpmEncoding::LittleEndian16);
        assert!(!e.single_fan);

        // SingleFan boards
        for pid in ["8BB3", "8BA9", "8A50"] {
            let sf = find_known_board(pid).expect(pid);
            assert!(sf.single_fan, "{} must be SingleFan=true", pid);
        }

        // BiosLevelMirror boards
        for pid in ["8C9C", "8BAC"] {
            let blm = find_known_board(pid).expect(pid);
            assert_eq!(blm.cpu_mode, RpmEncoding::BiosLevelMirror);
            assert_eq!(blm.gpu_mode, RpmEncoding::BiosLevelMirror);
            assert_eq!(blm.cpu_mul, 100);
        }
    }

    #[test]
    fn test_single_fan_mirroring_on_prime() {
        for (pid, expected_reg, expected_mode) in [
            ("8BB3", 0xF1, RpmEncoding::DirectMultiplier8),
            ("8BA9", 0xF1, RpmEncoding::LittleEndian16),
            ("8A50", 0xB0, RpmEncoding::LittleEndian16),
        ] {
            let mut store = AutoCalStore::new();
            store.prime(pid);
            assert_eq!(
                store.cpu,
                Some(FanOverride::new(expected_reg, expected_mode, 0))
            );
            assert_eq!(
                store.gpu,
                Some(FanOverride::new(expected_reg, expected_mode, 0)),
                "SingleFan board {} must mirror CPU mapping onto GPU",
                pid
            );
        }
    }

    #[test]
    fn test_transient_question_mark_product_id_does_not_delete_sidecar() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(AUTOCAL_FILENAME);
        let models = load_builtin_models();

        let mut store = AutoCalStore::new();
        store.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
        store.gpu = Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0));
        store.save_to_path(&path, "8BCD").unwrap();
        assert!(path.exists());

        let mut loader = AutoCalStore::new();
        assert!(!loader.load_from_path(&path, "?", &models).unwrap());
        assert!(
            path.exists(),
            "Transient '?' must NOT delete OmenMon-AutoCal.xml"
        );
        assert!(!loader.load_from_path(&path, "", &models).unwrap());
        assert!(
            path.exists(),
            "Empty ProductId must NOT delete OmenMon-AutoCal.xml"
        );
    }

    #[test]
    fn test_autocal_auto_delete_rules() {
        let dir = TempDir::new().unwrap();
        let models = load_builtin_models();

        // (a) ProductId mismatch -> deleted
        let p1 = dir.path().join("mismatch.xml");
        let mut s = AutoCalStore::new();
        s.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
        s.save_to_path(&p1, "8BCD").unwrap();
        assert!(!s.load_from_path(&p1, "88D2", &models).unwrap());
        assert!(!p1.exists(), "ProductId mismatch must delete sidecar");

        // (b) >16B offset collision on native board -> deleted
        let p2 = dir.path().join("dist16.xml");
        let mut s2 = AutoCalStore::new();
        s2.cpu = Some(FanOverride::new(0x30, RpmEncoding::LittleEndian16, 0));
        s2.gpu = Some(FanOverride::new(0x60, RpmEncoding::LittleEndian16, 0));
        // Use a native board NOT in KnownBoards (e.g. 8A14) so rule (b) triggers specifically
        s2.save_to_path(&p2, "8A14").unwrap();
        assert!(!s2.load_from_path(&p2, "8A14", &models).unwrap());
        assert!(
            !p2.exists(),
            ">16B offset distance on native board must delete sidecar"
        );

        // (c) KnownBoards disagreement -> deleted
        let p3 = dir.path().join("known_disagree.xml");
        let mut s3 = AutoCalStore::new();
        s3.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
        s3.gpu = Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0));
        // 8BD4 is DirectMultiplier8 at 0x11/0x14 in KnownBoards
        s3.save_to_path(&p3, "8BD4").unwrap();
        assert!(!s3.load_from_path(&p3, "8BD4", &models).unwrap());
        assert!(!p3.exists(), "KnownBoards disagreement must delete sidecar");

        // (d) CollidesWithNativePreset -> deleted (on native board 8A14 where FanSpeedReg0=0xB0, Reg1=0xB2)
        let p4 = dir.path().join("native_collide.xml");
        let mut s4 = AutoCalStore::new();
        // Only CpuFan overriding to 0xB2 -> collides with native preset gpu 0xB2
        s4.cpu = Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0));
        s4.save_to_path(&p4, "8A14").unwrap();
        assert!(!s4.load_from_path(&p4, "8A14", &models).unwrap());
        assert!(!p4.exists(), "CollidesWithNativePreset must delete sidecar");
    }

    #[test]
    fn test_autocal_xxe_doctype_rejected_and_valid_roundtrip() {
        let xxe = r#"<?xml version="1.0"?>
<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<AutoCalibration ProductId="8BCD">
  <CpuFan offset="0xB0" mode="LittleEndian16" />
</AutoCalibration>"#;
        let err = parse_autocal_xml(xxe).unwrap_err();
        assert!(matches!(err, OmenError::Calibration(_)));

        let dir = TempDir::new().unwrap();
        let path = dir.path().join(AUTOCAL_FILENAME);
        let models = load_builtin_models();

        let mut store = AutoCalStore::new();
        store.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
        store.gpu = Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0));
        store.save_to_path(&path, "8BCD").unwrap();

        let mut loaded = AutoCalStore::new();
        assert!(loaded.load_from_path(&path, "8bcd", &models).unwrap());
        assert_eq!(loaded, store);
    }

    struct StubEc([u8; 256]);

    impl EcIo for StubEc {
        fn read_byte(&self, reg: u8) -> crate::error::EcResult<u8> {
            Ok(self.0[reg as usize])
        }
        fn read_word(&self, reg: u8) -> crate::error::EcResult<u16> {
            let lo = self.0[reg as usize] as u16;
            let hi = self.0[reg.wrapping_add(1) as usize] as u16;
            Ok(lo | (hi << 8))
        }
        fn write_byte(&self, _reg: u8, _val: u8) -> crate::error::EcResult<()> {
            Ok(())
        }
        fn write_word(&self, _reg: u8, _val: u16) -> crate::error::EcResult<()> {
            Ok(())
        }
        fn dump(&self) -> crate::error::EcResult<[u8; 256]> {
            Ok(self.0)
        }
        fn trace_snapshot(&self) -> Vec<crate::hw::ec_trace::EcTraceEntry> {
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

    #[test]
    fn test_period_encoded8_saturates_and_zero_guard() {
        let mut regs = [0u8; 256];
        regs[0x20] = 0; // -> None
        regs[0x21] = 1; // 234_375 -> u16::MAX (65535)
        regs[0x22] = 2; // 117_187 -> u16::MAX (65535)
        regs[0x23] = 3; // 78_125  -> u16::MAX (65535)
        regs[0x24] = 4; // 58_593  -> 58593
        regs[0x25] = 100; // 2_343   -> 2343
        let ec = StubEc(regs);

        assert_eq!(
            read_rpm_from_ec(&ec, FanOverride::new(0x20, RpmEncoding::PeriodEncoded8, 0)),
            None
        );
        for reg in [0x21u8, 0x22, 0x23] {
            assert_eq!(
                read_rpm_from_ec(&ec, FanOverride::new(reg, RpmEncoding::PeriodEncoded8, 0)),
                Some(u16::MAX),
                "PeriodEncoded8 small period at reg 0x{:02X} must saturate to u16::MAX",
                reg
            );
        }
        assert_eq!(
            read_rpm_from_ec(&ec, FanOverride::new(0x24, RpmEncoding::PeriodEncoded8, 0)),
            Some(58593)
        );
        assert_eq!(
            read_rpm_from_ec(&ec, FanOverride::new(0x25, RpmEncoding::PeriodEncoded8, 0)),
            Some(2343)
        );
    }

    #[test]
    fn test_truncated_and_empty_autocal_xml_rejected() {
        assert!(parse_autocal_xml("").is_err());
        assert!(parse_autocal_xml("<?xml version=\"1.0\" encoding=\"utf-8\"?>").is_err());
        // Missing closing </AutoCalibration>
        assert!(parse_autocal_xml(
            r#"<?xml version="1.0"?><AutoCalibration ProductId="8BCD"><CpuFan offset="0xB0" mode="LittleEndian16" />"#
        )
        .is_err());
        // Unclosed <CpuFan>
        assert!(parse_autocal_xml(
            r#"<?xml version="1.0"?><AutoCalibration ProductId="8BCD"><CpuFan offset="0xB0" mode="LittleEndian16">"#
        )
        .is_err());
        // Valid non-self-closing <CpuFan></CpuFan> and self-closing <AutoCalibration />
        let ok1 = parse_autocal_xml(
            r#"<?xml version="1.0"?><AutoCalibration ProductId="8BCD"><CpuFan offset="0xB0" mode="LittleEndian16"></CpuFan></AutoCalibration>"#
        )
        .unwrap();
        assert_eq!(ok1.product_id, "8BCD");
        assert_eq!(
            ok1.cpu,
            Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0))
        );
        let ok2 = parse_autocal_xml(r#"<?xml version="1.0"?><AutoCalibration ProductId="8BCD" />"#)
            .unwrap();
        assert_eq!(ok2.product_id, "8BCD");
        assert_eq!(ok2.cpu, None);
    }

    #[test]
    fn test_autocal_atomic_save_overwrites_without_temp_residue() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(AUTOCAL_FILENAME);
        let models = load_builtin_models();

        let mut store = AutoCalStore::new();
        store.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
        store.save_to_path(&path, "8BCD").unwrap();

        store.gpu = Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0));
        store.save_to_path(&path, "8BCD").unwrap();

        let mut reloaded = AutoCalStore::new();
        assert!(reloaded.load_from_path(&path, "8BCD", &models).unwrap());
        assert_eq!(reloaded, store);

        let files: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, vec![AUTOCAL_FILENAME.to_string()]);
    }

    #[test]
    fn test_single_fan_known_board_roundtrip_not_deleted_and_corrupt_sidecar_self_heals() {
        let dir = TempDir::new().unwrap();
        let models = load_builtin_models();

        // SingleFan known boards (8BB3, 8BA9, 8A50) mirror CPU onto GPU during prime();
        // saving and reloading must NOT trigger KnownBoards disagreement deletion.
        for pid in ["8BB3", "8BA9", "8A50"] {
            let path = dir.path().join(format!("single-{}.xml", pid));
            let mut store = AutoCalStore::new();
            store.prime(pid);
            store.save_to_path(&path, pid).unwrap();

            let mut loaded = AutoCalStore::new();
            assert!(
                loaded.load_from_path(&path, pid, &models).unwrap(),
                "SingleFan board {} valid sidecar must load cleanly",
                pid
            );
            assert!(path.exists(), "Valid SingleFan sidecar must NOT be deleted");
            assert_eq!(loaded, store);
        }

        // Corrupt / truncated AutoCal XML self-heals by removing file and returning Ok(false)
        let corrupt_path = dir.path().join("corrupt.xml");
        std::fs::write(
            &corrupt_path,
            "<AutoCalibration ProductId=\"8BCD\">TRUNCATED",
        )
        .unwrap();
        let mut loader = AutoCalStore::new();
        assert!(
            !loader
                .load_from_path(&corrupt_path, "8BCD", &models)
                .unwrap()
        );
        assert!(
            !corrupt_path.exists(),
            "Corrupt AutoCal sidecar must be self-healed (deleted)"
        );
    }

    #[test]
    fn test_autocal_load_preserves_valid_wide_spaced_known_boards() {
        let dir = TempDir::new().unwrap();
        let models = load_builtin_models();

        // All 8 known boards with >16B spacing between CPU and GPU RPM registers
        for pid in [
            "8D87", "8EEC", "8DD6", "8D41", "8ED6", "8EDC", "8572", "8575",
        ] {
            let path = dir.path().join(format!("wide-{}.xml", pid));
            let mut store = AutoCalStore::new();
            store.prime(pid);
            let c = store.cpu.expect("known board cpu");
            let g = store.gpu.expect("known board gpu");
            assert!(
                (c.reg as i32 - g.reg as i32).abs() > 16,
                "Expected {} to be >16B spaced",
                pid
            );
            store.save_to_path(&path, pid).unwrap();

            let mut loaded = AutoCalStore::new();
            assert!(
                loaded.load_from_path(&path, pid, &models).unwrap(),
                "Valid sidecar for wide-spaced known board {} must NOT be deleted",
                pid
            );
            assert!(path.exists(), "Sidecar for {} must still exist", pid);
            assert_eq!(loaded, store);
        }

        // Bogus >16B sidecar on a known board (8BCD) still gets rejected & deleted by KnownBoards rule
        let bogus_known = dir.path().join("bogus-8bcd.xml");
        let mut bogus_store = AutoCalStore::new();
        bogus_store.cpu = Some(FanOverride::new(0x10, RpmEncoding::LittleEndian16, 0));
        bogus_store.gpu = Some(FanOverride::new(0x90, RpmEncoding::LittleEndian16, 0));
        bogus_store.save_to_path(&bogus_known, "8BCD").unwrap();
        let mut loader = AutoCalStore::new();
        assert!(
            !loader
                .load_from_path(&bogus_known, "8BCD", &models)
                .unwrap()
        );
        assert!(!bogus_known.exists());

        // Bogus >16B sidecar on a non-KnownBoards native board (8A14) still gets deleted
        let bogus_native = dir.path().join("bogus-8a14.xml");
        bogus_store.save_to_path(&bogus_native, "8A14").unwrap();
        assert!(
            !loader
                .load_from_path(&bogus_native, "8A14", &models)
                .unwrap()
        );
        assert!(!bogus_native.exists());
    }

    #[test]
    fn test_8d41_xml_and_known_boards_agree_on_0x5c_0x70() {
        let models = load_builtin_models();
        let xml_8d41 = models.get("8D41").expect("8D41 in OmenMon.xml");
        assert_eq!(xml_8d41.fan_speed_reg0, 0x5C);
        assert_eq!(xml_8d41.fan_speed_reg1, 0x70);

        let kb_8d41 = find_known_board("8D41").expect("8D41 in KNOWN_BOARDS");
        assert_eq!(kb_8d41.cpu_reg, 0x5C);
        assert_eq!(kb_8d41.gpu_reg, 0x70);
    }
}
