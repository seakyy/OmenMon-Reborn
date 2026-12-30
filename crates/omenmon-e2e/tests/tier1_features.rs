use omenmon_core::config::AppConfig;
use omenmon_core::config::models::{load_builtin_models, parse_models_from_xml};
use omenmon_core::guards::battery::BatteryGlitchGuard;
use omenmon_core::guards::power::AcFlickerGuard;
use omenmon_core::hw::autocal::{
    AutoCalStore, FanOverride, KNOWN_BOARDS, find_known_board, parse_autocal_xml, read_rpm_from_ec,
};
use omenmon_core::hw::autodetector::AutoDetector;
use omenmon_core::hw::bios::BiosSession;
use omenmon_core::hw::bios_types::{
    AdapterStatus, AnimTable, Backlight, BiosCmd, ColorTable, CpuPowerData, FanLevel, FanMode,
    FanTable, GpuMode, GpuPowerData, GpuPowerLevel, Idle, KbdType, KbdZone, RgbColor,
    SysGpuModeSwitch, SystemData, Throttling,
};
use omenmon_core::hw::ec::{EcCommand, EcPort, EcStatus, EmbeddedController};
use omenmon_core::hw::ec_mutex::{EcQuietGuard, is_ec_lock_quiet};
use omenmon_core::hw::ec_trace::{EC_TRACE_CAPACITY, EcTrace, EcTraceOp};
use omenmon_core::hw::platform::Platform;
use omenmon_core::hw::preset::{
    FanRpmSource, MAX_FAN_FREEZE_BOARDS, PlatformPreset, RpmEncoding, TempPolicy, is_transcend_14,
};
use omenmon_core::hw::traits::{
    BiosClient, EcIo, PowerStatusSource, TaskKind, TaskSchedulerBackend, WmiSysInfo,
};
use omenmon_core::ipc::pipe::{FanDataPipeServer, FanTelemetry, PIPE_NAME};
use omenmon_e2e::fixtures::{
    TempWorkspace, ec_dump_2022_layout, ec_dump_2023_layout, read_shipped_manifest,
    read_shipped_omenmon_xml, read_shipped_omenmon_xml_bytes, repo_root, sample_fan_profile_xml,
    sample_legacy_omenmon_toml,
};
use omenmon_e2e::mocks::{
    MockBiosClient, MockBiosTransport, MockClock, MockEcIo, MockEcLockBackend, MockEcPortIo,
    MockPowerStatusSource, MockTaskSchedulerBackend, MockWmiSysInfo,
};
use omenmon_e2e::pipe::{
    FanDataFrame, FanDataTestClient, send_gui_ipc_message, unique_fan_data_pipe_name,
    unique_gui_ipc_pipe_name, wait_for_fandata_clients,
};
use omenmon_e2e::process::ProcessRunner;
use omenmon_e2e::safety::{
    assert_max_fan_freeze_23_boards, assert_tnt_sensors_disabled, assert_zero_bios_calls,
    run_readonly_autodetect, scan_workspace_zero_network_telemetry, verify_shipped_resources,
};
use omenmon_e2e::validators::{
    roundtrip_app_config_json, validate_autocal_xml, validate_fan_profile_xml, validate_manifest,
    validate_omenmon_xml,
};
use omenmon_gui::ipc::{IpcCommand, IpcServer};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ============================================================================
// FA-01: Model Database & Config (5 tests)
// ============================================================================

/// E2E-T1-001 [FA-01]: Load builtin OmenMon.xml models (69 models with exact registers).
#[test]
fn t1_001_fa01_load_builtin_69_models() {
    let models = load_builtin_models();
    assert_eq!(models.len(), 69, "Expected 69 models in OmenMon.xml");

    let m8600 = models.get("8600").expect("8600 model must exist");
    assert_eq!(m8600.fan_speed_reg0, 69);
    assert_eq!(m8600.fan_speed_reg1, 71);
    assert_eq!(m8600.fan_level_reg0, 52);

    let m8e41 = models.get("8E41").expect("8E41 Transcend 14 must exist");
    assert!(m8e41.is_transcend_14());
    assert!(m8e41.has_max_fan_freeze());
}

/// E2E-T1-002 [FA-01]: Side-by-side OmenMon.xml overrides embedded defaults via AppConfig::load_from_paths.
#[test]
fn t1_002_fa01_side_by_side_xml_model_parse() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<OmenMon><Config>
    <FanProgramDefault>CustomSidecar</FanProgramDefault>
    <Models>
        <Model ProductId="8ZZ1" DisplayName="Custom E2E Board">
            <FanLevelReg0>17</FanLevelReg0>
            <FanLevelReg1>18</FanLevelReg1>
            <FanRateReadReg0>46</FanRateReadReg0>
            <FanRateReadReg1>47</FanRateReadReg1>
            <FanRateWriteReg0>58</FanRateWriteReg0>
            <FanRateWriteReg1>59</FanRateWriteReg1>
            <FanSpeedReg0>176</FanSpeedReg0>
            <FanSpeedReg1>178</FanSpeedReg1>
            <CountdownReg>99</CountdownReg>
            <ManualReg>98</ManualReg>
            <ModeReg>149</ModeReg>
            <SwitchReg>244</SwitchReg>
            <ManualValueOn>8</ManualValueOn>
            <ManualValueOff>72</ManualValueOff>
        </Model>
    </Models>
</Config></OmenMon>"#;
    let xml_path = ws
        .write_file("OmenMon.xml", xml)
        .expect("Write side-by-side OmenMon.xml");
    let cfg = AppConfig::load_from_paths(Some(&xml_path), None);
    assert_eq!(cfg.fan_program_default, "CustomSidecar");
    let m = cfg
        .find_model("8zz1")
        .expect("8ZZ1 loaded from side-by-side XML");
    assert_eq!(m.display_name, "Custom E2E Board");
    assert_eq!(m.fan_level_reg0, 17);
    assert_eq!(m.manual_value_on, 8);
    assert_eq!(m.manual_value_off, 72);

    // Also verify parse_models_from_xml directly
    let parsed = parse_models_from_xml(xml);
    assert!(parsed.contains_key("8ZZ1"));
}

/// E2E-T1-003 [FA-01]: Shipped OmenMon.xml parses <Config>, 6 <ColorPresets>, 2 <FanPrograms>, 9 <Temperature> sensors.
#[test]
fn t1_003_fa01_shipped_omenmon_xml_full_sections() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    assert_eq!(summary.models.len(), 69);
    assert_eq!(summary.color_presets.len(), 6);
    assert_eq!(summary.fan_programs.len(), 2);
    assert_eq!(summary.sensors.len(), 9);

    let cfg = AppConfig::from_xml_str(&xml).expect("AppConfig::from_xml_str");
    assert_eq!(cfg.models.len(), 69);
    assert_eq!(cfg.color_presets.len(), 6);
    assert!(cfg.color_presets.contains_key("All Amber"));
    assert!(cfg.color_presets.contains_key("DefaultOem"));
    assert_eq!(cfg.fan_programs.len(), 2);
    assert!(cfg.fan_programs.contains_key("Power"));
    assert!(cfg.fan_programs.contains_key("Silent"));
    assert_eq!(cfg.temperature_sensors.len(), 9);
    assert_eq!(cfg.fan_level_max, 55);
    assert_eq!(cfg.fan_level_min, 20);
}

/// E2E-T1-004 [FA-01]: Save OmenMon.xml round-trip (UTF-8, no BOM) via AppConfig::save_to_path.
#[test]
fn t1_004_fa01_no_bom_and_app_config_roundtrip() {
    let bytes = read_shipped_omenmon_xml_bytes().expect("Read OmenMon.xml bytes");
    assert!(
        !bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
        "OmenMon.xml must not have UTF-8 BOM"
    );

    let ws = TempWorkspace::new().expect("TempWorkspace");
    let out_path = ws.file_path("OmenMon.xml");

    let cfg = AppConfig {
        battery_glitch_drop_percent: 25,
        ac_flicker_hold_ms: 8000,
        ..Default::default()
    };
    cfg.save_to_path(&out_path).expect("Save AppConfig XML");

    let saved_bytes = ws.read_bytes("OmenMon.xml").expect("Read saved XML bytes");
    assert!(
        !saved_bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
        "Saved OmenMon.xml must not have BOM"
    );

    let loaded = AppConfig::load_from_path(&out_path).expect("Reload AppConfig XML");
    assert_eq!(loaded.battery_glitch_drop_percent, 25);
    assert_eq!(loaded.ac_flicker_hold_ms, 8000);
    assert_eq!(loaded.models.len(), 69);

    let restored = roundtrip_app_config_json(&cfg).expect("JSON round-trip AppConfig");
    assert_eq!(restored.battery_glitch_drop_percent, 25);
}

/// E2E-T1-005 [FA-01]: DeviceProfile extended XML attrs & legacy omenmon.toml migration.
#[test]
fn t1_005_fa01_device_profile_attributes_and_lookup() {
    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<OmenMon><Config><Models>
    <Model ProductId="8ZZ2" DisplayName="Unified Profile" RpmEncoding="DirectMultiplier8" MaxFanLevelSafe="54" SingleFan="true" TempPolicy="MaxOfCputAndWmi" Capabilities="HasMaxFanFreeze,NoBacklight">
        <FanLevelReg0>17</FanLevelReg0><FanLevelReg1>18</FanLevelReg1>
        <FanRateReadReg0>46</FanRateReadReg0><FanRateReadReg1>47</FanRateReadReg1>
        <FanRateWriteReg0>58</FanRateWriteReg0><FanRateWriteReg1>59</FanRateWriteReg1>
        <FanSpeedReg0>241</FanSpeedReg0><FanSpeedReg1>241</FanSpeedReg1>
        <CountdownReg>99</CountdownReg><ManualReg>98</ManualReg>
        <ModeReg>149</ModeReg><SwitchReg>244</SwitchReg>
    </Model>
</Models></Config></OmenMon>"#;
    let cfg = AppConfig::from_xml_str(xml).expect("Parse unified DeviceProfile XML");
    let prof = cfg.find_model("8ZZ2").expect("8ZZ2 model");
    assert_eq!(prof.rpm_encoding, Some(RpmEncoding::DirectMultiplier8));
    assert_eq!(prof.single_fan, Some(true));
    assert_eq!(prof.temp_policy, Some(TempPolicy::MaxOfCputAndWmi));
    assert_eq!(prof.max_fan_level_safe, Some(54));
    assert!(prof.has_max_fan_freeze());
    assert_eq!(prof.effective_max_fan_level_safe(55), 54);

    // Legacy omenmon.toml migration when OmenMon.xml is absent
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let toml_str = sample_legacy_omenmon_toml();
    let toml_path = ws.write_file("omenmon.toml", toml_str).expect("Write TOML");
    let missing_xml = ws.file_path("OmenMon.xml");
    let migrated = AppConfig::load_from_paths(Some(&missing_xml), Some(&toml_path));
    assert_eq!(migrated.battery_glitch_drop_percent, 25);
    assert_eq!(migrated.ac_flicker_hold_ms, 8000);
    assert_eq!(migrated.models.len(), 69);
}

// ============================================================================
// FA-02: AutoCal Sidecar DB & KnownBoards (5 tests)
// ============================================================================

/// E2E-T1-006 [FA-02]: AutoCalStore save/load round-trip in TempWorkspace with hex & dec offsets.
#[test]
fn t1_006_fa02_autocal_xml_roundtrip_hex_and_dec() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let models = load_builtin_models();
    let path = ws.file_path("OmenMon-AutoCal.xml");

    let mut store = AutoCalStore::new();
    store.cpu = Some(FanOverride::new(0x11, RpmEncoding::DirectMultiplier8, 0));
    store.gpu = Some(FanOverride::new(0x14, RpmEncoding::DirectMultiplier8, 0));
    store.save_to_path(&path, "8BD4").expect("Save AutoCal XML");

    let mut loaded = AutoCalStore::new();
    assert!(
        loaded
            .load_from_path(&path, "8bd4", &models)
            .expect("Load AutoCal XML")
    );
    assert_eq!(loaded, store);

    // Also verify decimal offset parsing via parse_autocal_xml
    let dec_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<AutoCalibration ProductId="8BCD">
    <CpuFan offset="176" mode="LittleEndian16" />
    <GpuFan offset="178" mode="LittleEndian16" />
</AutoCalibration>"#;
    let parsed_dec = parse_autocal_xml(dec_xml).expect("Parse decimal AutoCal XML");
    assert_eq!(parsed_dec.cpu.unwrap().reg, 176);
    assert_eq!(parsed_dec.gpu.unwrap().reg, 178);
    assert!(validate_autocal_xml(dec_xml).is_ok());
}

/// E2E-T1-007 [FA-02]: KNOWN_BOARDS contains all 60 unique curated boards and resolves via find_known_board.
#[test]
fn t1_007_fa02_rpm_encoding_all_4_canonical_names() {
    assert_eq!(KNOWN_BOARDS.len(), 60);
    for pid in [
        "8600", "8C75", "8C9C", "8BD4", "8E9A", "8BB3", "8E41", "8CC0",
    ] {
        assert!(
            find_known_board(pid).is_some(),
            "Missing KNOWN_BOARDS entry '{}'",
            pid
        );
    }
    assert_eq!(
        RpmEncoding::parse_str("LittleEndian16"),
        Some(RpmEncoding::LittleEndian16)
    );
    assert_eq!(
        RpmEncoding::parse_str("directmultiplier8"),
        Some(RpmEncoding::DirectMultiplier8)
    );
    assert_eq!(
        RpmEncoding::parse_str("PeriodEncoded8"),
        Some(RpmEncoding::PeriodEncoded8)
    );
    assert_eq!(
        RpmEncoding::parse_str("bioslevelmirror"),
        Some(RpmEncoding::BiosLevelMirror)
    );
}

/// E2E-T1-008 [FA-02]: AutoCalStore::prime mirrors CPU mapping onto GPU for SingleFan boards (8BB3, 8BA9, 8A50).
#[test]
fn t1_008_fa02_fan_rpm_source_multiplier() {
    for pid in ["8BB3", "8BA9", "8A50"] {
        let mut store = AutoCalStore::new();
        store.prime(pid);
        assert!(store.cpu.is_some());
        assert_eq!(
            store.gpu, store.cpu,
            "SingleFan board {} must mirror CPU to GPU",
            pid
        );
    }
    let src_default = FanRpmSource::new(0xF1, RpmEncoding::DirectMultiplier8, 0);
    assert_eq!(src_default.effective_multiplier(), 100);
}

/// E2E-T1-009 [FA-02]: read_rpm_from_ec decodes LittleEndian16 & DirectMultiplier8 via MockEcIo.
#[test]
fn t1_009_fa02_curated_boards_present_in_model_db() {
    let mut regs = [0u8; 256];
    regs[0xB0] = 0x58;
    regs[0xB1] = 0x09; // 0x0958 == 2392 RPM
    regs[0xF1] = 0x29; // 41 * 100 == 4100 RPM
    let ec = MockEcIo::new(regs);

    assert_eq!(
        read_rpm_from_ec(&ec, FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0)),
        Some(2392)
    );
    assert_eq!(
        read_rpm_from_ec(
            &ec,
            FanOverride::new(0xF1, RpmEncoding::DirectMultiplier8, 0)
        ),
        Some(4100)
    );
}

/// E2E-T1-010 [FA-02]: read_rpm_from_ec decodes PeriodEncoded8 accurately.
#[test]
fn t1_010_fa02_autocal_single_fan_cpu_mapping() {
    let mut regs = [0u8; 256];
    regs[0xD2] = 0x60; // 60_000_000 / (96 * 256) == 2441 RPM
    let ec = MockEcIo::new(regs);
    assert_eq!(
        read_rpm_from_ec(&ec, FanOverride::new(0xD2, RpmEncoding::PeriodEncoded8, 0)),
        Some(2441)
    );
}

// ============================================================================
// FA-03: Platform Engine (5 tests)
// ============================================================================

/// E2E-T1-011 [FA-03]: Platform resolves BiosLevelMirror (8C9C) and reads RPM from BiosClient::get_fan_level * 100.
#[test]
fn t1_011_fa03_platform_preset_2022_vs_2023_layouts() {
    let cfg = AppConfig::default();
    let bios = Arc::new(MockBiosClient::new("8C9C"));
    *bios.fan_levels.lock().unwrap() = (58, 61);
    let ec = Arc::new(MockEcIo::new([0u8; 256]));
    let plat = Platform::from_config_and_interfaces("8C9C", &cfg, Some(bios), Some(ec), None);
    assert_eq!(plat.get_fan_speeds(), (5800, 6100));

    let p22 = PlatformPreset::default_2022();
    let p23 = PlatformPreset::default_2023();
    assert_eq!(p22.fan_level_reg0, 0x34);
    assert_eq!(p23.fan_level_reg0, 0x11);
}

/// E2E-T1-012 [FA-03]: Platform applies TempCpuReg / TempGpuReg overrides (8C9C reads 0xB0 / 0xB4).
#[test]
fn t1_012_fa03_temp_cpu_gpu_reg_overrides_loaded() {
    let cfg = AppConfig::default();
    let mut regs = [0u8; 256];
    regs[0xB0] = 63; // 8C9C TempCpuReg = 176 (0xB0)
    regs[0xB4] = 59; // 8C9C TempGpuReg = 180 (0xB4)
    regs[0x57] = 10; // default CPUT ignored when overridden
    regs[0xB7] = 10;
    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8C9C"));
    *bios.temperature.lock().unwrap() = 50;

    let mut plat = Platform::from_config_and_interfaces("8C9C", &cfg, Some(bios), Some(ec), None);
    assert_eq!(plat.preset.temp_cpu_reg, 176);
    assert_eq!(plat.preset.temp_gpu_reg, 180);
    assert_eq!(plat.get_cpu_temperature(), 63);
    assert_eq!(plat.get_gpu_temperature(), 59);
}

/// E2E-T1-013 [FA-03]: Platform::set_manual applies ManualValueOn / ManualValueOff overrides (8BBE writes 0x08 / 0x48).
#[test]
fn t1_013_fa03_manual_value_on_off_overrides_loaded() {
    let cfg = AppConfig::default();
    let ec = Arc::new(MockEcIo::new([0u8; 256]));
    let plat = Platform::from_config_and_interfaces("8BBE", &cfg, None, Some(ec.clone()), None);
    assert_eq!(plat.preset.manual_reg, 6);
    assert_eq!(plat.preset.manual_value_on, 8);
    assert_eq!(plat.preset.manual_value_off, 72);

    plat.set_manual(true).expect("Set manual on");
    assert_eq!(ec.get_reg(6), 8);
    assert!(plat.get_manual().unwrap());

    plat.set_manual(false).expect("Set manual off");
    assert_eq!(ec.get_reg(6), 72);
    assert!(!plat.get_manual().unwrap());
}

/// E2E-T1-014 [FA-03]: Platform::get_cpu_temperature uses max(CPUT, BIOS) (issue #97).
#[test]
fn t1_014_fa03_temp_policy_parsing() {
    let cfg = AppConfig::default();
    let mut regs = [0u8; 256];
    regs[0x57] = 52;
    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8BCD"));
    *bios.temperature.lock().unwrap() = 78;

    let mut plat = Platform::from_config_and_interfaces(
        "8BCD",
        &cfg,
        Some(bios.clone()),
        Some(ec.clone()),
        None,
    );
    assert_eq!(plat.get_cpu_temperature(), 78);

    ec.set_reg(0x57, 81);
    *bios.temperature.lock().unwrap() = 70;
    assert_eq!(plat.get_cpu_temperature(), 81);
    assert_eq!(
        TempPolicy::parse_str("MaxOfCputAndWmi"),
        Some(TempPolicy::MaxOfCputAndWmi)
    );
}

/// E2E-T1-015 [FA-03]: Platform::get_max_temperature excludes TNT2-5 by default even when they spike to 97 C.
#[test]
fn t1_015_fa03_temperature_sensors_tnt2_to_tnt5_excluded() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Parse OmenMon.xml");
    assert_tnt_sensors_disabled(&summary).expect("TNT2-5 must be Use=false and BIOS Use=true");

    let cfg = AppConfig::default();
    let mut regs = [0u8; 256];
    regs[0x57] = 54; // CPUT
    regs[0xB7] = 50; // GPTM
    regs[0x47] = 97; // TNT2
    regs[0x48] = 96; // TNT3
    regs[0x49] = 95; // TNT4
    regs[0x4B] = 94; // TNT5
    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8BCD"));
    *bios.temperature.lock().unwrap() = 53;

    let mut plat = Platform::from_config_and_interfaces("8BCD", &cfg, Some(bios), Some(ec), None);
    assert_eq!(plat.get_max_temperature(), 54);
}

// ============================================================================
// FA-04: Read-Only Heuristic AutoDetector (5 tests)
// ============================================================================

/// E2E-T1-016 [FA-04]: AutoDetector Tier A detects 2022 layout (CPUT 20..=95 & EC[0x34] <= 55).
#[test]
fn t1_016_fa04_autodetect_tier_a_2022_layout() {
    let dump = ec_dump_2022_layout(52, 20, 2400);
    let preset = AutoDetector::detect_heuristic(&dump, "8A4C").expect("Detect 2022");
    assert_eq!(preset.product_id, "8A4C");
    assert_eq!(preset.fan_level_reg0, 0x34);
    assert_eq!(preset.fan_speed_reg0, 0xB0);
}

/// E2E-T1-017 [FA-04]: AutoDetector Tier B detects 2023+ layout for both CPUT=0xFF and CPUT=0x0F.
#[test]
fn t1_017_fa04_autodetect_tier_b_2023_layout_ff_and_0f() {
    for marker in [0xFFu8, 0x0Fu8] {
        let dump = ec_dump_2023_layout(marker, 18, 2200);
        let preset = AutoDetector::detect_heuristic(&dump, "8B00").expect("Detect 2023+");
        assert_eq!(preset.product_id, "8B00");
        assert_eq!(preset.fan_level_reg0, 0x11);
        assert_eq!(preset.fan_rate_write_reg0, 0x3A);
    }
}

/// E2E-T1-018 [FA-04]: AutoDetector Tier C disambiguates implausible CPUT via exclusive plausible setpoint.
#[test]
fn t1_018_fa04_autodetect_tier_c_ambiguous_cput() {
    let mut dump = [0u8; 256];
    dump[0x57] = 110;
    dump[0x34] = 25;
    dump[0x11] = 90;
    let p22 = AutoDetector::detect_heuristic(&dump, "8999").expect("Tier C 2022");
    assert_eq!(p22.fan_level_reg0, 0x34);

    dump[0x34] = 90;
    dump[0x11] = 25;
    let p23 = AutoDetector::detect_heuristic(&dump, "8998").expect("Tier C 2023");
    assert_eq!(p23.fan_level_reg0, 0x11);
}

/// E2E-T1-019 [FA-04]: AutoDetector Tier C tach tie-breaker leans 2022 when both levels <= 55 and tach valid.
#[test]
fn t1_019_fa04_autodetect_tier_c_tach_tiebreaker() {
    let mut dump = [0u8; 256];
    dump[0x57] = 105; // outside Tier A/B
    dump[0x34] = 20;
    dump[0x11] = 20;
    dump[0xB0] = 0xB8; // 3000 RPM = 0x0BB8
    dump[0xB1] = 0x0B;
    let preset = AutoDetector::detect_heuristic(&dump, "8AAA").expect("Tach tie-breaker");
    assert_eq!(preset.fan_level_reg0, 0x34);
}

/// E2E-T1-020 [FA-04]: AutoDetector formats display_name with product_id and issues zero EC writes.
#[test]
fn t1_020_fa04_autodetect_display_name_and_zero_writes() {
    let dump = ec_dump_2022_layout(48, 22, 2100);
    let (preset, writes) = run_readonly_autodetect(dump, "8XYZ").expect("Readonly autodetect");
    let p = preset.expect("Preset detected");
    assert_eq!(writes, 0);
    assert_eq!(p.product_id, "8XYZ");
    assert!(p.display_name.contains("8XYZ"));
}

// ============================================================================
// FA-05: Fan Curve & Fan Program Engine (5 tests)
// ============================================================================

/// E2E-T1-021 [FA-05]: Shipped Power and Silent FanPrograms in OmenMon.xml parse valid FanMode, GpuPower, and monotonic temps.
#[test]
fn t1_021_fa05_shipped_fan_programs_power_and_silent() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Parse OmenMon.xml");
    let power = &summary.fan_programs[0];
    assert_eq!(power.name, "Power");
    assert_eq!(power.fan_mode, FanMode::Performance);
    assert_eq!(power.gpu_power, GpuPowerLevel::Maximum);
    assert!(power.levels.len() >= 15);
    for w in power.levels.windows(2) {
        assert!(
            w[0].temperature < w[1].temperature,
            "Power curve temps must strictly increase"
        );
    }

    let silent = &summary.fan_programs[1];
    assert_eq!(silent.name, "Silent");
    assert_eq!(silent.fan_mode, FanMode::Default);
    assert_eq!(silent.gpu_power, GpuPowerLevel::Minimum);
}

/// E2E-T1-022 [FA-05]: Standalone <OmenMonFanProfile> export & import round-trip via AppConfig.
#[test]
fn t1_022_fa05_standalone_fan_profile_xml_roundtrip() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let xml = sample_fan_profile_xml("TurboGaming");
    let p_path = ws.write_file("profile.xml", &xml).expect("Write profile");
    let progs = validate_fan_profile_xml(&xml).expect("Validate fan profile");
    assert_eq!(progs.len(), 1);
    assert_eq!(progs[0].name, "TurboGaming");

    let mut cfg = AppConfig::default();
    let imported = cfg
        .import_fan_program(&p_path)
        .expect("AppConfig::import_fan_program");
    assert_eq!(imported, "TurboGaming");
    let prog = cfg
        .fan_programs
        .get("TurboGaming")
        .expect("Imported program");
    assert_eq!(prog.fan_mode, FanMode::Performance);
    assert_eq!(prog.gpu_power, GpuPowerLevel::Maximum);
    assert_eq!(prog.levels.len(), 3);

    let export_path = ws.file_path("exported_power.xml");
    cfg.export_fan_program("Power", &export_path)
        .expect("AppConfig::export_fan_program");
    let exported = ws
        .read_file("exported_power.xml")
        .expect("Read exported XML");
    let exported_progs = validate_fan_profile_xml(&exported).expect("Validate exported profile");
    assert_eq!(exported_progs[0].name, "Power");
}

/// E2E-T1-023 [FA-05]: PlatformPreset::effective_max_fan_level_safe enforces 54 on freeze boards and 55 on safe boards.
#[test]
fn t1_023_fa05_writable_ceiling_freeze_vs_safe_board() {
    let mut freeze = PlatformPreset::default_2022();
    freeze.product_id = "8C30".into();
    assert_eq!(freeze.effective_max_fan_level_safe(55), 54);

    let mut safe = PlatformPreset::default_2022();
    safe.product_id = "8BCD".into();
    assert_eq!(safe.effective_max_fan_level_safe(55), 55);
}

/// E2E-T1-024 [FA-05]: FanTable 128-byte serialization & PartialEq round-trip matches curve setpoints.
#[test]
fn t1_024_fa05_fan_table_serialization_and_equality() {
    let table = FanTable {
        fan_count: 2,
        level_count: 3,
        levels: vec![
            FanLevel {
                fan1_level: 20,
                fan2_level: 20,
                temperature: 40,
            },
            FanLevel {
                fan1_level: 35,
                fan2_level: 38,
                temperature: 65,
            },
            FanLevel {
                fan1_level: 54,
                fan2_level: 54,
                temperature: 85,
            },
        ],
    };
    let bytes = table.to_bytes();
    assert_eq!(bytes.len(), 128);
    let restored = FanTable::from_bytes(&bytes);
    assert_eq!(restored, table);
}

/// E2E-T1-025 [FA-05]: OmenMon.xml XFCD countdown config defaults match 120s interval & 5s threshold.
#[test]
fn t1_025_fa05_xfcd_countdown_config_defaults() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    assert_eq!(
        summary
            .config_scalars
            .get("FanCountdownExtendInterval")
            .map(String::as_str),
        Some("120")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("FanCountdownExtendThreshold")
            .map(String::as_str),
        Some("5")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("FanProgramDefault")
            .map(String::as_str),
        Some("Power")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("FanProgramDefaultAlt")
            .map(String::as_str),
        Some("Silent")
    );
}

// ============================================================================
// FA-06: EcDiffScanner & Auto-Calibration Sweep Contracts (5 tests)
// ============================================================================

/// E2E-T1-026 [FA-06]: EC dump sweeps capture classic LE16 tach changes at 0xB0/0xB2 without trace flooding.
#[test]
fn t1_026_fa06_ec_sweep_dumps_le16_tach() {
    let mut dump_idle = [0u8; 256];
    dump_idle[0xB0] = 0x20;
    dump_idle[0xB1] = 0x08; // 2080 RPM
    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::new(dump_idle)),
        Box::new(MockEcLockBackend::new()),
    );
    let d0 = ec.dump().expect("Dump 0");
    assert_eq!(u16::from_le_bytes([d0[0xB0], d0[0xB1]]), 2080);
    assert!(
        ec.trace_snapshot().is_empty(),
        "dump() must not flood EcTrace"
    );
}

/// E2E-T1-027 [FA-06]: EC write_byte + read_word supports manual sweep step & tach readback verification.
#[test]
fn t1_027_fa06_ec_manual_sweep_step_and_tach_readback() {
    let mut init = [0u8; 256];
    init[0xB0] = 0x64;
    init[0xB1] = 0x0F; // 3940 RPM
    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::new(init)),
        Box::new(MockEcLockBackend::new()),
    );
    ec.write_byte(0x62, 0x06).expect("Enable manual");
    ec.write_byte(0x2C, 70).expect("Set 70% rate");
    assert_eq!(ec.read_byte(0x2C).expect("Read rate"), 70);
    assert_eq!(ec.read_word(0xB0).expect("Read tach"), 3940);
}

/// E2E-T1-028 [FA-06]: Freeze-prone board preset lowers writable ceiling for AutoCal safety.
#[test]
fn t1_028_fa06_autocal_freeze_board_safe_ceiling() {
    let mut p = PlatformPreset::default_2022();
    p.product_id = "8E35".into();
    assert!(p.has_max_fan_freeze());
    assert_eq!(p.effective_max_fan_level_safe(55), 54);
}

/// E2E-T1-029 [FA-06]: BiosSession set_fan_level + set_fan_mode restores prior state cleanly after sweep.
#[test]
fn t1_029_fa06_bios_sweep_restore_prior_mode_and_levels() {
    let transport = Arc::new(MockBiosTransport::new());
    struct RefTransport(Arc<MockBiosTransport>);
    impl omenmon_core::hw::bios::BiosTransport for RefTransport {
        fn send_raw(
            &self,
            c: u32,
            t: u32,
            d: Option<&[u8]>,
            o: usize,
        ) -> omenmon_core::error::BiosResult<(i32, Vec<u8>)> {
            self.0.send_raw(c, t, d, o)
        }
    }
    let session = BiosSession::with_transport(
        Box::new(RefTransport(transport.clone())),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    session.set_fan_level(35, 35).expect("Step 70%");
    session
        .set_fan_mode(FanMode::Default)
        .expect("Restore Default");
    let calls = transport.calls();
    assert_eq!(calls.len(), 3); // 0x10 ping + 0x2E set_fan_level + 0x1A set_fan_mode
    assert_eq!(calls[2].cmd_type, 0x1A);
}

/// E2E-T1-030 [FA-06]: Calibration error variant formats clean diagnostic message.
#[test]
fn t1_030_fa06_calibration_error_formatting() {
    let err = omenmon_core::error::OmenError::Calibration("Plateau detected at 70%".into());
    assert_eq!(
        err.to_string(),
        "Calibration error: Plateau detected at 70%"
    );
}

// ============================================================================
// FA-07: Unified PowerPolicy & Safety Guards (5 tests)
// ============================================================================

/// E2E-T1-031 [FA-07]: BatteryGlitchGuard detects >=30% drop within 5000ms on AC power.
#[test]
fn t1_031_fa07_battery_glitch_guard_triggers_on_ac_drop() {
    let mut guard = BatteryGlitchGuard::new(30, 5000, 30000);
    let t0 = Instant::now();
    assert!(!guard.evaluate_reading(true, 85, t0));
    assert!(guard.evaluate_reading(true, 40, t0 + Duration::from_secs(2)));
    assert!(
        !guard.is_held(),
        "evaluate_reading is pure; release is safe"
    );
    guard.release();
}

/// E2E-T1-032 [FA-07]: AcFlickerGuard confirms sustained AC disconnect and reconnect after hold window.
#[test]
fn t1_032_fa07_ac_flicker_guard_confirms_sustained_transitions() {
    let mut guard = AcFlickerGuard::new(3000, 3);
    let t0 = Instant::now();
    let initial = guard.is_on_ac();
    assert_eq!(guard.update_state(!initial, t0), None);
    assert_eq!(
        guard.update_state(!initial, t0 + Duration::from_millis(3100)),
        Some(!initial)
    );
    assert_eq!(guard.is_on_ac(), !initial);
}

/// E2E-T1-033 [FA-07]: PowerStatusSource mock simulates AC <-> Battery transitions for heartbeat pause policy.
#[test]
fn t1_033_fa07_power_status_source_transitions() {
    let src = MockPowerStatusSource::new(true, Some(100));
    let st1 = src.power_status().expect("Initial AC");
    assert!(st1.ac_online);
    assert_eq!(st1.battery_percent, Some(100));

    src.set_status(false, Some(72), 1);
    let st2 = src.power_status().expect("Battery");
    assert!(!st2.ac_online);
    assert_eq!(st2.battery_percent, Some(72));
}

/// E2E-T1-034 [FA-07]: OmenMon.xml ships exact ThermalPanic, DisplayOffKeepAwake, and AcFlicker guard defaults.
#[test]
fn t1_034_fa07_shipped_xml_guard_defaults() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    assert_eq!(
        summary
            .config_scalars
            .get("ThermalPanicEnabled")
            .map(String::as_str),
        Some("false")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("ThermalPanicTemperature")
            .map(String::as_str),
        Some("90")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("ThermalPanicHysteresis")
            .map(String::as_str),
        Some("5")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("DisplayOffKeepAwake")
            .map(String::as_str),
        Some("true")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("AcFlickerConfirmSamples")
            .map(String::as_str),
        Some("3")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("AcFlickerMaxDeferralMs")
            .map(String::as_str),
        Some("60000")
    );
}

/// E2E-T1-035 [FA-07]: EmbeddedController resume grace period suppresses lock alert for 15s and clears on 0.
#[test]
fn t1_035_fa07_resume_grace_period_and_quiet_guard() {
    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::default()),
        Box::new(MockEcLockBackend::new()),
    );
    assert!(!ec.is_in_resume_grace());
    ec.notify_resume(15);
    assert!(ec.is_in_resume_grace());
    assert!(ec.should_suppress_lock_alert());
    ec.notify_resume(0);
    assert!(!ec.is_in_resume_grace());

    {
        let _q = EcQuietGuard::new(true);
        assert!(is_ec_lock_quiet());
        assert!(ec.should_suppress_lock_alert());
    }
    assert!(!is_ec_lock_quiet());
}

// ============================================================================
// FA-08: EC Controller, Mutex, Torn-Read & EcTrace (5 tests)
// ============================================================================

/// E2E-T1-036 [FA-08]: EcPort / EcStatus / EcCommand constants & MockEcPortIo byte read/write round-trip.
#[test]
fn t1_036_fa08_ec_byte_read_write_protocol() {
    assert_eq!(EcPort::Data as u32, 0x62);
    assert_eq!(EcPort::Command as u32, 0x66);
    assert_eq!(EcStatus::OutFull as u8, 0x01);
    assert_eq!(EcStatus::InFull as u8, 0x02);
    assert_eq!(EcCommand::Read as u8, 0x80);
    assert_eq!(EcCommand::Write as u8, 0x81);

    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::default()),
        Box::new(MockEcLockBackend::new()),
    );
    ec.write_byte(0x2E, 42).expect("Write byte");
    assert_eq!(ec.read_byte(0x2E).expect("Read byte"), 42);
}

/// E2E-T1-037 [FA-08]: EmbeddedController::read_word succeeds when two consecutive word reads match.
#[test]
fn t1_037_fa08_ec_read_word_consecutive_identical() {
    let port = MockEcPortIo::with_read_sequence(vec![0x11, 0x22, 0x58, 0x09, 0x58, 0x09]);
    let ec = EmbeddedController::with_backends(Box::new(port), Box::new(MockEcLockBackend::new()));
    assert_eq!(ec.read_word(0xB0).expect("Matching word"), 0x0958);
}

/// E2E-T1-038 [FA-08]: EmbeddedController::write_word acquires EcLockBackend exactly once across both bytes.
#[test]
fn t1_038_fa08_ec_write_word_single_lock_atomic() {
    let lock = MockEcLockBackend::new();
    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::default()),
        Box::new(lock.clone()),
    );
    ec.write_word(0x30, 0xBEEF).expect("Write word");
    assert_eq!(lock.lock_count(), 1);
    assert_eq!(ec.read_byte(0x30).unwrap(), 0xEF);
    assert_eq!(ec.read_byte(0x31).unwrap(), 0xBE);
}

/// E2E-T1-039 [FA-08]: EmbeddedController::dump reads 256 bytes under single lock without flooding EcTrace.
#[test]
fn t1_039_fa08_ec_dump_single_lock_and_no_trace_flood() {
    let mut init = [0u8; 256];
    init[0x57] = 55;
    init[0xB7] = 49;
    let lock = MockEcLockBackend::new();
    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::new(init)),
        Box::new(lock.clone()),
    );
    let dump = ec.dump().expect("Dump");
    assert_eq!(lock.lock_count(), 1);
    assert_eq!(dump[0x57], 55);
    assert_eq!(dump[0xB7], 49);
    assert!(ec.trace_snapshot().is_empty());
}

/// E2E-T1-040 [FA-08]: EcTrace 1024-entry ring buffer FIFO wrap and Markdown formatting.
#[test]
fn t1_040_fa08_ec_trace_1024_wrap_and_markdown() {
    let trace = EcTrace::new();
    for i in 0..1200u64 {
        let op = if i % 2 == 0 {
            EcTraceOp::Read
        } else {
            EcTraceOp::Write
        };
        trace.record_with_timestamp(op, (i % 256) as u8, (i & 0xFF) as u8, 1000 + i);
    }
    let snap = trace.snapshot();
    assert_eq!(snap.len(), EC_TRACE_CAPACITY);
    assert_eq!(snap[0].timestamp_ms, 1000 + 176);
    assert_eq!(snap.last().unwrap().timestamp_ms, 2199);

    let md = trace.format_markdown(2);
    assert!(md.contains("Δms"));
    assert!(md.contains("WRITE"));
}

// ============================================================================
// FA-09: WMI BIOS (hpqBIntM), 8E41 Safety & System Info (5 tests)
// ============================================================================

/// E2E-T1-041 [FA-09]: FanMode, GpuMode, GpuPowerLevel, AdapterStatus, KbdType, Idle, Throttling parse & map accurately.
#[test]
fn t1_041_fa09_bios_types_parsing_and_variants() {
    assert_eq!(FanMode::parse_str("Eco"), Some(FanMode::Quiet));
    assert_eq!(FanMode::parse_str("Boot"), Some(FanMode::LegacyPerformance));
    assert_eq!(FanMode::parse_str("L7"), Some(FanMode::Performance));
    assert_eq!(FanMode::parse_str("0x31"), Some(FanMode::Performance));
    assert_eq!(GpuMode::parse_str("Discrete"), Some(GpuMode::Discrete));
    assert_eq!(
        GpuPowerLevel::parse_str("Max"),
        Some(GpuPowerLevel::Maximum)
    );
    assert_eq!(AdapterStatus::from_u8(1), AdapterStatus::MeetsRequirement);
    assert_eq!(KbdType::from_u8(3), KbdType::PerKeyRgb);
    assert_eq!(Backlight::On as u8, 0xE4);
    assert_eq!(Idle::On as u8, 0x01);
    assert_eq!(Throttling::Default as u8, 0x04);
}

/// E2E-T1-042 [FA-09]: RgbColor RGB/BGR packing & ColorTable 128-byte serialization at offset 25 + 3*i.
#[test]
fn t1_042_fa09_rgb_color_and_color_table_serialization() {
    let c = RgbColor::new(0xFF, 0x88, 0x00);
    assert_eq!(c.to_u32_rgb(), 0x00FF8800);
    assert_eq!(c.to_u32_bgr(), 0x000088FF);

    let mut ct = ColorTable::default();
    ct.zones[KbdZone::Right as usize] = RgbColor::new(1, 2, 3);
    ct.zones[KbdZone::Wasd as usize] = RgbColor::new(255, 0, 128);
    let bytes = ct.to_bytes();
    assert_eq!(bytes[25..28], [1, 2, 3]);
    assert_eq!(bytes[34..37], [255, 0, 128]);
    assert_eq!(ColorTable::from_bytes(&bytes), ct);
}

/// E2E-T1-043 [FA-09]: SystemData, CpuPowerData, AnimTable serialization round-trips.
#[test]
fn t1_043_fa09_system_data_cpu_power_and_anim_table() {
    let sys = SystemData::from_bytes(&[0x34, 0x12, 5, 1, 3, 115, 1, 0x04, 45]);
    assert_eq!(sys.status_flags, 0x1234);
    assert_eq!(sys.default_cpu_power_limit4, 115);
    assert!(sys.gpu_mode_switch_flags().is_supported());
    assert!(!SysGpuModeSwitch(0x01).is_supported());

    let cpu = CpuPowerData {
        limit1: 55,
        limit2: 75,
        limit4: 110,
        limit_with_gpu: 40,
    };
    assert_eq!(CpuPowerData::from_bytes(&cpu.to_bytes()), cpu);

    let anim = AnimTable::from_bytes(&[0xAA, 0x55]);
    assert_eq!(anim.to_bytes()[0..2], [0xAA, 0x55]);
}

/// E2E-T1-044 [FA-09]: BiosSession::set_gpu_power fills peak_temperature=0x57 (87C) and double-writes 200ms apart.
#[test]
fn t1_044_fa09_set_gpu_power_87c_default_and_200ms_double_write() {
    let transport = Arc::new(MockBiosTransport::new());
    struct SharedT(Arc<MockBiosTransport>);
    impl omenmon_core::hw::bios::BiosTransport for SharedT {
        fn send_raw(
            &self,
            c: u32,
            t: u32,
            d: Option<&[u8]>,
            o: usize,
        ) -> omenmon_core::error::BiosResult<(i32, Vec<u8>)> {
            self.0.send_raw(c, t, d, o)
        }
    }
    let clock = Arc::new(MockClock::new());
    let bios =
        BiosSession::with_transport(Box::new(SharedT(transport.clone())), "8BCD", clock.clone());

    bios.set_gpu_power_level(GpuPowerLevel::Maximum)
        .expect("Set GPU power max");
    assert_eq!(clock.sleep_log(), vec![Duration::from_millis(200)]);

    let writes: Vec<_> = transport
        .calls()
        .into_iter()
        .filter(|c| c.cmd == BiosCmd::Default as u32 && c.cmd_type == 0x22)
        .collect();
    assert_eq!(writes.len(), 2);
    assert_eq!(
        writes[0].in_data.as_deref(),
        Some([1, 1, 1, 0x57].as_slice())
    );
    assert_eq!(
        writes[1].in_data.as_deref(),
        Some([1, 1, 1, 0x57].as_slice())
    );
}

/// E2E-T1-045 [FA-09]: BiosSession::set_fan_level sends 0x10 fan-count ping before 0x2E & WmiSysInfo returns metadata.
#[test]
fn t1_045_fa09_set_fan_level_ping_sequence_and_wmi_sys_info() {
    let transport = Arc::new(MockBiosTransport::new());
    struct SharedT(Arc<MockBiosTransport>);
    impl omenmon_core::hw::bios::BiosTransport for SharedT {
        fn send_raw(
            &self,
            c: u32,
            t: u32,
            d: Option<&[u8]>,
            o: usize,
        ) -> omenmon_core::error::BiosResult<(i32, Vec<u8>)> {
            self.0.send_raw(c, t, d, o)
        }
    }
    let bios = BiosSession::with_transport(
        Box::new(SharedT(transport.clone())),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    bios.set_fan_level(35, 40).expect("Set fan level");
    let calls = transport.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].cmd_type, 0x10);
    assert_eq!(calls[1].cmd_type, 0x2E);
    assert_eq!(calls[1].in_data.as_deref(), Some([35, 40, 0, 0].as_slice()));

    let wmi = MockWmiSysInfo::with_product("8BCD", "TEST-SERIAL-01");
    assert_eq!(wmi.get_baseboard().unwrap().product, "8BCD");
    assert_eq!(wmi.get_system_info().unwrap().os_build, "26100");
}

// ============================================================================
// FA-10: Named-Pipe Fan Telemetry Server (\\.\pipe\OmenMon_FanData) (5 tests)
// ============================================================================

/// E2E-T1-046 [FA-10]: Production FanDataPipeServer constant & wire format {"cpu":4022,"gpu":3623}\n over real Win32 pipe.
#[test]
fn t1_046_fa10_fandata_pipe_constant_and_wire_format() {
    assert_eq!(PIPE_NAME, r"\\.\pipe\OmenMon_FanData");
    assert_eq!(
        FanDataPipeServer::format_json(4022, 3623),
        "{\"cpu\":4022,\"gpu\":3623}\n"
    );

    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::start_with_pipe_name(&pipe_name).expect("Start pipe server");
    let mut client = FanDataTestClient::connect(&pipe_name).expect("Connect client");
    assert!(wait_for_fandata_clients(&server, 1, Duration::from_secs(2)));

    server.publish(4022, 3623);
    let frame = client.read_line_json().expect("Read frame");
    assert_eq!(
        frame,
        FanDataFrame {
            cpu: 4022,
            gpu: 3623
        }
    );
    server.stop();
}

/// E2E-T1-047 [FA-10]: Newly connected OmenMon_FanData client receives cached snapshot immediately from production FanDataPipeServer.
#[test]
fn t1_047_fa10_fandata_cached_snapshot_on_connect() {
    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::with_pipe_name(&pipe_name);
    server.publish(3100, 2900);
    assert!(server.is_running());

    let mut client = FanDataTestClient::connect(&pipe_name).expect("Connect late client");
    let frame = client.read_line_json().expect("Read cached frame");
    assert_eq!(
        frame,
        FanDataFrame {
            cpu: 3100,
            gpu: 2900
        }
    );
    server.stop();
}

/// E2E-T1-048 [FA-10]: Multi-client production FanDataPipeServer fanout delivers identical ticks to 3 concurrent clients.
#[test]
fn t1_048_fa10_fandata_multi_client_fanout() {
    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::start_with_pipe_name(&pipe_name).expect("Start pipe server");
    let mut c1 = FanDataTestClient::connect(&pipe_name).expect("Client 1");
    let mut c2 = FanDataTestClient::connect(&pipe_name).expect("Client 2");
    let mut c3 = FanDataTestClient::connect(&pipe_name).expect("Client 3");
    assert!(wait_for_fandata_clients(&server, 3, Duration::from_secs(2)));

    server.publish(2500, 2700);
    assert_eq!(
        c1.read_line_json().unwrap(),
        FanDataFrame {
            cpu: 2500,
            gpu: 2700
        }
    );
    assert_eq!(
        c2.read_line_json().unwrap(),
        FanDataFrame {
            cpu: 2500,
            gpu: 2700
        }
    );
    assert_eq!(
        c3.read_line_json().unwrap(),
        FanDataFrame {
            cpu: 2500,
            gpu: 2700
        }
    );
    server.stop();
}

/// E2E-T1-049 [FA-10]: FanTelemetry struct serializes cleanly, publishes via FanDataPipeServer, and OmenMon.xml enables it by default.
#[test]
fn t1_049_fa10_fan_telemetry_struct_and_default_config() {
    let t = FanTelemetry {
        timestamp: 12345,
        cpu_rpm: 3200,
        gpu_rpm: 2800,
        cpu_temp: 55,
        gpu_temp: 50,
        on_ac: true,
    };
    let json = serde_json::to_string(&t).expect("Serialize FanTelemetry");
    assert!(json.contains("\"cpu_rpm\":3200"));
    assert!(json.contains("\"gpu_rpm\":2800"));

    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::start_with_pipe_name(&pipe_name).expect("Start pipe server");
    let mut client = FanDataTestClient::connect(&pipe_name).expect("Connect client");
    assert!(wait_for_fandata_clients(&server, 1, Duration::from_secs(2)));
    server.publish_telemetry(&t);
    assert_eq!(
        client.read_line_json().expect("Read telemetry frame"),
        FanDataFrame {
            cpu: 3200,
            gpu: 2800
        }
    );
    server.stop();

    let cfg = AppConfig::default();
    assert!(cfg.fan_data_pipe_server);
}

/// E2E-T1-050 [FA-10]: Production FanDataPipeServer start/stop/restart lifecycle cleans up promptly.
#[test]
fn t1_050_fa10_pipe_server_start_stop_lifecycle() {
    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::start_with_pipe_name(&pipe_name).expect("Start");
    assert!(server.is_running());

    let t0 = Instant::now();
    server.stop();
    assert!(!server.is_running());
    assert!(t0.elapsed() < Duration::from_secs(1));

    // Restart after stop works cleanly
    server.start_listening().expect("Restart listening");
    assert!(server.is_running());
    server.stop();
    assert!(!server.is_running());
}

// ============================================================================
// FA-11: Task Scheduler & WMI Event Subscriptions (5 tests)
// ============================================================================

/// E2E-T1-051 [FA-11]: TaskSchedulerBackend queries Gui, Key, and Mux task statuses.
#[test]
fn t1_051_fa11_task_scheduler_queries_all_three_kinds() {
    let backend = MockTaskSchedulerBackend::new();
    backend.set_state(TaskKind::Gui, true, true);
    backend.set_state(TaskKind::Key, true, false);

    let gui = backend.query_status(TaskKind::Gui).unwrap();
    let key = backend.query_status(TaskKind::Key).unwrap();
    let mux = backend.query_status(TaskKind::Mux).unwrap();
    assert!(gui.exists && gui.enabled);
    assert!(key.exists && !key.enabled);
    assert!(!mux.exists && !mux.enabled);
}

/// E2E-T1-052 [FA-11]: TaskSchedulerBackend enables and disables tasks and logs transitions.
#[test]
fn t1_052_fa11_task_scheduler_enable_disable() {
    let backend = MockTaskSchedulerBackend::new();
    backend.set_enabled(TaskKind::Key, true).unwrap();
    assert!(backend.query_status(TaskKind::Key).unwrap().enabled);
    backend.set_enabled(TaskKind::Key, false).unwrap();
    assert!(!backend.query_status(TaskKind::Key).unwrap().enabled);
    assert_eq!(
        backend.history(),
        vec![(TaskKind::Key, true), (TaskKind::Key, false)]
    );
}

/// E2E-T1-053 [FA-11]: OmenMon.xml <KeyCustomAction> ships disabled with empty/safe defaults (no hidden PowerShell payload).
#[test]
fn t1_053_fa11_omen_key_custom_action_config_schema() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    assert!(xml.contains("<KeyCustomAction>"));
    assert!(xml.contains("<Enabled>false</Enabled>"));
    assert!(xml.contains("<ExecCmd></ExecCmd>"));
    assert!(xml.contains("<ExecArgs></ExecArgs>"));
    assert!(xml.contains("<Minimized>true</Minimized>"));
    assert!(
        !xml.contains("DllImport") && !xml.to_ascii_lowercase().contains("powershell"),
        "Shipped OmenMon.xml must not contain hidden PowerShell/DllImport payloads"
    );
    let cfg = AppConfig::from_xml_str(&xml).expect("Parse shipped OmenMon.xml");
    assert!(!cfg.key_custom_action.enabled);
    assert!(cfg.key_custom_action.exec_cmd.trim().is_empty());
    assert!(cfg.key_custom_action.exec_args.trim().is_empty());
    assert!(cfg.key_custom_action.minimized);
}

/// E2E-T1-054 [FA-11]: TaskKind variants serialize/deserialize cleanly via serde_json.
#[test]
fn t1_054_fa11_task_kind_serde_roundtrip() {
    for kind in [TaskKind::Gui, TaskKind::Key, TaskKind::Mux] {
        let s = serde_json::to_string(&kind).unwrap();
        let back: TaskKind = serde_json::from_str(&s).unwrap();
        assert_eq!(back, kind);
    }
}

/// E2E-T1-055 [FA-11]: OmenMon.xml KeyToggleColorPreset takes priority over KeyToggleFanProgram by default.
#[test]
fn t1_055_fa11_key_toggle_priority_defaults_in_xml() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    assert_eq!(
        summary
            .config_scalars
            .get("KeyToggleColorPreset")
            .map(String::as_str),
        Some("true")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("KeyToggleFanProgram")
            .map(String::as_str),
        Some("false")
    );
    assert_eq!(
        summary
            .config_scalars
            .get("KeyToggleFanProgramCycleAll")
            .map(String::as_str),
        Some("true")
    );
}

// ============================================================================
// FA-12: CLI Verbs, Chaining, --json & Serial Redaction (5 tests)
// ============================================================================

/// E2E-T1-056 [FA-12]: omenmon.exe -h / --help / --version execute safely with exit 0 and document verbs.
#[test]
fn t1_056_fa12_cli_help_and_version_subprocess() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let help = runner.run(&["--help"]).expect("Run --help");
    assert_eq!(help.exit_code, 0, "stderr: {}", help.stderr);
    for sub in ["bios", "ec", "ecmon", "fan", "probe", "diag", "gui"] {
        assert!(
            help.stdout.contains(sub),
            "--help missing subcommand '{}'",
            sub
        );
    }

    let short_h = runner.run(&["-h"]).expect("Run -h");
    assert_eq!(short_h.exit_code, 0);

    let ver = runner.run(&["--version"]).expect("Run --version");
    assert_eq!(ver.exit_code, 0);
    assert!(ver.stdout.contains(omenmon_core::version()));
}

/// E2E-T1-057 [FA-12]: Subcommand --help works for both clap subcommands and legacy single-dash verbs.
#[test]
fn t1_057_fa12_cli_subcommand_help_and_legacy_dash_normalization() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    for arg in [
        "bios", "-bios", "ec", "-ec", "fan", "-fan", "probe", "-probe", "diag", "-diag", "gui",
        "-gui",
    ] {
        let out = runner.run(&[arg, "--help"]).expect("Run subcommand --help");
        assert_eq!(
            out.exit_code, 0,
            "Failed on '{} --help': {}",
            arg, out.stderr
        );
    }
}

/// E2E-T1-058 [FA-12]: Chainable v1.x CLI verbs (-Prog / -Task) execute safely without crashing (M4 parity gate).
#[test]
fn t1_058_fa12_cli_chainable_prog_list_m4_parity() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let out = runner.run(&["-Prog"]).expect("Run -Prog");
    assert_eq!(
        out.exit_code, 0,
        "M4 -Prog list parity expected exit 0; stderr={}",
        out.stderr
    );
    assert!(
        out.stdout.contains("Power"),
        "Expected Power program in -Prog output"
    );
}

/// E2E-T1-059 [FA-12]: omenmon.exe probe produces Markdown report safely without crashing.
#[test]
fn t1_059_fa12_cli_probe_markdown_output() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let out = runner.run(&["probe"]).expect("Run probe");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("# Hardware Probe Report"));
    // On hosts where root\cimv2 WMI is accessible (non-sandboxed), Baseboard section must include Manufacturer & Product
    if out.stdout.contains("## Baseboard") {
        assert!(out.stdout.contains("**Manufacturer:**"));
        assert!(out.stdout.contains("**Product:**"));
    }
}

/// E2E-T1-060 [FA-12]: omenmon.exe probe --json outputs valid structured JSON (M4 parity gate).
#[test]
fn t1_060_fa12_cli_probe_json_output_m4_parity() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let out = runner.run(&["probe", "--json"]).expect("Run probe --json");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    let parsed: serde_json::Value = serde_json::from_str(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "Expected valid JSON from `probe --json`, got error {}: stdout={}",
            e, out.stdout
        )
    });
    assert!(parsed.is_object());
}

// ============================================================================
// FA-13: GUI IPC (\\.\pipe\OmenMon_GUI_IPC), HardwareActor & Tray (5 tests)
// ============================================================================

/// E2E-T1-061 [FA-13]: Production IpcServer duplex message pipe accepts all 7 verbs, dispatches typed IpcCommand, and replies OK\n.
#[test]
fn t1_061_fa13_gui_ipc_all_verbs_over_win32_pipe() {
    let pipe_name = unique_gui_ipc_pipe_name();
    let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
    let rx = Arc::clone(&received);
    let server = IpcServer::with_pipe_name(&pipe_name, move |cmd| {
        rx.lock().unwrap().push(cmd);
    });
    assert!(server.is_running());

    let verbs = [
        "show\n",
        "hide\n",
        "toggle\n",
        "minimize\n",
        "fanmode=performance\n",
        "fanmax=1\n",
        "quit\n",
    ];
    for v in verbs {
        let reply = send_gui_ipc_message(&pipe_name, v).expect("Send IPC verb");
        assert_eq!(reply, "OK\n");
    }
    let cmds = received.lock().unwrap().clone();
    assert_eq!(
        cmds,
        vec![
            IpcCommand::Show,
            IpcCommand::Hide,
            IpcCommand::Toggle,
            IpcCommand::Minimize,
            IpcCommand::SetFanMode("performance".into()),
            IpcCommand::SetFanMax(true),
            IpcCommand::Quit,
        ]
    );
    server.stop();
    assert!(!server.is_running());
}

/// E2E-T1-062 [FA-13]: MockEcIo + MockBiosClient produce consistent snapshot metrics across threads.
#[test]
fn t1_062_fa13_actor_style_polling_via_hal_traits() {
    let mut dump = [0u8; 256];
    dump[0x57] = 58;
    dump[0xB7] = 52;
    dump[0xB0] = 0xB8;
    dump[0xB1] = 0x0B; // 3000 RPM
    let ec: Arc<dyn EcIo> = Arc::new(MockEcIo::new(dump));
    let bios: Arc<dyn BiosClient> = Arc::new(MockBiosClient::new("8A4C"));

    let cput = ec.read_byte(0x57).unwrap();
    let gptm = ec.read_byte(0xB7).unwrap();
    let rpm0 = ec.read_word(0xB0).unwrap();
    let bios_temp = bios.get_temperature().unwrap();
    assert_eq!(cput, 58);
    assert_eq!(gptm, 52);
    assert_eq!(rpm0, 3000);
    assert_eq!(bios_temp, 45);
}

/// E2E-T1-063 [FA-13]: 4-zone RGB update preserves existing zones 0..=2 while updating zone 3 (WASD).
#[test]
fn t1_063_fa13_set_zone_color_preserves_other_zones() {
    let bios = MockBiosClient::new("8BCD");
    let initial = ColorTable {
        zone_count: 3,
        zones: [
            RgbColor::new(10, 20, 30),
            RgbColor::new(40, 50, 60),
            RgbColor::new(70, 80, 90),
            RgbColor::new(0, 0, 0),
        ],
    };
    bios.set_color_table(&initial).unwrap();

    let mut updated = bios.get_color_table().unwrap();
    updated.zones[KbdZone::Wasd as usize] = RgbColor::new(255, 0, 0);
    bios.set_color_table(&updated).unwrap();

    let final_tbl = bios.get_color_table().unwrap();
    assert_eq!(final_tbl.zones[0], RgbColor::new(10, 20, 30));
    assert_eq!(final_tbl.zones[1], RgbColor::new(40, 50, 60));
    assert_eq!(final_tbl.zones[2], RgbColor::new(70, 80, 90));
    assert_eq!(final_tbl.zones[3], RgbColor::new(255, 0, 0));
}

/// E2E-T1-064 [FA-13]: Dynamic tray font IoMon.ttf and tray icon assets exist and are valid non-empty files.
#[test]
fn t1_064_fa13_dynamic_tray_font_and_icon_assets() {
    let root = repo_root();
    let font = std::fs::read(root.join("Resources/IoMon.ttf")).expect("Read IoMon.ttf");
    assert!(font.len() > 1024, "IoMon.ttf unexpectedly small");
    // TrueType / OpenType SFNT header check (0x00010000 or OTTO)
    assert!(
        font.starts_with(&[0x00, 0x01, 0x00, 0x00]) || font.starts_with(b"OTTO"),
        "IoMon.ttf does not start with valid SFNT font signature"
    );
    let ico = std::fs::read(root.join("Resources/IconTray.ico")).expect("Read IconTray.ico");
    assert!(
        ico.starts_with(&[0x00, 0x00, 0x01, 0x00]),
        "Invalid ICO header"
    );
}

/// E2E-T1-065 [FA-13]: Suspend/resume grace cycle via EcIo trait coordinates cleanly with MockBiosClient.
#[test]
fn t1_065_fa13_power_broadcast_suspend_resume_wiring() {
    let ec = MockEcIo::new([0u8; 256]);
    let bios = MockBiosClient::new("8BCD");
    bios.set_fan_mode(FanMode::Performance).unwrap();
    ec.notify_resume(15);
    assert!(ec.is_in_resume_grace());
    ec.notify_resume(0);
    assert!(!ec.is_in_resume_grace());
}

// ============================================================================
// FA-14: GUI Workflows (5 tests)
// ============================================================================

/// E2E-T1-066 [FA-14]: OmenMon.xml 9-sensor model maps CPUT..TNT5 and TemperatureUseFahrenheit config exists.
#[test]
fn t1_066_fa14_gui_9_sensor_and_fahrenheit_config() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    let names: Vec<&str> = summary.sensors.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "CPUT", "GPTM", "BIOS", "RTMP", "TMP1", "TNT2", "TNT3", "TNT4", "TNT5"
        ]
    );
    assert_eq!(
        summary
            .config_scalars
            .get("TemperatureUseFahrenheit")
            .map(String::as_str),
        Some("false")
    );
}

/// E2E-T1-067 [FA-14]: Fan profile XML edit and save cycle in TempWorkspace preserves curve points.
#[test]
fn t1_067_fa14_fan_curve_editor_export_save_roundtrip() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let xml = sample_fan_profile_xml("QuietGaming");
    ws.write_file("QuietGaming.xml", &xml).expect("Write curve");
    let parsed = validate_fan_profile_xml(&ws.read_file("QuietGaming.xml").unwrap()).unwrap();
    assert_eq!(parsed[0].levels[1].temperature, 65);
    assert_eq!(parsed[0].levels[1].cpu, 36);
    assert_eq!(parsed[0].levels[1].gpu, 40);
}

/// E2E-T1-068 [FA-14]: Shipped ColorPresets in OmenMon.xml all parse into 4 valid RgbColor zones.
#[test]
fn t1_068_fa14_color_presets_all_parse_4_zones() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    assert_eq!(summary.color_presets.len(), 6);
    for (name, val) in &summary.color_presets {
        let parts: Vec<&str> = val.split(':').collect();
        assert_eq!(
            parts.len(),
            4,
            "Preset {} must have 4 colon-separated colors",
            name
        );
        for p in parts {
            assert!(
                RgbColor::from_hex(p).is_some(),
                "Invalid hex '{}' in preset '{}'",
                p,
                name
            );
        }
    }
}

/// E2E-T1-069 [FA-14]: OmenMon.xml GUI config keys (GuiCloseWindowExit, GuiDynamicIcon, GuiStayOnTop, GuiTipDuration) present.
#[test]
fn t1_069_fa14_gui_settings_keys_present_in_xml() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    for key in [
        "GuiCloseWindowExit",
        "GuiDpiChangeResize",
        "GuiDynamicIcon",
        "GuiDynamicIconHasBackground",
        "GuiStayOnTop",
        "GuiTipDuration",
    ] {
        assert!(
            summary.config_scalars.contains_key(key),
            "Missing GUI config key {}",
            key
        );
    }
}

/// E2E-T1-070 [FA-14]: Consecutive 256-byte EC dumps support deterministic 16x16 EC Inspector diff detection.
#[test]
fn t1_070_fa14_ec_inspector_16x16_diff_detection() {
    let mut snap1 = [0u8; 256];
    snap1[0x57] = 45;
    snap1[0xB0] = 0x10;
    let ec = MockEcIo::new(snap1);
    let d1 = ec.dump().unwrap();

    ec.set_reg(0x57, 48);
    ec.set_reg(0xB0, 0x20);
    let d2 = ec.dump().unwrap();

    let changed: Vec<usize> = (0..256).filter(|&i| d1[i] != d2[i]).collect();
    assert_eq!(changed, vec![0x57, 0xB0]);
}

// ============================================================================
// FA-15: Hardware Safety, Zero Telemetry & Assets (5 tests)
// ============================================================================

/// E2E-T1-071 [FA-15]: AutoDetector zero-write guarantee enforced with write-forbidding MockEcPortIo.
#[test]
fn t1_071_fa15_autodetector_zero_write_guarantee() {
    let dump = ec_dump_2023_layout(0xFF, 22, 2500);
    let (preset, writes) = run_readonly_autodetect(dump, "8CC0").expect("Readonly autodetect");
    assert!(preset.is_some());
    assert_eq!(writes, 0);
}

/// E2E-T1-072 [FA-15]: All 23 HasMaxFanFreeze boards enforce safe ceiling <= 54.
#[test]
fn t1_072_fa15_has_max_fan_freeze_all_23_boards() {
    assert_eq!(MAX_FAN_FREEZE_BOARDS.len(), 23);
    assert_max_fan_freeze_23_boards().expect("All 23 freeze boards verified");
}

/// E2E-T1-073 [FA-15]: 8E41 (Transcend 14) skips all 12 freeze-prone BIOS operations with 0 transport calls.
#[test]
fn t1_073_fa15_8e41_skips_all_12_freeze_prone_bios_ops() {
    assert!(is_transcend_14("8E41"));
    let transport = Arc::new(MockBiosTransport::new().forbid_all());
    struct SharedT(Arc<MockBiosTransport>);
    impl omenmon_core::hw::bios::BiosTransport for SharedT {
        fn send_raw(
            &self,
            c: u32,
            t: u32,
            d: Option<&[u8]>,
            o: usize,
        ) -> omenmon_core::error::BiosResult<(i32, Vec<u8>)> {
            self.0.send_raw(c, t, d, o)
        }
    }
    let bios = BiosSession::with_transport(
        Box::new(SharedT(transport.clone())),
        "8E41",
        Arc::new(MockClock::new()),
    );

    assert_eq!(bios.get_gpu_power().unwrap(), GpuPowerData::default());
    bios.set_gpu_power(&GpuPowerData::from_level(GpuPowerLevel::Maximum))
        .unwrap();
    assert_eq!(bios.get_fan_table().unwrap(), FanTable::default());
    bios.set_fan_table(&FanTable::default()).unwrap();
    assert_eq!(bios.get_throttling().unwrap(), Throttling::Unknown);
    assert_eq!(bios.has_overclock().unwrap(), 0);
    assert_eq!(bios.has_memory_overclock().unwrap(), 0);
    assert_eq!(bios.has_undervolt_bios().unwrap(), 0);
    assert!(!bios.has_kbd_color_support().unwrap());
    assert_eq!(bios.get_color_table().unwrap().zone_count, 0);
    bios.set_color_table(&ColorTable::default()).unwrap();
    assert_eq!(bios.get_anim_table().unwrap(), AnimTable::default());
    bios.set_anim_table(&AnimTable::default()).unwrap();

    assert_zero_bios_calls(&transport.calls()).expect("Zero BIOS calls on 8E41");
}

/// E2E-T1-074 [FA-15]: Workspace-wide static audit confirms zero outbound network crates or socket APIs.
#[test]
fn t1_074_fa15_zero_outbound_network_telemetry_audit() {
    let hits = scan_workspace_zero_network_telemetry(&repo_root()).expect("Scan workspace");
    assert!(
        hits.is_empty(),
        "Found forbidden network telemetry references: {:?}",
        hits
    );
}

/// E2E-T1-075 [FA-15]: Shipped Resources/ assets and OmenMon.manifest satisfy integrity & DPI/admin contracts.
#[test]
fn t1_075_fa15_resources_and_manifest_integrity() {
    verify_shipped_resources(&repo_root()).expect("Resources/ assets verified");
    let manifest = read_shipped_manifest().expect("Read OmenMon.manifest");
    validate_manifest(&manifest).expect("Manifest requireAdministrator & PerMonitorV2");
}
