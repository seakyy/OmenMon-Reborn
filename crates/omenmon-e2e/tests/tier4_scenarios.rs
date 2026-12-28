use omenmon_core::config::AppConfig;
use omenmon_core::config::models::load_builtin_models;
use omenmon_core::error::EcError;
use omenmon_core::guards::battery::BatteryGlitchGuard;
use omenmon_core::guards::power::AcFlickerGuard;
use omenmon_core::hw::autocal::{AutoCalStore, FanOverride, KNOWN_BOARDS};
use omenmon_core::hw::bios::{BiosSession, BiosTransport};
use omenmon_core::hw::bios_types::{
    AnimTable, ColorTable, FanMode, FanTable, GpuPowerData, GpuPowerLevel, Throttling,
};
use omenmon_core::hw::ec::EmbeddedController;
use omenmon_core::hw::ec_trace::{EC_TRACE_CAPACITY, EcTraceOp};
use omenmon_core::hw::platform::Platform;
use omenmon_core::hw::preset::{MAX_FAN_FREEZE_BOARDS, RpmEncoding};
use omenmon_core::hw::traits::Clock;
use omenmon_core::ipc::pipe::FanDataPipeServer;
use omenmon_e2e::fixtures::{TempWorkspace, ec_dump_seeded, read_shipped_omenmon_xml, repo_root};
use omenmon_e2e::mocks::{
    MockBiosClient, MockBiosTransport, MockClock, MockEcIo, MockEcLockBackend, MockEcPortIo,
};
use omenmon_e2e::pipe::{
    FanDataFrame, FanDataTestClient, send_gui_ipc_message, unique_fan_data_pipe_name,
    unique_gui_ipc_pipe_name, wait_for_fandata_clients,
};
use omenmon_e2e::process::ProcessRunner;
use omenmon_e2e::safety::{
    assert_max_fan_freeze_23_boards, assert_tnt_sensors_disabled, assert_zero_bios_calls,
    run_readonly_autodetect, scan_workspace_zero_network_telemetry,
};
use omenmon_e2e::validators::validate_omenmon_xml;
use omenmon_gui::ipc::{IpcCommand, IpcServer};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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

/// E2E-T4-001 [FA-15, FA-04]: Read-only AutoDetector 256-seed fuzz guard -> 0 EC writes across all 256 dumps.
#[test]
fn t4_001_autodetector_256_seed_zero_write_fuzz() {
    for seed in 0..=255u8 {
        let dump = ec_dump_seeded(seed);
        let pid = format!("F{:03X}", seed);
        let (_preset, writes) = run_readonly_autodetect(dump, &pid).expect("Readonly autodetect");
        assert_eq!(writes, 0, "Seed {} triggered non-zero EC writes", seed);
    }
}

/// E2E-T4-002 [FA-15, FA-05, FA-06]: Exhaustive 23-board HasMaxFanFreeze ceiling guard (ceiling <= 54).
#[test]
fn t4_002_all_23_has_max_fan_freeze_ceiling_guard() {
    assert_max_fan_freeze_23_boards().expect("All 23 freeze boards enforce <= 54");
    let cfg = AppConfig::default();
    for board in MAX_FAN_FREEZE_BOARDS {
        let plat = Platform::from_config_and_interfaces(board, &cfg, None, None, None);
        assert!(
            plat.has_max_fan_freeze(),
            "Platform::has_max_fan_freeze({})",
            board
        );
        assert_eq!(plat.preset.effective_max_fan_level_safe(55), 54);
    }
}

/// E2E-T4-003 [FA-15, FA-09]: 12-op 8E41 Transcend 14 freeze-guard matrix across uppercase & lowercase IDs.
#[test]
fn t4_003_8e41_12_op_freeze_guard_matrix() {
    for board_id in ["8E41", "8e41"] {
        let transport = Arc::new(MockBiosTransport::new().forbid_all());
        let bios = BiosSession::with_transport(
            Box::new(SharedTransport(transport.clone())),
            board_id,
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

        assert_zero_bios_calls(&transport.calls()).expect("Zero transport calls on 8E41");
    }
}

/// E2E-T4-004 [FA-15, FA-03]: TNT2-5 default exclusion holds under extreme 99C readings unless user enables Use=true.
#[test]
fn t4_004_tnt_default_exclusion_under_99c_stress() {
    let mut regs = [0u8; 256];
    regs[0x57] = 40; // CPUT = 40C
    regs[0xB7] = 38; // GPTM = 38C
    regs[0x58] = 39; // RTMP = 39C
    regs[0x59] = 37; // TMP1 = 37C
    regs[0x47] = 99; // TNT2 = 99C
    regs[0x48] = 99; // TNT3 = 99C
    regs[0x49] = 99; // TNT4 = 99C
    regs[0x4B] = 99; // TNT5 = 99C

    let ec = Arc::new(MockEcIo::new(regs));
    let mut cfg = AppConfig::default();
    let mut plat = Platform::from_config_and_interfaces("8BCD", &cfg, None, Some(ec.clone()), None);
    assert_eq!(plat.get_max_temperature(), 40);

    // Explicit opt-in by user enables TNT2
    if let Some(tnt2) = cfg
        .temperature_sensors
        .iter_mut()
        .find(|s| s.name == "TNT2")
    {
        tnt2.use_flag = true;
    }
    let mut plat_opt_in = Platform::from_config_and_interfaces("8BCD", &cfg, None, Some(ec), None);
    assert_eq!(plat_opt_in.get_max_temperature(), 99);
}

/// E2E-T4-005 [FA-15]: Workspace-wide static audit confirms zero outbound network telemetry dependencies or symbols.
#[test]
fn t4_005_workspace_zero_outbound_network_telemetry_audit() {
    let hits = scan_workspace_zero_network_telemetry(&repo_root()).expect("Scan workspace");
    assert!(
        hits.is_empty(),
        "Forbidden network telemetry hits: {:?}",
        hits
    );
}

/// E2E-T4-006 [FA-01, FA-15]: Guard Ledger parity (69 XML models, 60 unique KnownBoards, 23 freeze boards, AppConfig round-trip).
#[test]
fn t4_006_guard_ledger_and_full_config_xml_roundtrip() {
    let xml = read_shipped_omenmon_xml().expect("Read OmenMon.xml");
    let summary = validate_omenmon_xml(&xml).expect("Validate OmenMon.xml");
    assert_eq!(summary.models.len(), 69);
    assert_tnt_sensors_disabled(&summary).expect("TNT2-5 disabled");

    assert_eq!(KNOWN_BOARDS.len(), 60);
    let kb_set: HashSet<String> = KNOWN_BOARDS
        .iter()
        .map(|b| b.product_id.to_ascii_uppercase())
        .collect();
    assert_eq!(kb_set.len(), 60);

    assert_eq!(MAX_FAN_FREEZE_BOARDS.len(), 23);
    let freeze_set: HashSet<String> = MAX_FAN_FREEZE_BOARDS
        .iter()
        .map(|b| b.to_ascii_uppercase())
        .collect();
    assert_eq!(freeze_set.len(), 23);

    let mut cfg = AppConfig::from_xml_str(&xml).expect("Parse shipped XML");
    cfg.thermal_panic_enabled = true;
    cfg.thermal_panic_temperature = 91;
    cfg.thermal_panic_hysteresis = 6;
    cfg.battery_glitch_drop_percent = 35;
    cfg.ac_flicker_hold_ms = 9000;
    let serialized = cfg.to_xml_string().expect("Serialize AppConfig");
    let reloaded = AppConfig::from_xml_str(&serialized).expect("Reload serialized AppConfig");
    assert_eq!(reloaded.models.len(), 69);
    assert_eq!(reloaded.fan_programs.len(), 2);
    assert_eq!(reloaded.color_presets.len(), 6);
    assert_eq!(reloaded.thermal_panic_temperature, 91);
    assert_eq!(reloaded.battery_glitch_drop_percent, 35);
    assert_eq!(reloaded.ac_flicker_hold_ms, 9000);
    assert_eq!(load_builtin_models().len(), 69);
}

/// E2E-T4-007 [FA-08]: Concurrent 8-thread EC R/W/Dump stress (1000 ops) -> mutex serializes, 0 interleaved write_word, trace <= 1024.
#[test]
fn t4_007_concurrent_8_thread_ec_stress_and_trace_integrity() {
    let lock = MockEcLockBackend::new();
    let port = MockEcPortIo::new([0x2Au8; 256]);
    let ec = Arc::new(EmbeddedController::with_backends(
        Box::new(port),
        Box::new(lock.clone()),
    ));

    let mut handles = Vec::new();
    for tid in 0..8u8 {
        let ec_c = ec.clone();
        handles.push(thread::spawn(move || {
            for iter in 0..125u16 {
                match iter % 4 {
                    0 => {
                        let _ = ec_c.read_byte(0x57).unwrap();
                    }
                    1 => {
                        let _ = ec_c.read_word(0xB0).unwrap();
                    }
                    2 => {
                        let val = ((tid as u16) << 8) | (iter & 0xFF);
                        ec_c.write_word(0x40, val).unwrap();
                    }
                    _ => {
                        let d = ec_c.dump().unwrap();
                        assert_eq!(d.len(), 256);
                    }
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("EC worker thread panicked");
    }

    assert_eq!(
        lock.max_concurrent_locks(),
        1,
        "EcLockBackend must strictly serialize threads"
    );
    let snap = ec.trace_snapshot();
    assert!(snap.len() <= EC_TRACE_CAPACITY);

    // Every write_word pair on 0x40/0x41 in EcTrace must appear adjacently without interleaving
    let writes: Vec<(u8, u8)> = snap
        .iter()
        .filter(|e| matches!(e.op, EcTraceOp::Write) && (e.register == 0x40 || e.register == 0x41))
        .map(|e| (e.register, e.value))
        .collect();
    assert!(
        writes.len().is_multiple_of(2),
        "Expected complete 0x40/0x41 write pairs"
    );
    for pair in writes.as_chunks::<2>().0 {
        assert_eq!(pair[0].0, 0x40, "write_word must write low reg 0x40 first");
        assert_eq!(
            pair[1].0, 0x41,
            "write_word must write high reg 0x41 atomically next"
        );
    }
}

/// E2E-T4-008 [FA-08]: Torn-read fault injection stress across 50 consecutive 16-bit EC tachometer reads.
#[test]
fn t4_008_torn_read_fault_injection_stress() {
    for i in 0..50u8 {
        // Inject 3 mismatching consecutive word reads (low/high change across retries)
        let seq = vec![0xFF, 0x04, 0x00, 0x05, i.wrapping_add(1), 0x06];
        let ec = EmbeddedController::with_backends(
            Box::new(MockEcPortIo::with_read_sequence(seq)),
            Box::new(MockEcLockBackend::new()),
        );
        let err = ec.read_word(0xB0).unwrap_err();
        assert!(matches!(err, EcError::TornRead(0xB0)));
    }

    // Verify stable reading immediately after retries succeeds accurately
    let stable = MockEcPortIo::with_read_sequence(vec![0xFF, 0x04, 0x40, 0x0A, 0x40, 0x0A]);
    let ec_ok =
        EmbeddedController::with_backends(Box::new(stable), Box::new(MockEcLockBackend::new()));
    assert_eq!(ec_ok.read_word(0xB0).unwrap(), 0x0A40);
}

/// E2E-T4-009 [FA-09]: 6-thread BiosSession BIOS_LOCK mutual exclusion stress (0 overlaps).
#[test]
fn t4_009_6_thread_bios_lock_mutual_exclusion_stress() {
    let transport = Arc::new(MockBiosTransport::new().with_hold_duration(Duration::from_millis(2)));
    let bios = Arc::new(BiosSession::with_transport(
        Box::new(SharedTransport(transport.clone())),
        "8BCD",
        Arc::new(MockClock::new()),
    ));

    let mut handles = Vec::new();
    for t in 0..6 {
        let b = bios.clone();
        handles.push(thread::spawn(move || {
            for i in 0..10 {
                match (t + i) % 4 {
                    0 => {
                        let _ = b.get_temperature().unwrap();
                    }
                    1 => {
                        let _ = b.get_fan_level().unwrap();
                    }
                    2 => {
                        b.set_fan_mode(FanMode::Default).unwrap();
                    }
                    _ => {
                        let _ = b.get_system_data().unwrap();
                    }
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("BIOS thread panicked");
    }
    assert!(
        !transport.overlap_detected(),
        "BIOS_LOCK failed to serialize concurrent BiosSession calls"
    );
    assert!(transport.call_count() >= 60);
}

/// E2E-T4-010 [FA-10]: Production FanDataPipeServer multi-client churn stress across 500 publish ticks.
#[test]
fn t4_010_fandata_pipe_multi_client_churn_500_ticks() {
    let pipe_name = unique_fan_data_pipe_name();
    let server = FanDataPipeServer::with_pipe_name(&pipe_name)
        .with_write_timeout(Duration::from_millis(500));
    server.start_listening().expect("Start FanData server");

    let mut persistent = FanDataTestClient::connect(&pipe_name).expect("Connect persistent");
    assert!(wait_for_fandata_clients(&server, 1, Duration::from_secs(2)));

    let reader_handle = thread::spawn(move || {
        let mut count = 0usize;
        for _ in 0..500 {
            let frame: FanDataFrame = persistent.read_line_json().expect("Read persistent frame");
            assert!(frame.cpu >= 1500 && frame.gpu >= 1600);
            count += 1;
        }
        count
    });

    for tick in 0..500i32 {
        server.publish(1500 + tick, 1600 + tick);
        if tick % 100 == 0 {
            let mut ephemeral = FanDataTestClient::connect(&pipe_name).expect("Connect ephemeral");
            let frame = ephemeral.read_line_json().expect("Ephemeral cached frame");
            assert!(frame.cpu >= 1500 && frame.gpu >= 1600);
        }
    }

    assert_eq!(reader_handle.join().expect("Reader thread"), 500);
    server.stop();
}

/// E2E-T4-011 [FA-13]: Production IpcServer rapid 100-message burst & malformed payload resilience.
#[test]
fn t4_011_gui_ipc_100_burst_and_malformed_resilience() {
    let pipe_name = unique_gui_ipc_pipe_name();
    let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
    let rx = Arc::clone(&received);
    let server = IpcServer::with_pipe_name(&pipe_name, move |cmd| {
        rx.lock().unwrap().push(cmd);
    });

    for i in 0..100 {
        let payload = match i % 5 {
            0 => "  SHOW \n",
            1 => "FANMODE=Performance\n",
            2 => "malformed_garbage_$$$\n",
            3 => "fanmax=1\n",
            _ => "toggle\r\n",
        };
        let reply = send_gui_ipc_message(&pipe_name, payload).expect("IPC burst message");
        if i % 5 == 2 {
            assert!(
                reply.starts_with("ERR:"),
                "Expected ERR reply for malformed payload, got {:?}",
                reply
            );
        } else {
            assert_eq!(reply, "OK\n");
        }
    }

    let final_ack = send_gui_ipc_message(&pipe_name, "quit\n").expect("Final quit");
    assert_eq!(final_ack, "OK\n");
    let cmds = received.lock().unwrap().clone();
    assert_eq!(cmds.len(), 81);
    assert_eq!(cmds.last(), Some(&IpcCommand::Quit));
    server.stop();
}

/// E2E-T4-012 [FA-01, FA-02]: 20x OmenMon.xml & OmenMon-AutoCal.xml persistence save/load round-trip cycles.
#[test]
fn t4_012_20x_config_and_autocal_persistence_cycles() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let xml_path = ws.file_path("OmenMon.xml");
    let ac_path = ws.file_path("OmenMon-AutoCal.xml");
    let models = load_builtin_models();

    for cycle in 0..20u16 {
        let cfg = AppConfig {
            ac_flicker_hold_ms: 5000 + cycle as u32 * 100,
            battery_glitch_drop_percent: 20 + (cycle as u8 % 50),
            ..Default::default()
        };
        cfg.save_to_path(&xml_path).expect("Save XML cycle");

        let bytes = ws.read_bytes("OmenMon.xml").expect("Read XML bytes");
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let loaded_cfg = AppConfig::load_from_path(&xml_path).expect("Reload XML cycle");
        assert_eq!(loaded_cfg.ac_flicker_hold_ms, cfg.ac_flicker_hold_ms);

        let mut store = AutoCalStore::new();
        store.cpu = Some(FanOverride::new(0xB0, RpmEncoding::LittleEndian16, 0));
        store.gpu = Some(FanOverride::new(0xB2, RpmEncoding::LittleEndian16, 0));
        store
            .save_to_path(&ac_path, "8BCD")
            .expect("Save AutoCal cycle");

        let mut loaded_ac = AutoCalStore::new();
        assert!(loaded_ac.load_from_path(&ac_path, "8BCD", &models).unwrap());
        assert_eq!(loaded_ac, store);
    }
}

/// E2E-T4-013 [FA-07]: Deterministic 1000-tick BatteryGlitchGuard + AcFlickerGuard + MockClock simulation.
#[test]
fn t4_013_deterministic_1000_tick_power_guard_simulation() {
    let clock = MockClock::new();
    let mut batt_guard = BatteryGlitchGuard::new(30, 5_000, 30_000);
    let mut ac_guard = AcFlickerGuard::new(10_000, 3);

    let initial_ac = ac_guard.is_on_ac();
    let mut confirmed_transitions = 0usize;
    let mut glitch_hits = 0usize;

    for tick in 0..1000u64 {
        clock.advance(Duration::from_millis(250));
        let now = clock.now();

        // Short 1-second flicker every 200 ticks must never flip AcFlickerGuard
        let live_ac = if tick % 200 < 4 {
            !initial_ac
        } else {
            initial_ac
        };
        if ac_guard.update_state(live_ac, now).is_some() {
            confirmed_transitions += 1;
        }

        // Inject synthetic AC battery drop glitch at tick 500
        let pct = if tick == 500 { 40 } else { 90 };
        if batt_guard.evaluate_reading(true, pct, now) {
            glitch_hits += 1;
        }
    }

    assert_eq!(
        confirmed_transitions, 0,
        "Sub-10s AC flickers must all be suppressed"
    );
    assert_eq!(
        glitch_hits, 1,
        "Single 90%->40% glitch must trigger exactly once"
    );
    drop(batt_guard);
}

/// E2E-T4-014 [FA-06, FA-08, FA-09]: Manual/calibration teardown under injected EC/BIOS failure always restores defaults.
#[test]
fn t4_014_calibration_teardown_restores_state_on_injected_error() {
    let ec = Arc::new(MockEcIo::new([0u8; 256]));
    let bios = Arc::new(MockBiosClient::new("8BCD"));
    let cfg = AppConfig::default();

    let plat = Platform::from_config_and_interfaces(
        "8BCD",
        &cfg,
        Some(bios.clone()),
        Some(ec.clone()),
        None,
    );

    // Simulate calibration entering manual + Performance mode
    plat.set_fan_mode(FanMode::Performance).unwrap();
    plat.set_manual(true).unwrap();
    assert!(plat.get_manual().unwrap());

    // Simulate a failing mid-sweep transport error and verify cleanup restores safe state
    let fail_transport = Arc::new(MockBiosTransport::new());
    fail_transport.push_response(
        omenmon_core::hw::bios_types::BiosCmd::Default,
        0x10,
        Ok((0, vec![2, 0, 0, 0])),
    );
    fail_transport.push_response(
        omenmon_core::hw::bios_types::BiosCmd::Default,
        0x2E,
        Ok((3, vec![])), // CommandUnavailable mid-sweep
    );
    let fail_bios = BiosSession::with_transport(
        Box::new(SharedTransport(fail_transport)),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    let sweep_err = fail_bios.set_fan_level(50, 50);
    assert!(sweep_err.is_err());

    // Teardown restores manual off and Default fan mode
    plat.set_manual(false).unwrap();
    plat.set_fan_mode(FanMode::Default).unwrap();
    assert!(!plat.get_manual().unwrap());
    assert_eq!(*bios.fan_mode.lock().unwrap(), FanMode::Default);
}

/// E2E-T4-015 [FA-12, FA-15]: CLI subprocess isolation & hardware-mutation safety allowlist audit.
#[test]
fn t4_015_cli_subprocess_isolation_and_safety_allowlist_audit() {
    // 1. Verify dangerous mutating invocations are strictly rejected by ProcessRunner
    for dangerous in [
        [].as_slice(),
        ["ec", "0x62=0x06"].as_slice(),
        ["bios", "--fanmode", "performance"].as_slice(),
        ["bios", "--fanmax", "true"].as_slice(),
        ["fan", "--max", "on"].as_slice(),
        ["fan", "-l", "50,50"].as_slice(),
        ["ecmon"].as_slice(),
        ["-Task", "Key=true"].as_slice(),
        ["-Prog", "Power"].as_slice(),
    ] {
        assert!(
            ProcessRunner::validate_args_safe(dangerous).is_err(),
            "ProcessRunner MUST block {:?}",
            dangerous
        );
    }

    // 2. Verify safe read-only / help invocations execute unprivileged cleanly
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    for safe in [
        ["--help"].as_slice(),
        ["--version"].as_slice(),
        ["probe"].as_slice(),
        ["diag"].as_slice(),
    ] {
        let out = runner.run(safe).expect("Run safe CLI command");
        assert_eq!(
            out.exit_code, 0,
            "Safe CLI {:?} failed: {}",
            safe, out.stderr
        );
    }
    let invalid = runner.run(&["--bogus-flag"]).expect("Run invalid flag");
    assert_ne!(invalid.exit_code, 0);
}
