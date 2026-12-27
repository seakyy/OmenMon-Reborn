use omenmon_core::config::AppConfig;
use omenmon_core::config::models::load_builtin_models;
use omenmon_core::error::EcError;
use omenmon_core::guards::battery::BatteryGlitchGuard;
use omenmon_core::guards::power::AcFlickerGuard;
use omenmon_core::hw::autocal::{AutoCalStore, FanOverride};
use omenmon_core::hw::bios::{BiosSession, BiosTransport};
use omenmon_core::hw::bios_types::{
    AnimTable, ColorTable, FanMode, FanTable, GpuPowerData, GpuPowerLevel, KbdZone, RgbColor,
    Throttling,
};
use omenmon_core::hw::ec::EmbeddedController;
use omenmon_core::hw::ec_mutex::{EcQuietGuard, is_ec_lock_quiet};
use omenmon_core::hw::platform::Platform;
use omenmon_core::hw::preset::RpmEncoding;
use omenmon_core::hw::traits::{PowerStatusSource, TaskKind, TaskSchedulerBackend, WmiSysInfo};
use omenmon_core::ipc::pipe::FanDataPipeServer;
use omenmon_e2e::fixtures::{
    TempWorkspace, ec_dump_2023_layout, read_shipped_omenmon_xml, sample_fan_profile_xml,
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
use omenmon_e2e::safety::{assert_zero_bios_calls, run_readonly_autodetect};
use omenmon_e2e::validators::{validate_fan_profile_xml, validate_omenmon_xml};
use omenmon_gui::ipc::{IpcCommand, IpcServer};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct SharedTransport(Arc<MockBiosTransport>);
impl BiosTransport for SharedTransport {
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

/// E2E-T3-001 [FA-01, FA-03, FA-04, FA-15]: Unknown board cold boot -> read-only AutoDetector -> persist OmenMon.xml -> reload from DB.
#[test]
fn t3_001_unknown_board_cold_boot_autodetect_persist_reload() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let xml_path = ws.file_path("OmenMon.xml");

    let dump = ec_dump_2023_layout(0xFF, 24, 2600);
    let (_, writes) = run_readonly_autodetect(dump, "8ZZZ").expect("Read-only autodetect");
    assert_eq!(writes, 0);

    let ec = Arc::new(EmbeddedController::with_backends(
        Box::new(MockEcPortIo::new(dump).forbid_writes()),
        Box::new(MockEcLockBackend::new()),
    ));
    let mut cfg = AppConfig::default();
    assert!(cfg.find_model("8ZZZ").is_none());

    let plat = Platform::from_config_and_interfaces("8ZZZ", &cfg, None, Some(ec.clone()), None);
    assert_eq!(plat.preset.fan_level_reg0, 0x11);
    assert_eq!(plat.get_fan_speeds(), (2600, 0));

    // Persist detected preset into side-by-side OmenMon.xml and reload on second boot
    let mut saved_preset = plat.preset.clone();
    saved_preset.product_id = "8ZZZ".into();
    cfg.upsert_model(saved_preset);
    cfg.save_to_path(&xml_path).expect("Save OmenMon.xml");

    let reloaded = AppConfig::load_from_paths(Some(&xml_path), None);
    let plat2 = Platform::from_config_and_interfaces("8ZZZ", &reloaded, None, None, None);
    assert_eq!(plat2.preset.fan_level_reg0, 0x11);
    assert_eq!(plat2.preset.product_id, "8ZZZ");
}

/// E2E-T3-002 [FA-02, FA-03, FA-06]: AutoCal sidecar write -> Platform session load -> live DirectMultiplier8 RPM decoding.
#[test]
fn t3_002_autocal_sidecar_platform_restart_rpm() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let ac_path = ws.file_path("OmenMon-AutoCal.xml");

    let mut store = AutoCalStore::new();
    store.cpu = Some(FanOverride::new(0xF1, RpmEncoding::DirectMultiplier8, 0));
    store.gpu = Some(FanOverride::new(0xF2, RpmEncoding::DirectMultiplier8, 0));
    store.save_to_path(&ac_path, "8ZZ8").expect("Save sidecar");

    let mut regs = [0u8; 256];
    regs[0xF1] = 32; // 3200 RPM
    regs[0xF2] = 35; // 3500 RPM
    let ec = Arc::new(MockEcIo::new(regs));
    let cfg = AppConfig::default();

    let plat = Platform::from_config_and_interfaces("8ZZ8", &cfg, None, Some(ec), Some(&ac_path));
    assert_eq!(plat.get_fan_speeds(), (3200, 3500));
}

/// E2E-T3-003 [FA-01, FA-05, FA-08, FA-09]: FanProgram full lifecycle (Performance + Manual + EC levels + XFCD extend + Restore).
#[test]
fn t3_003_fan_program_manual_xfcd_lifecycle() {
    let cfg = AppConfig {
        fan_level_use_ec: true,
        fan_level_need_manual: true,
        ..Default::default()
    };

    let power = cfg
        .fan_programs
        .get("Power")
        .expect("Power program")
        .clone();
    assert_eq!(power.fan_mode, FanMode::Performance);

    let mut regs = [0u8; 256];
    regs[0x57] = 72; // CPUT = 72C
    regs[0xB7] = 68; // GPTM = 68C
    regs[0x63] = 10; // XFCD < 20s threshold
    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8BCD"));

    let mut plat = Platform::from_config_and_interfaces(
        "8BCD",
        &cfg,
        Some(bios.clone()),
        Some(ec.clone()),
        None,
    );

    plat.set_fan_mode(power.fan_mode)
        .expect("Set Performance mode");
    assert_eq!(*bios.fan_mode.lock().unwrap(), FanMode::Performance);

    let cpu_temp = plat.get_cpu_temperature();
    let gpu_temp = plat.get_gpu_temperature();
    assert!(cpu_temp >= 72 && gpu_temp == 68);

    // Pick curve level for current temperature and apply via Platform (enables manual + writes EC levels)
    let target = power
        .levels
        .iter()
        .rev()
        .find(|l| l.temperature <= cpu_temp)
        .unwrap_or(&power.levels[0]);
    plat.set_fan_levels(target.cpu_level, target.gpu_level)
        .expect("Apply fan levels");
    assert!(plat.get_manual().unwrap());
    assert_eq!(ec.get_reg(plat.preset.fan_level_reg0), target.cpu_level);
    assert_eq!(ec.get_reg(plat.preset.fan_level_reg1), target.gpu_level);

    // Extend XFCD countdown when below threshold
    if plat.get_countdown().unwrap() < 20 {
        plat.set_countdown(cfg.fan_countdown_extend_interval as u8)
            .expect("Extend XFCD");
    }
    assert_eq!(plat.get_countdown().unwrap(), 120);

    // Terminate restores manual off & Default fan mode
    plat.set_manual(false).expect("Restore manual off");
    plat.set_fan_mode(FanMode::Default)
        .expect("Restore Default");
    assert!(!plat.get_manual().unwrap());
    assert_eq!(*bios.fan_mode.lock().unwrap(), FanMode::Default);
}

/// E2E-T3-004 [FA-05, FA-14]: Fan profile export -> edit -> import deduplication -> freeze-board ceiling clamp.
#[test]
fn t3_004_fan_profile_export_edit_import_ceiling_check() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let export_path = ws.file_path("Power.xml");

    let mut cfg = AppConfig::default();
    cfg.export_fan_program("Power", &export_path)
        .expect("Export Power");
    let exported_xml = ws.read_file("Power.xml").expect("Read exported");
    let parsed = validate_fan_profile_xml(&exported_xml).expect("Valid exported profile");
    assert_eq!(parsed[0].name, "Power");

    let edited_xml = sample_fan_profile_xml("Power");
    let imported_name = cfg
        .import_fan_program_from_str(&edited_xml)
        .expect("Import deduplicated");
    assert_eq!(imported_name, "Power (1)");

    let freeze_preset = cfg.get_preset_for_product("8C30");
    let ceiling = freeze_preset.effective_max_fan_level_safe(cfg.fan_level_max as u8);
    assert_eq!(ceiling, 54);
    for lvl in &cfg.fan_programs[&imported_name].levels {
        assert!(lvl.cpu_level <= ceiling && lvl.gpu_level <= ceiling);
    }
}

/// E2E-T3-005 [FA-07, FA-05, FA-09]: AC flicker suppression + genuine unplug + BatteryGlitchGuard coordination.
#[test]
fn t3_005_ac_flicker_and_battery_glitch_guard_pairwise() {
    let pwr = MockPowerStatusSource::new(true, Some(85));
    let mut ac_guard = AcFlickerGuard::new(10_000, 3);
    let mut batt_guard = BatteryGlitchGuard::new(30, 5_000, 30_000);
    let t0 = Instant::now();
    let initial_ac = ac_guard.is_on_ac();

    // Brief 2s AC flicker must be suppressed
    assert_eq!(ac_guard.update_state(!initial_ac, t0), None);
    assert_eq!(
        ac_guard.update_state(initial_ac, t0 + Duration::from_secs(2)),
        None
    );
    assert_eq!(ac_guard.is_on_ac(), initial_ac);

    // Genuine 11s transition confirms state change
    assert_eq!(
        ac_guard.update_state(!initial_ac, t0 + Duration::from_secs(3)),
        None
    );
    assert_eq!(
        ac_guard.update_state(!initial_ac, t0 + Duration::from_secs(14)),
        Some(!initial_ac)
    );

    // BatteryGlitchGuard triggers on AC 85% -> 40% in 2s, but NOT on battery
    let s1 = pwr.power_status().unwrap();
    assert!(!batt_guard.evaluate_reading(s1.ac_online, s1.battery_percent.unwrap(), t0));
    pwr.set_status(true, Some(40), 8);
    let s2 = pwr.power_status().unwrap();
    assert!(batt_guard.evaluate_reading(
        s2.ac_online,
        s2.battery_percent.unwrap(),
        t0 + Duration::from_secs(2)
    ));
    pwr.set_status(false, Some(85), 1);
    let s3 = pwr.power_status().unwrap();
    assert!(!batt_guard.evaluate_reading(
        s3.ac_online,
        s3.battery_percent.unwrap(),
        t0 + Duration::from_secs(5)
    ));
    assert!(!batt_guard.evaluate_reading(false, 40, t0 + Duration::from_secs(7)));
}

/// E2E-T3-006 [FA-07, FA-03, FA-09]: TNT2-5 spike isolation vs BIOS/CPUT thermal escalation.
#[test]
fn t3_006_tnt_isolation_vs_bios_thermal_panic_threshold() {
    let cfg = AppConfig::default();
    let mut regs = [0u8; 256];
    regs[0x57] = 55; // CPUT
    regs[0x47] = 98; // TNT2 false spike
    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8BCD"));
    *bios.temperature.lock().unwrap() = 58;

    let mut plat = Platform::from_config_and_interfaces(
        "8BCD",
        &cfg,
        Some(bios.clone()),
        Some(ec.clone()),
        None,
    );

    // TNT2 spike must NOT trip thermal panic threshold (90C)
    let max1 = plat.get_max_temperature();
    assert_eq!(max1, 58);
    assert!(max1 < cfg.thermal_panic_temperature);

    // When BIOS reaches 91C, panic engages max fan; clears at <= 85C
    *bios.temperature.lock().unwrap() = 91;
    let max2 = plat.get_max_temperature();
    assert_eq!(max2, 91);
    if max2 >= cfg.thermal_panic_temperature {
        plat.set_max_fan(true).unwrap();
    }
    assert!(*bios.max_fan.lock().unwrap());

    *bios.temperature.lock().unwrap() = 85;
    let max3 = plat.get_max_temperature();
    if max3 <= cfg.thermal_panic_temperature - cfg.thermal_panic_hysteresis {
        plat.set_max_fan(false).unwrap();
    }
    assert!(!*bios.max_fan.lock().unwrap());
}

/// E2E-T3-007 [FA-03, FA-10, FA-13]: Platform RPM sampling across LE16 (8600) & BiosLevelMirror (8C9C) -> Win32 OmenMon_FanData pipe.
#[test]
fn t3_007_platform_rpm_to_win32_fandata_pipe_end_to_end() {
    let cfg = AppConfig::default();
    let mut regs = [0u8; 256];
    // 8600: FanSpeedReg0=0x45 (69), FanSpeedReg1=0x47 (71)
    regs[0x45] = 0xB8;
    regs[0x46] = 0x0B; // 3000 RPM
    regs[0x47] = 0x28;
    regs[0x48] = 0x0A; // 2600 RPM
    let plat_8600 = Platform::from_config_and_interfaces(
        "8600",
        &cfg,
        None,
        Some(Arc::new(MockEcIo::new(regs))),
        None,
    );
    let (cpu1, gpu1) = plat_8600.get_fan_speeds();
    assert_eq!((cpu1, gpu1), (3000, 2600));

    let bios_8c9c = Arc::new(MockBiosClient::new("8C9C"));
    *bios_8c9c.fan_levels.lock().unwrap() = (42, 47);
    let plat_8c9c = Platform::from_config_and_interfaces(
        "8C9C",
        &cfg,
        Some(bios_8c9c),
        Some(Arc::new(MockEcIo::new([0u8; 256]))),
        None,
    );
    let (cpu2, gpu2) = plat_8c9c.get_fan_speeds();
    assert_eq!((cpu2, gpu2), (4200, 4700));

    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::start_with_pipe_name(&pipe_name).expect("Start FanData server");
    let mut client = FanDataTestClient::connect(&pipe_name).expect("Connect client");
    assert!(wait_for_fandata_clients(&server, 1, Duration::from_secs(2)));

    server.publish(cpu1 as i32, gpu1 as i32);
    server.publish(cpu2 as i32, gpu2 as i32);
    assert_eq!(
        client.read_line_json().unwrap(),
        FanDataFrame {
            cpu: 3000,
            gpu: 2600
        }
    );
    assert_eq!(
        client.read_line_json().unwrap(),
        FanDataFrame {
            cpu: 4200,
            gpu: 4700
        }
    );
    server.stop();
}

/// E2E-T3-008 [FA-12, FA-13]: CLI gui --help & production Win32 IpcServer duplex pipe verb dispatch.
#[test]
fn t3_008_cli_gui_help_and_ipc_control_dispatch() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let out = runner.run(&["gui", "--help"]).expect("Run gui --help");
    assert_eq!(out.exit_code, 0);
    assert!(out.stdout.contains("--toggle") && out.stdout.contains("--minimize"));

    let pipe_name = unique_gui_ipc_pipe_name();
    let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
    let rx_cb = Arc::clone(&received);
    let server = IpcServer::with_pipe_name(&pipe_name, move |cmd| {
        rx_cb.lock().unwrap().push(cmd);
    });
    for msg in [
        "toggle\n",
        "fanmode=performance\n",
        "fanmax=1\n",
        "minimize\n",
        "quit\n",
    ] {
        assert_eq!(send_gui_ipc_message(&pipe_name, msg).unwrap(), "OK\n");
    }
    let rx = received.lock().unwrap().clone();
    assert_eq!(
        rx,
        vec![
            IpcCommand::Toggle,
            IpcCommand::SetFanMode("performance".into()),
            IpcCommand::SetFanMax(true),
            IpcCommand::Minimize,
            IpcCommand::Quit,
        ]
    );
    server.stop();
}

/// E2E-T3-009 [FA-12, FA-01, FA-08, FA-09]: Probe/Diag metadata + 256B EC dump + EcTrace Markdown + CLI diag.
#[test]
fn t3_009_probe_diag_bundle_with_ec_trace_and_wmi_sys_info() {
    let mut init = [0u8; 256];
    init[0x57] = 61;
    init[0xB7] = 54;
    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::new(init)),
        Box::new(MockEcLockBackend::new()),
    );
    assert_eq!(ec.read_byte(0x57).unwrap(), 61);
    let dump = ec.dump().unwrap();
    assert_eq!(dump[0xB7], 54);
    let trace_md = ec.trace().format_markdown(10);
    assert!(trace_md.contains("READ"));

    let wmi = MockWmiSysInfo::with_product("8BCD", "REDACTED-CHECK");
    assert_eq!(wmi.get_baseboard().unwrap().product, "8BCD");
    assert!(!wmi.get_system_info().unwrap().bios_version.is_empty());

    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let diag = runner.run(&["diag"]).expect("Run diag");
    assert_eq!(diag.exit_code, 0);
    assert!(diag.stdout.contains("# OmenMon Diagnostic Bundle"));
    assert!(diag.stdout.contains("# Hardware Probe Report"));
}

/// E2E-T3-010 [FA-12, FA-08, FA-09]: CLI global flags & legacy/modern subcommand help pairwise matrix.
#[test]
fn t3_010_cli_pairwise_subcommands_and_flags() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    let matrix: [&[&str]; 8] = [
        &["--help"],
        &["-h"],
        &["bios", "--help"],
        &["-bios", "--help"],
        &["ec", "--help"],
        &["fan", "--help"],
        &["probe", "-j"],
        &["diag", "-v"],
    ];
    for args in matrix {
        let out = runner.run(args).expect("Run safe CLI matrix command");
        assert_eq!(out.exit_code, 0, "Failed {:?}: stderr={}", args, out.stderr);
        assert!(!out.stdout.trim().is_empty(), "Empty stdout for {:?}", args);
    }
}

/// E2E-T3-011 [FA-11, FA-12]: TaskSchedulerBackend lifecycle & OmenMon.xml key priority config pairwise.
#[test]
fn t3_011_task_scheduler_and_key_priority_config() {
    let backend = MockTaskSchedulerBackend::new();
    backend.set_enabled(TaskKind::Gui, true).unwrap();
    backend.set_enabled(TaskKind::Key, true).unwrap();
    backend.set_enabled(TaskKind::Mux, true).unwrap();
    assert!(backend.query_status(TaskKind::Gui).unwrap().enabled);
    assert!(backend.query_status(TaskKind::Key).unwrap().enabled);
    assert!(backend.query_status(TaskKind::Mux).unwrap().enabled);

    backend.set_enabled(TaskKind::Key, false).unwrap();
    assert!(!backend.query_status(TaskKind::Key).unwrap().enabled);

    let cfg = AppConfig::default();
    assert!(cfg.key_toggle_color_preset);
    assert!(!cfg.key_toggle_fan_program);
    assert!(cfg.key_toggle_fan_program_cycle_all);
}

/// E2E-T3-012 [FA-06, FA-09, FA-15]: Transcend 14 (8E41) full safe session (Platform + BiosSession).
#[test]
fn t3_012_transcend_14_8e41_safe_session() {
    let cfg = AppConfig::default();
    let transport = Arc::new(MockBiosTransport::new().forbid_all());
    let bios = Arc::new(BiosSession::with_transport(
        Box::new(SharedTransport(transport.clone())),
        "8E41",
        Arc::new(MockClock::new()),
    ));
    let plat = Platform::from_config_and_interfaces(
        "8E41",
        &cfg,
        Some(bios.clone()),
        Some(Arc::new(MockEcIo::new([0u8; 256]))),
        None,
    );
    assert!(plat.is_transcend_14());
    assert!(plat.has_max_fan_freeze());
    assert_eq!(plat.preset.effective_max_fan_level_safe(55), 54);

    // All 12 protected BIOS ops must make zero BiosTransport calls
    let _ = bios.get_gpu_power().unwrap();
    bios.set_gpu_power(&GpuPowerData::from_level(GpuPowerLevel::Maximum))
        .unwrap();
    let _ = bios.get_fan_table().unwrap();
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

    assert_zero_bios_calls(&transport.calls()).expect("0 transport calls on 8E41");
}

/// E2E-T3-013 [FA-02, FA-06, FA-15]: Poisoned AutoCal self-heal across >16B, KnownBoards, and mirror collisions.
#[test]
fn t3_013_poisoned_autocal_self_heal_pipeline() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let cfg = AppConfig::default();

    // 1. >16B distance on native board 8A14 -> auto-deleted, falls back to native 0xB0/0xB2
    let p1 = ws.file_path("p1.xml");
    let mut s1 = AutoCalStore::new();
    s1.cpu = Some(FanOverride::new(0x30, RpmEncoding::LittleEndian16, 0));
    s1.gpu = Some(FanOverride::new(0x60, RpmEncoding::LittleEndian16, 0));
    s1.save_to_path(&p1, "8A14").unwrap();
    let plat1 = Platform::from_config_and_interfaces("8A14", &cfg, None, None, Some(&p1));
    assert!(!p1.exists(), ">16B collision must auto-delete sidecar");
    assert_eq!(plat1.fan_rpm_sources[0].reg, 0xB0);

    // 2. KnownBoards disagreement on 8BD4 -> auto-deleted, falls back to KnownBoards 0x11/0x14 DirectMultiplier8
    let p2 = ws.file_path("p2.xml");
    let mut s2 = AutoCalStore::new();
    s2.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
    s2.save_to_path(&p2, "8BD4").unwrap();
    let plat2 = Platform::from_config_and_interfaces("8BD4", &cfg, None, None, Some(&p2));
    assert!(
        !p2.exists(),
        "KnownBoards conflict must auto-delete sidecar"
    );
    assert_eq!(plat2.fan_rpm_sources[0].reg, 0x11);
    assert_eq!(
        plat2.fan_rpm_sources[0].encoding,
        RpmEncoding::DirectMultiplier8
    );

    // 3. Mirror collision on native 8A14 (CpuFan=0xB2 collides with native GPU=0xB2) -> auto-deleted
    let p3 = ws.file_path("p3.xml");
    let mut s3 = AutoCalStore::new();
    s3.cpu = Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0));
    s3.save_to_path(&p3, "8A14").unwrap();
    let _plat3 = Platform::from_config_and_interfaces("8A14", &cfg, None, None, Some(&p3));
    assert!(!p3.exists(), "Mirror collision must auto-delete sidecar");
}

/// E2E-T3-014 [FA-09, FA-13, FA-14]: 4-zone RGB edit preserves other zones and cycles all 6 OmenMon.xml ColorPresets.
#[test]
fn t3_014_four_zone_rgb_preserve_and_preset_cycling() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    assert_eq!(summary.color_presets.len(), 6);

    let transport = Arc::new(MockBiosTransport::new());
    let bios = BiosSession::with_transport(
        Box::new(SharedTransport(transport.clone())),
        "8BCD",
        Arc::new(MockClock::new()),
    );

    // Cycle all 6 shipped presets
    for hex_quad in summary.color_presets.values() {
        let mut ct = ColorTable::default();
        for (i, part) in hex_quad.split(':').enumerate() {
            ct.zones[i] = RgbColor::from_hex(part).expect("Valid preset hex");
        }
        bios.set_color_table(&ct).expect("Apply preset ColorTable");
    }

    // Read-modify-write Zone 3 (WASD) while preserving zones 0..=2
    let mut table = ColorTable {
        zone_count: 3,
        zones: [
            RgbColor::new(11, 22, 33),
            RgbColor::new(44, 55, 66),
            RgbColor::new(77, 88, 99),
            RgbColor::new(0, 0, 0),
        ],
    };
    table.zones[KbdZone::Wasd as usize] = RgbColor::new(0xFF, 0x00, 0x00);
    bios.set_color_table(&table)
        .expect("Write updated ColorTable");

    let calls = transport.calls();
    let last = calls.last().expect("Last BIOS call");
    let payload = last.in_data.as_deref().expect("128B ColorTable payload");
    assert_eq!(payload[25..28], [11, 22, 33]);
    assert_eq!(payload[28..31], [44, 55, 66]);
    assert_eq!(payload[31..34], [77, 88, 99]);
    assert_eq!(payload[34..37], [0xFF, 0x00, 0x00]);
}

/// E2E-T3-015 [FA-01, FA-05, FA-14]: Legacy omenmon.toml upgrade -> custom curve import -> OmenMon.xml save & reload.
#[test]
fn t3_015_legacy_toml_upgrade_curve_import_and_xml_reload() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let xml_path = ws.file_path("OmenMon.xml");
    let toml_path = ws
        .write_file("omenmon.toml", sample_legacy_omenmon_toml())
        .unwrap();

    // Step 1: Boot with absent OmenMon.xml -> migrates omenmon.toml
    let mut cfg = AppConfig::load_from_paths(Some(&xml_path), Some(&toml_path));
    assert_eq!(cfg.ac_flicker_hold_ms, 8000);
    assert_eq!(cfg.battery_glitch_drop_percent, 25);

    // Step 2: Import custom fan curve and persist OmenMon.xml
    let imported = cfg
        .import_fan_program_from_str(&sample_fan_profile_xml("UpgradedCurve"))
        .expect("Import custom curve");
    assert_eq!(imported, "UpgradedCurve");
    cfg.save_to_path(&xml_path).expect("Save upgraded XML");

    // Step 3: Reload from OmenMon.xml and verify both migrated guard settings and curve persist
    let reloaded = AppConfig::load_from_paths(Some(&xml_path), Some(&toml_path));
    assert_eq!(reloaded.ac_flicker_hold_ms, 8000);
    assert_eq!(reloaded.battery_glitch_drop_percent, 25);
    assert!(reloaded.fan_programs.contains_key("UpgradedCurve"));
    assert_eq!(load_builtin_models().len(), 69);
}

/// E2E-T3-016 [FA-08, FA-07, FA-13]: Resume grace + EC mutex timeout counter + EcQuietGuard coordination.
#[test]
fn t3_016_resume_grace_mutex_timeout_and_quiet_guard() {
    let lock = MockEcLockBackend::new().with_timeout(true);
    let ec = EmbeddedController::with_backends(Box::new(MockEcPortIo::default()), Box::new(lock));

    ec.notify_resume(15);
    assert!(ec.is_in_resume_grace());
    assert!(ec.should_suppress_lock_alert());

    let err = ec.read_byte(0x57).unwrap_err();
    assert!(matches!(err, EcError::MutexTimeout(_)));
    assert_eq!(ec.lock_timeout_count(), 1);

    ec.notify_resume(0);
    assert!(!ec.is_in_resume_grace());
    assert!(!ec.should_suppress_lock_alert());

    {
        let _quiet = EcQuietGuard::new(true);
        assert!(is_ec_lock_quiet());
        assert!(ec.should_suppress_lock_alert());
    }
    assert!(!is_ec_lock_quiet());
}
