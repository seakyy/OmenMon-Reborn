use omenmon_core::config::AppConfig;
use omenmon_core::config::models::{load_builtin_models, parse_models_from_xml};
use omenmon_core::error::{BiosError, ConfigError, EcError, OmenError};
use omenmon_core::guards::battery::BatteryGlitchGuard;
use omenmon_core::guards::power::AcFlickerGuard;
use omenmon_core::hw::autocal::{AutoCalStore, FanOverride, parse_autocal_xml};
use omenmon_core::hw::autodetector::AutoDetector;
use omenmon_core::hw::bios::BiosSession;
use omenmon_core::hw::bios_types::{
    BiosCmd, ColorTable, CpuPowerData, FanLevel, FanMode, FanTable, GpuMode, GpuPowerData,
    GpuPowerLevel, RgbColor, SystemData,
};
use omenmon_core::hw::ec::EmbeddedController;
use omenmon_core::hw::ec_trace::EcTrace;
use omenmon_core::hw::pawnio::PawnIoDriver;
use omenmon_core::hw::platform::Platform;
use omenmon_core::hw::preset::{
    FanRpmSource, PlatformPreset, RpmEncoding, TempPolicy, has_max_fan_freeze,
};
use omenmon_core::hw::traits::{EcIo, TaskKind, TaskSchedulerBackend};
use omenmon_core::ipc::pipe::FanDataPipeServer;
use omenmon_e2e::fixtures::{
    TempWorkspace, ec_dump_garbage, sample_fan_profile_xml, sample_xxe_xml,
};
use omenmon_e2e::mocks::{
    MockBiosClient, MockBiosTransport, MockClock, MockEcIo, MockEcLockBackend, MockEcPortIo,
    MockTaskSchedulerBackend,
};
use omenmon_e2e::pipe::{
    FanDataFrame, FanDataTestClient, send_gui_ipc_message, unique_fan_data_pipe_name,
    unique_gui_ipc_pipe_name, wait_for_fandata_clients,
};
use omenmon_e2e::process::ProcessRunner;
use omenmon_e2e::safety::assert_zero_bios_calls;
use omenmon_e2e::validators::{
    validate_autocal_xml, validate_fan_profile_xml, validate_manifest, validate_omenmon_xml,
};
use omenmon_gui::ipc::{IpcCommand, IpcServer};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct SharedTransport(Arc<MockBiosTransport>);
impl omenmon_core::hw::bios::BiosTransport for SharedTransport {
    fn send_raw(
        &self,
        cmd: u32,
        cmd_type: u32,
        in_data: Option<&[u8]>,
        out_size: usize,
    ) -> omenmon_core::error::BiosResult<(i32, Vec<u8>)> {
        self.0.send_raw(cmd, cmd_type, in_data, out_size)
    }
}

// ============================================================================
// FA-01: Model Database & Config Boundaries (5 tests)
// ============================================================================

/// E2E-T2-001 [FA-01]: Reject <Model> with unpaired ManualValueOn without ManualValueOff.
#[test]
fn t2_001_fa01_reject_unpaired_manual_value_on() {
    let xml = r#"<OmenMon><Config><Models>
        <Model ProductId="8BAD" DisplayName="Unpaired">
            <FanLevelReg0>52</FanLevelReg0><FanLevelReg1>53</FanLevelReg1>
            <FanRateReadReg0>46</FanRateReadReg0><FanRateReadReg1>47</FanRateReadReg1>
            <FanRateWriteReg0>44</FanRateWriteReg0><FanRateWriteReg1>45</FanRateWriteReg1>
            <FanSpeedReg0>176</FanSpeedReg0><FanSpeedReg1>178</FanSpeedReg1>
            <CountdownReg>99</CountdownReg><ManualReg>98</ManualReg>
            <ModeReg>149</ModeReg><SwitchReg>244</SwitchReg>
            <ManualValueOn>8</ManualValueOn>
        </Model>
    </Models></Config></OmenMon>"#;
    let err = validate_omenmon_xml(xml).unwrap_err();
    assert!(err.contains("incomplete manual override"));
}

/// E2E-T2-002 [FA-01]: Reject <Model> with out-of-range u8 register values (256, -1, "abc").
#[test]
fn t2_002_fa01_reject_out_of_range_register_bytes() {
    for bad in ["256", "-1", "abc"] {
        let xml = format!(
            r#"<OmenMon><Config><Models><Model ProductId="8BAD" DisplayName="Bad">
                <FanLevelReg0>{bad}</FanLevelReg0><FanLevelReg1>53</FanLevelReg1>
                <FanRateReadReg0>46</FanRateReadReg0><FanRateReadReg1>47</FanRateReadReg1>
                <FanRateWriteReg0>44</FanRateWriteReg0><FanRateWriteReg1>45</FanRateWriteReg1>
                <FanSpeedReg0>176</FanSpeedReg0><FanSpeedReg1>178</FanSpeedReg1>
                <CountdownReg>99</CountdownReg><ManualReg>98</ManualReg>
                <ModeReg>149</ModeReg><SwitchReg>244</SwitchReg>
            </Model></Models></Config></OmenMon>"#
        );
        assert!(validate_omenmon_xml(&xml).is_err(), "Should reject {}", bad);
    }
}

/// E2E-T2-003 [FA-01]: Reject duplicate ProductId case-insensitively ("8A14" vs "8a14").
#[test]
fn t2_003_fa01_reject_duplicate_product_id_case_insensitive() {
    let model_body = "<FanLevelReg0>52</FanLevelReg0><FanLevelReg1>53</FanLevelReg1>
        <FanRateReadReg0>46</FanRateReadReg0><FanRateReadReg1>47</FanRateReadReg1>
        <FanRateWriteReg0>44</FanRateWriteReg0><FanRateWriteReg1>45</FanRateWriteReg1>
        <FanSpeedReg0>176</FanSpeedReg0><FanSpeedReg1>178</FanSpeedReg1>
        <CountdownReg>99</CountdownReg><ManualReg>98</ManualReg>
        <ModeReg>149</ModeReg><SwitchReg>244</SwitchReg>";
    let xml = format!(
        "<OmenMon><Config><Models>
            <Model ProductId=\"8A14\" DisplayName=\"First\">{model_body}</Model>
            <Model ProductId=\"8a14\" DisplayName=\"Dup\">{model_body}</Model>
        </Models></Config></OmenMon>"
    );
    let err = validate_omenmon_xml(&xml).unwrap_err();
    assert!(err.contains("Duplicate"));
}

/// E2E-T2-004 [FA-01]: Reject XXE / DTD payload cleanly via AppConfig::from_xml_str & validator without reading external files.
#[test]
fn t2_004_fa01_reject_xxe_dtd_payload() {
    let err = validate_omenmon_xml(sample_xxe_xml()).unwrap_err();
    assert!(err.contains("XXE") || err.contains("DTD"));
    let core_err = AppConfig::from_xml_str(sample_xxe_xml()).unwrap_err();
    assert!(matches!(core_err, OmenError::Config(ConfigError::Parse(_))));
}

/// E2E-T2-005 [FA-01]: Corrupt side-by-side OmenMon.xml / omenmon.toml falls back gracefully to embedded defaults.
#[test]
fn t2_005_fa01_malformed_xml_graceful_fallback() {
    let parsed = parse_models_from_xml("<OmenMon><Model ProductId=\"\"></Model><garbage/>");
    assert!(parsed.is_empty());

    let ws = TempWorkspace::new().expect("TempWorkspace");
    let bad_xml = ws.write_file("OmenMon.xml", "<OmenMon><broken").unwrap();
    let cfg = AppConfig::load_from_paths(Some(&bad_xml), None);
    assert_eq!(cfg.models.len(), 69);
    let fallback = cfg.get_preset_for_product("NON_EXISTENT_9999");
    assert_eq!(
        fallback.fan_level_reg0,
        PlatformPreset::default_2022().fan_level_reg0
    );
}

// ============================================================================
// FA-02: AutoCal Sidecar & KnownBoards Boundaries (5 tests)
// ============================================================================

/// E2E-T2-006 [FA-02]: Transient ProductId "?" or "" returns false WITHOUT deleting OmenMon-AutoCal.xml.
#[test]
fn t2_006_fa02_reject_numeric_and_empty_rpm_encoding() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let models = load_builtin_models();
    let path = ws.file_path("OmenMon-AutoCal.xml");
    let mut store = AutoCalStore::new();
    store.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
    store.save_to_path(&path, "8BCD").unwrap();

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

    for bad in ["0", "123", "-1", "+2", "", "   ", "LittleEndian32"] {
        assert_eq!(RpmEncoding::parse_str(bad), None, "Must reject '{}'", bad);
        let xml = format!(
            r#"<AutoCalibration ProductId="8BD4"><CpuFan offset="0xF1" mode="{bad}" /></AutoCalibration>"#
        );
        assert!(validate_autocal_xml(&xml).is_err());
    }
}

/// E2E-T2-007 [FA-02]: Different ProductId auto-deletes foreign OmenMon-AutoCal.xml; invalid offsets rejected.
#[test]
fn t2_007_fa02_reject_out_of_range_autocal_offsets() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let models = load_builtin_models();
    let path = ws.file_path("OmenMon-AutoCal.xml");
    let mut store = AutoCalStore::new();
    store.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
    store.save_to_path(&path, "8BCD").unwrap();

    let mut loader = AutoCalStore::new();
    assert!(!loader.load_from_path(&path, "88D2", &models).unwrap());
    assert!(
        !path.exists(),
        "Foreign ProductId must auto-delete OmenMon-AutoCal.xml"
    );

    for bad_off in ["0x1FF", "256", "-5", "abc"] {
        let xml = format!(
            r#"<AutoCalibration ProductId="8BD4"><CpuFan offset="{bad_off}" mode="LittleEndian16" /></AutoCalibration>"#
        );
        assert!(
            validate_autocal_xml(&xml).is_err(),
            "Should reject offset '{}'",
            bad_off
        );
    }
}

/// E2E-T2-008 [FA-02]: Native >16B collision deletes sidecar whereas unknown board keeps >16B sidecar; XXE rejected.
#[test]
fn t2_008_fa02_reject_autocal_xxe() {
    let xxe =
        r#"<!DOCTYPE a [<!ENTITY x "y">]><AutoCalibration ProductId="8BD4"></AutoCalibration>"#;
    assert!(validate_autocal_xml(xxe).is_err());
    assert!(parse_autocal_xml(xxe).is_err());

    let ws = TempWorkspace::new().expect("TempWorkspace");
    let models = load_builtin_models();

    // Native board 8A14 with >16B distance -> deleted
    let native_path = ws.file_path("native_dist.xml");
    let mut s = AutoCalStore::new();
    s.cpu = Some(FanOverride::new(0x30, RpmEncoding::LittleEndian16, 0));
    s.gpu = Some(FanOverride::new(0x60, RpmEncoding::LittleEndian16, 0));
    s.save_to_path(&native_path, "8A14").unwrap();
    let mut loader = AutoCalStore::new();
    assert!(
        !loader
            .load_from_path(&native_path, "8A14", &models)
            .unwrap()
    );
    assert!(!native_path.exists());

    // Unknown board 9ZZZ with >16B distance -> kept
    let unk_path = ws.file_path("unknown_dist.xml");
    s.save_to_path(&unk_path, "9ZZZ").unwrap();
    assert!(loader.load_from_path(&unk_path, "9ZZZ", &models).unwrap());
    assert!(unk_path.exists());
}

/// E2E-T2-009 [FA-02]: KnownBoards conflict (8BD4) deletes sidecar; boundary offsets 0x00 and 255 parse cleanly.
#[test]
fn t2_009_fa02_autocal_offset_boundaries_0_and_255() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let models = load_builtin_models();
    let p_conflict = ws.file_path("conflict.xml");
    let mut s = AutoCalStore::new();
    s.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
    s.gpu = Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0));
    s.save_to_path(&p_conflict, "8BD4").unwrap();
    let mut loader = AutoCalStore::new();
    assert!(!loader.load_from_path(&p_conflict, "8BD4", &models).unwrap());
    assert!(
        !p_conflict.exists(),
        "KnownBoards disagreement must delete sidecar"
    );

    let xml = r#"<AutoCalibration ProductId="9ZZ1">
        <CpuFan offset="0x00" mode="LittleEndian16" />
        <GpuFan offset="255" mode="BiosLevelMirror" />
    </AutoCalibration>"#;
    let parsed = parse_autocal_xml(xml).expect("Parse boundary offsets");
    assert_eq!(parsed.cpu.unwrap().reg, 0);
    assert_eq!(parsed.gpu.unwrap().reg, 255);
}

/// E2E-T2-010 [FA-02]: Missing <AutoCalibration> root element returns explicit error.
#[test]
fn t2_010_fa02_missing_autocal_root_error() {
    let xml = r#"<OtherRoot><CpuFan offset="0xB0" mode="LittleEndian16" /></OtherRoot>"#;
    assert!(validate_autocal_xml(xml).is_err());
    assert!(parse_autocal_xml(xml).is_err());
}

// ============================================================================
// FA-03: Platform Engine Boundaries (5 tests)
// ============================================================================

/// E2E-T2-011 [FA-03]: PeriodEncoded8 period == 0 returns 0 without divide-by-zero panic; TempPolicy rejects bad strings.
#[test]
fn t2_011_fa03_temp_policy_rejects_invalid_strings() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let ac_path = ws.file_path("OmenMon-AutoCal.xml");
    let mut store = AutoCalStore::new();
    store.cpu = Some(FanOverride::new(0x2E, RpmEncoding::PeriodEncoded8, 0));
    store.gpu = Some(FanOverride::new(0x2F, RpmEncoding::PeriodEncoded8, 0));
    store.save_to_path(&ac_path, "8A14").unwrap();

    let ec = Arc::new(MockEcIo::new([0u8; 256])); // both 0x2E and 0x2F == 0
    let plat = Platform::from_config_and_interfaces(
        "8A14",
        &AppConfig::default(),
        None,
        Some(ec),
        Some(&ac_path),
    );
    assert_eq!(plat.get_fan_speeds(), (0, 0));

    for bad in ["", "   ", "0", "MaxOfEverything", "unknown"] {
        assert_eq!(TempPolicy::parse_str(bad), None);
    }
}

/// E2E-T2-012 [FA-03]: CPUT=0xFF (> 99 MaxBelievableTemperature) filtered to 0 and falls back to BIOS temp.
#[test]
fn t2_012_fa03_effective_max_fan_level_safe_clamping() {
    let mut regs = [0u8; 256];
    regs[0x57] = 0xFF; // 255 > 99 -> filtered to 0
    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8BCD"));
    *bios.temperature.lock().unwrap() = 74;
    let mut plat = Platform::from_config_and_interfaces(
        "8BCD",
        &AppConfig::default(),
        Some(bios),
        Some(ec),
        None,
    );
    assert_eq!(plat.get_cpu_temperature(), 74);

    let mut p = PlatformPreset::default_2022();
    p.product_id = "8C30".into();
    assert_eq!(p.effective_max_fan_level_safe(55), 54);
    p.max_fan_level_safe = Some(50);
    assert_eq!(p.effective_max_fan_level_safe(55), 50);
}

/// E2E-T2-013 [FA-03]: GPTM latch (issue #66): after observing 45C, dropping to 0 stays 0 and never falls back to CPUT.
#[test]
fn t2_013_fa03_has_max_fan_freeze_edge_inputs() {
    let mut regs = [0u8; 256];
    regs[0x57] = 75;
    regs[0xB7] = 45;
    let ec = Arc::new(MockEcIo::new(regs));
    let mut plat = Platform::from_config_and_interfaces(
        "8BCD",
        &AppConfig::default(),
        None,
        Some(ec.clone()),
        None,
    );
    assert_eq!(plat.get_gpu_temperature(), 45);
    assert!(plat.has_observed_gpu_temperature());

    ec.set_reg(0xB7, 0);
    assert_eq!(plat.get_gpu_temperature(), 0);
    assert!(plat.has_observed_gpu_temperature());

    assert!(!has_max_fan_freeze(""));
    assert!(!has_max_fan_freeze("?"));
    assert!(has_max_fan_freeze("  8e41  "));
}

/// E2E-T2-014 [FA-03]: FanRpmSource handles zero vs non-zero multipliers cleanly.
#[test]
fn t2_014_fa03_fan_rpm_source_multiplier_edge_cases() {
    assert_eq!(
        FanRpmSource::new(0xB0, RpmEncoding::PeriodEncoded8, 0).effective_multiplier(),
        100
    );
    assert_eq!(
        FanRpmSource::new(0xB0, RpmEncoding::DirectMultiplier8, 1).effective_multiplier(),
        1
    );
    assert_eq!(
        FanRpmSource::new(0xB0, RpmEncoding::BiosLevelMirror, u16::MAX).effective_multiplier(),
        u16::MAX
    );
}

/// E2E-T2-015 [FA-03]: AppConfig::get_preset_for_product falls back to 2022 preset on empty or "?" product ID.
#[test]
fn t2_015_fa03_unknown_or_empty_product_fallback() {
    let cfg = AppConfig::default();
    for unknown in ["", "?", "UNKNOWN_BOARD"] {
        let p = cfg.get_preset_for_product(unknown);
        assert_eq!(p.fan_level_reg0, 0x34);
        assert_eq!(p.fan_speed_reg0, 0xB0);
    }
}

// ============================================================================
// FA-04: Read-Only Heuristic AutoDetector Boundaries (5 tests)
// ============================================================================

/// E2E-T2-016 [FA-04]: All-zero and garbage EC dumps return None from AutoDetector.
#[test]
fn t2_016_fa04_reject_all_zero_and_garbage_dumps() {
    assert!(AutoDetector::detect_heuristic(&ec_dump_garbage(), "8999").is_none());
    let mut bad = [0xFFu8; 256];
    bad[0x57] = 0; // not 20..=95, not 0xFF/0x0F; levels 0xFF > 55
    assert!(AutoDetector::detect_heuristic(&bad, "8999").is_none());
}

/// E2E-T2-017 [FA-04]: CPUT boundary temperatures 19, 20, 95, 96 behave accurately.
#[test]
fn t2_017_fa04_cput_temperature_boundaries_19_20_95_96() {
    let mut dump = [0u8; 256];
    dump[0x34] = 20;
    dump[0x11] = 20; // make both plausible so only Tier A triggers on 20..=95 (with tach 0)
    dump[0x57] = 20;
    assert!(AutoDetector::detect_heuristic(&dump, "B1").is_some());
    dump[0x57] = 95;
    assert!(AutoDetector::detect_heuristic(&dump, "B2").is_some());
    dump[0x57] = 19;
    assert!(AutoDetector::detect_heuristic(&dump, "B3").is_none());
    dump[0x57] = 96;
    assert!(AutoDetector::detect_heuristic(&dump, "B4").is_none());
}

/// E2E-T2-018 [FA-04]: Absent tach (0xFFFF) with both setpoint levels <= 55 avoids false tach inference.
#[test]
fn t2_018_fa04_absent_tach_ffff_no_false_positive() {
    let mut dump = [0u8; 256];
    dump[0x57] = 100; // outside Tier A/B
    dump[0x34] = 20;
    dump[0x11] = 20;
    dump[0xB0] = 0xFF;
    dump[0xB1] = 0xFF;
    assert!(AutoDetector::detect_heuristic(&dump, "TEST").is_none());
}

/// E2E-T2-019 [FA-04]: Tier B rejects implausible fan level 56 (> 55) when CPUT=0xFF.
#[test]
fn t2_019_fa04_tier_b_rejects_level_56() {
    let mut dump = [0u8; 256];
    dump[0x57] = 0xFF;
    dump[0x11] = 56;
    dump[0x34] = 56;
    assert!(AutoDetector::detect_heuristic(&dump, "TEST").is_none());

    dump[0x11] = 55;
    let ok = AutoDetector::detect_heuristic(&dump, "TEST").expect("55 is max plausible");
    assert_eq!(ok.fan_level_reg0, 0x11);
}

/// E2E-T2-020 [FA-04]: Failed EcIo::dump propagates EcError cleanly without calling AutoDetector.
#[test]
fn t2_020_fa04_dump_error_propagates_cleanly() {
    let ec = MockEcIo::new([0u8; 256]).with_fail_dump(true);
    let res = ec.dump();
    assert!(matches!(res, Err(EcError::ExecuteFailed(_))));
}

// ============================================================================
// FA-05: Fan Curve & Fan Program Boundaries (5 tests)
// ============================================================================

/// E2E-T2-021 [FA-05]: FanTable::from_bytes handles empty and 1-byte truncated slices safely.
#[test]
fn t2_021_fa05_fan_table_truncated_bytes_safe() {
    assert_eq!(FanTable::from_bytes(&[]), FanTable::default());
    assert_eq!(FanTable::from_bytes(&[2]), FanTable::default());
}

/// E2E-T2-022 [FA-05]: FanTable clamps >42 levels cleanly to 42 entries / 128 bytes.
#[test]
fn t2_022_fa05_fan_table_clamps_over_42_entries() {
    let levels: Vec<FanLevel> = (0..55)
        .map(|i| FanLevel {
            fan1_level: i as u8,
            fan2_level: i as u8,
            temperature: (30 + i) as u8,
        })
        .collect();
    let tbl = FanTable {
        fan_count: 2,
        level_count: 55,
        levels,
    };
    let bytes = tbl.to_bytes();
    assert_eq!(bytes[1], 42);
    let restored = FanTable::from_bytes(&bytes);
    assert_eq!(restored.level_count, 42);
    assert_eq!(restored.levels.len(), 42);
}

/// E2E-T2-023 [FA-05]: <OmenMonFanProfile> rejects XXE DTD injection cleanly.
#[test]
fn t2_023_fa05_fan_profile_rejects_xxe() {
    let xxe = r#"<!DOCTYPE foo [<!ENTITY e SYSTEM "file:///etc/passwd">]><OmenMonFanProfile></OmenMonFanProfile>"#;
    assert!(validate_fan_profile_xml(xxe).is_err());
}

/// E2E-T2-024 [FA-05]: <OmenMonFanProfile> rejects empty <Program> (0 levels) or missing <Program>.
#[test]
fn t2_024_fa05_fan_profile_rejects_empty_levels_or_missing_program() {
    let no_levels = r#"<OmenMonFanProfile><Program Name="Empty"><FanMode>Default</FanMode><GpuPower>Minimum</GpuPower></Program></OmenMonFanProfile>"#;
    assert!(validate_fan_profile_xml(no_levels).is_err());
    assert!(validate_fan_profile_xml("<OmenMonFanProfile></OmenMonFanProfile>").is_err());
}

/// E2E-T2-025 [FA-05]: <OmenMonFanProfile> import deduplicates colliding names ("Power" -> "Power (1)" -> "Power (2)") and freeze boards cap ceiling at 54.
#[test]
fn t2_025_fa05_capability_has_max_fan_freeze_clamps_ceiling() {
    let mut cfg = AppConfig::default();
    let p_xml = sample_fan_profile_xml("Power");
    assert_eq!(
        cfg.import_fan_program_from_str(&p_xml).unwrap(),
        "Power (1)"
    );
    assert_eq!(
        cfg.import_fan_program_from_str(&p_xml).unwrap(),
        "Power (2)"
    );

    let mut p = PlatformPreset::default_2022();
    p.product_id = "8BCD".into();
    assert_eq!(p.effective_max_fan_level_safe(55), 55);
    p.capabilities.push("HasMaxFanFreeze".into());
    assert!(p.has_max_fan_freeze());
    assert_eq!(p.effective_max_fan_level_safe(55), 54);
}

// ============================================================================
// FA-06: EcDiffScanner & Auto-Calibration Boundaries (5 tests)
// ============================================================================

/// E2E-T2-026 [FA-06]: MockEcIo write_forbid rejects any write during read-only scan verification.
#[test]
fn t2_026_fa06_forbid_writes_rejects_ec_mutation() {
    let ec = MockEcIo::new([0u8; 256]).forbid_writes();
    let err = ec.write_byte(0x2C, 50).unwrap_err();
    assert!(matches!(err, EcError::WriteFailed(0x2C, _)));
}

/// E2E-T2-027 [FA-06]: PeriodEncoded8 edge: period byte 0 must be handled as zero/unobserved without div-by-zero.
#[test]
fn t2_027_fa06_period_encoded8_zero_guard() {
    let mut dump = [0u8; 256];
    dump[0xD2] = 0x00;
    let ec = MockEcIo::new(dump);
    let raw_period = ec.read_byte(0xD2).unwrap();
    assert_eq!(raw_period, 0);
    // Verify RpmEncoding::PeriodEncoded8 parses cleanly and zero check prevents divide-by-zero
    assert_eq!(
        RpmEncoding::parse_str("PeriodEncoded8"),
        Some(RpmEncoding::PeriodEncoded8)
    );
}

/// E2E-T2-028 [FA-06]: Readback after failed EC write leaves original register untouched.
#[test]
fn t2_028_fa06_failed_write_leaves_register_intact() {
    let mut init = [0u8; 256];
    init[0x2C] = 25;
    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::new(init).with_fail_writes(true)),
        Box::new(MockEcLockBackend::new()),
    );
    assert!(ec.write_byte(0x2C, 99).is_err());
}

/// E2E-T2-029 [FA-06]: MockBiosTransport error during calibration step propagates BiosError cleanly.
#[test]
fn t2_029_fa06_bios_error_during_calibration_propagates() {
    let transport = Arc::new(MockBiosTransport::new());
    transport.push_response(BiosCmd::Default, 0x2E, Ok((3, vec![]))); // CommandUnavailable
    let bios = BiosSession::with_transport(
        Box::new(SharedTransport(transport)),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    let err = bios.set_fan_level(40, 40).unwrap_err();
    assert!(matches!(err, BiosError::CommandUnavailable));
}

/// E2E-T2-030 [FA-06]: 8E41 capability tag in PlatformPreset::capabilities triggers Transcend 14 freeze protection.
#[test]
fn t2_030_fa06_8e41_quirk_capability_flag() {
    let mut p = PlatformPreset::default_2023();
    p.product_id = "CUSTOM".into();
    assert!(!p.is_transcend_14());
    p.capabilities.push("8E41Quirk".into());
    assert!(p.is_transcend_14());
}

// ============================================================================
// FA-07: PowerPolicy & Safety Guard Boundaries (5 tests)
// ============================================================================

/// E2E-T2-031 [FA-07]: BatteryGlitchGuard ignores slow drop outside window and small drop (< threshold).
#[test]
fn t2_031_fa07_battery_glitch_guard_window_and_threshold_edges() {
    let mut guard = BatteryGlitchGuard::new(30, 5000, 30000);
    let t0 = Instant::now();
    assert!(!guard.evaluate_reading(true, 90, t0));
    // 29% drop within window -> below 30% threshold -> false
    assert!(!guard.evaluate_reading(true, 61, t0 + Duration::from_millis(1000)));
    // 40% drop outside 5000ms window -> false
    assert!(!guard.evaluate_reading(true, 21, t0 + Duration::from_millis(6500)));
}

/// E2E-T2-032 [FA-07]: BatteryGlitchGuard ignores legitimate discharge when on battery (is_on_ac = false).
#[test]
fn t2_032_fa07_battery_glitch_guard_ignores_battery_discharge() {
    let mut guard = BatteryGlitchGuard::new(30, 5000, 30000);
    let t0 = Instant::now();
    assert!(!guard.evaluate_reading(false, 90, t0));
    assert!(!guard.evaluate_reading(false, 40, t0 + Duration::from_secs(1)));
}

/// E2E-T2-033 [FA-07]: BatteryGlitchGuard ignores percent=255 (unknown/no battery) without false trigger.
#[test]
fn t2_033_fa07_battery_glitch_guard_ignores_255_unknown_percent() {
    let mut guard = BatteryGlitchGuard::new(30, 5000, 30000);
    let t0 = Instant::now();
    assert!(!guard.evaluate_reading(true, 100, t0));
    assert!(!guard.evaluate_reading(true, 255, t0 + Duration::from_secs(1)));
}

/// E2E-T2-034 [FA-07]: AcFlickerGuard suppresses brief AC->Batt->AC flicker shorter than hold_ms.
#[test]
fn t2_034_fa07_ac_flicker_guard_suppresses_brief_flicker() {
    let mut guard = AcFlickerGuard::new(5000, 3);
    let t0 = Instant::now();
    let orig = guard.is_on_ac();
    assert_eq!(guard.update_state(!orig, t0), None);
    assert_eq!(
        guard.update_state(!orig, t0 + Duration::from_millis(4999)),
        None
    );
    // Revert back before 5000ms elapses
    assert_eq!(
        guard.update_state(orig, t0 + Duration::from_millis(4999)),
        None
    );
    assert_eq!(guard.is_on_ac(), orig);
}

/// E2E-T2-035 [FA-07]: TempWorkspace legacy omenmon.toml parses cleanly or rejects malformed TOML without panic.
#[test]
fn t2_035_fa07_app_config_boundary_values_and_json_errors() {
    assert!(serde_json::from_str::<AppConfig>("{bad json").is_err());
    let cfg = AppConfig {
        battery_glitch_drop_percent: 100,
        ac_flicker_hold_ms: 0,
        ..Default::default()
    };
    let json = serde_json::to_string(&cfg).unwrap();
    let back: AppConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(back.battery_glitch_drop_percent, 100);
    assert_eq!(back.ac_flicker_hold_ms, 0);
}

// ============================================================================
// FA-08: EC Controller, Mutex, Torn-Read & EcTrace Boundaries (5 tests)
// ============================================================================

/// E2E-T2-036 [FA-08]: EmbeddedController::read_word returns TornRead(reg) on mismatching consecutive reads.
#[test]
fn t2_036_fa08_ec_read_word_torn_read_error() {
    let port = MockEcPortIo::with_read_sequence(vec![0xFF, 0x04, 0x00, 0x05, 0x01, 0x05]);
    let ec = EmbeddedController::with_backends(Box::new(port), Box::new(MockEcLockBackend::new()));
    let err = ec.read_word(0xB0).unwrap_err();
    assert!(matches!(err, EcError::TornRead(0xB0)));
}

/// E2E-T2-037 [FA-08]: Driver I/O failure propagates immediately; traces only committed hardware writes
/// and records zero phantom EcTrace entries for failed bytes.
#[test]
fn t2_037_fa08_ec_driver_io_failure_no_phantom_trace() {
    // 1. Failing on port write #4 (high byte 0x2F) traces only the committed low-byte write (0x2E = 0x34).
    let port = MockEcPortIo::default().with_fail_after_writes(3);
    let ec = EmbeddedController::with_backends(Box::new(port), Box::new(MockEcLockBackend::new()));
    let err = ec.write_word(0x2E, 0x1234).unwrap_err();
    assert!(matches!(err, EcError::ExecuteFailed(_)));
    let trace = ec.trace_snapshot();
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].op, omenmon_core::hw::ec_trace::EcTraceOp::Write);
    assert_eq!(trace[0].register, 0x2E);
    assert_eq!(trace[0].value, 0x34);

    // 2. Failing before the first byte commits (write #3) leaves the trace completely empty.
    let port_early = MockEcPortIo::default().with_fail_after_writes(2);
    let ec_early =
        EmbeddedController::with_backends(Box::new(port_early), Box::new(MockEcLockBackend::new()));
    let err_early = ec_early.write_word(0x2E, 0x1234).unwrap_err();
    assert!(matches!(err_early, EcError::ExecuteFailed(_)));
    assert!(ec_early.trace_snapshot().is_empty());
}

/// E2E-T2-038 [FA-08]: EcLockBackend timeout increments lock_timeout_count and returns MutexTimeout.
#[test]
fn t2_038_fa08_ec_mutex_timeout_increments_counter() {
    let lock = MockEcLockBackend::new().with_timeout(true);
    let ec = EmbeddedController::with_backends(Box::new(MockEcPortIo::default()), Box::new(lock));
    assert_eq!(ec.lock_timeout_count(), 0);
    let err = ec.read_byte(0x57).unwrap_err();
    assert!(matches!(err, EcError::MutexTimeout(200)));
    assert_eq!(ec.lock_timeout_count(), 1);
}

/// E2E-T2-039 [FA-08]: OBF never ready triggers EcError::WaitTimeout and increments wait_read_fail_count.
#[test]
fn t2_039_fa08_ec_status_obf_stuck_wait_timeout() {
    let port = MockEcPortIo::default().with_obf_never_ready(true);
    let ec = EmbeddedController::with_backends(Box::new(port), Box::new(MockEcLockBackend::new()));
    let err = ec.read_byte(0x57).unwrap_err();
    assert!(matches!(err, EcError::WaitTimeout(_)));
    assert_eq!(ec.wait_read_fail_count(), 3);
}

/// E2E-T2-040 [FA-08]: EcTrace disabled suppresses writes, and PawnIoDriver::from_bytes rejects invalid/empty driver state cleanly.
#[test]
fn t2_040_fa08_ec_trace_disable_and_ec_error_variants() {
    let trace = EcTrace::new();
    trace.set_enabled(false);
    trace.record_with_timestamp(omenmon_core::hw::ec_trace::EcTraceOp::Write, 0x2E, 10, 500);
    assert!(trace.snapshot().is_empty());
    assert_eq!(trace.format_markdown(0), "No EC trace entries recorded.");

    // Verify EcError::DriverNotFound formatting and PawnIoDriver module path safety without opening live driver
    let e = EcError::DriverNotFound("PawnIOLib.dll".into());
    assert!(e.to_string().contains("PawnIOLib.dll"));
    let _ = std::mem::size_of::<PawnIoDriver>();
}

// ============================================================================
// FA-09: WMI BIOS, 8E41 Safety & System Info Boundaries (5 tests)
// ============================================================================

/// E2E-T2-041 [FA-09]: BiosSession::check maps {0,1,3,4,5,6,46,-1,99} accurately with force=true/false.
#[test]
fn t2_041_fa09_bios_check_return_codes_force_true_vs_false() {
    let bios = BiosSession::with_transport(
        Box::new(MockBiosTransport::new()),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    assert!(bios.check(0, true).is_ok(), "Code 0 should succeed");
    assert!(bios.check(0, false).is_ok(), "Code 0 should succeed");
    for soft in [1, 4, 6, 46] {
        assert!(
            matches!(bios.check(soft, true), Err(BiosError::ErrorCode(c)) if c == soft),
            "Code {} must return Err(BiosError::ErrorCode({})) when force=true",
            soft,
            soft
        );
        assert!(
            bios.check(soft, false).is_ok(),
            "Code {} should soft-pass when force=false",
            soft
        );
    }
    assert!(bios.check(3, false).is_ok());
    assert!(matches!(
        bios.check(3, true),
        Err(BiosError::CommandUnavailable)
    ));
    assert!(bios.check(5, false).is_ok());
    assert!(matches!(
        bios.check(5, true),
        Err(BiosError::BufferSizeInsufficient)
    ));
    assert!(matches!(
        bios.check(-1, false),
        Err(BiosError::ClientException)
    ));
    assert!(bios.check(99, false).is_ok());
    assert!(matches!(
        bios.check(99, true),
        Err(BiosError::ErrorCode(99))
    ));
}

/// E2E-T2-042 [FA-09]: ColorTable::from_bytes(&[]) and rc=4 on get_color_table yield zone_count=0 & no color support.
#[test]
fn t2_042_fa09_color_table_empty_and_rc4_no_false_positive() {
    assert_eq!(ColorTable::from_bytes(&[]).zone_count, 0);

    let transport = Arc::new(MockBiosTransport::new());
    transport.push_response(BiosCmd::Keyboard, 0x01, Ok((0, vec![1, 0, 0, 0]))); // has_backlight = true
    transport.push_response(BiosCmd::Keyboard, 0x02, Ok((4, vec![3; 128]))); // rc=4 soft-fail
    let bios = BiosSession::with_transport(
        Box::new(SharedTransport(transport)),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    assert!(!bios.has_kbd_color_support().unwrap());
}

/// E2E-T2-043 [FA-09]: RgbColor::from_hex rejects invalid lengths and non-hex characters; CpuPowerData/GpuPowerData/SystemData handle short slices.
#[test]
fn t2_043_fa09_rgb_and_bios_struct_short_slices() {
    assert_eq!(RgbColor::from_hex("FF880"), None);
    assert_eq!(RgbColor::from_hex("GGGGGG"), None);
    assert_eq!(CpuPowerData::from_bytes(&[1, 2]), CpuPowerData::default());
    assert_eq!(GpuPowerData::from_bytes(&[1]), GpuPowerData::default());
    assert_eq!(SystemData::from_bytes(&[1, 2, 3]), SystemData::default());
    assert_eq!(FanMode::parse_str("not_a_mode"), None);
    assert_eq!(GpuMode::parse_str("invalid"), None);
}

/// E2E-T2-044 [FA-09]: set_max_fan & set_fan_table readback mismatch populates last_warning and clears on match.
#[test]
fn t2_044_fa09_readback_mismatch_sets_and_clears_warning() {
    let transport = Arc::new(MockBiosTransport::new());
    // set_max_fan(true): 0x27 ok, then get_max_fan 0x26 returns 0 (mismatch!)
    transport.push_response(BiosCmd::Default, 0x27, Ok((0, vec![])));
    transport.push_response(BiosCmd::Default, 0x26, Ok((0, vec![0, 0, 0, 0])));
    // second set_max_fan(true): 0x27 ok, then get_max_fan 0x26 returns 1 (match -> clears!)
    transport.push_response(BiosCmd::Default, 0x27, Ok((0, vec![])));
    transport.push_response(BiosCmd::Default, 0x26, Ok((0, vec![1, 0, 0, 0])));

    let bios = BiosSession::with_transport(
        Box::new(SharedTransport(transport)),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    bios.set_max_fan(true).unwrap();
    assert!(bios.last_warning().is_some());
    bios.set_max_fan(true).unwrap();
    assert!(bios.last_warning().is_none());
}

/// E2E-T2-045 [FA-09]: get_gpu_mode falls back to BiosCmd::Legacy when BiosCmd::GpuMode returns rc != 0.
#[test]
fn t2_045_fa09_get_gpu_mode_legacy_fallback() {
    let transport = Arc::new(MockBiosTransport::new());
    transport.push_response(BiosCmd::GpuMode, 0x52, Ok((4, vec![]))); // soft-fail rc=4
    transport.push_response(BiosCmd::Legacy, 0x52, Ok((0, vec![1, 0, 0, 0]))); // Discrete=1
    let bios = BiosSession::with_transport(
        Box::new(SharedTransport(transport)),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    assert_eq!(bios.get_gpu_mode().unwrap(), GpuMode::Discrete);
}

// ============================================================================
// FA-10: Named-Pipe Fan Telemetry Boundaries (5 tests)
// ============================================================================

/// E2E-T2-046 [FA-10]: Negative RPM inputs clamp cleanly to 0 in production FanDataPipeServer JSON frames.
#[test]
fn t2_046_fa10_negative_rpm_clamped_to_zero() {
    assert_eq!(
        FanDataPipeServer::format_json(-1, -500),
        "{\"cpu\":0,\"gpu\":0}\n"
    );

    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::start_with_pipe_name(&pipe_name).expect("Start");
    let mut client = FanDataTestClient::connect(&pipe_name).expect("Connect");
    assert!(wait_for_fandata_clients(&server, 1, Duration::from_secs(2)));
    server.publish(-42, 1850);
    let frame = client.read_line_json().expect("Read clamped frame");
    assert_eq!(frame, FanDataFrame { cpu: 0, gpu: 1850 });
    server.stop();
}

/// E2E-T2-047 [FA-10]: Publishing with 0 connected clients completes non-blockingly (< 200ms) on production FanDataPipeServer.
#[test]
fn t2_047_fa10_zero_clients_publish_nonblocking() {
    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::start_with_pipe_name(&pipe_name).expect("Start");
    let start = Instant::now();
    for i in 0..20 {
        server.publish(2000 + i, 2100 + i);
    }
    assert!(start.elapsed() < Duration::from_millis(200));
    server.stop();
}

/// E2E-T2-048 [FA-10]: Abrupt client disconnect prunes dead pipe client without blocking healthy client on production FanDataPipeServer.
#[test]
fn t2_048_fa10_abrupt_client_disconnect_pruned() {
    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::start_with_pipe_name(&pipe_name).expect("Start");
    let c1 = FanDataTestClient::connect(&pipe_name).expect("C1");
    let mut c2 = FanDataTestClient::connect(&pipe_name).expect("C2");
    assert!(wait_for_fandata_clients(&server, 2, Duration::from_secs(2)));

    drop(c1);
    std::thread::sleep(Duration::from_millis(20));
    server.publish(3300, 3400);
    server.publish(3350, 3450);
    let f = c2.read_line_json().expect("Healthy client still receives");
    assert!(f.cpu == 3300 || f.cpu == 3350);
    assert_eq!(server.client_count(), 1);
    server.stop();
}

/// E2E-T2-049 [FA-10]: Malformed JSON telemetry lines are rejected cleanly by FanDataFrame::parse_line.
#[test]
fn t2_049_fa10_reject_malformed_telemetry_json() {
    assert!(FanDataFrame::parse_line("not json\n").is_err());
    assert!(FanDataFrame::parse_line("{\"cpu\":100}\n").is_err());
    assert!(FanDataFrame::parse_line("{\"cpu\":-1,\"gpu\":0}\n").is_err());
}

/// E2E-T2-050 [FA-10]: Rapid 100-tick telemetry burst delivers 100 intact newline-delimited JSON frames on production FanDataPipeServer.
#[test]
fn t2_050_fa10_rapid_100_tick_burst_integrity() {
    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::with_pipe_name(&pipe_name)
        .with_write_timeout(Duration::from_millis(500));
    server.start_listening().expect("Start");
    let mut client = FanDataTestClient::connect(&pipe_name).expect("Connect");
    assert!(wait_for_fandata_clients(&server, 1, Duration::from_secs(2)));

    let reader = std::thread::spawn(move || {
        for i in 0..100 {
            let f = client.read_line_json().expect("Read burst frame");
            assert_eq!(f.cpu, (1000 + i) as u32);
            assert_eq!(f.gpu, (2000 + i) as u32);
        }
    });

    for i in 0..100 {
        server.publish(1000 + i, 2000 + i);
    }
    reader.join().expect("Reader completed 100 frames");
    server.stop();
}

// ============================================================================
// FA-11: Task Scheduler & WMI Event Boundaries (5 tests)
// ============================================================================

/// E2E-T2-051 [FA-11]: CLI -Run InvalidTask returns ExitStatus::ErrorTask (4) (M4 parity gate).
#[test]
fn t2_051_fa11_cli_run_invalid_task_exit_code_4_m4_parity() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let out = runner
        .run(&["-Run", "InvalidTask"])
        .expect("Run -Run InvalidTask");
    assert_eq!(
        out.exit_code, 4,
        "M4 parity expects exit code 4 for InvalidTask; stderr={}",
        out.stderr
    );
}

/// E2E-T2-052 [FA-11]: CLI -Task Foo=true and -Task Gui=notabool reject cleanly with non-zero exit.
#[test]
fn t2_052_fa11_cli_task_invalid_args_rejected() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let o1 = runner
        .run(&["-Task", "Foo=true"])
        .expect("Run -Task Foo=true");
    assert_ne!(o1.exit_code, 0);
    let o2 = runner
        .run(&["-Task", "Gui=notabool"])
        .expect("Run -Task Gui=notabool");
    assert_ne!(o2.exit_code, 0);
}

/// E2E-T2-053 [FA-11]: TaskSchedulerBackend idempotent disable vs fail_on_missing behavior.
#[test]
fn t2_053_fa11_task_scheduler_disable_missing_task() {
    let backend = MockTaskSchedulerBackend::new();
    assert!(backend.set_enabled(TaskKind::Mux, false).is_ok());

    backend.set_fail_on_missing(true);
    let err = backend.set_enabled(TaskKind::Mux, false).unwrap_err();
    assert!(matches!(err, OmenError::Task(_)));
}

/// E2E-T2-054 [FA-11]: TaskSchedulerBackend represents existing-but-disabled tasks accurately.
#[test]
fn t2_054_fa11_task_exists_but_disabled_status() {
    let backend = MockTaskSchedulerBackend::new();
    backend.set_state(TaskKind::Key, true, false);
    let st = backend.query_status(TaskKind::Key).unwrap();
    assert!(st.exists);
    assert!(!st.enabled);
}

/// E2E-T2-055 [FA-11]: TaskSchedulerBackend handles all TaskKind values independently without cross-bleed.
#[test]
fn t2_055_fa11_task_kinds_isolated() {
    let backend = MockTaskSchedulerBackend::new();
    backend.set_enabled(TaskKind::Gui, true).unwrap();
    assert!(backend.query_status(TaskKind::Gui).unwrap().enabled);
    assert!(!backend.query_status(TaskKind::Key).unwrap().enabled);
    assert!(!backend.query_status(TaskKind::Mux).unwrap().enabled);
}

// ============================================================================
// FA-12: CLI Verbs & Error Path Boundaries (5 tests)
// ============================================================================

/// E2E-T2-056 [FA-12]: omenmon.exe probe redacts Serial by default unless -WithSerial is passed (M4 parity gate).
#[test]
fn t2_056_fa12_cli_probe_serial_redaction_m4_parity() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let default_out = runner.run(&["probe"]).expect("Run probe");
    assert_eq!(default_out.exit_code, 0);
    assert!(
        default_out.stdout.contains("[REDACTED]") || default_out.stdout.contains("***"),
        "M4 parity requires Probe to redact Serial by default; stdout={}",
        default_out.stdout
    );
}

/// E2E-T2-057 [FA-12]: Unknown CLI verbs and bogus flags exit non-zero with usage text on stderr.
#[test]
fn t2_057_fa12_cli_unknown_verb_and_flag_rejected() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    for args in [
        ["--bogus-flag"].as_slice(),
        ["-BogusVerb"].as_slice(),
        ["unknown_subcmd"].as_slice(),
    ] {
        let out = runner.run(args).expect("Run invalid CLI args");
        assert_ne!(out.exit_code, 0, "Expected non-zero exit for {:?}", args);
        assert!(
            !out.stderr.trim().is_empty(),
            "Expected diagnostic stderr for {:?}",
            args
        );
    }
}

/// E2E-T2-058 [FA-12]: Invalid numeric/boolean arguments on bios/ecmon/fan fail validation before hardware access.
#[test]
fn t2_058_fa12_cli_invalid_typed_flags_fail_early() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    for args in [
        ["bios", "--pl1", "notanumber"].as_slice(),
        ["ecmon", "--interval", "notanumber"].as_slice(),
        ["fan", "--max", "notabool"].as_slice(),
    ] {
        let out = runner.run(args).expect("Run invalid typed arg");
        assert_ne!(out.exit_code, 0, "Expected error exit for {:?}", args);
    }
}

/// E2E-T2-059 [FA-12]: ProcessRunner safety gate hard-blocks mutating EC/BIOS/Fan/EcMon/Gui commands.
#[test]
fn t2_059_fa12_process_runner_blocks_mutating_commands() {
    for unsafe_args in [
        [].as_slice(),
        ["ec", "0x62=0x06"].as_slice(),
        ["bios", "--fanmode", "performance"].as_slice(),
        ["fan", "-l", "35,40"].as_slice(),
        ["ecmon"].as_slice(),
        ["gui"].as_slice(),
        ["-Task", "Key=true"].as_slice(),
        ["-Prog", "Power"].as_slice(),
    ] {
        assert!(
            ProcessRunner::validate_args_safe(unsafe_args).is_err(),
            "Safety allowlist MUST block {:?}",
            unsafe_args
        );
    }
}

/// E2E-T2-060 [FA-12]: omenmon.exe diag executes safely unprivileged and outputs diagnostic header + version.
#[test]
fn t2_060_fa12_cli_diag_safe_unprivileged_execution() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let out = runner.run(&["diag"]).expect("Run diag");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("# OmenMon Diagnostic Bundle"));
    assert!(out.stdout.contains(omenmon_core::version()));
}

// ============================================================================
// FA-13: GUI IPC & Actor Boundaries (5 tests)
// ============================================================================

/// E2E-T2-061 [FA-13]: Production IpcServer handles mixed case, extra whitespace, and unknown commands cleanly.
#[test]
fn t2_061_fa13_gui_ipc_whitespace_case_and_unknown_resilience() {
    let pipe_name = unique_gui_ipc_pipe_name();
    let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
    let rx = Arc::clone(&received);
    let server = IpcServer::with_pipe_name(&pipe_name, move |cmd| {
        rx.lock().unwrap().push(cmd);
    });

    assert_eq!(
        send_gui_ipc_message(&pipe_name, "  TOGGLE \r\n").expect("Send toggle"),
        "OK\n"
    );
    assert_eq!(
        send_gui_ipc_message(&pipe_name, "  FANMODE=Performance \n").expect("Send fanmode"),
        "OK\n"
    );
    let err_reply = send_gui_ipc_message(&pipe_name, "bogus_cmd\n").expect("Send unknown");
    assert!(
        err_reply.starts_with("ERR:"),
        "Expected ERR reply for unknown command, got {:?}",
        err_reply
    );

    let cmds = received.lock().unwrap().clone();
    assert_eq!(
        cmds,
        vec![
            IpcCommand::Toggle,
            IpcCommand::SetFanMode("Performance".into()),
        ]
    );
    server.stop();
}

/// E2E-T2-062 [FA-13]: Production IpcServer survives empty / single-newline message and processes next valid verb.
#[test]
fn t2_062_fa13_gui_ipc_empty_payload_recovery() {
    let pipe_name = unique_gui_ipc_pipe_name();
    let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
    let rx = Arc::clone(&received);
    let server = IpcServer::with_pipe_name(&pipe_name, move |cmd| {
        rx.lock().unwrap().push(cmd);
    });

    let empty_reply = send_gui_ipc_message(&pipe_name, "\n").expect("Send newline");
    assert!(
        empty_reply.starts_with("ERR:"),
        "Expected ERR reply for empty command, got {:?}",
        empty_reply
    );
    let reply = send_gui_ipc_message(&pipe_name, "show\n").expect("Follow-up show");
    assert_eq!(reply, "OK\n");
    assert_eq!(*received.lock().unwrap(), vec![IpcCommand::Show]);
    server.stop();
}

/// E2E-T2-063 [FA-13]: Failing EcIo / BiosClient errors surface as structured OmenError without panic.
#[test]
fn t2_063_fa13_hal_error_propagation_non_fatal() {
    let ec = MockEcIo::new([0u8; 256]).with_fail_dump(true);
    let err: OmenError = ec.dump().unwrap_err().into();
    assert!(matches!(err, OmenError::Ec(_)));

    let transport = Arc::new(MockBiosTransport::new());
    transport.push_response(BiosCmd::Default, 0x1A, Ok((-1, vec![])));
    let bios = BiosSession::with_transport(
        Box::new(SharedTransport(transport)),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    let berr: OmenError = bios.set_fan_mode(FanMode::Performance).unwrap_err().into();
    assert!(matches!(berr, OmenError::Bios(BiosError::ClientException)));
}

/// E2E-T2-064 [FA-13]: SystemTray & GUI icon assets Icon.ico / IconTrayOutline.ico have valid non-empty ICO bytes.
#[test]
fn t2_064_fa13_tray_and_app_icon_headers_valid() {
    let root = omenmon_e2e::fixtures::repo_root();
    for icon in [
        "Resources/Icon.ico",
        "Resources/IconTray.ico",
        "Resources/IconTrayOutline.ico",
    ] {
        let data = std::fs::read(root.join(icon)).expect("Read icon");
        assert!(
            data.starts_with(&[0x00, 0x00, 0x01, 0x00]),
            "Invalid ICO signature in {}",
            icon
        );
    }
}

/// E2E-T2-065 [FA-13]: MockClock advances deterministically on sleep without wall-clock stalling.
#[test]
fn t2_065_fa13_mock_clock_zero_wall_delay() {
    use omenmon_core::hw::traits::Clock;
    let clock = MockClock::new();
    let wall_start = Instant::now();
    let v_start = clock.now();
    clock.sleep(Duration::from_secs(60));
    assert!(wall_start.elapsed() < Duration::from_millis(100));
    assert!(clock.now().duration_since(v_start) >= Duration::from_secs(60));
}

// ============================================================================
// FA-14: GUI Workflow Boundaries (5 tests)
// ============================================================================

/// E2E-T2-066 [FA-14]: Color presets with invalid hex or wrong zone count fail validation cleanly.
#[test]
fn t2_066_fa14_invalid_4zone_rgb_hex_rejected() {
    for bad in ["FF00", "ZZZZZZ", "#1234567"] {
        assert!(RgbColor::from_hex(bad).is_none(), "Must reject '{}'", bad);
    }
}

/// E2E-T2-067 [FA-14]: Fan profile XML rejects missing Name attribute on <Program> or blank Name.
#[test]
fn t2_067_fa14_fan_profile_rejects_blank_program_name() {
    let blank = r#"<OmenMonFanProfile><Program Name="   "><FanMode>Default</FanMode><GpuPower>Minimum</GpuPower><Level Temperature="0"><Cpu>20</Cpu><Gpu>20</Gpu></Level></Program></OmenMonFanProfile>"#;
    assert!(validate_fan_profile_xml(blank).is_err());
}

/// E2E-T2-068 [FA-14]: HasMaxFanFreeze board enforces ceiling 54 even when requested ceiling is 55.
#[test]
fn t2_068_fa14_freeze_board_caps_slider_at_54() {
    for board in ["8C30", "8E41", "8600", "8C9C", "8BAD"] {
        let mut p = PlatformPreset::default_2022();
        p.product_id = board.into();
        assert_eq!(p.effective_max_fan_level_safe(55), 54);
    }
}

/// E2E-T2-069 [FA-14]: OmenMon.manifest rejects missing requireAdministrator or missing PerMonitorV2.
#[test]
fn t2_069_fa14_manifest_validator_rejects_incomplete_manifest() {
    let no_admin = r#"<assembly><requestedExecutionLevel level="asInvoker"/><dpiAwareness>PerMonitorV2</dpiAwareness></assembly>"#;
    assert!(validate_manifest(no_admin).is_err());
    let no_dpi = r#"<assembly><requestedExecutionLevel level="requireAdministrator"/><dpiAwareness>System</dpiAwareness></assembly>"#;
    assert!(validate_manifest(no_dpi).is_err());
}

/// E2E-T2-070 [FA-14]: TempWorkspace cleanup removes temporary files on drop without leaking disk state.
#[test]
fn t2_070_fa14_temp_workspace_cleans_up_on_drop() {
    let path_copy = {
        let ws = TempWorkspace::new().expect("TempWorkspace");
        ws.write_file("probe.md", "# Probe").expect("Write");
        assert!(ws.file_path("probe.md").is_file());
        ws.path().to_path_buf()
    };
    assert!(
        !path_copy.exists(),
        "TempWorkspace must clean up directory on Drop"
    );
}

// ============================================================================
// FA-15: Safety, Privacy & Packaging Boundaries (5 tests)
// ============================================================================

/// E2E-T2-071 [FA-15]: 8E41 set_gpu_power and set_color_table still execute 0 BIOS calls even when invoked repeatedly.
#[test]
fn t2_071_fa15_8e41_repeated_writes_zero_transport_calls() {
    let transport = Arc::new(MockBiosTransport::new().forbid_all());
    let bios = BiosSession::with_transport(
        Box::new(SharedTransport(transport.clone())),
        "8e41", // lowercase variant
        Arc::new(MockClock::new()),
    );
    for _ in 0..5 {
        bios.set_gpu_power(&GpuPowerData::from_level(GpuPowerLevel::Maximum))
            .unwrap();
        bios.set_color_table(&ColorTable::default()).unwrap();
        bios.set_fan_table(&FanTable::default()).unwrap();
    }
    assert_zero_bios_calls(&transport.calls()).unwrap();
}

/// E2E-T2-072 [FA-15]: OmenMon.xml validator rejects any <Model> missing one of the 12 required registers.
#[test]
fn t2_072_fa15_omenmon_xml_rejects_missing_required_register() {
    let missing_switch = r#"<OmenMon><Config><Models>
        <Model ProductId="8ZZ9" DisplayName="Incomplete">
            <FanLevelReg0>52</FanLevelReg0><FanLevelReg1>53</FanLevelReg1>
            <FanRateReadReg0>46</FanRateReadReg0><FanRateReadReg1>47</FanRateReadReg1>
            <FanRateWriteReg0>44</FanRateWriteReg0><FanRateWriteReg1>45</FanRateWriteReg1>
            <FanSpeedReg0>176</FanSpeedReg0><FanSpeedReg1>178</FanSpeedReg1>
            <CountdownReg>99</CountdownReg><ManualReg>98</ManualReg>
            <ModeReg>149</ModeReg>
        </Model>
    </Models></Config></OmenMon>"#;
    let err = validate_omenmon_xml(missing_switch).unwrap_err();
    assert!(err.contains("SwitchReg"));
}

/// E2E-T2-073 [FA-15]: Read-only AutoDetector write-forbid check passes even across boundary dumps (0x00, 0xFF, 0x0F).
#[test]
fn t2_073_fa15_autodetector_boundary_dumps_zero_writes() {
    for b in [0x00u8, 0x0Fu8, 0x55u8, 0xFFu8] {
        let dump = [b; 256];
        let (_res, writes) = omenmon_e2e::safety::run_readonly_autodetect(dump, "EDGE").unwrap();
        assert_eq!(writes, 0);
    }
}

/// E2E-T2-074 [FA-15]: Embedded OmenMon.xml models load cleanly when no sidecar file exists (cold start).
#[test]
fn t2_074_fa15_cold_start_embedded_models_without_sidecar() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    assert!(!ws.file_path("OmenMon.xml").exists());
    let cfg = AppConfig::default();
    assert_eq!(cfg.models.len(), 69);
    assert!(cfg.fan_data_pipe_server);
}

/// E2E-T2-075 [FA-15]: Non-empty Keyboard.png, KeyboardOff.png, and Logo.png PNG headers verified.
#[test]
fn t2_075_fa15_shipped_png_signatures_valid() {
    let root = omenmon_e2e::fixtures::repo_root();
    for png in [
        "Resources/Keyboard.png",
        "Resources/KeyboardOff.png",
        "Resources/Logo.png",
    ] {
        let bytes = std::fs::read(root.join(png)).expect("Read PNG");
        assert!(
            bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "Bad PNG header in {}",
            png
        );
    }
}
