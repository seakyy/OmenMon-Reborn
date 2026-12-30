use omenmon_core::config::models::{load_builtin_models, parse_models_from_xml};
use omenmon_core::config::{
    AppConfig, ConfigPathSource, FanProgramConfig, FanProgramLevelConfig, ResolvedConfigPath,
    default_message, resolve_config_path_with,
};
use omenmon_core::diag::{CRASH_LOG_MAX_FILES, REDACTED_SERIAL, write_crash_log_in_dir};
use omenmon_core::error::{BiosError, EcError, EcResult, OmenError, Result as CoreResult};
use omenmon_core::guards::{
    AcTransition, BatteryGlitchEvent, ES_CONTINUOUS_FLAG, ES_SYSTEM_REQUIRED_FLAG,
    ExecutionStateBackend, PowerPolicy, ThermalPanicAction, ThermalPanicGuard,
};
use omenmon_core::hw::autocal::{AutoCalStore, parse_autocal_xml};
use omenmon_core::hw::battery_care::{
    ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME, BATTERY_CARE_SETTING_NAME, BatteryCareClient,
    BatteryCareLimit, BatteryCareTransport, WmiBatteryCareClient, legacy_get_battery_care,
    legacy_set_battery_care, select_hp_bios_setting_value,
};
use omenmon_core::hw::bios::{BiosSession, BiosTransport};
use omenmon_core::hw::bios_types::{
    Backlight, BiosCmd, ColorTable, FanMode, GpuPowerData, GpuPowerLevel, KbdType, RgbColor,
};
use omenmon_core::hw::ec::{EcPortIo, EcTimingConfig, EmbeddedController};
use omenmon_core::hw::ec_diff_scanner::{
    EcDiffScanner, FREEZE_SAFE_TOP_PERCENT, ScanSample, SweepConfig, WRITE_REGISTERS,
};
use omenmon_core::hw::ec_trace::EcTraceEntry;
use omenmon_core::hw::fan_curve::{
    FanCurve, FanCurveError, FanCurvePoint, LEVEL_MAX_DEFAULT, LEVEL_MAX_FREEZE_SAFE,
    resolve_writable_ceiling,
};
use omenmon_core::hw::fan_program::FanProgramRunner;
use omenmon_core::hw::platform::{DEFAULT_MAX_BELIEVABLE_RPM, Platform};
use omenmon_core::hw::preset::{FanRpmSource, MAX_FAN_FREEZE_BOARDS, PlatformPreset, RpmEncoding};
use omenmon_core::hw::traits::{EcIo, TaskKind, TaskSchedulerBackend};
use omenmon_core::ipc::pipe::{FanDataPipeServer, MAX_PIPE_CLIENTS};
use omenmon_core::manual;
use omenmon_core::os::display::DisplayController;
use omenmon_core::os::sha256::sha256_hex;
use omenmon_core::os::task_scheduler::{
    CommandOutput, SchtasksRunner, TaskDefinitionSpec, Win32TaskScheduler, build_task_xml,
    parse_task_enabled_from_xml,
};
use omenmon_core::os::updater::{
    CHECKSUMS_ASSET_NAME, CLI_BINARY_ASSET_NAME, GITHUB_API_LATEST_URL, GUI_BINARY_ASSET_NAME,
    MAX_API_RESPONSE_BYTES, MIN_PE_BINARY_BYTES, NetworkPolicy, ReleaseAsset, SemVer,
    StagedUpdateResult, UpdateError, UpdateReleaseInfo, UpdateStage, UpdateTransport,
    UpdaterService, WinHttpUpdateTransport, cleanup_old_update_artifacts, is_cli_binary_path,
    resolve_redirect_url, should_auto_check, validate_update_url,
};
use omenmon_core::os::wmi_event::{PermanentSubscriptionSpec, WmiSubscriptionBackend};
use omenmon_core::split_windows_args;
use omenmon_e2e::fixtures::{
    TempWorkspace, read_shipped_manifest, read_shipped_omenmon_xml, repo_root,
};
use omenmon_e2e::mocks::{
    MockBiosClient, MockBiosTransport, MockClock, MockEcIo, MockEcLockBackend, MockEcPortIo,
    MockPowerStatusSource, MockTaskSchedulerBackend, MockWmiSysInfo,
};
use omenmon_e2e::pipe::{
    FanDataTestClient, send_gui_ipc_message, unique_fan_data_pipe_name, unique_gui_ipc_pipe_name,
    wait_for_fandata_clients,
};
use omenmon_e2e::process::ProcessRunner;
use omenmon_e2e::safety::scan_workspace_zero_network_telemetry;
use omenmon_gui::actor::{ActorCommand, ActorDeps, HardwareActor};
use omenmon_gui::help_model;
use omenmon_gui::ipc::{IpcCommand, IpcServer};
use omenmon_gui::state::{MonitorSnapshot, PowerEvent, parse_ui_fan_mode};
use omenmon_gui::tray::format_tray_tooltip;
use omenmon_gui::tray_icon_gen::{
    DEFAULT_ICON_SIZE, celsius_to_fahrenheit, format_badge_text, render_temperature_badge,
};
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

// ============================================================================
// Local lightweight mock backends for Tier 5 production engine tests
// ============================================================================

struct RecordingExecBackend {
    calls: Mutex<Vec<u32>>,
}

impl RecordingExecBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }

    fn last_flags(&self) -> Option<u32> {
        self.calls.lock().unwrap().last().copied()
    }
}

impl ExecutionStateBackend for RecordingExecBackend {
    fn set_thread_execution_state(&self, flags: u32) -> bool {
        self.calls.lock().unwrap().push(flags);
        true
    }
}

struct MockBatteryTransport {
    settings: Mutex<Vec<(String, String)>>,
    calls: Mutex<Vec<(String, String, String)>>,
    return_code: Mutex<u32>,
}

impl MockBatteryTransport {
    fn new(settings: Vec<(&str, &str)>) -> Self {
        Self {
            settings: Mutex::new(
                settings
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
            calls: Mutex::new(Vec::new()),
            return_code: Mutex::new(0),
        }
    }
}

struct SharedBatteryTransport(Arc<MockBatteryTransport>);

impl BatteryCareTransport for SharedBatteryTransport {
    fn query_all_bios_settings(&self) -> CoreResult<Vec<(String, String)>> {
        Ok(self.0.settings.lock().unwrap().clone())
    }

    fn invoke_set_bios_setting(
        &self,
        setting_name: &str,
        value: &str,
        password: &str,
    ) -> CoreResult<u32> {
        self.0.calls.lock().unwrap().push((
            setting_name.to_string(),
            value.to_string(),
            password.to_string(),
        ));
        Ok(*self.0.return_code.lock().unwrap())
    }
}

struct MockDisplayController {
    hz: Mutex<u32>,
}

impl MockDisplayController {
    fn new(hz: u32) -> Arc<Self> {
        Arc::new(Self { hz: Mutex::new(hz) })
    }
}

impl DisplayController for MockDisplayController {
    fn available_refresh_rates(&self) -> CoreResult<Vec<u32>> {
        Ok(vec![60, 165])
    }

    fn current_refresh_rate(&self) -> CoreResult<u32> {
        Ok(*self.hz.lock().unwrap())
    }

    fn set_refresh_rate(&self, hz: u32) -> CoreResult<()> {
        *self.hz.lock().unwrap() = hz;
        Ok(())
    }

    fn set_display_off(&self, _keep_awake: bool) -> CoreResult<()> {
        Ok(())
    }
}

fn wait_snapshot(rx: &Receiver<MonitorSnapshot>) -> MonitorSnapshot {
    rx.recv_timeout(Duration::from_secs(3))
        .expect("Timed out waiting for HardwareActor snapshot")
}

// ============================================================================
// Tier 5A: Production M3 Engines (5 tests)
// ============================================================================

/// E2E-T5-001 [M3 FanCurve & FanProgramRunner]: 54 ceiling across all 23 freeze boards,
/// XFCD countdown extension, and AC <-> Battery alternate profile switching.
#[test]
fn t5_001_m3_fan_curve_and_runner_54_ceiling_xfcd_and_ac_switch() {
    assert_eq!(MAX_FAN_FREEZE_BOARDS.len(), 23);
    for board in MAX_FAN_FREEZE_BOARDS {
        let mut preset = PlatformPreset::default_2022();
        preset.product_id = (*board).to_string();
        assert_eq!(
            resolve_writable_ceiling(&preset, LEVEL_MAX_DEFAULT),
            LEVEL_MAX_FREEZE_SAFE,
            "Freeze board {} must clamp ceiling to 54",
            board
        );
    }

    let mut normal_preset = PlatformPreset::default_2022();
    normal_preset.product_id = "8BCD".to_string();
    assert_eq!(
        resolve_writable_ceiling(&normal_preset, LEVEL_MAX_DEFAULT),
        LEVEL_MAX_DEFAULT
    );

    // Build config with aggressive AC curve (55/55) and quiet Battery alternate curve (20/20)
    let mut cfg = AppConfig {
        auto_config: true,
        fan_program_default: "Aggressive".to_string(),
        fan_program_default_alt: "BatteryQuiet".to_string(),
        fan_program_mode_check_first: true,
        fan_level_max: 55,
        ..Default::default()
    };
    cfg.fan_programs.insert(
        "Aggressive".to_string(),
        FanProgramConfig {
            name: "Aggressive".to_string(),
            fan_mode: FanMode::Performance,
            gpu_power: GpuPowerLevel::Maximum,
            levels: vec![
                FanProgramLevelConfig {
                    temperature: 40,
                    cpu_level: 25,
                    gpu_level: 25,
                },
                FanProgramLevelConfig {
                    temperature: 80,
                    cpu_level: 55,
                    gpu_level: 55,
                },
            ],
        },
    );
    cfg.fan_programs.insert(
        "BatteryQuiet".to_string(),
        FanProgramConfig {
            name: "BatteryQuiet".to_string(),
            fan_mode: FanMode::Default,
            gpu_power: GpuPowerLevel::Minimum,
            levels: vec![FanProgramLevelConfig {
                temperature: 0,
                cpu_level: 18,
                gpu_level: 16,
            }],
        },
    );

    // Freeze board 8C30 at 85 C CPU, 82 C GPU, low XFCD countdown (0x63 = 2)
    let mut regs = [0u8; 256];
    regs[0x57] = 85;
    regs[0xB7] = 82;
    regs[0x63] = 2; // XFCD low -> must be extended
    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8C30"));
    *bios.temperature.lock().unwrap() = 85;

    let platform = Platform::from_config_and_interfaces(
        "8C30",
        &cfg,
        Some(bios.clone()),
        Some(ec.clone()),
        None,
    );
    let clock = Arc::new(MockClock::new());
    let mut runner = FanProgramRunner::new(cfg, clock);

    // Run AC profile -> levels MUST clamp to 54 (never 55) and extend XFCD
    assert!(runner.apply_power_profile(&platform, true).unwrap());
    assert!(runner.is_enabled());
    assert!(!runner.is_alternate());
    assert_eq!(runner.name(), "Aggressive");
    assert_eq!(*bios.fan_levels.lock().unwrap(), (54, 54));
    assert!(
        ec.get_reg(platform.preset.countdown_reg) > 2,
        "XFCD countdown register must be extended when low"
    );

    // Switch to battery -> switches to BatteryQuiet alternate profile
    assert!(runner.on_power_state_change(&platform, false).unwrap());
    assert!(runner.is_alternate());
    assert_eq!(runner.name(), "BatteryQuiet");
    assert_eq!(*bios.fan_levels.lock().unwrap(), (18, 16));

    // Switch back to AC -> returns to Aggressive (clamped to 54)
    assert!(runner.on_power_state_change(&platform, true).unwrap());
    assert!(!runner.is_alternate());
    assert_eq!(runner.name(), "Aggressive");
    assert_eq!(*bios.fan_levels.lock().unwrap(), (54, 54));

    assert!(runner.terminate(&platform).unwrap());
    assert!(!runner.is_enabled());
}

/// E2E-T5-002 [M3 EcDiffScanner]: Freeze-safe <100% sweep on all 23 boards, WRITE_REGISTERS exclusion,
/// return-to-idle verification, and unconditional RAII teardown on completion and cancellation.
#[test]
fn t5_002_m3_ec_diff_scanner_freeze_safe_exclusion_and_teardown() {
    // 1. Freeze-safe sweep profile never schedules 100% on any of the 23 freeze boards
    for board in MAX_FAN_FREEZE_BOARDS {
        let mut preset = PlatformPreset::default_2022();
        preset.product_id = (*board).to_string();
        let scanner = EcDiffScanner::new(
            Arc::new(MockEcIo::new([0u8; 256])),
            Arc::new(MockBiosClient::new(board)),
            Arc::new(MockClock::new()),
            &preset,
        );
        let (steps, skipped) = scanner.effective_sweep_profile();
        assert!(skipped, "Board {} must mark max step skipped", board);
        assert!(
            steps.iter().all(|&p| p <= FREEZE_SAFE_TOP_PERCENT),
            "Board {} must never sweep > {}%, got {:?}",
            board,
            FREEZE_SAFE_TOP_PERCENT,
            steps
        );
    }

    // 2. Run actual sweep on freeze board 8C30 -> set_max_fan(true) NEVER called & state restored
    let mut init_regs = [0u8; 256];
    init_regs[0x2C] = 22; // prior rate 0
    init_regs[0x2D] = 24; // prior rate 1
    init_regs[0x2E] = 22; // rate read 0
    init_regs[0x2F] = 24; // rate read 1
    init_regs[0x62] = 0x00; // prior manual OFF
    init_regs[0x63] = 42; // prior countdown
    let ec = Arc::new(MockEcIo::new(init_regs));
    let bios = Arc::new(MockBiosClient::new("8C30"));
    *bios.fan_levels.lock().unwrap() = (15, 17);

    let mut freeze_preset = PlatformPreset::default_2022();
    freeze_preset.product_id = "8C30".to_string();

    let sweep_cfg = SweepConfig {
        profile: vec![0, 50, 100],
        settle_duration: Duration::ZERO,
        tick_interval: Duration::ZERO,
        ..Default::default()
    };
    let scanner = EcDiffScanner::new(
        ec.clone(),
        bios.clone(),
        Arc::new(MockClock::new()),
        &freeze_preset,
    )
    .with_config(sweep_cfg.clone());

    let outcome = scanner.run_sweep(None, None).expect("Freeze-safe sweep");
    assert!(outcome.max_step_skipped_for_freeze);
    assert!(
        !bios.ops().iter().any(|op| op == "set_max_fan(true)"),
        "Freeze board must NEVER invoke set_max_fan(true): {:?}",
        bios.ops()
    );
    // Verify RAII FanStateGuard restored prior EC & BIOS state (prior_manual=false -> auto 255/255)
    assert_eq!(
        ec.get_reg(freeze_preset.manual_reg),
        freeze_preset.manual_value_off
    );
    assert_eq!(ec.get_reg(freeze_preset.countdown_reg), 42);
    assert_eq!(ec.get_reg(freeze_preset.fan_rate_write_reg0), 22);
    assert_eq!(ec.get_reg(freeze_preset.fan_rate_write_reg1), 24);
    assert_eq!(*bios.fan_levels.lock().unwrap(), (u8::MAX, u8::MAX));

    // 3. Cancellation with prior_manual=true restores prior manual levels (15, 17) and manual_on
    ec.set_reg(freeze_preset.manual_reg, freeze_preset.manual_value_on);
    *bios.fan_levels.lock().unwrap() = (15, 17);
    let cancel = AtomicBool::new(true);
    let cancelled = scanner.run_sweep(Some(&cancel), None);
    assert!(cancelled.is_err());
    assert_eq!(
        ec.get_reg(freeze_preset.manual_reg),
        freeze_preset.manual_value_on
    );
    assert_eq!(ec.get_reg(freeze_preset.countdown_reg), 42);
    assert_eq!(*bios.fan_levels.lock().unwrap(), (15, 17));

    // 4. Heuristic scan excludes all 10 WRITE_REGISTERS, detects LE16 0xB0/0xB2, and rejects
    //    a fake monotonic counter at 0x90 that fails to return to idle in verification dump.
    let make_dump = |cpu_rpm: u16, gpu_rpm: u16, counter_rpm: u16, write_val: u8| -> [u8; 256] {
        let mut d = [0u8; 256];
        for &wreg in &WRITE_REGISTERS {
            d[wreg as usize] = write_val;
        }
        d[0xB0] = (cpu_rpm & 0xFF) as u8;
        d[0xB1] = (cpu_rpm >> 8) as u8;
        d[0xB2] = (gpu_rpm & 0xFF) as u8;
        d[0xB3] = (gpu_rpm >> 8) as u8;
        d[0x90] = (counter_rpm & 0xFF) as u8;
        d[0x91] = (counter_rpm >> 8) as u8;
        d
    };
    let samples = vec![
        ScanSample::new(0, make_dump(1200, 1000, 1100, 10)),
        ScanSample::new(30, make_dump(2400, 2200, 2500, 25)),
        ScanSample::new(70, make_dump(3900, 3600, 4000, 40)),
        ScanSample::new(95, make_dump(5200, 4900, 5500, 54)),
    ];
    // Verification dump returns fans to idle, while fake counter keeps climbing to 6200!
    let verify = make_dump(1300, 1100, 6200, 10);
    let scan = EcDiffScanner::scan_samples(&samples, Some(&verify)).expect("Scan samples");
    assert!(scan.verification_used);
    assert!(scan.is_plausible());
    assert_eq!(scan.cpu_fan.as_ref().unwrap().offset, 0xB0);
    assert_eq!(
        scan.cpu_fan.as_ref().unwrap().mode,
        RpmEncoding::LittleEndian16
    );
    assert_eq!(scan.gpu_fan.as_ref().unwrap().offset, 0xB2);
    assert!(
        scan.all
            .iter()
            .all(|c| !WRITE_REGISTERS.contains(&c.offset)),
        "WRITE_REGISTERS must never appear in ScanResult::all"
    );
    assert!(
        scan.rejected_by_verification
            .iter()
            .any(|c| c.offset == 0x90),
        "Non-returning monotonic counter at 0x90 must be rejected by verification"
    );
}

/// E2E-T5-003 [M3 PowerPolicy]: ThermalPanic hysteresis, coordinated ExecutionStateBackend
/// between BatteryGlitchGuard and DisplayOffKeepAwakeGuard, resume grace, and heartbeat pause on battery.
#[test]
fn t5_003_m3_power_policy_thermal_panic_and_coordinated_guards() {
    let cfg = AppConfig {
        thermal_panic_enabled: true,
        thermal_panic_temperature: 95,
        thermal_panic_hysteresis: 5,
        battery_glitch_guard: true,
        battery_glitch_drop_percent: 20,
        battery_glitch_window_ms: 5000,
        battery_glitch_hold_ms: 10000,
        ac_flicker_guard: true,
        ac_flicker_hold_ms: 1000,
        ac_flicker_confirm_samples: 1,
        display_off_keep_awake: true,
        bios_heartbeat_interval_ms: 5000,
        bios_heartbeat_pause_on_battery: true,
        ..Default::default()
    };

    let power = Arc::new(MockPowerStatusSource::new(true, Some(90)));
    let clock = Arc::new(MockClock::new());
    let exec = RecordingExecBackend::new();

    let mut policy = PowerPolicy::with_backends(&cfg, power.clone(), clock.clone(), exec.clone());

    // Initial tick on AC at 70 C
    let d0 = policy.tick(Some(70));
    assert!(d0.is_on_ac);
    assert_eq!(d0.thermal_panic, ThermalPanicAction::None);
    assert!(!d0.thermal_panic_active);

    // ThermalPanic engages at >= 95 C, holds at 91 C, releases at <= 90 C
    let d_hot = policy.tick(Some(96));
    assert_eq!(d_hot.thermal_panic, ThermalPanicAction::EngageMaxFan);
    assert!(d_hot.thermal_panic_active);
    let d_hold = policy.tick(Some(91));
    assert_eq!(d_hold.thermal_panic, ThermalPanicAction::None);
    assert!(d_hold.thermal_panic_active);
    let d_cool = policy.tick(Some(90));
    assert_eq!(d_cool.thermal_panic, ThermalPanicAction::Release);
    assert!(!d_cool.thermal_panic_active);

    // Coordinated wake-lock: DisplayOff asserts ES_SYSTEM_REQUIRED
    assert!(policy.on_display_off());
    assert_eq!(
        exec.last_flags(),
        Some(ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG)
    );

    // Battery glitch drop 90% -> 5% triggers BatteryGlitchGuard hold too
    power.set_status(true, Some(5), 8);
    clock.advance(Duration::from_millis(500));
    let d_glitch = policy.tick(Some(60));
    assert_eq!(
        d_glitch.battery_glitch_event,
        BatteryGlitchEvent::GlitchAsserted {
            prior_percent: 90,
            current_percent: 5,
        }
    );
    assert!(d_glitch.battery_guard_held);

    // Releasing DisplayOff while BatteryGlitchGuard still holds MUST keep ES_SYSTEM_REQUIRED active
    assert!(policy.on_display_wake());
    assert_eq!(
        exec.last_flags(),
        Some(ES_CONTINUOUS_FLAG | ES_SYSTEM_REQUIRED_FLAG),
        "Releasing DisplayOff must not drop BatteryGlitchGuard wake-lock"
    );

    // After battery reading recovers to 90% and hold expires (10s), wake-lock releases to ES_CONTINUOUS
    power.set_status(true, Some(90), 8);
    clock.advance(Duration::from_secs(11));
    let d_rel = policy.tick(Some(60));
    assert_eq!(d_rel.battery_glitch_event, BatteryGlitchEvent::Released);
    assert!(!d_rel.battery_guard_held);
    assert_eq!(exec.last_flags(), Some(ES_CONTINUOUS_FLAG));

    // BIOS heartbeat fires on AC after interval
    assert!(d_rel.bios_heartbeat_due);

    // Resume grace pauses BIOS heartbeat until grace expires
    let ec = MockEcIo::new([0u8; 256]);
    policy.notify_resume_with_ec(Duration::from_secs(15), Some(&ec));
    assert!(policy.is_in_resume_grace());
    assert!(!policy.should_allow_bios_heartbeat());
    assert!(ec.is_in_resume_grace());

    clock.advance(Duration::from_secs(16));
    let d_after_grace = policy.tick(Some(55));
    assert!(!d_after_grace.in_resume_grace);
    assert!(d_after_grace.bios_heartbeat_due);

    // Transition to Battery pauses BIOS heartbeat when bios_heartbeat_pause_on_battery == true
    power.set_status(false, Some(85), 1);
    let _ = policy.tick(Some(55));
    clock.advance(Duration::from_secs(2));
    let d_batt = policy.tick(Some(55));
    assert_eq!(d_batt.ac_transition, AcTransition::ToBattery);
    assert!(!d_batt.is_on_ac);
    clock.advance(Duration::from_secs(10));
    let d_batt_hb = policy.tick(Some(55));
    assert!(
        !d_batt_hb.bios_heartbeat_due,
        "BIOS heartbeat must pause on battery"
    );
}

/// E2E-T5-004 [M3 BatteryCareClient]: Mock WMI InstrumentedBIOS query/set + error codes + legacy 0x24 fallback.
#[test]
fn t5_004_m3_battery_care_mock_wmi_and_legacy_0x24() {
    let transport = Arc::new(MockBatteryTransport::new(vec![
        (BATTERY_CARE_SETTING_NAME, "50%,*80%,100%"),
        ("Adaptive Battery Optimizer", "*Enabled,Disabled"),
        ("Fast Boot", "*Enabled,Disabled"),
    ]));
    let client =
        WmiBatteryCareClient::with_transport(Box::new(SharedBatteryTransport(transport.clone())));

    // Lists only battery settings (2 of 3)
    let battery_settings = client
        .list_battery_settings()
        .expect("List battery settings");
    assert_eq!(battery_settings.len(), 2);
    assert_eq!(battery_settings[0].active_value, "80%");

    // Current limit parses starred 80%
    assert_eq!(
        client.get_battery_care_limit().expect("Get limit"),
        Some(BatteryCareLimit::Percent80)
    );

    // Set limit 50% with optional BIOS password -> return code 0 succeeds
    client
        .set_battery_care_limit(BatteryCareLimit::Percent50, Some("biospass"))
        .expect("Set 50%");
    assert_eq!(
        transport.calls.lock().unwrap().as_slice(),
        &[(
            BATTERY_CARE_SETTING_NAME.to_string(),
            "50%".to_string(),
            "biospass".to_string(),
        )]
    );

    // Non-zero return code (6 = Access Denied) returns structured error
    *transport.return_code.lock().unwrap() = 6;
    let err = client
        .set_battery_care_limit(BatteryCareLimit::Percent100, None)
        .unwrap_err();
    assert!(err.to_string().contains("Access denied"));

    // Legacy hpqBIntM BIOS 0x24 fallback routes through BiosCmd::Default (0x20008), cmd_type 0x24
    let bios = MockBiosClient::new("8746");
    legacy_set_battery_care(&bios, true).expect("Legacy set");
    let _ = legacy_get_battery_care(&bios).expect("Legacy get");
    let expected_op = format!("send_raw(0x{:X},0x24)", BiosCmd::Default as u32);
    assert_eq!(
        bios.ops().iter().filter(|op| *op == &expected_op).count(),
        2
    );
}

/// E2E-T5-005 [M3 Win32TaskScheduler]: Task Scheduler v1.2 XML structure, XML escaping, and enabled parsing.
#[test]
fn t5_005_m3_win32_task_scheduler_xml_and_escaping() {
    let gui_spec =
        TaskDefinitionSpec::for_kind(TaskKind::Gui, r"C:\Apps & Tools\<Omen>\omenmon.exe");
    let gui_xml = build_task_xml(&gui_spec);
    assert!(gui_xml.contains("<LogonTrigger>"));
    assert!(gui_xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
    assert!(gui_xml.contains("<LogonType>InteractiveToken</LogonType>"));
    assert!(gui_xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    assert!(gui_xml.contains("C:\\Apps &amp; Tools\\&lt;Omen&gt;\\omenmon.exe"));
    assert!(gui_xml.contains("<Arguments>-Run Gui</Arguments>"));
    assert!(parse_task_enabled_from_xml(&gui_xml));

    for kind in [TaskKind::Key, TaskKind::Mux] {
        let mut spec = TaskDefinitionSpec::for_kind(kind, r"C:\OmenMon\omenmon.exe");
        spec.enabled = false;
        let xml = build_task_xml(&spec);
        assert!(!xml.contains("<LogonTrigger>"));
        assert!(xml.contains("<Triggers />"));
        assert!(!parse_task_enabled_from_xml(&xml));
    }

    // Omitted <Settings><Enabled> defaults to true per Windows Task Scheduler schema
    assert!(parse_task_enabled_from_xml(
        "<Task><Settings><Priority>7</Priority></Settings></Task>"
    ));
}

// ============================================================================
// Tier 5B: Production M5 Headless HardwareActor & IoMon.ttf Rasterizer (2 tests)
// ============================================================================

/// E2E-T5-006 [M5 HardwareActor]: 0..100 -> 0..54/55 slider scaling, 4-zone RGB HP order preservation,
/// read-then-toggle backlight, and Resume/AC power events.
#[test]
fn t5_006_m5_hardware_actor_scaling_4zone_rgb_and_power_events() {
    // Helper to build headless ActorDeps with deterministic mocks
    let make_deps = |board_id: &str, ec: Arc<MockEcIo>, bios: Arc<MockBiosClient>| -> ActorDeps {
        let cfg = AppConfig {
            fan_data_pipe_server: false,
            ..Default::default()
        };
        let platform =
            Platform::from_config_and_interfaces(board_id, &cfg, Some(bios), Some(ec), None);
        ActorDeps {
            platform,
            config: cfg,
            config_path: None,
            autocal_path: None,
            battery_care: None,
            display: MockDisplayController::new(165),
            task_scheduler: Some(Arc::new(MockTaskSchedulerBackend::new())),
            wmi: Some(Arc::new(MockWmiSysInfo::with_product(
                board_id,
                "SN-SECRET-999",
            ))),
            power_source: Arc::new(MockPowerStatusSource::new(true, Some(92))),
            exec_state: RecordingExecBackend::new(),
            clock: Arc::new(MockClock::new()),
            fan_data_pipe_name: Some(unique_fan_data_pipe_name()),
            poll_interval: Duration::from_secs(60),
            autocal_sweep_config: None,
            update_transport: None,
            current_exe_override: None,
            startup_auto_check_delay: Duration::ZERO,
        }
    };

    // 1. Freeze board 8C30: 100% -> 54, 50% -> 27
    let ec_freeze = Arc::new(MockEcIo::new([0u8; 256]));
    let bios_freeze = Arc::new(MockBiosClient::new("8C30"));
    let (tx_f, rx_f) = mpsc::channel();
    let actor_f = HardwareActor::spawn_with_deps(
        make_deps("8C30", ec_freeze, bios_freeze.clone()),
        move |s| {
            let _ = tx_f.send(s);
        },
    );
    let init_f = wait_snapshot(&rx_f);
    assert!(init_f.has_max_fan_freeze);
    assert_eq!(init_f.fan_writable_ceiling, 54);

    actor_f.send(ActorCommand::SetManualFanPercent(100));
    let snap_100 = wait_snapshot(&rx_f);
    assert_eq!(snap_100.fan_levels, (54, 54));
    assert_eq!(*bios_freeze.fan_levels.lock().unwrap(), (54, 54));

    actor_f.send(ActorCommand::SetManualFanPercent(50));
    let snap_50 = wait_snapshot(&rx_f);
    assert_eq!(snap_50.fan_levels, (27, 27));
    actor_f.shutdown();

    // 2. Normal board 8BCD: 100% -> 55, 4-zone RGB order preservation, Resume & AC events
    let mut regs = [0u8; 256];
    regs[0x57] = 58;
    let ec_norm = Arc::new(MockEcIo::new(regs));
    let bios_norm = Arc::new(MockBiosClient::new("8BCD"));
    *bios_norm.color_table.lock().unwrap() = ColorTable {
        zone_count: 3,
        zones: [
            RgbColor::new(11, 22, 33),    // Zone 0: Right
            RgbColor::new(44, 55, 66),    // Zone 1: Mid
            RgbColor::new(77, 88, 99),    // Zone 2: Left
            RgbColor::new(100, 110, 120), // Zone 3: WASD
        ],
    };
    *bios_norm.backlight.lock().unwrap() = Backlight::On;

    let (tx_n, rx_n) = mpsc::channel();
    let actor_n = HardwareActor::spawn_with_deps(
        make_deps("8BCD", ec_norm.clone(), bios_norm.clone()),
        move |s| {
            let _ = tx_n.send(s);
        },
    );
    let init_n = wait_snapshot(&rx_n);
    assert!(!init_n.has_max_fan_freeze);
    assert_eq!(init_n.fan_writable_ceiling, 55);

    // 100% slider -> 55
    actor_n.send(ActorCommand::SetManualFanPercent(100));
    let snap_n100 = wait_snapshot(&rx_n);
    assert_eq!(snap_n100.fan_levels, (55, 55));

    // Update Zone 1 (Mid) only -> Zones 0, 2, 3 preserved in HP canonical order
    actor_n.send(ActorCommand::SetZoneColor {
        zone: 1,
        color: RgbColor::new(200, 10, 250),
    });
    let snap_rgb = wait_snapshot(&rx_n);
    assert_eq!(snap_rgb.color_table.zones[0], RgbColor::new(11, 22, 33));
    assert_eq!(snap_rgb.color_table.zones[1], RgbColor::new(200, 10, 250));
    assert_eq!(snap_rgb.color_table.zones[2], RgbColor::new(77, 88, 99));
    assert_eq!(snap_rgb.color_table.zones[3], RgbColor::new(100, 110, 120));

    // Backlight toggle reads BIOS (On) then writes Off
    actor_n.send(ActorCommand::ToggleBacklight);
    let snap_bl = wait_snapshot(&rx_n);
    assert!(!snap_bl.backlight_enabled);
    assert_eq!(*bios_norm.backlight.lock().unwrap(), Backlight::Off);

    // Resume event arms 15s EC & policy grace; AC event succeeds cleanly
    actor_n.send(ActorCommand::PowerEvent(PowerEvent::Resume));
    let snap_res = wait_snapshot(&rx_n);
    assert!(snap_res.guards.in_resume_grace);
    assert!(ec_norm.is_in_resume_grace());

    actor_n.send(ActorCommand::PowerEvent(PowerEvent::AcChange));
    let _snap_ac = wait_snapshot(&rx_n);

    actor_n.shutdown();
}

/// E2E-T5-007 [M5 IoMon.ttf Rasterization]: Dynamic RGBA tray badge generation across
/// temperature ranges, °C/°F formatting, background modes, and tiny size clamping.
#[test]
fn t5_007_m5_iomon_ttf_badge_rasterization_and_extremes() {
    assert_eq!(celsius_to_fahrenheit(0), 32);
    assert_eq!(celsius_to_fahrenheit(100), 212);
    assert_eq!(format_badge_text(0, false), "--");
    assert_eq!(format_badge_text(99, false), "99");
    assert_eq!(format_badge_text(120, false), "120");
    assert_eq!(format_badge_text(99, true), "210");

    for &(temp, fahrenheit, has_bg) in &[
        (0u8, false, false),
        (42u8, false, false),
        (68u8, false, true),
        (95u8, false, true),
        (95u8, true, false),
        (99u8, true, true),
    ] {
        let icon = render_temperature_badge(temp, fahrenheit, has_bg, DEFAULT_ICON_SIZE)
            .expect("Rasterize IoMon.ttf badge");
        assert_eq!(icon.width, DEFAULT_ICON_SIZE);
        assert_eq!(icon.height, DEFAULT_ICON_SIZE);
        assert_eq!(
            icon.rgba.len(),
            (DEFAULT_ICON_SIZE * DEFAULT_ICON_SIZE * 4) as usize
        );
        assert!(
            icon.non_transparent_pixels() > 10,
            "Badge for ({}, F={}, bg={}) rendered blank",
            temp,
            fahrenheit,
            has_bg
        );
    }

    // Extreme tiny size (0 or 4) clamps cleanly to >= 16 without panic
    let clamped = render_temperature_badge(55, false, true, 0).expect("Clamped size");
    assert_eq!(clamped.width, 16);
    assert_eq!(clamped.height, 16);
    assert_eq!(clamped.rgba.len(), 16 * 16 * 4);
}

// ============================================================================
// Tier 5C: Adversarial Fuzz & Stress Tests (4 tests)
// ============================================================================

/// E2E-T5-008 [Adversarial XML]: XXE, billion-laughs, truncated XML, deep nesting,
/// and numeric overflows are safely rejected without panics across all XML parsers.
#[test]
fn t5_008_adversarial_xml_xxe_truncated_and_malformed_fuzz() {
    let deep_nested = format!("{}<OmenMon/>{}", "<a>".repeat(200), "</a>".repeat(200));
    let adversarial_payloads: &[&str] = &[
        "",
        "   \r\n\t  ",
        "not xml at all <<<>>>",
        "<?xml version=\"1.0\"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM \"file:///C:/Windows/win.ini\">]><OmenMon><Config><FanProgramDefault>&xxe;</FanProgramDefault></Config></OmenMon>",
        "<!DOCTYPE lolz [<!ENTITY lol \"lol\"><!ENTITY lol2 \"&lol;&lol;&lol;&lol;\">]><OmenMon>&lol2;</OmenMon>",
        "<OmenMon><Config><AutoConfig>true</AutoConfig>", // truncated unclosed
        "<OmenMon><Models><Model><ProductId>8BCD</ProductId><TempCpuReg>999999999999999999999</TempCpuReg></Model></Models></OmenMon>",
        "<OmenMon><Models><Model><ProductId>8BCD</ProductId><TempCpuReg>-50</TempCpuReg></Model></Models></OmenMon>",
        "<OmenMonAutoCal><ProductId>8BCD</ProductId><CpuReg>0xB0</CpuReg>", // truncated autocal
        "<!DOCTYPE x><OmenMonAutoCal><ProductId>8BCD</ProductId></OmenMonAutoCal>",
        "<OmenMonFanProfile><Name>Broken</Name><Levels><Level><Temperature>70</Temperature>", // truncated profile
        "<!DOCTYPE x><OmenMonFanProfile><Name>XXE</Name></OmenMonFanProfile>",
        &deep_nested,
    ];

    for payload in adversarial_payloads {
        // Must NEVER panic; malformed/XXE/truncated payloads return Err cleanly
        let cfg_res = AppConfig::from_xml_str(payload);
        if payload.contains("<!DOCTYPE")
            || payload.trim().is_empty()
            || !payload.contains("</OmenMon>")
        {
            assert!(
                cfg_res.is_err(),
                "AppConfig::from_xml_str should reject adversarial payload: {}",
                &payload[..payload.len().min(80)]
            );
        }

        let models_res = parse_models_from_xml(payload);
        if payload.contains("<!DOCTYPE")
            || payload.trim().is_empty()
            || !payload.contains("</OmenMon>")
        {
            assert!(
                models_res.is_empty(),
                "parse_models_from_xml should return empty map on adversarial payload"
            );
        }

        let ac_res = parse_autocal_xml(payload);
        assert!(
            ac_res.is_err(),
            "parse_autocal_xml should reject non-valid payload: {}",
            &payload[..payload.len().min(80)]
        );

        let mut cfg = AppConfig::default();
        let prof_res = cfg.import_fan_program_from_str(payload);
        assert!(
            prof_res.is_err(),
            "import_fan_program_from_str should reject adversarial payload"
        );

        // Task Scheduler enabled parser must never panic on any malformed input
        let _ = parse_task_enabled_from_xml(payload);
    }
}

/// E2E-T5-009 [Adversarial Bounds]: Extreme temperatures (0..=255), durations (u64::MAX),
/// invalid curves, and degenerate ThermalPanic thresholds never panic or overflow.
#[test]
fn t5_009_adversarial_extreme_temps_durations_and_curve_bounds() {
    // 1. FanCurve error rejections
    assert_eq!(FanCurve::from_points(&[], 55), Err(FanCurveError::Empty));
    assert_eq!(
        FanCurve::from_points(&[FanCurvePoint::new(100, 30, 30)], 55),
        Err(FanCurveError::TemperatureOutOfRange(100))
    );
    assert_eq!(
        FanCurve::from_points(&[FanCurvePoint::new(u8::MAX, 30, 30)], 55),
        Err(FanCurveError::TemperatureOutOfRange(u8::MAX))
    );
    assert_eq!(
        FanCurve::from_points(&[FanCurvePoint::new(50, 56, 30)], 55),
        Err(FanCurveError::CpuLevelOutOfRange { level: 56, max: 55 })
    );
    assert_eq!(
        FanCurve::from_points(&[FanCurvePoint::new(50, 30, 55)], 54),
        Err(FanCurveError::GpuLevelOutOfRange { level: 55, max: 54 })
    );
    assert_eq!(
        FanCurve::from_points(
            &[
                FanCurvePoint::new(60, 20, 20),
                FanCurvePoint::new(60, 35, 35)
            ],
            55
        ),
        Err(FanCurveError::DuplicateTemperature(60))
    );

    // Valid curve evaluated across full 0..=255 u8 temperature space without panic
    let curve = FanCurve::from_points(
        &[
            FanCurvePoint::new(0, 0, 0),
            FanCurvePoint::new(55, 25, 22),
            FanCurvePoint::new(99, 54, 54),
        ],
        54,
    )
    .expect("Valid curve")
    .with_hysteresis(u8::MAX);
    for t in 0..=u8::MAX {
        let [c, g] = curve.evaluate_levels(t);
        assert!(c <= 54 && g <= 54);
        let ([ch, gh], _) = curve.evaluate_levels_with_hysteresis(t, Some(99));
        assert!(ch <= 54 && gh <= 54);
    }

    // 2. Degenerate ThermalPanicGuard configs are safely disabled (no panic / stuck panic)
    for (trigger, hyst) in [(0u8, 0u8), (0, 5), (90, 90), (90, 95), (u8::MAX, u8::MAX)] {
        let mut guard = ThermalPanicGuard::new(true, trigger, hyst);
        assert!(!guard.is_effectively_enabled());
        assert_eq!(guard.evaluate(u8::MAX), ThermalPanicAction::None);
        assert_eq!(guard.evaluate(0), ThermalPanicAction::None);
        assert!(!guard.is_active());
    }

    // 3. EmbeddedController::notify_resume(u64::MAX) does not overflow Instant::now() + dur
    let ec = EmbeddedController::with_backends(
        Box::new(MockEcPortIo::new([0u8; 256])),
        Box::new(MockEcLockBackend::new()),
    );
    ec.notify_resume(u64::MAX);
    assert!(ec.is_in_resume_grace());
    ec.notify_resume(0);
    assert!(!ec.is_in_resume_grace());

    // 4. PowerPolicy::notify_resume(Duration::MAX) does not overflow Instant
    let mut policy = PowerPolicy::with_backends(
        &AppConfig::default(),
        Arc::new(MockPowerStatusSource::new(true, Some(100))),
        Arc::new(MockClock::new()),
        RecordingExecBackend::new(),
    );
    policy.notify_resume(Duration::MAX);
    let _ = policy.tick(Some(u8::MAX));
}

/// E2E-T5-010 [Adversarial Pipe Storm]: 8-thread concurrent connect/disconnect storm + stalled client
/// against production FanDataPipeServer under continuous publishing, followed by prompt stop().
#[test]
fn t5_010_adversarial_concurrent_fandata_pipe_connect_disconnect_storm() {
    let pipe_name = unique_fan_data_pipe_name();
    let server = Arc::new(
        FanDataPipeServer::with_pipe_name(&pipe_name).with_write_timeout(Duration::from_millis(25)),
    );
    server.start_listening().expect("Start FanDataPipeServer");
    server.publish(2000, 1800);

    // Keep one stalled client that NEVER reads to verify overlapped timeout pruning under load
    let _stalled = FanDataTestClient::connect(&pipe_name).expect("Connect stalled client");
    assert!(wait_for_fandata_clients(&server, 1, Duration::from_secs(2)));

    // Spawn 6 churn threads connecting, reading 1 cached frame, and abruptly dropping
    let mut workers = Vec::new();
    for tid in 0..6usize {
        let p = pipe_name.clone();
        workers.push(thread::spawn(move || {
            let mut frames_ok = 0usize;
            for _ in 0..15 {
                if let Ok(mut client) = FanDataTestClient::connect(&p) {
                    if let Ok(frame) = client.read_line_json() {
                        assert!(frame.cpu >= 1500 && frame.gpu >= 1500);
                        frames_ok += 1;
                    }
                    drop(client);
                }
            }
            assert!(
                frames_ok > 0,
                "Churn thread {} should receive at least one valid frame",
                tid
            );
        }));
    }

    // Continuously publish 250 ticks while clients churn and stalled client overflows its 4KB buffer
    let pub_start = Instant::now();
    for i in 0..250i32 {
        server.publish(2000 + i, 1800 + i);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        pub_start.elapsed() < Duration::from_secs(10),
        "Publisher blocked excessively during pipe storm"
    );

    for w in workers {
        w.join().expect("Churn worker panicked");
    }

    let stop_start = Instant::now();
    server.stop();
    assert!(!server.is_running());
    assert_eq!(server.client_count(), 0);
    assert!(
        stop_start.elapsed() < Duration::from_secs(1),
        "FanDataPipeServer::stop() took too long after storm"
    );
}

/// E2E-T5-011 [Adversarial IPC Storm]: Concurrent invalid, oversized, control-char, and valid
/// commands hammered against production IpcServer without panics, hangs, or server death.
#[test]
fn t5_011_adversarial_gui_ipc_invalid_oversized_and_concurrent_storm() {
    let pipe_name = unique_gui_ipc_pipe_name();
    let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
    let rx = Arc::clone(&received);
    let server = IpcServer::with_pipe_name(&pipe_name, move |cmd| {
        rx.lock().unwrap().push(cmd);
    });
    assert!(server.is_running());

    let mut workers = Vec::new();
    for tid in 0..4usize {
        let p = pipe_name.clone();
        workers.push(thread::spawn(move || {
            let payloads = [
                ("show\n", true),
                ("fanmax=maybe\n", false),
                ("fanmode=\n", false),
                ("\0\0\r\n", false),
                ("DROP TABLE fans;\n", false),
                ("  FANMAX=off  \r\n", true),
                ("fanmode=Performance\n", true),
                ("toggle\n", true),
            ];
            for round in 0..4 {
                for &(payload, expect_ok) in &payloads {
                    let reply = send_gui_ipc_message(&p, payload).unwrap_or_else(|e| {
                        panic!("Worker {} round {} send failed: {}", tid, round, e)
                    });
                    if expect_ok {
                        assert_eq!(reply, "OK\n", "Expected OK for valid payload");
                    } else {
                        assert!(
                            reply.starts_with("ERR:"),
                            "Expected ERR for invalid payload {:?}, got {:?}",
                            payload,
                            reply
                        );
                    }
                }
            }
        }));
    }

    for w in workers {
        w.join().expect("IPC storm worker panicked");
    }

    // Oversized >512B message triggers ERROR_MORE_DATA on 512B message-mode buffer:
    // server must safely reject/drop it without crashing and immediately handle follow-up commands.
    let oversized = format!("fanmode={}\n", "X".repeat(900));
    let _ = send_gui_ipc_message(&pipe_name, &oversized);
    assert_eq!(
        send_gui_ipc_message(&pipe_name, "quit\n").expect("Follow-up after oversized"),
        "OK\n"
    );

    // 4 workers * 4 rounds * 4 valid commands + 1 follow-up quit = 65 valid commands dispatched
    assert_eq!(received.lock().unwrap().len(), 65);

    let stop_start = Instant::now();
    server.stop();
    assert!(!server.is_running());
    assert!(
        stop_start.elapsed() < Duration::from_secs(1),
        "IpcServer::stop() must complete promptly after concurrent storm"
    );
}

// ============================================================================
// Tier 5D: Post-M6 Core, CLI & GUI Hardening Regression Tests (8 tests)
// ============================================================================

struct SharedBiosTransport(Arc<MockBiosTransport>);

impl BiosTransport for SharedBiosTransport {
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

struct MockSchtasksRunner {
    tasks: Mutex<HashSet<String>>,
}

impl MockSchtasksRunner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            tasks: Mutex::new(HashSet::new()),
        })
    }
}

struct SharedSchtasksRunner(Arc<MockSchtasksRunner>);

impl SchtasksRunner for SharedSchtasksRunner {
    fn run(&self, args: &[String]) -> CoreResult<CommandOutput> {
        let cmd = args.first().map(|s| s.as_str()).unwrap_or("");
        let tn = args
            .windows(2)
            .find(|w| w[0].eq_ignore_ascii_case("/TN"))
            .map(|w| w[1].clone())
            .unwrap_or_default();
        let mut tasks = self.0.tasks.lock().unwrap();
        match cmd {
            "/Create" => {
                tasks.insert(tn);
                Ok(CommandOutput {
                    success: true,
                    exit_code: Some(0),
                    stdout: "SUCCESS".into(),
                    stderr: String::new(),
                })
            }
            "/Delete" => {
                tasks.remove(&tn);
                Ok(CommandOutput {
                    success: true,
                    exit_code: Some(0),
                    stdout: "SUCCESS".into(),
                    stderr: String::new(),
                })
            }
            "/Query" => {
                if tasks.contains(&tn) {
                    Ok(CommandOutput {
                        success: true,
                        exit_code: Some(0),
                        stdout: "<Task><Settings><Enabled>true</Enabled></Settings></Task>".into(),
                        stderr: String::new(),
                    })
                } else {
                    Ok(CommandOutput {
                        success: false,
                        exit_code: Some(1),
                        stdout: String::new(),
                        stderr: "ERROR: The system cannot find the file specified.".into(),
                    })
                }
            }
            _ => Ok(CommandOutput {
                success: true,
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
        }
    }
}

struct MockWmiSubBackend {
    installed: Mutex<HashSet<String>>,
    install_calls: Mutex<Vec<String>>,
    remove_calls: Mutex<Vec<String>>,
}

impl MockWmiSubBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            installed: Mutex::new(HashSet::new()),
            install_calls: Mutex::new(Vec::new()),
            remove_calls: Mutex::new(Vec::new()),
        })
    }
}

struct SharedWmiSubBackend(Arc<MockWmiSubBackend>);

impl WmiSubscriptionBackend for SharedWmiSubBackend {
    fn install_subscription(&self, spec: &PermanentSubscriptionSpec) -> CoreResult<()> {
        self.0
            .install_calls
            .lock()
            .unwrap()
            .push(spec.filter_name.clone());
        self.0
            .installed
            .lock()
            .unwrap()
            .insert(spec.filter_name.clone());
        Ok(())
    }

    fn remove_subscription(&self, spec: &PermanentSubscriptionSpec) -> CoreResult<()> {
        self.0
            .remove_calls
            .lock()
            .unwrap()
            .push(spec.filter_name.clone());
        self.0.installed.lock().unwrap().remove(&spec.filter_name);
        Ok(())
    }

    fn has_subscription(&self, spec: &PermanentSubscriptionSpec) -> CoreResult<bool> {
        Ok(self.0.installed.lock().unwrap().contains(&spec.filter_name))
    }
}

struct SharedEcPortIo(Arc<MockEcPortIo>);

impl EcPortIo for SharedEcPortIo {
    fn read_io_port(&self, port: u32) -> EcResult<u8> {
        self.0.read_io_port(port)
    }

    fn write_io_port(&self, port: u32, val: u8) -> EcResult<()> {
        self.0.write_io_port(port, val)
    }
}

struct FailingByteEcIo {
    word_reads: AtomicUsize,
}

impl EcIo for FailingByteEcIo {
    fn read_byte(&self, _reg: u8) -> EcResult<u8> {
        Err(EcError::ExecuteFailed("injected byte read failure".into()))
    }

    fn read_word(&self, _reg: u8) -> EcResult<u16> {
        self.word_reads.fetch_add(1, Ordering::SeqCst);
        Ok(4321)
    }

    fn write_byte(&self, reg: u8, _val: u8) -> EcResult<()> {
        Err(EcError::WriteFailed(reg, "read-only mock".into()))
    }

    fn write_word(&self, reg: u8, _val: u16) -> EcResult<()> {
        Err(EcError::WriteFailed(reg, "read-only mock".into()))
    }

    fn dump(&self) -> EcResult<[u8; 256]> {
        Ok([0u8; 256])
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

/// E2E-T5-012 [Core Regression]: TNT2-TNT5 Use="true" survives OmenMon.xml save/reload roundtrip,
/// and EmbeddedController::read_word(0xFF)/write_word(0xFF, ...) fail with InvalidRegister without 0x00 wrap.
#[test]
fn t5_012_core_tnt_opt_in_xml_roundtrip_and_ec_0xff_word_guard() {
    let ws = TempWorkspace::new().expect("Create temp workspace");
    let xml_path = ws.file_path("OmenMon.xml");

    let mut cfg = AppConfig::default();
    for sensor in &mut cfg.temperature_sensors {
        if matches!(sensor.name.as_str(), "TNT2" | "TNT3" | "TNT4" | "TNT5") {
            assert!(
                !sensor.use_flag,
                "{} must default to Use=false",
                sensor.name
            );
            sensor.use_flag = true;
        }
    }

    let xml_text = cfg.to_xml_string().expect("Serialize OmenMon.xml");
    for name in ["TNT2", "TNT3", "TNT4", "TNT5"] {
        assert!(
            xml_text.contains(&format!("Name=\"{}\"", name)) && xml_text.contains("Use=\"true\""),
            "Serialized XML must persist Use=\"true\" for {}",
            name
        );
    }

    cfg.save_to_path(&xml_path).expect("Save OmenMon.xml");
    let reloaded = AppConfig::load_from_path(&xml_path).expect("Reload OmenMon.xml");
    for name in ["TNT2", "TNT3", "TNT4", "TNT5"] {
        let s = reloaded
            .temperature_sensors
            .iter()
            .find(|s| s.name == name)
            .expect(name);
        assert!(
            s.use_flag,
            "Opted-in {} Use=\"true\" must survive save -> reload roundtrip",
            name
        );
    }

    // EC 0xFF word boundary guard: must reject BEFORE lock or port I/O (no wrap to 0x00)
    let mut initial = [0u8; 256];
    initial[0x00] = 0xAA;
    initial[0xFF] = 0x55;
    let port_io = Arc::new(MockEcPortIo::new(initial));
    let lock = MockEcLockBackend::new();
    let ec = EmbeddedController::with_backends(
        Box::new(SharedEcPortIo(port_io.clone())),
        Box::new(lock.clone()),
    );

    let read_err = ec.read_word(0xFF).unwrap_err();
    assert!(
        matches!(read_err, EcError::InvalidRegister(0xFF, _)),
        "read_word(0xFF) must return EcError::InvalidRegister(0xFF, ..), got {:?}",
        read_err
    );
    let write_err = ec.write_word(0xFF, 0x1234).unwrap_err();
    assert!(
        matches!(write_err, EcError::InvalidRegister(0xFF, _)),
        "write_word(0xFF, 0x1234) must return EcError::InvalidRegister(0xFF, ..), got {:?}",
        write_err
    );
    assert_eq!(
        lock.lock_count(),
        0,
        "0xFF word rejection must happen before acquiring EC lock"
    );
    assert_eq!(
        port_io.write_count(),
        0,
        "0xFF word rejection must emit zero EC port writes"
    );
    let snap = port_io.regs_snapshot();
    assert_eq!(
        snap[0x00], 0xAA,
        "EC register 0x00 must not be corrupted by 0xFF wrap"
    );
    assert_eq!(snap[0xFF], 0x55, "EC register 0xFF must remain untouched");
}

/// E2E-T5-013 [Core Regression]: KbdType::PerKeyRgb (3) is excluded from has_backlight/has_kbd_color_support,
/// and WmiBatteryCareClient handles Adaptive Battery Extender (Enable/Disable, CurrentValue, rejects 50%).
#[test]
fn t5_013_core_per_key_rgb_exclusion_and_adaptive_battery_extender() {
    // 1. PerKeyRgb (3) excluded from has_backlight() & has_kbd_color_support()
    let transport = Arc::new(MockBiosTransport::new());
    // Queue PerKeyRgb (3) for calls to get_kbd_type (BiosCmd::Default, 0x2B)
    transport.push_response(BiosCmd::Default, 0x2B, Ok((0, vec![3, 0, 0, 0])));
    transport.push_response(BiosCmd::Default, 0x2B, Ok((0, vec![3, 0, 0, 0])));
    transport.push_response(BiosCmd::Default, 0x2B, Ok((0, vec![3, 0, 0, 0])));
    // Even if Keyboard 0x01 would claim support, PerKeyRgb must short-circuit to false!
    transport.push_response(BiosCmd::Keyboard, 0x01, Ok((0, vec![1, 0, 0, 0])));
    let bios = BiosSession::with_transport(
        Box::new(SharedBiosTransport(transport.clone())),
        "8BCD",
        Arc::new(MockClock::new()),
    );
    assert_eq!(bios.get_kbd_type().expect("GetKbdType"), KbdType::PerKeyRgb);
    assert!(
        !bios.has_backlight().expect("HasBacklight"),
        "KbdType::PerKeyRgb must return has_backlight() == false"
    );
    assert!(
        !bios.has_kbd_color_support().expect("HasKbdColorSupport"),
        "KbdType::PerKeyRgb must return has_kbd_color_support() == false"
    );
    assert!(
        transport
            .calls()
            .iter()
            .all(|c| c.cmd != BiosCmd::Keyboard as u32),
        "PerKeyRgb short-circuit must avoid ACPI Keyboard backlight/color calls"
    );

    // 2. Adaptive Battery Extender (Enable/Disable, CurrentValue preference, 50% rejected)
    assert_eq!(
        select_hp_bios_setting_value(Some("Enable,Disable".into()), Some("Enable".into())),
        "Enable"
    );
    assert_eq!(
        select_hp_bios_setting_value(Some("50%,*80%,100%".into()), Some("80%".into())),
        "50%,*80%,100%"
    );

    let bat_transport = Arc::new(MockBatteryTransport::new(vec![
        (ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME, "Enable"),
        ("Fast Boot", "*Enabled,Disabled"),
    ]));
    let client = WmiBatteryCareClient::with_transport(Box::new(SharedBatteryTransport(
        bat_transport.clone(),
    )));

    assert_eq!(
        client
            .detected_setting_name()
            .expect("Detect setting")
            .as_deref(),
        Some(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME)
    );
    assert_eq!(
        client.get_adaptive_battery_extender().expect("Get ABE"),
        Some(true)
    );
    assert_eq!(
        client.get_battery_care_limit().expect("Get ABE as limit"),
        Some(BatteryCareLimit::Percent80)
    );

    // 50% is unsupported on Adaptive Battery Extender and must fail cleanly without WMI write
    assert!(
        client
            .set_battery_care_limit(BatteryCareLimit::Percent50, None)
            .is_err()
    );
    assert!(bat_transport.calls.lock().unwrap().is_empty());

    // 80% -> "Enable", 100% -> "Disable"
    client
        .set_battery_care_limit(BatteryCareLimit::Percent80, Some("pw"))
        .expect("Set ABE Enable");
    client
        .set_battery_care_limit(BatteryCareLimit::Percent100, None)
        .expect("Set ABE Disable");
    assert_eq!(
        bat_transport.calls.lock().unwrap().as_slice(),
        &[
            (
                ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME.to_string(),
                "Enable".to_string(),
                "pw".to_string()
            ),
            (
                ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME.to_string(),
                "Disable".to_string(),
                String::new()
            ),
        ]
    );
}

/// E2E-T5-014 [Core Regression]: Win32TaskScheduler with WmiSubscriptionBackend installs/removes
/// permanent WMI subscriptions for Key and Mux while skipping them for Gui.
#[test]
fn t5_014_core_task_scheduler_wmi_subscription_lifecycle() {
    let ws = TempWorkspace::new().expect("Create temp workspace");
    let schtasks = MockSchtasksRunner::new();
    let wmi_sub = MockWmiSubBackend::new();

    let scheduler = Win32TaskScheduler::with_runner(
        PathBuf::from(r"C:\OmenMon\omenmon.exe"),
        "OmenMon",
        Box::new(SharedSchtasksRunner(schtasks)),
    )
    .with_temp_dir(ws.path().to_path_buf())
    .with_subscription_backend(Box::new(SharedWmiSubBackend(wmi_sub.clone())));

    // Key & Mux install/remove permanent WMI subscriptions
    for kind in [TaskKind::Key, TaskKind::Mux] {
        scheduler.set_enabled(kind, true).expect("Enable task");
        assert!(
            scheduler.has_wmi_subscription(kind).expect("Check sub"),
            "{:?} must install a permanent WMI subscription",
            kind
        );
        scheduler.set_enabled(kind, false).expect("Disable task");
        assert!(
            !scheduler
                .has_wmi_subscription(kind)
                .expect("Check sub removed"),
            "{:?} must remove its permanent WMI subscription on disable",
            kind
        );
    }
    assert_eq!(wmi_sub.install_calls.lock().unwrap().len(), 2);
    assert_eq!(
        wmi_sub.remove_calls.lock().unwrap().len(),
        4,
        "Each Key/Mux install cleans up prior binding before install (+2) and disable removes it (+2)"
    );

    // Gui is <LogonTrigger>-only and MUST NOT touch WMI subscriptions
    scheduler
        .set_enabled(TaskKind::Gui, true)
        .expect("Enable Gui task");
    assert!(!scheduler.has_wmi_subscription(TaskKind::Gui).unwrap());
    scheduler
        .set_enabled(TaskKind::Gui, false)
        .expect("Disable Gui task");
    assert_eq!(
        wmi_sub.install_calls.lock().unwrap().len(),
        2,
        "Gui task must not install any WMI subscription"
    );
    assert_eq!(
        wmi_sub.remove_calls.lock().unwrap().len(),
        4,
        "Gui task must not remove any WMI subscription"
    );
}

/// E2E-T5-015 [Core Regression]: Platform fan rates/off/max parity, DirectMultiplier8 no-fallback
/// to LE16 on read failure, LE16 max_believable_rpm clamp, atomic save_to_path, and AppConfig::message.
#[test]
fn t5_015_core_platform_fan_rates_off_max_rpm_bounds_and_atomic_locale() {
    let cfg = AppConfig::default();
    let mut regs = [0u8; 256];
    // Set implausible LE16 tachometer > DEFAULT_MAX_BELIEVABLE_RPM (8000) on fan 0, valid 5400 on fan 1
    let bogus_rpm: u16 = DEFAULT_MAX_BELIEVABLE_RPM + 6000;
    regs[0xB0] = (bogus_rpm & 0xFF) as u8;
    regs[0xB1] = (bogus_rpm >> 8) as u8;
    regs[0xB2] = (5400u16 & 0xFF) as u8;
    regs[0xB3] = (5400u16 >> 8) as u8;
    regs[0x2E] = 150; // implausible rate > 100 -> clamped to 0 on read
    regs[0x2F] = 65;

    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8A4C"));
    let plat = Platform::from_config_and_interfaces(
        "8A4C",
        &cfg,
        Some(bios.clone()),
        Some(ec.clone()),
        None,
    );

    // 1. LE16 max_believable_rpm filter
    assert_eq!(
        plat.read_fan_rpm(0),
        None,
        "LE16 > 8000 RPM must be filtered"
    );
    assert_eq!(plat.read_fan_rpm(1), Some(5400));
    assert_eq!(plat.get_fan_speeds(), (0, 5400));

    // 2. get_fan_rates / set_fan_rates clamping
    assert_eq!(plat.get_fan_rates(), (0, 65));
    plat.set_fan_rates(42, 180).expect("Set fan rates");
    assert_eq!(ec.get_reg(plat.preset.fan_rate_write_reg0), 42);
    assert_eq!(ec.get_reg(plat.preset.fan_rate_write_reg1), 100);
    ec.set_reg(plat.preset.fan_rate_read_reg0, 42);
    ec.set_reg(plat.preset.fan_rate_read_reg1, 100);
    assert_eq!(plat.get_fan_rates(), (42, 100));

    // 3. get_fan_off / set_fan_off (both EC switch_reg and BIOS path) & get_max_fan
    ec.set_reg(plat.preset.switch_reg, 0x02);
    assert!(plat.get_fan_off().expect("Get fan off when SFAN=0x02"));
    plat.set_fan_off(false).expect("Set fan off false");
    assert!(!plat.get_fan_off().expect("Get fan off cleared"));

    let ec_fan_cfg = AppConfig {
        fan_level_use_ec: true,
        ..Default::default()
    };
    let plat_ec_off = Platform::from_config_and_interfaces(
        "8A4C",
        &ec_fan_cfg,
        Some(bios.clone()),
        Some(ec.clone()),
        None,
    );
    plat_ec_off.set_fan_off(true).expect("Set fan off via EC");
    assert!(
        plat_ec_off
            .get_fan_off()
            .expect("Get fan off after EC write")
    );
    plat_ec_off
        .set_fan_off(false)
        .expect("Clear fan off via EC");
    assert!(
        !plat_ec_off
            .get_fan_off()
            .expect("Get fan off cleared via EC")
    );

    plat.set_max_fan(true).expect("Set max fan true");
    assert!(plat.get_max_fan().expect("Get max fan"));
    plat.set_max_fan(false).expect("Set max fan false");
    assert!(!plat.get_max_fan().expect("Get max fan cleared"));

    // 4. DirectMultiplier8 read failure MUST NOT fall back to read_word (LE16)
    let failing_ec = Arc::new(FailingByteEcIo {
        word_reads: AtomicUsize::new(0),
    });
    // 8C9D uses DirectMultiplier8 at 0x11/0x14 in KnownBoards
    let plat_dm8 = Platform::from_config_and_interfaces(
        "8C9D",
        &cfg,
        Some(Arc::new(MockBiosClient::new("8C9D"))),
        Some(failing_ec.clone()),
        None,
    );
    assert_eq!(plat_dm8.get_fan_speeds(), (0, 0));
    assert_eq!(
        failing_ec.word_reads.load(Ordering::SeqCst),
        0,
        "DirectMultiplier8 read failure must never fall back to read_word"
    );

    // 5. Atomic AppConfig::save_to_path leaves zero temporary sibling files behind
    let ws = TempWorkspace::new().expect("Create temp workspace");
    let xml_path = ws.file_path("OmenMon.xml");
    let mut cfg_loc = AppConfig::default();
    cfg_loc
        .messages
        .insert("CliBiosFanMode".to_string(), "Modus Ventilator".to_string());
    cfg_loc.save_to_path(&xml_path).expect("Atomic save");
    let entries: Vec<String> = std::fs::read_dir(ws.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["OmenMon.xml".to_string()],
        "Atomic save must leave no leftover .tmp files: {:?}",
        entries
    );

    // 6. AppConfig::message() localization override + built-in English fallback + unknown key fallback
    assert_eq!(cfg_loc.message("CliBiosFanMode"), "Modus Ventilator");
    assert_eq!(
        cfg_loc.message("CliHeader"),
        default_message("CliHeader").expect("Built-in CliHeader")
    );
    assert_eq!(cfg_loc.message("UnknownCustomKey"), "UnknownCustomKey");
}

/// E2E-T5-016 [CLI Subprocess Regressions]: Verifies BUG-07 EC bounds, BUG-08 & legacy usage flags,
/// BUG-09 & BUG-10 pre-hardware validation, and `-Run InvalidTask` exit code 4 on live `omenmon.exe`.
#[test]
fn t5_016_cli_subprocess_bug07_to_bug10_and_legacy_usage_regressions() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");

    // BUG-07: EC address/value bounds rejected BEFORE opening EC hardware (exit code 2)
    for bad_ec in [
        ["ec", "0x100"].as_slice(),
        ["ec", "999999"].as_slice(),
        ["ec", "0xFF", "--word"].as_slice(),
        ["ec", "0x57=0x100"].as_slice(),
        ["ec", "0x57=1=2"].as_slice(),
    ] {
        let out = runner.run(bad_ec).expect("Run bad EC args");
        assert_eq!(
            out.exit_code, 2,
            "BUG-07: {:?} must exit with code 2 (stdout={:?}, stderr={:?})",
            bad_ec, out.stdout, out.stderr
        );
    }

    // BUG-08 & legacy help/usage tokens -> exit 0
    for help_cmd in [
        ["-?"].as_slice(),
        ["-Usage"].as_slice(),
        ["--usage"].as_slice(),
        ["-v", "-bios", "--help"].as_slice(),
    ] {
        let out = runner.run(help_cmd).expect("Run help/usage command");
        assert_eq!(
            out.exit_code, 0,
            "BUG-08/Usage: {:?} must exit 0 (stderr={:?})",
            help_cmd, out.stderr
        );
    }

    // BUG-09 & BUG-10: Pre-hardware argument validation -> non-zero exit code
    for bad_arg in [
        ["bios", "--fanlevel", "35,abc"].as_slice(),
        ["bios", "--fanmode", "nonexistent"].as_slice(),
        ["bios", "--color", "FF0000:00FF00"].as_slice(),
        ["ecmon", "--interval", "0"].as_slice(),
    ] {
        let out = runner.run(bad_arg).expect("Run invalid BIOS/EcMon args");
        assert_ne!(
            out.exit_code, 0,
            "BUG-09/10: {:?} must exit non-zero (stdout={:?}, stderr={:?})",
            bad_arg, out.stdout, out.stderr
        );
    }

    // -Run InvalidTask -> Task exit code 4
    let bad_run = runner
        .run(&["-Run", "InvalidTask"])
        .expect("Run -Run InvalidTask");
    assert_eq!(
        bad_run.exit_code, 4,
        "-Run InvalidTask must exit with code 4 (stderr={:?})",
        bad_run.stderr
    );
}

/// E2E-T5-017 [GUI Regression]: parse_ui_fan_mode("Quiet") == FanMode::Quiet, and real IpcServer
/// dispatches `"key\n"` (IpcCommand::OmenKey) -> `"OK\n"` while rejecting malformed commands with `"ERR:"`.
#[test]
fn t5_017_gui_quiet_fan_mode_and_ipc_omen_key_contract() {
    assert_eq!(parse_ui_fan_mode("Quiet"), Some(FanMode::Quiet));
    assert_eq!(parse_ui_fan_mode("quiet"), Some(FanMode::Quiet));
    assert_eq!(parse_ui_fan_mode("Cool"), Some(FanMode::Cool));
    assert_eq!(parse_ui_fan_mode("Default"), Some(FanMode::Default));
    assert_eq!(parse_ui_fan_mode("Performance"), Some(FanMode::Performance));

    let pipe_name = unique_gui_ipc_pipe_name();
    let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
    let rx = Arc::clone(&received);
    let server = IpcServer::with_pipe_name(&pipe_name, move |cmd| {
        rx.lock().unwrap().push(cmd);
    });
    assert!(server.is_running());

    assert_eq!(
        send_gui_ipc_message(&pipe_name, "key\n").expect("Send key IPC"),
        "OK\n"
    );
    let err_reply =
        send_gui_ipc_message(&pipe_name, "not_a_valid_command\n").expect("Send malformed IPC");
    assert!(
        err_reply.starts_with("ERR:"),
        "Malformed IPC command must return ERR:, got {:?}",
        err_reply
    );

    assert_eq!(received.lock().unwrap().as_slice(), &[IpcCommand::OmenKey]);
    server.stop();
}

/// E2E-T5-018 [GUI Regression]: Headless HardwareActor keeps zero ec.dump() calls when on Dashboard
/// or hidden, and executes ec.dump() immediately when visible on the EC Registers tab (index 4).
#[test]
fn t5_018_gui_actor_low_ec_footprint_when_hidden_or_dashboard() {
    let mut regs = [0u8; 256];
    regs[0x57] = 52;
    let ec = Arc::new(MockEcIo::new(regs));
    let bios = Arc::new(MockBiosClient::new("8A4C"));
    let cfg = AppConfig {
        fan_data_pipe_server: false,
        gui_dynamic_icon: false,
        thermal_panic_enabled: false,
        ..Default::default()
    };
    let platform =
        Platform::from_config_and_interfaces("8A4C", &cfg, Some(bios), Some(ec.clone()), None);
    let deps = ActorDeps {
        platform,
        config: cfg,
        config_path: None,
        autocal_path: None,
        battery_care: None,
        display: MockDisplayController::new(165),
        task_scheduler: Some(Arc::new(MockTaskSchedulerBackend::new())),
        wmi: Some(Arc::new(MockWmiSysInfo::with_product(
            "8A4C",
            "SN-HIDDEN-TEST",
        ))),
        power_source: Arc::new(MockPowerStatusSource::new(true, Some(90))),
        exec_state: RecordingExecBackend::new(),
        clock: Arc::new(MockClock::new()),
        fan_data_pipe_name: Some(unique_fan_data_pipe_name()),
        poll_interval: Duration::from_secs(60),
        autocal_sweep_config: None,
        update_transport: None,
        current_exe_override: None,
        startup_auto_check_delay: Duration::ZERO,
    };

    let (tx, rx) = mpsc::channel();
    let actor = HardwareActor::spawn_with_deps(deps, move |s| {
        let _ = tx.send(s);
    });

    // Initial spawn is visible on Dashboard tab (tab 0): 0 ec.dump() calls
    let _init = wait_snapshot(&rx);
    assert_eq!(
        ec.dump_count(),
        0,
        "Dashboard tab must not invoke full 256B ec.dump()"
    );

    // Hide window and force a poll tick: still 0 ec.dump() calls and 0 additional EC reads
    actor.send(ActorCommand::SetUiVisibility {
        visible: false,
        active_tab: 0,
    });
    let _hidden = wait_snapshot(&rx);
    let reads_before_hidden_poll = ec.read_count();
    actor.send(ActorCommand::ForcePoll);
    let _hidden_poll = wait_snapshot(&rx);
    assert_eq!(ec.dump_count(), 0, "Hidden window must not run ec.dump()");
    assert_eq!(
        ec.read_count(),
        reads_before_hidden_poll,
        "Hidden window without dynamic icon/program/pipe must perform 0 EC reads"
    );

    // Switch to visible EC Registers tab (index 4): ec.dump() executes immediately
    actor.send(ActorCommand::SetUiVisibility {
        visible: true,
        active_tab: 4,
    });
    let ec_snap = wait_snapshot(&rx);
    assert!(
        ec.dump_count() >= 1,
        "Visible EC Registers tab must run ec.dump()"
    );
    assert_eq!(ec_snap.ec_dump[0x57], 52);

    actor.shutdown();
}

/// E2E-T5-019 [GUI Regression]: Color Preset Save and Delete CRUD via HardwareActor persists atomically to OmenMon.xml.
#[test]
fn t5_019_gui_actor_color_preset_crud_persisted_to_xml() {
    let ws = TempWorkspace::new().expect("Create temp workspace");
    let xml_path = ws.file_path("OmenMon.xml");

    let cfg = AppConfig {
        fan_data_pipe_server: false,
        ..Default::default()
    };
    cfg.save_to_path(&xml_path).expect("Seed OmenMon.xml");

    let ec = Arc::new(MockEcIo::new([0u8; 256]));
    let bios = Arc::new(MockBiosClient::new("8BCD"));
    let platform = Platform::from_config_and_interfaces("8BCD", &cfg, Some(bios), Some(ec), None);
    let deps = ActorDeps {
        platform,
        config: cfg,
        config_path: Some(xml_path.clone()),
        autocal_path: None,
        battery_care: None,
        display: MockDisplayController::new(165),
        task_scheduler: Some(Arc::new(MockTaskSchedulerBackend::new())),
        wmi: Some(Arc::new(MockWmiSysInfo::with_product(
            "8BCD",
            "SN-RGB-CRUD",
        ))),
        power_source: Arc::new(MockPowerStatusSource::new(true, Some(95))),
        exec_state: RecordingExecBackend::new(),
        clock: Arc::new(MockClock::new()),
        fan_data_pipe_name: Some(unique_fan_data_pipe_name()),
        poll_interval: Duration::from_secs(60),
        autocal_sweep_config: None,
        update_transport: None,
        current_exe_override: None,
        startup_auto_check_delay: Duration::ZERO,
    };

    let (tx, rx) = mpsc::channel();
    let actor = HardwareActor::spawn_with_deps(deps, move |s| {
        let _ = tx.send(s);
    });
    let _init = wait_snapshot(&rx);

    // Save custom color preset
    actor.send(ActorCommand::SaveColorPreset {
        name: "AuroraCustom".into(),
        spec: "03EF9B:4182C9:8804FF:FFFFFF".into(),
    });
    let saved_snap = wait_snapshot(&rx);
    assert!(
        saved_snap
            .color_preset_names
            .iter()
            .any(|n| n == "AuroraCustom"),
        "Saved preset must appear in MonitorSnapshot::color_preset_names"
    );
    let reloaded_after_save = AppConfig::load_from_path(&xml_path).expect("Reload after save");
    assert_eq!(
        reloaded_after_save
            .color_presets
            .get("AuroraCustom")
            .map(String::as_str),
        Some("03EF9B:4182C9:8804FF:FFFFFF")
    );

    // Delete custom color preset
    actor.send(ActorCommand::DeleteColorPreset("AuroraCustom".into()));
    let deleted_snap = wait_snapshot(&rx);
    assert!(
        !deleted_snap
            .color_preset_names
            .iter()
            .any(|n| n == "AuroraCustom"),
        "Deleted preset must be removed from MonitorSnapshot::color_preset_names"
    );
    let reloaded_after_delete = AppConfig::load_from_path(&xml_path).expect("Reload after delete");
    assert!(
        !reloaded_after_delete
            .color_presets
            .contains_key("AuroraCustom"),
        "Deleted preset must be removed from persisted OmenMon.xml"
    );

    actor.shutdown();
}

// ============================================================================
// Tier 5E: Enterprise Hardening, Adversarial Edge-Cases & Manual Parity (9 tests)
// ============================================================================

/// E2E-T5-020 [Adversarial UTF-8 & Integer Overflow]: Non-ASCII hex inputs, CLI multi-byte/u64::MAX
/// overflow fuzzing, and 120+ byte Unicode/CJK/emoji tray tooltips crossing `°` boundaries never panic.
#[test]
fn t5_020_adversarial_utf8_slicing_and_integer_overflow_zero_panic() {
    // 1. Core RgbColor::from_hex rejects 6-byte multi-byte UTF-8 without slicing panic
    for bad_utf8 in ["日本", "ééé", "#日本", "#ééé", "🔥ab", "°C°C°C"] {
        assert_eq!(
            RgbColor::from_hex(bad_utf8),
            None,
            "RgbColor::from_hex({:?}) must cleanly return None",
            bad_utf8
        );
    }

    // 2. Live omenmon.exe CLI rejects non-ASCII hex and u64::MAX timeout with exit code 2 & zero panic
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");
    for args in [
        ["bios", "--anim", "日本"].as_slice(),
        ["bios", "--fantable", "日本"].as_slice(),
        ["ecmon", "--timeout", "18446744073709551615"].as_slice(),
    ] {
        let out = runner.run(args).expect("Run adversarial CLI fuzz args");
        assert_eq!(
            out.exit_code, 2,
            "Adversarial CLI {:?} must exit 2 (stdout={:?}, stderr={:?})",
            args, out.stdout, out.stderr
        );
        assert!(
            !out.stderr.contains("panicked at") && !out.stdout.contains("panicked at"),
            "Adversarial CLI {:?} must never panic: stderr={:?}",
            args,
            out.stderr
        );
    }

    // 3. GUI tray tooltip formatter handles 120+ byte Unicode/CJK/emoji fan program names across ° boundary
    for pad in 0..12 {
        let prefix = "x".repeat(pad);
        for token in ["°", "日本語ファン", "🔥❄️⚡", "ééé"] {
            let prog_name = format!("{}{}°{}", prefix, token.repeat(60), token);
            assert!(
                prog_name.len() >= 120,
                "Test fan program name must be >= 120 bytes"
            );
            let snap = MonitorSnapshot {
                cpu_temp_c: 74,
                gpu_temp_c: 66,
                gpu_parked: false,
                active_fan_program: Some(prog_name),
                ..Default::default()
            };
            let tip = format_tray_tooltip(&snap);
            assert!(std::str::from_utf8(tip.as_bytes()).is_ok());
            assert!(
                tip.len() <= 120 && tip.chars().count() <= 128,
                "Tooltip exceeded bounds: {} bytes / {} chars ({:?})",
                tip.len(),
                tip.chars().count(),
                tip
            );
            assert!(
                tip.ends_with("..."),
                "Truncated tooltip must end with '...': {:?}",
                tip
            );
        }
    }
}

/// E2E-T5-021 [IPC Security & Deadlock DoS]: Stalled non-reading client never deadlocks IpcServer
/// or stop() (FlushFileBuffers deadlock eliminated), CRLF injection is sanitized, and >512B returns ERR.
#[test]
fn t5_021_adversarial_ipc_stalled_client_no_deadlock_crlf_and_oversized() {
    let pipe_name = unique_gui_ipc_pipe_name();
    let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
    let rx = Arc::clone(&received);
    let server = IpcServer::with_pipe_name(&pipe_name, move |cmd| {
        rx.lock().unwrap().push(cmd);
    });
    assert!(server.is_running());

    // 1. Connect raw client, write "show\n", NEVER read the response, and keep handle open
    let mut stalled_client = {
        let mut opened = None;
        for _ in 0..60 {
            if let Ok(f) = OpenOptions::new().read(true).write(true).open(&pipe_name) {
                opened = Some(f);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        opened.expect("Connect stalled raw client to IpcServer")
    };
    stalled_client.write_all(b"show\n").expect("Write show");
    stalled_client.flush().expect("Flush show");

    // 2. While stalled_client is STILL open without reading, a second client MUST be served cleanly
    let second_start = Instant::now();
    let second_reply =
        send_gui_ipc_message(&pipe_name, "toggle\n").expect("Second client must succeed");
    assert_eq!(second_reply, "OK\n");
    assert!(
        second_start.elapsed() < Duration::from_secs(3),
        "Second client waited too long behind stalled client: {:?}",
        second_start.elapsed()
    );

    // 3. CRLF injection ("bad\r\nOK\n") must return a single-line sanitized ERR: (no injected OK line)
    let crlf_reply = send_gui_ipc_message(&pipe_name, "bad\r\nOK\n").expect("Send CRLF payload");
    assert!(
        crlf_reply.starts_with("ERR:"),
        "CRLF payload must return ERR:, got {:?}",
        crlf_reply
    );
    assert!(crlf_reply.ends_with('\n'));
    assert_eq!(
        crlf_reply.lines().count(),
        1,
        "CRLF injection must NOT split response into multiple lines: {:?}",
        crlf_reply
    );
    assert!(!crlf_reply.contains('\r'));
    assert!(!crlf_reply.contains("\nOK"));

    // 4. Oversized >512B command (within 1024B pipe buffer) must return ERR:command too long
    let oversized = format!("fanmode={}\n", "A".repeat(700));
    let oversized_reply = send_gui_ipc_message(&pipe_name, &oversized).expect("Send >512B command");
    assert_eq!(
        oversized_reply, "ERR:command too long\n",
        "Expected ERR:command too long\\n, got {:?}",
        oversized_reply
    );

    // 5. Connect ANOTHER stalled non-reading client and verify IpcServer::stop() completes < 3s
    let mut stalled_at_stop = {
        let mut opened = None;
        for _ in 0..60 {
            if let Ok(f) = OpenOptions::new().read(true).write(true).open(&pipe_name) {
                opened = Some(f);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        opened.expect("Connect second stalled client before stop")
    };
    let _ = stalled_at_stop.write_all(b"hide\n");
    let _ = stalled_at_stop.flush();

    let stop_start = Instant::now();
    server.stop();
    let stop_elapsed = stop_start.elapsed();
    assert!(!server.is_running());
    assert!(
        stop_elapsed < Duration::from_secs(3),
        "IpcServer::stop() hung with stalled client ({:?})",
        stop_elapsed
    );

    // Keep stalled handles alive until after stop() returns to prove server never blocked on them
    drop(stalled_at_stop);
    drop(stalled_client);

    let cmds = received.lock().unwrap();
    assert!(cmds.contains(&IpcCommand::Show));
    assert!(cmds.contains(&IpcCommand::Toggle));
}

/// E2E-T5-022 [Pipe Security & Fanout Cap]: FanDataPipeServer enforces MAX_PIPE_CLIENTS (16)
/// and publish() completes promptly even when all connected clients are stalled non-readers.
#[test]
fn t5_022_adversarial_fandata_pipe_max_clients_cap_and_stalled_publish() {
    assert_eq!(MAX_PIPE_CLIENTS, 16);

    let pipe_name = unique_fan_data_pipe_name();
    let server =
        FanDataPipeServer::with_pipe_name(&pipe_name).with_write_timeout(Duration::from_millis(20));
    server.start_listening().expect("Start FanDataPipeServer");
    server.publish(2500, 2400);

    // Connect MAX_PIPE_CLIENTS (16) stalled clients that NEVER read
    let mut clients = Vec::with_capacity(MAX_PIPE_CLIENTS);
    for idx in 0..MAX_PIPE_CLIENTS {
        let client = FanDataTestClient::connect(&pipe_name)
            .unwrap_or_else(|e| panic!("Client #{} failed to connect: {}", idx, e));
        clients.push(client);
    }
    assert!(
        wait_for_fandata_clients(&server, MAX_PIPE_CLIENTS, Duration::from_secs(3)),
        "Expected {} clients registered, got {}",
        MAX_PIPE_CLIENTS,
        server.client_count()
    );
    assert_eq!(server.client_count(), MAX_PIPE_CLIENTS);

    // A 17th client must NOT increase client_count above MAX_PIPE_CLIENTS
    let extra = OpenOptions::new().read(true).open(&pipe_name);
    thread::sleep(Duration::from_millis(80));
    assert!(
        server.client_count() <= MAX_PIPE_CLIENTS,
        "FanDataPipeServer exceeded MAX_PIPE_CLIENTS ({}): got {}",
        MAX_PIPE_CLIENTS,
        server.client_count()
    );
    drop(extra);

    // Repeated publish() while clients are stalled completes promptly and prunes full/stalled clients
    let pub_start = Instant::now();
    for i in 0..160i32 {
        server.publish(3000 + i, 2900 + i);
    }
    assert!(
        pub_start.elapsed() < Duration::from_secs(5),
        "publish() blocked too long with stalled clients: {:?}",
        pub_start.elapsed()
    );

    let stop_start = Instant::now();
    server.stop();
    assert!(!server.is_running());
    assert_eq!(server.client_count(), 0);
    assert!(stop_start.elapsed() < Duration::from_secs(1));
    drop(clients);
}

/// E2E-T5-023 [Hardware Safety & GUI Actor Lifecycle]: Freeze-board (8C30) SetFanMax(true)->(false)
/// releases level 54 to auto/manual-off, Shutdown restores fans with NO active FanProgram across
/// manual/fan-off/max-fan modes, and ResetSafeDefaults preserves the 69-model DB.
#[test]
fn t5_023_gui_actor_freeze_max_release_shutdown_restore_and_reset_defaults() {
    let make_deps = |board_id: &str,
                     cfg: AppConfig,
                     config_path: Option<PathBuf>,
                     ec: Arc<MockEcIo>,
                     bios: Arc<MockBiosClient>|
     -> ActorDeps {
        let platform =
            Platform::from_config_and_interfaces(board_id, &cfg, Some(bios), Some(ec), None);
        ActorDeps {
            platform,
            config: cfg,
            config_path,
            autocal_path: None,
            battery_care: None,
            display: MockDisplayController::new(165),
            task_scheduler: Some(Arc::new(MockTaskSchedulerBackend::new())),
            wmi: Some(Arc::new(MockWmiSysInfo::with_product(
                board_id,
                "SN-SAFETY",
            ))),
            power_source: Arc::new(MockPowerStatusSource::new(true, Some(95))),
            exec_state: RecordingExecBackend::new(),
            clock: Arc::new(MockClock::new()),
            fan_data_pipe_name: Some(unique_fan_data_pipe_name()),
            poll_interval: Duration::from_secs(60),
            autocal_sweep_config: None,
            update_transport: None,
            current_exe_override: None,
            startup_auto_check_delay: Duration::ZERO,
        }
    };

    // 1. Freeze board 8C30: SetFanMax(true) engages safe level 54; SetFanMax(false) releases to 0xFF & manual OFF
    {
        let mut regs = [0u8; 256];
        regs[0x62] = 0x06; // pre-set manual ON to verify release writes manual OFF (0x00)
        let ec = Arc::new(MockEcIo::new(regs));
        let bios = Arc::new(MockBiosClient::new("8C30"));
        let cfg = AppConfig {
            fan_data_pipe_server: false,
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_deps("8C30", cfg, None, ec.clone(), bios.clone()),
            move |s| {
                let _ = tx.send(s);
            },
        );
        let init = wait_snapshot(&rx);
        assert!(init.has_max_fan_freeze);

        actor.send(ActorCommand::SetFanMax(true));
        let snap_on = wait_snapshot(&rx);
        assert!(snap_on.is_fan_max);
        assert_eq!(*bios.fan_levels.lock().unwrap(), (54, 54));
        assert!(
            !bios.ops().iter().any(|op| op == "set_max_fan(true)"),
            "Freeze board 8C30 must NEVER invoke BIOS set_max_fan(true)"
        );

        actor.send(ActorCommand::SetFanMax(false));
        let snap_off = wait_snapshot(&rx);
        assert!(!snap_off.is_fan_max);
        assert_eq!(*bios.fan_levels.lock().unwrap(), (0xFF, 0xFF));
        assert_eq!(
            ec.get_reg(0x62),
            0x00,
            "Manual mode must be released (0x00)"
        );
        actor.shutdown();
    }

    // 2a. Shutdown while manual slider engaged (NO active FanProgram) restores fans to auto + manual OFF
    {
        let mut regs = [0u8; 256];
        regs[0x62] = 0x06;
        let ec = Arc::new(MockEcIo::new(regs));
        let bios = Arc::new(MockBiosClient::new("8BCD"));
        let cfg = AppConfig {
            fan_data_pipe_server: false,
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_deps("8BCD", cfg, None, ec.clone(), bios.clone()),
            move |s| {
                let _ = tx.send(s);
            },
        );
        let _ = wait_snapshot(&rx);
        actor.send(ActorCommand::SetManualFanPercent(80));
        let snap = wait_snapshot(&rx);
        assert!(snap.manual_override_active);
        assert!(snap.active_fan_program.is_none());

        actor.shutdown();
        assert_eq!(
            *bios.fan_levels.lock().unwrap(),
            (0xFF, 0xFF),
            "Shutdown must release manual slider fan levels to 0xFF auto"
        );
        assert_eq!(
            ec.get_reg(0x62),
            0x00,
            "Shutdown must release EC manual mode register"
        );
    }

    // 2b. Shutdown while Fan Off engaged (NO active FanProgram) clears SFAN fan-off latch
    {
        let ec = Arc::new(MockEcIo::new([0u8; 256]));
        let bios = Arc::new(MockBiosClient::new("8BCD"));
        let cfg = AppConfig {
            fan_data_pipe_server: false,
            fan_level_use_ec: true,
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_deps("8BCD", cfg, None, ec.clone(), bios.clone()),
            move |s| {
                let _ = tx.send(s);
            },
        );
        let _ = wait_snapshot(&rx);
        actor.send(ActorCommand::SetFanOff(true));
        let snap = wait_snapshot(&rx);
        assert!(snap.is_fan_off);
        assert_eq!(ec.get_reg(0xF4), 0x02);

        actor.shutdown();
        assert_eq!(
            ec.get_reg(0xF4),
            0x00,
            "Shutdown must clear SFAN Fan Off latch"
        );
    }

    // 2c. Shutdown while Max Fan engaged on freeze board 8C30 (NO active FanProgram) restores fans cleanly
    {
        let mut regs = [0u8; 256];
        regs[0x62] = 0x06;
        let ec = Arc::new(MockEcIo::new(regs));
        let bios = Arc::new(MockBiosClient::new("8C30"));
        let cfg = AppConfig {
            fan_data_pipe_server: false,
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_deps("8C30", cfg, None, ec.clone(), bios.clone()),
            move |s| {
                let _ = tx.send(s);
            },
        );
        let _ = wait_snapshot(&rx);
        actor.send(ActorCommand::SetFanMax(true));
        let snap = wait_snapshot(&rx);
        assert!(snap.is_fan_max);
        assert_eq!(*bios.fan_levels.lock().unwrap(), (54, 54));

        actor.shutdown();
        assert!(!*bios.max_fan.lock().unwrap());
        assert_eq!(
            *bios.fan_levels.lock().unwrap(),
            (0xFF, 0xFF),
            "Shutdown from Max Fan on 8C30 must release level 54 to auto 0xFF"
        );
        assert_eq!(ec.get_reg(0x62), 0x00);
    }

    // 3. ResetSafeDefaults resets config bounds/flags while preserving the 69-model DB on disk & memory
    {
        let ws = TempWorkspace::new().expect("TempWorkspace");
        let xml_path = ws.file_path("OmenMon.xml");
        let mut cfg = AppConfig {
            fan_data_pipe_server: false,
            fan_level_max: 40,
            thermal_panic_enabled: true,
            temperature_use_fahrenheit: true,
            auto_config: true,
            ..Default::default()
        };
        for s in &mut cfg.temperature_sensors {
            if s.name == "TNT2" {
                s.use_flag = true;
            }
        }
        assert_eq!(cfg.models.len(), 69);
        cfg.save_to_path(&xml_path)
            .expect("Seed custom OmenMon.xml");

        let ec = Arc::new(MockEcIo::new([0u8; 256]));
        let bios = Arc::new(MockBiosClient::new("8A4C"));
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_deps("8A4C", cfg, Some(xml_path.clone()), ec, bios),
            move |s| {
                let _ = tx.send(s);
            },
        );
        let _ = wait_snapshot(&rx);

        actor.send(ActorCommand::ResetSafeDefaults);
        let reset_snap = wait_snapshot(&rx);
        assert_eq!(reset_snap.config.fan_level_max, 55);
        assert!(!reset_snap.config.thermal_panic_enabled);
        assert!(!reset_snap.config.temperature_use_fahrenheit);
        assert!(!reset_snap.config.auto_config);
        assert_eq!(
            reset_snap.config.models.len(),
            69,
            "ResetSafeDefaults must preserve all 69 models in memory"
        );
        assert!(
            !reset_snap
                .config
                .temperature_sensors
                .iter()
                .find(|s| s.name == "TNT2")
                .unwrap()
                .use_flag,
            "ResetSafeDefaults must restore TNT2 Use=false"
        );

        let reloaded = AppConfig::load_from_path(&xml_path).expect("Reload reset OmenMon.xml");
        assert_eq!(
            reloaded.models.len(),
            69,
            "ResetSafeDefaults must preserve all 69 models on disk"
        );
        assert_eq!(reloaded.fan_level_max, 55);
        assert!(!reloaded.temperature_use_fahrenheit);
        actor.shutdown();
    }
}

/// E2E-T5-024 [Core Hardware Safety]: SingleFan (8BB3/8BA9/8A50) AutoCal roundtrip without self-deletion,
/// corrupt AutoCal self-heal, EcRetryLimit=1 consistent read_word, and DirectMultiplier8/PeriodEncoded8 RPM caps.
#[test]
fn t5_024_core_autocal_singlefan_corrupt_self_heal_ec_retry1_and_rpm_caps() {
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let models = load_builtin_models();

    // 1. SingleFan boards (8BB3, 8BA9, 8A50): prime -> save -> reload keeps valid sidecar (no self-deletion)
    for board in ["8BB3", "8BA9", "8A50"] {
        let sidecar = ws.file_path(&format!("OmenMon-AutoCal-{}.xml", board));
        let mut store = AutoCalStore::new();
        store.prime(board);
        assert!(store.cpu.is_some(), "{} must prime CPU override", board);
        assert_eq!(
            store.gpu, store.cpu,
            "SingleFan {} must mirror CPU override onto GPU",
            board
        );
        store
            .save_to_path(&sidecar, board)
            .expect("Save SingleFan sidecar");

        let mut reloaded = AutoCalStore::new();
        let loaded = reloaded
            .load_from_path(&sidecar, board, &models)
            .expect("Reload SingleFan sidecar");
        assert!(
            loaded,
            "SingleFan {} valid sidecar must load successfully",
            board
        );
        assert!(
            sidecar.exists(),
            "SingleFan {} valid sidecar must NOT self-delete on reload",
            board
        );
        assert_eq!(reloaded.cpu, store.cpu);
        assert_eq!(reloaded.gpu, store.gpu);
    }

    // 2. Corrupt OmenMon-AutoCal.xml (truncated XML & invalid UTF-8 bytes) self-heals gracefully
    let corrupt_xml = ws
        .write_file(
            "corrupt-autocal.xml",
            "<AutoCalibration ProductId=\"8BCD\"><CpuFan",
        )
        .expect("Write corrupt XML");
    let mut heal_store = AutoCalStore::new();
    assert!(
        !heal_store
            .load_from_path(&corrupt_xml, "8BCD", &models)
            .unwrap()
    );
    assert!(
        !corrupt_xml.exists(),
        "Corrupt XML AutoCal sidecar must be auto-removed for self-healing"
    );

    let invalid_utf8 = ws.file_path("invalid-utf8-autocal.xml");
    std::fs::write(&invalid_utf8, [0xFFu8, 0xFE, 0x00, 0x80]).expect("Write invalid UTF-8");
    assert!(
        !heal_store
            .load_from_path(&invalid_utf8, "8BCD", &models)
            .unwrap()
    );
    assert!(
        !invalid_utf8.exists(),
        "Non-UTF-8 AutoCal sidecar must be auto-removed for self-healing"
    );

    // 3. EmbeddedController with EcRetryLimit = 1 succeeds on consistent read_word
    let mut regs = [0u8; 256];
    regs[0xB0] = 0x34;
    regs[0xB1] = 0x12;
    let ec_timing = EcTimingConfig {
        retry_limit: 1,
        ..Default::default()
    };
    let ec_ctrl = EmbeddedController::with_backends_and_timing(
        Box::new(MockEcPortIo::new(regs)),
        Box::new(MockEcLockBackend::new()),
        ec_timing,
    );
    assert_eq!(
        ec_ctrl
            .read_word(0xB0)
            .expect("EcRetryLimit=1 read_word must succeed"),
        0x1234
    );

    // 4. Platform DirectMultiplier8 = 0xFF and PeriodEncoded8 = 1 capped by max_believable_rpm (8000)
    let mut rpm_regs = [0u8; 256];
    rpm_regs[0x11] = 0xFF; // DirectMultiplier8: 255 * 100 = 25,500 RPM > 8000 -> filtered to None
    rpm_regs[0x14] = 0x01; // PeriodEncoded8: 60_000_000 / 256 = 234,375 -> u16::MAX > 8000 -> filtered to None
    let rpm_ec = Arc::new(MockEcIo::new(rpm_regs));
    let mut plat = Platform::from_config_and_interfaces(
        "8A4C",
        &AppConfig::default(),
        Some(Arc::new(MockBiosClient::new("8A4C"))),
        Some(rpm_ec.clone()),
        None,
    );
    assert_eq!(plat.max_believable_rpm, DEFAULT_MAX_BELIEVABLE_RPM);
    assert_eq!(DEFAULT_MAX_BELIEVABLE_RPM, 8_000);

    plat.fan_rpm_sources = [
        FanRpmSource::new(0x11, RpmEncoding::DirectMultiplier8, 100),
        FanRpmSource::new(0x14, RpmEncoding::PeriodEncoded8, 0),
    ];
    assert_eq!(
        plat.read_fan_rpm(0),
        None,
        "DirectMultiplier8=0xFF (25500 RPM) must be capped by max_believable_rpm (8000)"
    );
    assert_eq!(
        plat.read_fan_rpm(1),
        None,
        "PeriodEncoded8=1 (u16::MAX RPM) must be capped by max_believable_rpm (8000)"
    );
    assert_eq!(plat.get_fan_speeds(), (0, 0));

    // Confirm valid mid-range readings under 8000 RPM decode accurately
    rpm_ec.set_reg(0x11, 45); // 4500 RPM
    rpm_ec.set_reg(0x14, 50); // 60_000_000 / (50 * 256) = 4687 RPM
    assert_eq!(plat.read_fan_rpm(0), Some(4500));
    assert_eq!(plat.read_fan_rpm(1), Some(4687));
}

/// E2E-T5-025 [Core Resilience, Args, Crash Logs & Manifest]: FanProgramRunner best-effort baseline
/// restore on partial error, split_windows_args on shipped OmenMon.xml KeyCustomAction,
/// write_crash_log_in_dir rotation + PII redaction, and hardened OmenMon.manifest attributes.
#[test]
fn t5_025_core_runner_partial_restore_split_args_crash_rotation_and_manifest() {
    // 1. FanProgramRunner executes remaining baseline restore steps even when set_fan_level fails
    let fail_set_fan_level = Arc::new(AtomicBool::new(false));
    let fail_flag = Arc::clone(&fail_set_fan_level);
    let transport = Arc::new(MockBiosTransport::new());
    transport.set_handler(move |cmd, cmd_type, _in_data, out_size| {
        if cmd == BiosCmd::Default as u32 && cmd_type == 0x2E && fail_flag.load(Ordering::SeqCst) {
            return Ok((3, vec![])); // CommandUnavailable during restore step 1
        }
        if cmd == BiosCmd::Default as u32 && cmd_type == 0x10 {
            return Ok((0, vec![2, 0, 0, 0]));
        }
        if cmd == BiosCmd::Default as u32 && cmd_type == 0x21 {
            // Baseline GPU power = Minimum (custom_tgp=0, ppab=0)
            return Ok((0, vec![0, 0, 0, 0x57]));
        }
        Ok((0, vec![0u8; out_size]))
    });

    let mut regs = [0u8; 256];
    regs[0x57] = 65;
    regs[0x95] = FanMode::Default as u8; // baseline fan mode = Default
    let ec = Arc::new(MockEcIo::new(regs));
    let clock = Arc::new(MockClock::new());
    let bios = Arc::new(BiosSession::with_transport(
        Box::new(SharedBiosTransport(transport.clone())),
        "8BCD",
        clock.clone(),
    ));

    let mut cfg = AppConfig {
        fan_level_need_manual: true,
        gpu_power_set_interval: 0,
        ..Default::default()
    };
    cfg.fan_programs.insert(
        "TestProg".into(),
        FanProgramConfig {
            name: "TestProg".into(),
            fan_mode: FanMode::Performance,
            gpu_power: GpuPowerLevel::Maximum,
            levels: vec![FanProgramLevelConfig {
                temperature: 0,
                cpu_level: 30,
                gpu_level: 30,
            }],
        },
    );

    let plat =
        Platform::from_config_and_interfaces("8BCD", &cfg, Some(bios), Some(ec.clone()), None);
    let mut runner = FanProgramRunner::new(cfg, clock);
    assert!(runner.run(&plat, "TestProg", false).expect("Start program"));
    assert_eq!(
        ec.get_reg(plat.preset.manual_reg),
        plat.preset.manual_value_on
    );

    // Inject failure on set_fan_level(0xFF, 0xFF) right before terminate()
    transport.clear_calls();
    fail_set_fan_level.store(true, Ordering::SeqCst);
    let term_res = runner.terminate(&plat);
    assert!(
        term_res.is_err(),
        "terminate() should surface the injected set_fan_level error"
    );
    assert!(
        !runner.is_enabled(),
        "Runner must still transition to disabled"
    );
    assert_eq!(
        ec.get_reg(plat.preset.manual_reg),
        plat.preset.manual_value_off,
        "Best-effort restore must still clear EC manual mode despite set_fan_level error"
    );
    let restore_calls = transport.calls();
    assert!(
        restore_calls
            .iter()
            .any(|c| c.cmd == BiosCmd::Default as u32 && c.cmd_type == 0x1A),
        "Best-effort restore must still restore fan_mode (0x1A): {:?}",
        restore_calls
    );
    assert!(
        restore_calls
            .iter()
            .any(|c| c.cmd == BiosCmd::Default as u32 && c.cmd_type == 0x22),
        "Best-effort restore must still restore gpu_power (0x22): {:?}",
        restore_calls
    );
    let _ = GpuPowerData::from_level(GpuPowerLevel::Minimum);

    // 2. Shipped OmenMon.xml KeyCustomAction defaults must be disabled and empty (zero hidden
    //    PowerShell/DllImport payloads), while split_windows_args still preserves quoted args.
    let shipped_xml = read_shipped_omenmon_xml().expect("Read shipped OmenMon.xml");
    let shipped_cfg = AppConfig::from_xml_str(&shipped_xml).expect("Parse shipped OmenMon.xml");
    assert!(
        !shipped_cfg.key_custom_action.enabled,
        "Shipped KeyCustomAction must be disabled by default"
    );
    assert!(
        shipped_cfg.key_custom_action.exec_cmd.trim().is_empty(),
        "Shipped KeyCustomAction.ExecCmd must be empty by default, got {:?}",
        shipped_cfg.key_custom_action.exec_cmd
    );
    assert!(
        shipped_cfg.key_custom_action.exec_args.trim().is_empty(),
        "Shipped KeyCustomAction.ExecArgs must be empty by default, got {:?}",
        shipped_cfg.key_custom_action.exec_args
    );
    assert!(
        !shipped_xml.contains("DllImport")
            && !shipped_xml.to_ascii_lowercase().contains("powershell"),
        "Shipped OmenMon.xml must not carry hidden PowerShell/DllImport payloads"
    );

    let synthetic_args =
        r#"/c start /min "" powershell -WindowStyle Hidden -Command "[DllImport(\"user32.dll\")]""#;
    let split = split_windows_args(synthetic_args);
    assert!(
        split.len() >= 8,
        "Expected parsed cmd/powershell args from synthetic Windows command line, got {:?}",
        split
    );
    assert_eq!(split[0], "/c");
    assert_eq!(split[1], "start");
    assert_eq!(split[2], "/min");
    assert_eq!(
        split[3], "",
        "Empty quoted title \"\" must be preserved as empty arg"
    );
    assert_eq!(split[4], "powershell");
    assert_eq!(split[5], "-WindowStyle");
    assert_eq!(split[6], "Hidden");
    assert!(
        split
            .iter()
            .any(|a| a.contains("DllImport(\"user32.dll\")")),
        "Escaped quotes inside DllImport(\\\"user32.dll\\\") must be preserved: {:?}",
        split
    );

    // 3. write_crash_log_in_dir writes timestamped OmenMon-crash-*.log, redacts user paths & rotates
    let ws = TempWorkspace::new().expect("TempWorkspace");
    let total_writes = CRASH_LOG_MAX_FILES + 5;
    let mut last_written = None;
    for i in 0..total_writes {
        let path = write_crash_log_in_dir(
            ws.path(),
            "gui-panic",
            &format!(
                "panic #{} at C:\\Users\\SecretTester\\Desktop\\omenmon\\main.rs:42",
                i
            ),
            CRASH_LOG_MAX_FILES,
        )
        .expect("write_crash_log_in_dir must return written path");
        let fname = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            fname.starts_with("OmenMon-crash-") && fname.ends_with(".log"),
            "Unexpected crash log filename: {}",
            fname
        );
        last_written = Some(path);
    }

    let crash_files: Vec<String> = std::fs::read_dir(ws.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("OmenMon-crash-") && n.ends_with(".log"))
        .collect();
    assert_eq!(
        crash_files.len(),
        CRASH_LOG_MAX_FILES,
        "Crash log rotation must retain exactly CRASH_LOG_MAX_FILES ({}), got {:?}",
        CRASH_LOG_MAX_FILES,
        crash_files
    );

    let last_body = std::fs::read_to_string(last_written.unwrap()).expect("Read crash log");
    assert!(last_body.contains("OmenMon Crash Report"));
    assert!(last_body.contains(REDACTED_SERIAL));
    assert!(
        !last_body.contains("SecretTester"),
        "Crash log must redact Windows username: {}",
        last_body
    );

    // 4. Hardened OmenMon.manifest enterprise settings verification
    let manifest = read_shipped_manifest().expect("Read shipped OmenMon.manifest");
    assert!(manifest.contains("assemblyIdentity"));
    assert!(manifest.contains("version=\"2.0.0.0\""));
    assert!(manifest.contains("requireAdministrator"));
    assert!(manifest.contains(">true/pm<"));
    assert!(manifest.contains(">PerMonitorV2<"));
    assert!(manifest.contains("longPathAware>true<"));
    assert!(manifest.contains("activeCodePage>UTF-8<"));
}

/// E2E-T5-026 [Manual Parity — Core & GUI]: Verifies all 18 embedded topics, alias resolution,
/// search/suggestions in `omenmon_core::manual`, and `omenmon_gui::help_model` consistency.
#[test]
fn t5_026_manual_core_and_gui_help_model_parity() {
    let expected_topics = [
        "overview",
        "bios",
        "fan",
        "ec",
        "ecmon",
        "prog",
        "probe",
        "diag",
        "cal",
        "batcare",
        "task",
        "run",
        "gui",
        "man",
        "safety",
        "exit-status",
        "files",
        "troubleshooting",
    ];

    // 1. Core manual parser invariants
    let pages = manual::all_pages();
    assert_eq!(pages.len(), 18, "Core manual must expose all 18 topics");
    let topic_ids: Vec<&str> = pages.iter().map(|p| p.topic.as_str()).collect();
    assert_eq!(topic_ids, expected_topics);

    // Alias resolution
    assert_eq!(manual::find_page("-Fan").unwrap().topic, "fan");
    assert_eq!(manual::find_page("battery").unwrap().topic, "batcare");
    assert_eq!(manual::find_page("freeze").unwrap().topic, "safety");
    assert_eq!(manual::find_page("codes").unwrap().topic, "exit-status");
    assert_eq!(manual::find_page("pipes").unwrap().topic, "files");
    assert_eq!(manual::find_page("faq").unwrap().topic, "troubleshooting");

    // Search & Levenshtein topic suggestions
    let freeze_hits = manual::search("freeze");
    assert!(!freeze_hits.is_empty());
    assert!(freeze_hits.iter().any(|h| h.topic == "safety"));
    let suggestions = manual::suggest_topics("batcar");
    assert!(
        suggestions.contains(&"batcare"),
        "suggest_topics('batcar') must include 'batcare', got {:?}",
        suggestions
    );

    // 2. GUI help_model search, topic switching coverage, and raw Markdown consistency
    let gui_all = help_model::build_topic_items("");
    assert_eq!(gui_all.len(), 18);
    let gui_ids: Vec<&str> = gui_all.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(gui_ids, expected_topics);

    let gui_freeze = help_model::build_topic_items("freeze");
    assert!(!gui_freeze.is_empty());
    assert!(gui_freeze.iter().any(|t| t.id.as_str() == "safety"));

    let full_md = help_model::full_manual_markdown();
    assert_eq!(full_md, manual::FULL_MANUAL_MD);
    let normalized_full_md = manual::normalize_line_endings(full_md);
    for page in pages {
        let blocks = help_model::build_help_blocks(page);
        assert!(
            !blocks.is_empty(),
            "GUI help_model blocks must be non-empty for topic '{}'",
            page.topic
        );
        assert!(
            !blocks
                .iter()
                .any(|b| b.kind.as_str() == "heading" && b.text.as_str() == "SYNOPSIS"),
            "GUI help_model should keep SYNOPSIS in its dedicated card for '{}'",
            page.topic
        );
        assert!(
            !page.markdown.contains('\r'),
            "Topic '{}' raw markdown must be LF-normalized",
            page.topic
        );
        assert!(
            normalized_full_md.contains(page.markdown.as_str()),
            "Topic '{}' raw markdown must match canonical docs/MANUAL.md",
            page.topic
        );
    }
}

/// E2E-T5-027 [Manual Parity — Live CLI]: Executes `omenmon.exe` across `man`, `man fan`,
/// `-Man bios --json`, `man --list --json`, `man --search pawnio`, `man --all`, and `man batcar`.
#[test]
fn t5_027_cli_subprocess_man_manual_suite() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");

    // 1. `man` (omitted topic -> overview + compact topic index)
    let overview = runner.run(&["man"]).expect("Run omenmon man");
    assert_eq!(overview.exit_code, 0, "stderr={}", overview.stderr);
    assert!(overview.stdout.contains("OMENMON(1)"));
    assert!(overview.stdout.contains("MANUAL TOPIC INDEX"));

    // 2. `man fan`
    let fan = runner.run(&["man", "fan"]).expect("Run omenmon man fan");
    assert_eq!(fan.exit_code, 0, "stderr={}", fan.stderr);
    assert!(fan.stdout.contains("OMENMON-FAN(1)"));
    assert!(fan.stdout.contains("SYNOPSIS"));

    // 3. `-Man bios --json` (legacy verb + JSON output matching core manual)
    let bios_json_out = runner
        .run(&["-Man", "bios", "--json"])
        .expect("Run omenmon -Man bios --json");
    assert_eq!(
        bios_json_out.exit_code, 0,
        "stderr={}",
        bios_json_out.stderr
    );
    let bios_val: serde_json::Value =
        serde_json::from_str(&bios_json_out.stdout).expect("Valid JSON from -Man bios --json");
    assert_eq!(bios_val["topic"], "bios");
    assert_eq!(bios_val["category"], "Commands");
    assert_eq!(
        bios_val["markdown"].as_str(),
        Some(manual::find_page("bios").unwrap().markdown.as_str())
    );

    // 4. `man --list --json` -> JSON array of all 18 topics
    let list_out = runner
        .run(&["man", "--list", "--json"])
        .expect("Run omenmon man --list --json");
    assert_eq!(list_out.exit_code, 0, "stderr={}", list_out.stderr);
    let list_val: serde_json::Value =
        serde_json::from_str(&list_out.stdout).expect("Valid JSON from man --list --json");
    let arr = list_val.as_array().expect("Expected JSON array");
    assert_eq!(arr.len(), 18, "man --list --json must return all 18 topics");

    // 5. `man --search pawnio` (and JSON variant)
    let search_out = runner
        .run(&["man", "--search", "pawnio"])
        .expect("Run omenmon man --search pawnio");
    assert_eq!(search_out.exit_code, 0, "stderr={}", search_out.stderr);
    assert!(
        search_out.stdout.to_ascii_lowercase().contains("pawnio"),
        "man --search pawnio should mention pawnio: {}",
        search_out.stdout
    );
    let search_json_out = runner
        .run(&["man", "--search", "pawnio", "--json"])
        .expect("Run omenmon man --search pawnio --json");
    assert_eq!(search_json_out.exit_code, 0);
    let search_hits: serde_json::Value =
        serde_json::from_str(&search_json_out.stdout).expect("Valid JSON search hits");
    assert!(!search_hits.as_array().unwrap().is_empty());

    // 6. `man --all` -> matches canonical embedded FULL_MANUAL_MD
    let all_out = runner
        .run(&["man", "--all"])
        .expect("Run omenmon man --all");
    assert_eq!(all_out.exit_code, 0, "stderr={}", all_out.stderr);
    assert_eq!(all_out.stdout.trim(), manual::FULL_MANUAL_MD.trim());

    // 7. `man batcar` -> exit code 2 with `batcare` typo suggestion
    let typo_out = runner
        .run(&["man", "batcar"])
        .expect("Run omenmon man batcar");
    assert_eq!(
        typo_out.exit_code, 2,
        "Unknown topic must exit 2 (stdout={:?}, stderr={:?})",
        typo_out.stdout, typo_out.stderr
    );
    assert!(
        typo_out.stderr.contains("batcare"),
        "Unknown topic 'batcar' must suggest 'batcare': stderr={:?}",
        typo_out.stderr
    );
}

/// E2E-T5-028 [CLI Edge Validation]: Live `omenmon.exe` checks for `batcare --password-stdin`
/// error/arg validation and `bios --fantable` ceiling/bounds rejection without hardware panic.
#[test]
fn t5_028_cli_subprocess_batcare_password_stdin_and_fantable_ceiling_validation() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");

    // 1. Conflicting --password and --password-stdin -> exit 2 before hardware
    let conflict = runner
        .run(&["batcare", "80%", "--password", "pw", "--password-stdin"])
        .expect("Run batcare conflicting password flags");
    assert_eq!(conflict.exit_code, 2, "stderr={:?}", conflict.stderr);
    assert!(
        conflict.stderr.contains("--password-stdin"),
        "Expected conflict message, got {:?}",
        conflict.stderr
    );

    // 2. --password-stdin with closed/null stdin -> exit 2 before hardware, zero panic
    let empty_stdin = runner
        .run(&["batcare", "80%", "--password-stdin"])
        .expect("Run batcare --password-stdin with null stdin");
    assert_eq!(empty_stdin.exit_code, 2, "stderr={:?}", empty_stdin.stderr);
    assert!(
        empty_stdin.stderr.to_ascii_lowercase().contains("stdin"),
        "Expected stdin password error, got {:?}",
        empty_stdin.stderr
    );
    assert!(!empty_stdin.stderr.contains("panicked at"));

    // 3. Invalid batcare limit -> exit 2 before hardware
    let bad_limit = runner
        .run(&["batcare", "invalid_limit"])
        .expect("Run batcare invalid_limit");
    assert_eq!(bad_limit.exit_code, 2, "stderr={:?}", bad_limit.stderr);
    assert!(bad_limit.stderr.contains("50%"));

    // 4. bios --fantable out-of-range u8 -> exit 2 before hardware
    let bad_u8 = runner
        .run(&["bios", "--fantable", "256,10,50"])
        .expect("Run bios --fantable 256,10,50");
    assert_eq!(bad_u8.exit_code, 2, "stderr={:?}", bad_u8.stderr);
    assert!(!bad_u8.stderr.contains("panicked at"));

    // 5. bios --fantable exceeding 55 ceiling (60,60,50): never writes hardware; exits 2 on HP BIOS
    //    or 1 when BIOS WMI interface is unavailable (unprivileged/non-HP sandbox).
    let over_ceiling = runner
        .run(&["bios", "--fantable", "60,60,50"])
        .expect("Run bios --fantable 60,60,50");
    assert!(
        over_ceiling.exit_code == 2 || over_ceiling.exit_code == 1,
        "Expected exit 2 (ceiling check) or 1 (BIOS unavailable), got {} (stderr={:?})",
        over_ceiling.exit_code,
        over_ceiling.stderr
    );
    assert!(!over_ceiling.stderr.contains("panicked at"));

    // 6. Verify ProcessRunner blocks chained mutating flags on `man`
    assert!(
        ProcessRunner::validate_args_safe(&["-Man", "fan", "-Bios"]).is_err(),
        "ProcessRunner must block chaining -Bios onto -Man"
    );
    assert!(
        ProcessRunner::validate_args_safe(&["-Man", "fan", "-Ec", "0x62=0x06"]).is_err(),
        "ProcessRunner must block chaining -Ec onto -Man"
    );
}

struct RecordingUpdateTransport {
    responses: HashMap<String, Vec<u8>>,
    calls: AtomicUsize,
}

impl RecordingUpdateTransport {
    fn new(responses: HashMap<String, Vec<u8>>) -> Arc<Self> {
        Arc::new(Self {
            responses,
            calls: AtomicUsize::new(0),
        })
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

struct SharedUpdateTransport(Arc<RecordingUpdateTransport>);

impl UpdateTransport for RecordingUpdateTransport {
    fn get_bytes(
        &self,
        url: &str,
        _accept: &str,
        policy: NetworkPolicy,
        max_bytes: usize,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<Vec<u8>, UpdateError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if policy.offline_mode {
            return Err(UpdateError::OfflineModeEnabled);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }
        let _ = validate_update_url(url)?;
        let Some(bytes) = self.responses.get(url) else {
            return Err(UpdateError::HttpStatus(404));
        };
        if bytes.len() > max_bytes {
            return Err(UpdateError::ResponseTooLarge(max_bytes));
        }
        let len = bytes.len() as u64;
        on_progress(len, Some(len));
        Ok(bytes.clone())
    }
}

impl UpdateTransport for SharedUpdateTransport {
    fn get_bytes(
        &self,
        url: &str,
        accept: &str,
        policy: NetworkPolicy,
        max_bytes: usize,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<Vec<u8>, UpdateError> {
        self.0
            .get_bytes(url, accept, policy, max_bytes, cancel, on_progress)
    }
}

fn build_synthetic_pe_payload(size: usize, marker: &[u8]) -> Vec<u8> {
    assert!(size >= MIN_PE_BINARY_BYTES);
    let mut bytes = vec![0x90u8; size];
    bytes[0] = b'M';
    bytes[1] = b'Z';
    let end = (2 + marker.len()).min(size);
    bytes[2..end].copy_from_slice(&marker[..(end - 2)]);
    for (idx, slot) in bytes.iter_mut().enumerate().skip(end) {
        *slot = ((idx.wrapping_mul(31)) ^ (idx >> 5)) as u8;
    }
    bytes
}

/// E2E-T5-029 [Updater Security — Offline Kill-Switch, Allowlist & Zero Background Calls]:
/// Verifies `NetworkPolicy::OFFLINE` blocks both `UpdaterService` and `WinHttpUpdateTransport`,
/// strict URL/redirect allowlist rejection, headless `HardwareActor` zero-call privacy invariants,
/// and `AppConfig` XML round-trip preserving all 6 updater fields alongside all 69 models.
#[test]
fn t5_029_updater_offline_killswitch_host_allowlist_and_zero_background_calls() {
    let cancel = AtomicBool::new(false);

    // 1. NetworkPolicy::OFFLINE hard-blocks UpdaterService::check_for_update and direct
    //    WinHttpUpdateTransport::get_bytes with Err(OfflineModeEnabled) and 0 transport calls.
    let mock_transport = RecordingUpdateTransport::new(HashMap::new());
    let service = UpdaterService::new(SharedUpdateTransport(mock_transport.clone()));
    let svc_err = service
        .check_for_update("2.0.0", false, NetworkPolicy::OFFLINE, &cancel)
        .unwrap_err();
    assert_eq!(svc_err, UpdateError::OfflineModeEnabled);
    assert_eq!(
        mock_transport.call_count(),
        0,
        "UpdaterService must block OfflineMode BEFORE touching transport"
    );

    let winhttp = WinHttpUpdateTransport::new();
    let direct_err = winhttp
        .get_bytes(
            GITHUB_API_LATEST_URL,
            "application/vnd.github+json",
            NetworkPolicy::OFFLINE,
            MAX_API_RESPONSE_BYTES,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap_err();
    assert_eq!(direct_err, UpdateError::OfflineModeEnabled);

    // Offline gate must also precede URL validation so even arbitrary hosts return OfflineModeEnabled.
    let arbitrary_err = winhttp
        .get_bytes(
            "http://evil.example.com/telemetry",
            "*/*",
            NetworkPolicy::OFFLINE,
            1024,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap_err();
    assert_eq!(arbitrary_err, UpdateError::OfflineModeEnabled);

    // 2. validate_update_url and resolve_redirect_url strictly enforce HTTPS, host/repo allowlist,
    //    no userinfo, no non-443 ports, and reject malicious redirects.
    let valid_api = validate_update_url(GITHUB_API_LATEST_URL).expect("Allowlisted API URL");
    assert_eq!(valid_api.host, "api.github.com");
    let valid_download = validate_update_url(
        "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon-gui.exe",
    )
    .expect("Allowlisted GitHub release asset URL");
    assert_eq!(valid_download.host, "github.com");

    let valid_cdn_redirect = resolve_redirect_url(
        &valid_download,
        "https://objects.githubusercontent.com/github-production-release-asset-2e65be/omenmon-gui.exe",
    )
    .expect("Allowlisted GitHub CDN redirect");
    assert_eq!(valid_cdn_redirect.host, "objects.githubusercontent.com");

    for bad_url in [
        "http://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon-gui.exe",
        "https://evil.example.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon-gui.exe",
        "https://api.github.com/repos/other/repo/releases/latest",
        "https://user:pass@api.github.com/repos/seakyy/OmenMon-Reborn/releases/latest",
        "https://github.com@evil.example.com/seakyy/OmenMon-Reborn/releases/latest",
        "https://api.github.com:8443/repos/seakyy/OmenMon-Reborn/releases/latest",
        "https://github.com:80/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon-gui.exe",
        "https://github.com/seakyy/OmenMon-Reborn/releases/../../../other/repo/releases/latest",
    ] {
        assert!(
            validate_update_url(bad_url).is_err(),
            "validate_update_url MUST reject '{}'",
            bad_url
        );
    }

    for malicious_redirect in [
        "https://evil.example.com/omenmon-gui.exe",
        "http://objects.githubusercontent.com/asset/omenmon-gui.exe",
        "//evil.example.com/omenmon-gui.exe",
        "https://api.github.com/repos/other/repo/releases/latest",
        "https://user@objects.githubusercontent.com/asset/omenmon-gui.exe",
        "https://objects.githubusercontent.com:8443/asset/omenmon-gui.exe",
        "/other/repo/releases/download/v2.1.0/omenmon-gui.exe",
    ] {
        assert!(
            resolve_redirect_url(&valid_download, malicious_redirect).is_err(),
            "resolve_redirect_url MUST reject malicious redirect '{}'",
            malicious_redirect
        );
    }

    // Helper for headless HardwareActor tests with injectable recording transport
    let make_actor_deps =
        |cfg: AppConfig, transport: Arc<RecordingUpdateTransport>, clock: Arc<MockClock>| {
            let ec = Arc::new(MockEcIo::new([0u8; 256]));
            let bios = Arc::new(MockBiosClient::new("8A4C"));
            let platform =
                Platform::from_config_and_interfaces("8A4C", &cfg, Some(bios), Some(ec), None);
            ActorDeps {
                platform,
                config: cfg,
                config_path: None,
                autocal_path: None,
                battery_care: None,
                display: MockDisplayController::new(165),
                task_scheduler: Some(Arc::new(MockTaskSchedulerBackend::new())),
                wmi: Some(Arc::new(MockWmiSysInfo::with_product("8A4C", "SN-UPDATER"))),
                power_source: Arc::new(MockPowerStatusSource::new(true, Some(95))),
                exec_state: RecordingExecBackend::new(),
                clock,
                fan_data_pipe_name: Some(unique_fan_data_pipe_name()),
                poll_interval: Duration::from_secs(60),
                autocal_sweep_config: None,
                update_transport: Some(transport),
                current_exe_override: None,
                startup_auto_check_delay: Duration::ZERO,
            }
        };

    // 3. Default AppConfig::default() (auto_update_enabled = false) makes 0 transport calls
    //    across startup and polling ticks.
    {
        let default_cfg = AppConfig {
            fan_data_pipe_server: false,
            ..Default::default()
        };
        assert!(!default_cfg.auto_update_enabled);
        assert!(!default_cfg.network_offline_mode);
        assert!(!should_auto_check(&default_cfg, 1_800_000_000));

        let transport = RecordingUpdateTransport::new(HashMap::new());
        let clock = Arc::new(MockClock::new());
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_actor_deps(default_cfg, transport.clone(), clock.clone()),
            move |s| {
                let _ = tx.send(s);
            },
        );
        let init = wait_snapshot(&rx);
        assert!(!init.update.checking);
        assert_eq!(transport.call_count(), 0);

        for _ in 0..4 {
            clock.advance(Duration::from_secs(60));
            actor.send(ActorCommand::ForcePoll);
            let _ = wait_snapshot(&rx);
        }
        assert_eq!(
            transport.call_count(),
            0,
            "Default AppConfig (auto_update_enabled=false) must make 0 background transport calls"
        );
        actor.shutdown();
    }

    // 4. Offline Mode + AutoUpdateEnabled = true makes 0 transport calls across startup,
    //    polling ticks, AND explicit manual ActorCommand::CheckForUpdates { manual: true }.
    {
        let offline_cfg = AppConfig {
            fan_data_pipe_server: false,
            network_offline_mode: true,
            auto_update_enabled: true,
            auto_update_interval_hours: 0,
            ..Default::default()
        };
        assert!(!should_auto_check(&offline_cfg, 1_800_000_000));

        let transport = RecordingUpdateTransport::new(HashMap::new());
        let clock = Arc::new(MockClock::new());
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_actor_deps(offline_cfg, transport.clone(), clock.clone()),
            move |s| {
                let _ = tx.send(s);
            },
        );
        let init = wait_snapshot(&rx);
        assert!(init.config.network_offline_mode);
        assert_eq!(transport.call_count(), 0);

        clock.advance(Duration::from_secs(60));
        actor.send(ActorCommand::ForcePoll);
        let _ = wait_snapshot(&rx);
        assert_eq!(transport.call_count(), 0);

        actor.send(ActorCommand::CheckForUpdates { manual: true });
        let blocked = wait_snapshot(&rx);
        assert_eq!(
            transport.call_count(),
            0,
            "Offline Mode must block even manual CheckForUpdates with 0 transport calls"
        );
        assert!(!blocked.update.checking);
        assert!(
            blocked
                .update
                .error
                .as_deref()
                .is_some_and(|e| e.contains("Offline Mode")),
            "Expected Offline Mode error in snapshot, got {:?}",
            blocked.update.error
        );
        actor.shutdown();
    }

    // 5. AppConfig XML round-trip preserves all 6 updater fields alongside all 69 shipped models.
    let shipped_xml = read_shipped_omenmon_xml().expect("Read shipped OmenMon.xml");
    let mut cfg = AppConfig::from_xml_str(&shipped_xml).expect("Parse shipped OmenMon.xml");
    assert_eq!(cfg.models.len(), 69);

    cfg.network_offline_mode = true;
    cfg.auto_update_enabled = true;
    cfg.auto_update_interval_hours = 72;
    cfg.auto_update_include_prerelease = true;
    cfg.auto_update_last_check_unix = 1_766_999_123;
    cfg.auto_update_skipped_tag = "v2.1.0-rc.2".to_string();

    let serialized = cfg.to_xml_string().expect("Serialize AppConfig to XML");
    let reloaded = AppConfig::from_xml_str(&serialized).expect("Reload serialized AppConfig");
    assert_eq!(reloaded.models.len(), 69);
    assert!(reloaded.network_offline_mode);
    assert!(reloaded.auto_update_enabled);
    assert_eq!(reloaded.auto_update_interval_hours, 72);
    assert!(reloaded.auto_update_include_prerelease);
    assert_eq!(reloaded.auto_update_last_check_unix, 1_766_999_123);
    assert_eq!(reloaded.auto_update_skipped_tag, "v2.1.0-rc.2");

    // 6. Static audit helper confinement check: WinHTTP outside updater.rs & missing offline gate
    //    are both flagged as violations, while a confined updater.rs with offline gate passes.
    let audit_dir = TempDir::new().expect("Create temp workspace for static audit check");
    std::fs::write(audit_dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(audit_dir.path().join("Cargo.lock"), "version = 4\n").unwrap();
    let fake_updater_dir = audit_dir.path().join("crates/omenmon-core/src/os");
    std::fs::create_dir_all(&fake_updater_dir).unwrap();
    std::fs::create_dir_all(audit_dir.path().join("crates/omenmon-cli/src")).unwrap();
    std::fs::create_dir_all(audit_dir.path().join("crates/omenmon-gui/src")).unwrap();

    std::fs::write(
        fake_updater_dir.join("updater.rs"),
        "fn fetch() {\n    if policy.offline_mode {\n        return Err(UpdateError::OfflineModeEnabled);\n    }\n    let _ = WinHttpOpen();\n    let _ = WinHttpConnect();\n    let _ = WinHttpSendRequest();\n}\n",
    )
    .unwrap();
    let clean_hits = scan_workspace_zero_network_telemetry(audit_dir.path()).unwrap();
    assert!(
        clean_hits.is_empty(),
        "Expected 0 hits, got {:?}",
        clean_hits
    );

    std::fs::write(
        fake_updater_dir.join("updater.rs"),
        "fn fetch() { let _ = WinHttpOpen(); }\n",
    )
    .unwrap();
    std::fs::write(
        audit_dir.path().join("crates/omenmon-gui/src/leak.rs"),
        "fn leak() { let _ = WinHttpOpen(); let _ = WinHttpConnect(); let _ = WinHttpSendRequest(); }\n",
    )
    .unwrap();
    let violation_hits = scan_workspace_zero_network_telemetry(audit_dir.path()).unwrap();
    assert!(
        violation_hits
            .iter()
            .any(|h| h.contains("leak.rs") && h.contains("WinHttpOpen"))
    );
    assert!(
        violation_hits
            .iter()
            .any(|h| h.contains("leak.rs") && h.contains("WinHttpConnect"))
    );
    assert!(
        violation_hits
            .iter()
            .any(|h| h.contains("leak.rs") && h.contains("WinHttpSendRequest"))
    );
    assert!(
        violation_hits
            .iter()
            .any(|h| h.contains("if policy.offline_mode"))
    );
}

/// E2E-T5-030 [Updater Security — Live Windows CNG SHA-256 Tamper Rejection & Atomic Swap]:
/// Exercises `UpdaterService::download_verify_and_install` with full 68 KiB synthetic PE payloads,
/// real live Windows CNG `sha256_hex`, 1-bit tamper rejection, missing `SHA256SUMS.txt` rejection,
/// atomic `MoveFileExW` swap preserving user XML config files, and `.old` backup cleanup.
#[test]
fn t5_030_updater_cng_sha256_tamper_rejection_and_atomic_swap_preserves_config() {
    let dir = TempDir::new().expect("Create temp install directory");
    let gui_exe_path = dir.path().join(GUI_BINARY_ASSET_NAME);
    let cli_exe_path = dir.path().join(CLI_BINARY_ASSET_NAME);
    let xml_path = dir.path().join("OmenMon.xml");
    let autocal_path = dir.path().join("OmenMon-AutoCal.xml");

    let orig_gui_bytes = b"MZ-ORIG-OMENMON-GUI-2.0.0-SENTINEL".to_vec();
    let orig_cli_bytes = b"MZ-ORIG-OMENMON-CLI-2.0.0-SENTINEL".to_vec();
    let sentinel_xml =
        b"<?xml version=\"1.0\" encoding=\"utf-8\"?><OmenMon><!-- USER-CONFIG-SENTINEL --></OmenMon>"
            .to_vec();
    let sentinel_autocal =
        b"<?xml version=\"1.0\" encoding=\"utf-8\"?><OmenMonAutoCal><!-- AUTOCAL-SENTINEL --></OmenMonAutoCal>"
            .to_vec();

    std::fs::write(&gui_exe_path, &orig_gui_bytes).expect("Seed existing omenmon-gui.exe");
    std::fs::write(&cli_exe_path, &orig_cli_bytes).expect("Seed existing omenmon.exe");
    std::fs::write(&xml_path, &sentinel_xml).expect("Seed OmenMon.xml");
    std::fs::write(&autocal_path, &sentinel_autocal).expect("Seed OmenMon-AutoCal.xml");

    // Build real >= MIN_PE_BINARY_BYTES (68 KiB) PE payloads and compute live Windows CNG SHA-256.
    let payload_len = 68 * 1024;
    let valid_gui_payload = build_synthetic_pe_payload(payload_len, b"-NEW-GUI-v2.1.0-");
    let valid_cli_payload = build_synthetic_pe_payload(payload_len, b"-NEW-CLI-v2.1.0-");
    let valid_gui_sha = sha256_hex(&valid_gui_payload).expect("CNG SHA-256 for GUI payload");
    let valid_cli_sha = sha256_hex(&valid_cli_payload).expect("CNG SHA-256 for CLI payload");
    assert_eq!(valid_gui_sha.len(), 64);
    assert_eq!(valid_cli_sha.len(), 64);
    assert_ne!(valid_gui_sha, valid_cli_sha);

    let checksums_txt = format!(
        "{}  {}\n{}  {}\n",
        valid_gui_sha, GUI_BINARY_ASSET_NAME, valid_cli_sha, CLI_BINARY_ASSET_NAME
    );

    let checksums_url =
        "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/SHA256SUMS.txt";
    let gui_url =
        "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon-gui.exe";
    let cli_url = "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon.exe";

    let build_release = |include_checksums: bool| -> UpdateReleaseInfo {
        let mut assets = Vec::new();
        if include_checksums {
            assets.push(ReleaseAsset {
                name: CHECKSUMS_ASSET_NAME.to_string(),
                download_url: checksums_url.to_string(),
                size: checksums_txt.len() as u64,
            });
        }
        assets.push(ReleaseAsset {
            name: GUI_BINARY_ASSET_NAME.to_string(),
            download_url: gui_url.to_string(),
            size: valid_gui_payload.len() as u64,
        });
        assets.push(ReleaseAsset {
            name: CLI_BINARY_ASSET_NAME.to_string(),
            download_url: cli_url.to_string(),
            size: valid_cli_payload.len() as u64,
        });
        UpdateReleaseInfo {
            tag_name: "v2.1.0".to_string(),
            name: "OmenMon Reborn v2.1.0".to_string(),
            version: SemVer::parse("2.1.0").unwrap(),
            prerelease: false,
            html_url: "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0".to_string(),
            published_at: "2026-12-28T00:00:00Z".to_string(),
            body: "Verified E2E test release".to_string(),
            assets,
        }
    };

    let list_update_temp_files = || -> Vec<String> {
        std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".update."))
            .collect()
    };

    let cancel = AtomicBool::new(false);

    // Test 1 (Tamper Rejection): Flip 1 bit in served omenmon-gui.exe payload -> ChecksumMismatch,
    // zero .update.* temp files left behind, and all 4 files 100% byte-for-byte unchanged.
    {
        let mut tampered_gui = valid_gui_payload.clone();
        tampered_gui[4096] ^= 0x01;
        let tampered_sha = sha256_hex(&tampered_gui).expect("CNG SHA-256 for tampered payload");
        assert_ne!(tampered_sha, valid_gui_sha);

        let mut map = HashMap::new();
        map.insert(checksums_url.to_string(), checksums_txt.as_bytes().to_vec());
        map.insert(gui_url.to_string(), tampered_gui);
        map.insert(cli_url.to_string(), valid_cli_payload.clone());

        let service =
            UpdaterService::new(SharedUpdateTransport(RecordingUpdateTransport::new(map)));
        let err = service
            .download_verify_and_install(
                &build_release(true),
                &gui_exe_path,
                NetworkPolicy::ONLINE,
                &cancel,
                |_| {},
            )
            .unwrap_err();
        assert_eq!(
            err,
            UpdateError::ChecksumMismatch {
                file: GUI_BINARY_ASSET_NAME.to_string(),
                expected: valid_gui_sha.clone(),
                actual: tampered_sha,
            }
        );
        assert!(
            list_update_temp_files().is_empty(),
            "Tampered update must leave zero .update.* temp files behind: {:?}",
            list_update_temp_files()
        );
        assert!(!dir.path().join("omenmon-gui.exe.old").exists());
        assert!(!dir.path().join("omenmon.exe.old").exists());
        assert_eq!(std::fs::read(&gui_exe_path).unwrap(), orig_gui_bytes);
        assert_eq!(std::fs::read(&cli_exe_path).unwrap(), orig_cli_bytes);
        assert_eq!(std::fs::read(&xml_path).unwrap(), sentinel_xml);
        assert_eq!(std::fs::read(&autocal_path).unwrap(), sentinel_autocal);
    }

    // Test 2 (Missing Checksums Rejection): Omit SHA256SUMS.txt asset -> MissingChecksums.
    {
        let transport = RecordingUpdateTransport::new(HashMap::new());
        let service = UpdaterService::new(SharedUpdateTransport(transport.clone()));
        let err = service
            .download_verify_and_install(
                &build_release(false),
                &gui_exe_path,
                NetworkPolicy::ONLINE,
                &cancel,
                |_| {},
            )
            .unwrap_err();
        assert_eq!(err, UpdateError::MissingChecksums);
        assert_eq!(
            transport.call_count(),
            0,
            "Missing checksums manifest must fail before any network transfer"
        );
        assert!(list_update_temp_files().is_empty());
        assert_eq!(std::fs::read(&gui_exe_path).unwrap(), orig_gui_bytes);
        assert_eq!(std::fs::read(&cli_exe_path).unwrap(), orig_cli_bytes);
        assert_eq!(std::fs::read(&xml_path).unwrap(), sentinel_xml);
        assert_eq!(std::fs::read(&autocal_path).unwrap(), sentinel_autocal);
    }

    // Test 3 (Valid Verified Swap): Valid 68 KiB payloads matching SHA256SUMS.txt -> atomic swap
    // updates both omenmon-gui.exe and omenmon.exe, preserves OmenMon.xml & OmenMon-AutoCal.xml
    // byte-for-byte, and cleanup_old_update_artifacts removes .old backups cleanly.
    {
        let mut map = HashMap::new();
        map.insert(checksums_url.to_string(), checksums_txt.as_bytes().to_vec());
        map.insert(gui_url.to_string(), valid_gui_payload.clone());
        map.insert(cli_url.to_string(), valid_cli_payload.clone());

        let service =
            UpdaterService::new(SharedUpdateTransport(RecordingUpdateTransport::new(map)));
        let mut seen_stages = Vec::new();
        let staged: StagedUpdateResult = service
            .download_verify_and_install(
                &build_release(true),
                &gui_exe_path,
                NetworkPolicy::ONLINE,
                &cancel,
                |p| seen_stages.push(p.stage),
            )
            .expect("Valid verified atomic update swap must succeed");

        assert_eq!(staged.release_tag, "v2.1.0");
        assert_eq!(staged.updated_gui_exe, gui_exe_path);
        assert_eq!(
            staged.backup_gui_exe,
            dir.path().join("omenmon-gui.exe.old")
        );
        assert_eq!(
            staged.updated_cli_exe.as_deref(),
            Some(cli_exe_path.as_path()),
            "Sibling omenmon.exe must be updated atomically alongside omenmon-gui.exe"
        );
        assert_eq!(
            staged.backup_cli_exe.as_deref(),
            Some(dir.path().join("omenmon.exe.old").as_path())
        );
        assert_eq!(staged.gui_sha256, valid_gui_sha);
        assert_eq!(staged.cli_sha256.as_deref(), Some(valid_cli_sha.as_str()));
        assert!(seen_stages.contains(&UpdateStage::DownloadingChecksums));
        assert!(seen_stages.contains(&UpdateStage::DownloadingBinary));
        assert!(seen_stages.contains(&UpdateStage::VerifyingChecksum));
        assert!(seen_stages.contains(&UpdateStage::Staging));
        assert!(seen_stages.contains(&UpdateStage::Swapping));
        assert_eq!(seen_stages.last(), Some(&UpdateStage::Completed));

        // Active binaries contain new verified payloads; backups preserve original binaries;
        // user XML config files are 100% byte-for-byte untouched.
        assert_eq!(std::fs::read(&gui_exe_path).unwrap(), valid_gui_payload);
        assert_eq!(std::fs::read(&cli_exe_path).unwrap(), valid_cli_payload);
        assert_eq!(
            std::fs::read(&staged.backup_gui_exe).unwrap(),
            orig_gui_bytes
        );
        assert_eq!(
            std::fs::read(staged.backup_cli_exe.as_ref().unwrap()).unwrap(),
            orig_cli_bytes
        );
        assert_eq!(std::fs::read(&xml_path).unwrap(), sentinel_xml);
        assert_eq!(std::fs::read(&autocal_path).unwrap(), sentinel_autocal);
        assert!(list_update_temp_files().is_empty());

        // Cleanup removes .old backups cleanly while keeping new binaries & user XML configs intact.
        cleanup_old_update_artifacts(dir.path());
        assert!(!staged.backup_gui_exe.exists());
        assert!(!staged.backup_cli_exe.as_ref().unwrap().exists());
        assert!(list_update_temp_files().is_empty());
        assert_eq!(std::fs::read(&gui_exe_path).unwrap(), valid_gui_payload);
        assert_eq!(std::fs::read(&cli_exe_path).unwrap(), valid_cli_payload);
        assert_eq!(std::fs::read(&xml_path).unwrap(), sentinel_xml);
        assert_eq!(std::fs::read(&autocal_path).unwrap(), sentinel_autocal);
    }
}

/// E2E-T5-031 [Enterprise Regression — FanProgramRunner without BIOS SetGpuPower]:
/// On hosts whose BIOS returns `rc=3` (`CommandUnavailable`) or `rc=4` (`ErrorCode(4)`) for
/// `GetGpuPower` (`0x21`) / `SetGpuPower` (`0x22`), `FanProgramRunner` latches
/// `gpu_power_supported() == Some(false)` after the first unsupported error (zero retry-storm),
/// continues extending `XFCD` countdown and firing BIOS heartbeats, and populates structured
/// `ProgramStatusEvent` fields + `last_outcome()`.
#[test]
fn t5_031_fan_program_runner_without_bios_gpu_power_no_retry_storm() {
    for unsupported_rc in [3i32, 4i32] {
        let transport = Arc::new(MockBiosTransport::new());
        transport.set_handler(move |cmd, cmd_type, _in_data, out_size| {
            if cmd == BiosCmd::Default as u32 && (cmd_type == 0x21 || cmd_type == 0x22) {
                return Ok((unsupported_rc, vec![]));
            }
            if cmd == BiosCmd::Default as u32 && cmd_type == 0x10 {
                return Ok((0, vec![2, 0, 0, 0])); // fan count = 2
            }
            if cmd == BiosCmd::Default as u32 && cmd_type == 0x23 {
                return Ok((0, vec![68, 0, 0, 0])); // BIOS CPU temp = 68 C
            }
            Ok((0, vec![0u8; out_size]))
        });

        let mut cfg = AppConfig::code_defaults();
        cfg.fan_level_use_ec = false;
        cfg.fan_program_mode_check_first = true;
        cfg.update_program_interval = 5;
        cfg.fan_countdown_extend_interval = 120;
        cfg.fan_countdown_extend_threshold = 10;
        cfg.bios_heartbeat_interval_ms = 20_000;
        cfg.fan_programs.clear();
        cfg.fan_programs.insert(
            "NoGpuPowerProg".to_string(),
            FanProgramConfig {
                name: "NoGpuPowerProg".to_string(),
                fan_mode: FanMode::Performance,
                gpu_power: GpuPowerLevel::Maximum,
                levels: vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: 22,
                        gpu_level: 22,
                    },
                    FanProgramLevelConfig {
                        temperature: 65,
                        cpu_level: 40,
                        gpu_level: 44,
                    },
                ],
            },
        );

        let ec = Arc::new(MockEcIo::new([0u8; 256]));
        ec.set_reg(0x57, 68); // CPUT = 68 C
        ec.set_reg(0xB7, 66); // GPTM = 66 C
        ec.set_reg(0x63, 2); // XFCD low -> must be extended
        ec.set_reg(0x95, FanMode::Performance as u8);

        let clock = Arc::new(MockClock::new());
        let bios: Arc<dyn omenmon_core::hw::traits::BiosClient> =
            Arc::new(BiosSession::with_transport(
                Box::new(SharedBiosTransport(transport.clone())),
                "8BCD",
                clock.clone(),
            ));
        let platform =
            Platform::from_config_and_interfaces("8BCD", &cfg, Some(bios), Some(ec.clone()), None);
        let mut runner = FanProgramRunner::new(cfg, clock.clone());

        assert_eq!(runner.gpu_power_supported(), None);
        assert!(
            runner
                .run(&platform, "NoGpuPowerProg", false)
                .expect("Program must start cleanly even without BIOS SetGpuPower")
        );
        assert_eq!(
            runner.gpu_power_supported(),
            Some(false),
            "rc={} must latch gpu_power_supported = Some(false)",
            unsupported_rc
        );

        let set_gpu_calls_after_start = transport
            .calls()
            .iter()
            .filter(|c| c.cmd == BiosCmd::Default as u32 && c.cmd_type == 0x22)
            .count();
        assert!(
            set_gpu_calls_after_start <= 1,
            "Expected at most 1 SetGpuPower probe for rc={}, got {}",
            unsupported_rc,
            set_gpu_calls_after_start
        );

        // Run 4 periodic ticks (advancing past both program interval & 20s heartbeat interval).
        let mut saw_countdown_extend = false;
        let mut saw_heartbeat = false;
        for _ in 0..4 {
            ec.set_reg(platform.preset.countdown_reg, 2);
            clock.advance(Duration::from_secs(10));
            let outcome = runner
                .tick(&platform, true)
                .expect("Periodic tick must succeed without SetGpuPower");
            assert!(outcome.applied);
            if outcome.countdown_extended {
                saw_countdown_extend = true;
            }
            if outcome.heartbeat_sent {
                saw_heartbeat = true;
            }
            let status = outcome
                .status
                .as_ref()
                .expect("Structured ProgramStatusEvent must be emitted");
            assert_eq!(status.cpu_temp, Some(68));
            assert_eq!(status.gpu_temp, Some(66));
            assert_eq!(status.fan1_level, Some(40));
            assert_eq!(status.fan2_level, Some(44));
        }

        assert!(
            saw_countdown_extend,
            "XFCD countdown extension must continue running (rc={})",
            unsupported_rc
        );
        assert!(
            saw_heartbeat,
            "BIOS heartbeat must continue firing (rc={})",
            unsupported_rc
        );

        let last = runner
            .last_outcome()
            .expect("runner.last_outcome() must be populated");
        assert_eq!(last.cpu_temp, 68);
        assert_eq!(last.gpu_temp, 66);
        assert_eq!(last.cpu_level, 40);
        assert_eq!(last.gpu_level, 44);

        // Zero retry-storm: SetGpuPower call count must NOT grow across the 4 subsequent ticks.
        let set_gpu_calls_after_ticks = transport
            .calls()
            .iter()
            .filter(|c| c.cmd == BiosCmd::Default as u32 && c.cmd_type == 0x22)
            .count();
        assert_eq!(
            set_gpu_calls_after_ticks, set_gpu_calls_after_start,
            "Zero retry-storm invariant violated for rc={}: calls grew {} -> {}",
            unsupported_rc, set_gpu_calls_after_start, set_gpu_calls_after_ticks
        );
    }
}

/// E2E-T5-032 [Enterprise Regression — Platform HasMaxFanFreeze Ceiling vs `_forced` Override]:
/// Verifies `Platform::set_fan_levels` internally clamps to `54` on `HasMaxFanFreeze` boards
/// while preserving the BIOS `(0xFF, 0xFF)` auto-release sentinel, `Platform::set_max_fan(true)`
/// refuses with `BiosError::FirmwareSafetySkip`, `set_max_fan(false)` remains allowed, and
/// `set_fan_levels_forced` / `set_max_fan_forced` explicitly bypass the guard for `--force`.
#[test]
fn t5_032_platform_has_max_fan_freeze_ceiling_vs_forced_override() {
    let freeze_board = MAX_FAN_FREEZE_BOARDS[0];
    assert!(
        omenmon_core::hw::preset::has_max_fan_freeze(freeze_board),
        "Expected {} to be a HasMaxFanFreeze board",
        freeze_board
    );

    // 1. BIOS fan-level mode (`fan_level_use_ec = false`)
    let mut cfg = AppConfig::code_defaults();
    cfg.fan_level_use_ec = false;
    let bios = Arc::new(MockBiosClient::new(freeze_board));
    let ec = Arc::new(MockEcIo::new([0u8; 256]));
    let platform = Platform::from_config_and_interfaces(
        freeze_board,
        &cfg,
        Some(bios.clone()),
        Some(ec.clone()),
        None,
    );
    assert!(platform.has_max_fan_freeze());

    // Normal call clamps 55 -> 54
    platform
        .set_fan_levels(55, 55)
        .expect("Clamped set_fan_levels must succeed");
    assert_eq!(*bios.fan_levels.lock().unwrap(), (54, 54));

    // BIOS auto-release sentinel (0xFF, 0xFF) is preserved verbatim
    platform
        .set_fan_levels(u8::MAX, u8::MAX)
        .expect("BIOS release sentinel must pass through");
    assert_eq!(*bios.fan_levels.lock().unwrap(), (u8::MAX, u8::MAX));

    // Explicit forced override bypasses 54 clamp
    platform
        .set_fan_levels_forced(55, 55)
        .expect("Forced fan levels must succeed");
    assert_eq!(*bios.fan_levels.lock().unwrap(), (55, 55));

    // Normal set_max_fan(true) is refused with FirmwareSafetySkip
    let err = platform
        .set_max_fan(true)
        .expect_err("set_max_fan(true) must be blocked on HasMaxFanFreeze boards");
    assert!(
        matches!(
            err,
            OmenError::Bios(BiosError::FirmwareSafetySkip("SetMaxFan", ref b)) if b == freeze_board
        ),
        "Expected FirmwareSafetySkip('SetMaxFan', '{}'), got {:?}",
        freeze_board,
        err
    );
    assert!(!*bios.max_fan.lock().unwrap());

    // Explicit forced override succeeds and disabling via normal set_max_fan(false) is allowed
    platform
        .set_max_fan_forced(true)
        .expect("set_max_fan_forced(true) must bypass guard");
    assert!(*bios.max_fan.lock().unwrap());
    platform
        .set_max_fan(false)
        .expect("set_max_fan(false) must always be permitted");
    assert!(!*bios.max_fan.lock().unwrap());

    // 2. EC fan-level mode (`fan_level_use_ec = true`) also enforces 54 clamp vs _forced
    let mut ec_cfg = AppConfig::code_defaults();
    ec_cfg.fan_level_use_ec = true;
    let ec2 = Arc::new(MockEcIo::new([0u8; 256]));
    let ec_platform = Platform::from_config_and_interfaces(
        freeze_board,
        &ec_cfg,
        Some(bios),
        Some(ec2.clone()),
        None,
    );
    ec_platform
        .set_fan_levels(55, 55)
        .expect("EC clamped set_fan_levels must succeed");
    assert_eq!(ec2.get_reg(ec_platform.preset.fan_level_reg0), 54);
    assert_eq!(ec2.get_reg(ec_platform.preset.fan_level_reg1), 54);

    ec_platform
        .set_fan_levels_forced(55, 55)
        .expect("EC forced set_fan_levels must succeed");
    assert_eq!(ec2.get_reg(ec_platform.preset.fan_level_reg0), 55);
    assert_eq!(ec2.get_reg(ec_platform.preset.fan_level_reg1), 55);
}

/// E2E-T5-033 [Enterprise Regression — Config Path Resolution Fallback Chain]:
/// Verifies deterministic priority order: `OMENMON_CONFIG` -> writable `<exe_dir>` ->
/// `%PROGRAMDATA%\OmenMon` (when `<exe_dir>` is read-only, e.g. `Program Files`) ->
/// `%APPDATA%\OmenMon` (when both `<exe_dir>` and `%PROGRAMDATA%` are read-only).
#[test]
fn t5_033_enterprise_config_path_resolution_fallbacks() {
    let exe_dir = Path::new(r"C:\Program Files\OmenMon");
    let program_data = r"C:\ProgramData";
    let app_data = r"C:\Users\alice\AppData\Roaming";

    // 1. OMENMON_CONFIG takes highest priority even when exe_dir is writable.
    let env_res = resolve_config_path_with(
        Some(r"D:\Enterprise\CustomOmenMon.xml"),
        Some(exe_dir),
        Some(program_data),
        Some(app_data),
        |_| true,
    )
    .expect("EnvVar resolution must succeed");
    assert_eq!(
        env_res,
        ResolvedConfigPath {
            path: PathBuf::from(r"D:\Enterprise\CustomOmenMon.xml"),
            source: ConfigPathSource::EnvVar,
        }
    );

    // 2. Empty/whitespace OMENMON_CONFIG is ignored; writable exe_dir resolves PortableExeDir.
    let portable_res = resolve_config_path_with(
        Some("   "),
        Some(exe_dir),
        Some(program_data),
        Some(app_data),
        |p| p == exe_dir,
    )
    .expect("PortableExeDir resolution must succeed");
    assert_eq!(
        portable_res,
        ResolvedConfigPath {
            path: exe_dir.join("OmenMon.xml"),
            source: ConfigPathSource::PortableExeDir,
        }
    );

    // 3. Read-only exe_dir (Program Files) falls back to writable %PROGRAMDATA%\OmenMon\OmenMon.xml.
    let pd_res = resolve_config_path_with(
        None,
        Some(exe_dir),
        Some(program_data),
        Some(app_data),
        |p| p.starts_with(program_data),
    )
    .expect("ProgramData fallback must succeed");
    assert_eq!(
        pd_res,
        ResolvedConfigPath {
            path: PathBuf::from(program_data)
                .join("OmenMon")
                .join("OmenMon.xml"),
            source: ConfigPathSource::ProgramData,
        }
    );

    // 4. Read-only exe_dir + read-only ProgramData falls back to %APPDATA%\OmenMon\OmenMon.xml.
    let ad_res = resolve_config_path_with(
        None,
        Some(exe_dir),
        Some(program_data),
        Some(app_data),
        |_| false,
    )
    .expect("AppData fallback must succeed");
    assert_eq!(
        ad_res,
        ResolvedConfigPath {
            path: PathBuf::from(app_data).join("OmenMon").join("OmenMon.xml"),
            source: ConfigPathSource::AppData,
        }
    );
}

/// E2E-T5-034 [Enterprise Regression — Local Loopback TCP/HTTP & Updater Staging Safety]:
/// 1. Starts a real local `127.0.0.1:0` TCP/HTTP listener and verifies `WinHttpUpdateTransport`
///    enforces offline kill-switch, cancellation, header CRLF rejection, and strict HTTPS GitHub
///    allowlist refusal (0 TCP connections ever made to loopback HTTP/HTTPS endpoints).
/// 2. Exercises real loopback HTTP 404 & malicious 302 redirect responses against `UpdaterService`
///    and `resolve_redirect_url`.
/// 3. Verifies updater read-only / unwritable install directory rejection (`InstallNotWritable`
///    with 0 network calls) and CLI-initiated (`omenmon.exe`) swap safety (`is_cli_binary_path`).
#[test]
fn t5_034_winhttp_loopback_policy_and_updater_staging_safety() {
    // 1. Real local loopback TCP listener verifying WinHttpUpdateTransport never dials loopback
    let listener = TcpListener::bind("127.0.0.1:0").expect("Bind loopback TcpListener");
    let addr = listener.local_addr().expect("Loopback local_addr");
    listener
        .set_nonblocking(true)
        .expect("Set nonblocking on loopback listener");
    let accepted = Arc::new(AtomicUsize::new(0));
    let stop_server = Arc::new(AtomicBool::new(false));
    let accepted_bg = Arc::clone(&accepted);
    let stop_bg = Arc::clone(&stop_server);

    let server_thread = thread::spawn(move || {
        while !stop_bg.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    accepted_bg.fetch_add(1, Ordering::SeqCst);
                    let mut req_buf = [0u8; 1024];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&req_buf[..n]);
                    let resp = if req.contains("GET /redirect ") {
                        "HTTP/1.1 302 Found\r\nLocation: https://evil.example.com/omenmon.exe\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    } else {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot Found"
                    };
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let winhttp = WinHttpUpdateTransport::new();
    let cancel = AtomicBool::new(false);

    // Offline kill-switch
    assert_eq!(
        winhttp
            .get_bytes(
                GITHUB_API_LATEST_URL,
                "application/vnd.github+json",
                NetworkPolicy::OFFLINE,
                MAX_API_RESPONSE_BYTES,
                &cancel,
                &mut |_, _| {},
            )
            .unwrap_err(),
        UpdateError::OfflineModeEnabled
    );

    // Pre-cancelled request
    let cancelled_flag = AtomicBool::new(true);
    assert_eq!(
        winhttp
            .get_bytes(
                GITHUB_API_LATEST_URL,
                "application/vnd.github+json",
                NetworkPolicy::ONLINE,
                MAX_API_RESPONSE_BYTES,
                &cancelled_flag,
                &mut |_, _| {},
            )
            .unwrap_err(),
        UpdateError::Cancelled
    );

    // CRLF injection in Accept header rejected
    assert!(matches!(
        winhttp
            .get_bytes(
                GITHUB_API_LATEST_URL,
                "application/json\r\nX-Injected: 1",
                NetworkPolicy::ONLINE,
                MAX_API_RESPONSE_BYTES,
                &cancel,
                &mut |_, _| {},
            )
            .unwrap_err(),
        UpdateError::InvalidUrl(_)
    ));

    // Loopback HTTP and HTTPS URLs are strictly blocked by allowlist BEFORE WinHttpOpen/Connect
    let http_loopback = format!(
        "http://{}/repos/seakyy/OmenMon-Reborn/releases/latest",
        addr
    );
    let https_loopback = format!(
        "https://{}/repos/seakyy/OmenMon-Reborn/releases/latest",
        addr
    );
    assert!(matches!(
        winhttp
            .get_bytes(
                &http_loopback,
                "application/json",
                NetworkPolicy::ONLINE,
                MAX_API_RESPONSE_BYTES,
                &cancel,
                &mut |_, _| {},
            )
            .unwrap_err(),
        UpdateError::InvalidUrl(_) | UpdateError::HostNotAllowed(_)
    ));
    assert!(matches!(
        winhttp
            .get_bytes(
                &https_loopback,
                "application/json",
                NetworkPolicy::ONLINE,
                MAX_API_RESPONSE_BYTES,
                &cancel,
                &mut |_, _| {},
            )
            .unwrap_err(),
        UpdateError::InvalidUrl(_) | UpdateError::HostNotAllowed(_)
    ));
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        0,
        "WinHttpUpdateTransport must make 0 TCP connections to non-allowlisted loopback endpoints"
    );

    // 2. Real loopback HTTP 404 & 302 redirect handling via local test UpdateTransport adapter
    struct LoopbackHttpTransport {
        addr: std::net::SocketAddr,
        path: &'static str,
    }
    impl UpdateTransport for LoopbackHttpTransport {
        fn get_bytes(
            &self,
            url: &str,
            _accept: &str,
            policy: NetworkPolicy,
            _max_bytes: usize,
            cancel: &AtomicBool,
            _on_progress: &mut dyn FnMut(u64, Option<u64>),
        ) -> std::result::Result<Vec<u8>, UpdateError> {
            if policy.offline_mode {
                return Err(UpdateError::OfflineModeEnabled);
            }
            if cancel.load(Ordering::Acquire) {
                return Err(UpdateError::Cancelled);
            }
            let current = validate_update_url(url)?;
            let mut stream =
                TcpStream::connect(self.addr).map_err(|e| UpdateError::Network(e.to_string()))?;
            let req = format!(
                "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
                self.path
            );
            stream
                .write_all(req.as_bytes())
                .map_err(|e| UpdateError::Network(e.to_string()))?;
            let mut raw = String::new();
            stream
                .read_to_string(&mut raw)
                .map_err(|e| UpdateError::Network(e.to_string()))?;
            let status_code: u16 = raw
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                let loc = raw
                    .lines()
                    .find_map(|l| l.strip_prefix("Location: "))
                    .unwrap_or("")
                    .trim();
                let _ = resolve_redirect_url(&current, loc)?;
            }
            if status_code != 200 {
                return Err(UpdateError::HttpStatus(status_code));
            }
            Ok(raw.into_bytes())
        }
    }

    let svc_404 = UpdaterService::new(LoopbackHttpTransport {
        addr,
        path: "/missing",
    });
    assert_eq!(
        svc_404
            .check_for_update("2.0.0", false, NetworkPolicy::ONLINE, &cancel)
            .unwrap_err(),
        UpdateError::HttpStatus(404)
    );

    let svc_redir = UpdaterService::new(LoopbackHttpTransport {
        addr,
        path: "/redirect",
    });
    assert!(matches!(
        svc_redir
            .check_for_update("2.0.0", false, NetworkPolicy::ONLINE, &cancel)
            .unwrap_err(),
        UpdateError::HostNotAllowed(_)
    ));
    assert_eq!(accepted.load(Ordering::SeqCst), 2);

    stop_server.store(true, Ordering::Release);
    let _ = server_thread.join();

    // 3. Read-only / non-writable installation directory fails with InstallNotWritable BEFORE network
    let ro_dir = TempDir::new().expect("Create temp dir for unwritable test");
    let blocker_file = ro_dir.path().join("not_a_directory");
    std::fs::write(&blocker_file, b"sentinel").expect("Write blocker file");
    let unwritable_exe = blocker_file.join("omenmon.exe");

    let recording = RecordingUpdateTransport::new(HashMap::new());
    let ro_service = UpdaterService::new(SharedUpdateTransport(recording.clone()));
    let dummy_release = UpdateReleaseInfo {
        tag_name: "v2.1.0".to_string(),
        name: "v2.1.0".to_string(),
        version: SemVer::parse("2.1.0").unwrap(),
        prerelease: false,
        html_url: "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0".to_string(),
        published_at: "2026-12-30T00:00:00Z".to_string(),
        body: String::new(),
        assets: vec![],
    };
    let ro_err = ro_service
        .download_verify_and_install(
            &dummy_release,
            &unwritable_exe,
            NetworkPolicy::ONLINE,
            &cancel,
            |_| {},
        )
        .unwrap_err();
    assert!(
        matches!(ro_err, UpdateError::InstallNotWritable(_)),
        "Expected InstallNotWritable for unwritable install dir, got {:?}",
        ro_err
    );
    assert_eq!(
        recording.call_count(),
        0,
        "Unwritable install directory must fail before any network transfer"
    );

    // 4. CLI binary role safety: is_cli_binary_path + CLI-initiated swap updates CLI & sibling GUI without cross-overwrite
    assert!(is_cli_binary_path(Path::new(r"C:\OmenMon\omenmon.exe")));
    assert!(is_cli_binary_path(Path::new(r"C:\OmenMon\OMENMON.EXE")));
    assert!(!is_cli_binary_path(Path::new(
        r"C:\OmenMon\omenmon-gui.exe"
    )));

    let swap_dir = TempDir::new().expect("Create temp swap dir");
    let cli_path = swap_dir.path().join(CLI_BINARY_ASSET_NAME);
    let gui_path = swap_dir.path().join(GUI_BINARY_ASSET_NAME);
    std::fs::write(&cli_path, b"MZ-OLD-CLI").unwrap();
    std::fs::write(&gui_path, b"MZ-OLD-GUI").unwrap();

    let new_cli = build_synthetic_pe_payload(MIN_PE_BINARY_BYTES + 1024, b"-CLI-NEW-");
    let new_gui = build_synthetic_pe_payload(MIN_PE_BINARY_BYTES + 2048, b"-GUI-NEW-");
    let cli_sha = sha256_hex(&new_cli).unwrap();
    let gui_sha = sha256_hex(&new_gui).unwrap();
    let sums = format!(
        "{}  {}\n{}  {}\n",
        cli_sha, CLI_BINARY_ASSET_NAME, gui_sha, GUI_BINARY_ASSET_NAME
    );

    let sums_url =
        "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/SHA256SUMS.txt";
    let cli_url = "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon.exe";
    let gui_url =
        "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon-gui.exe";
    let mut map = HashMap::new();
    map.insert(sums_url.to_string(), sums.as_bytes().to_vec());
    map.insert(cli_url.to_string(), new_cli.clone());
    map.insert(gui_url.to_string(), new_gui.clone());

    let cli_release = UpdateReleaseInfo {
        assets: vec![
            ReleaseAsset {
                name: CHECKSUMS_ASSET_NAME.to_string(),
                download_url: sums_url.to_string(),
                size: sums.len() as u64,
            },
            ReleaseAsset {
                name: CLI_BINARY_ASSET_NAME.to_string(),
                download_url: cli_url.to_string(),
                size: new_cli.len() as u64,
            },
            ReleaseAsset {
                name: GUI_BINARY_ASSET_NAME.to_string(),
                download_url: gui_url.to_string(),
                size: new_gui.len() as u64,
            },
        ],
        ..dummy_release
    };

    let cli_svc = UpdaterService::new(SharedUpdateTransport(RecordingUpdateTransport::new(map)));
    let res = cli_svc
        .download_verify_and_install(
            &cli_release,
            &cli_path,
            NetworkPolicy::ONLINE,
            &cancel,
            |_| {},
        )
        .expect("CLI-initiated atomic update must succeed");
    assert_eq!(res.updated_cli_exe.as_deref(), Some(cli_path.as_path()));
    assert_eq!(res.updated_gui_exe, gui_path);
    assert_eq!(std::fs::read(&cli_path).unwrap(), new_cli);
    assert_eq!(std::fs::read(&gui_path).unwrap(), new_gui);
    let leftover_staging: Vec<String> = std::fs::read_dir(swap_dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".update."))
        .collect();
    assert!(
        leftover_staging.is_empty(),
        "Zero .update.* staging entries must remain: {:?}",
        leftover_staging
    );
}

/// E2E-T5-035 [Enterprise Regression — Non-Elevated CLI Subprocess Suite & Zero-ANSI NO_COLOR]:
/// Exercises the compiled `omenmon.exe` binary for `--version`, `--help`, `config path --json`
/// (default & `OMENMON_CONFIG`), `completions powershell`, `man --search -V --json`, and
/// `--no-color` / `NO_COLOR=1` (strictly zero ANSI escape sequences).
#[test]
fn t5_035_cli_non_elevated_enterprise_subcommands_and_no_color() {
    let runner = ProcessRunner::locate_omenmon_cli().expect("Locate omenmon.exe");

    // 1. --version
    let ver = runner.run(&["--version"]).expect("Run --version");
    assert_eq!(ver.exit_code, 0, "stderr: {}", ver.stderr);
    assert!(
        ver.stdout.contains(omenmon_core::version()),
        "Expected version '{}' in stdout: '{}'",
        omenmon_core::version(),
        ver.stdout
    );

    // 2. --help
    let help = runner.run(&["--help"]).expect("Run --help");
    assert_eq!(help.exit_code, 0, "stderr: {}", help.stderr);
    for expected in ["config", "completions", "update", "display", "man"] {
        assert!(
            help.stdout.contains(expected),
            "CLI --help must advertise '{}' subcommand",
            expected
        );
    }

    // 3. config path --json (default & OMENMON_CONFIG override)
    let cfg_default = runner
        .run(&["config", "path", "--json"])
        .expect("Run config path --json");
    assert_eq!(cfg_default.exit_code, 0, "stderr: {}", cfg_default.stderr);
    assert!(
        !cfg_default.stdout.contains("\x1b["),
        "JSON output must contain zero ANSI escape codes"
    );
    let parsed_default: serde_json::Value =
        serde_json::from_str(&cfg_default.stdout).expect("Valid JSON from config path --json");
    assert!(
        parsed_default
            .get("path")
            .and_then(|v| v.as_str())
            .is_some()
    );
    assert!(
        parsed_default
            .get("source")
            .and_then(|v| v.as_str())
            .is_some()
    );

    let ws = TempWorkspace::new().expect("TempWorkspace for OMENMON_CONFIG");
    let custom_xml = ws.file_path("enterprise-custom.xml");
    let custom_str = custom_xml.to_string_lossy().to_string();
    let cfg_override = runner
        .run_with_env(
            &["config", "path", "--json"],
            &[("OMENMON_CONFIG", custom_str.as_str())],
        )
        .expect("Run config path --json with OMENMON_CONFIG");
    assert_eq!(cfg_override.exit_code, 0, "stderr: {}", cfg_override.stderr);
    let parsed_override: serde_json::Value =
        serde_json::from_str(&cfg_override.stdout).expect("Valid JSON with OMENMON_CONFIG");
    assert_eq!(
        parsed_override.get("path").and_then(|v| v.as_str()),
        Some(custom_str.as_str())
    );
    assert_eq!(
        parsed_override.get("source").and_then(|v| v.as_str()),
        Some("Env")
    );

    // 4. completions powershell
    let comp = runner
        .run(&["completions", "powershell"])
        .expect("Run completions powershell");
    assert_eq!(comp.exit_code, 0, "stderr: {}", comp.stderr);
    assert!(
        comp.stdout.contains("Register-ArgumentCompleter"),
        "Expected PowerShell completer script, got len={}",
        comp.stdout.len()
    );

    // 5. man --search -V --json (must NOT hijack `-V` into `--version`)
    let man_search = runner
        .run(&["man", "--search", "-V", "--json"])
        .expect("Run man --search -V --json");
    assert_eq!(man_search.exit_code, 0, "stderr: {}", man_search.stderr);
    let parsed_man: serde_json::Value =
        serde_json::from_str(&man_search.stdout).expect("Valid JSON from man --search -V --json");
    assert!(
        parsed_man.is_object() || parsed_man.is_array(),
        "Expected structured JSON from man --search -V --json, got: {}",
        man_search.stdout
    );

    // 6. --no-color flag & NO_COLOR=1 env var emit strictly zero ANSI escape sequences
    let no_color_flag = runner
        .run(&["--no-color", "man", "--list"])
        .expect("Run --no-color man --list");
    assert_eq!(
        no_color_flag.exit_code, 0,
        "stderr: {}",
        no_color_flag.stderr
    );
    assert!(
        !no_color_flag.stdout.contains("\x1b[") && !no_color_flag.stderr.contains("\x1b["),
        "--no-color must emit zero ANSI escapes"
    );

    let no_color_env = runner
        .run_with_env(&["man", "--list"], &[("NO_COLOR", "1")])
        .expect("Run NO_COLOR=1 man --list");
    assert_eq!(no_color_env.exit_code, 0, "stderr: {}", no_color_env.stderr);
    assert!(
        !no_color_env.stdout.contains("\x1b[") && !no_color_env.stderr.contains("\x1b["),
        "NO_COLOR=1 must emit zero ANSI escapes"
    );
}

/// E2E-T5-036 [Enterprise Regression — Real `omenmon-gui.exe` Subprocess Smoke Test]:
/// Verifies `omenmon-gui.exe --version` and `--help` exit `0` cleanly without opening a GUI window.
#[test]
fn t5_036_gui_binary_non_elevated_smoke_version_and_help() {
    let runner = ProcessRunner::locate_omenmon_gui().expect("Locate omenmon-gui.exe");

    let ver = runner
        .run_gui_smoke(&["--version"])
        .expect("Run omenmon-gui.exe --version");
    assert_eq!(
        ver.exit_code, 0,
        "omenmon-gui.exe --version failed (stderr: '{}')",
        ver.stderr
    );
    assert!(
        ver.stdout.contains("omenmon-gui") && ver.stdout.contains(omenmon_core::version()),
        "Expected 'omenmon-gui {}' in stdout, got '{}'",
        omenmon_core::version(),
        ver.stdout
    );

    let help = runner
        .run_gui_smoke(&["--help"])
        .expect("Run omenmon-gui.exe --help");
    assert_eq!(
        help.exit_code, 0,
        "omenmon-gui.exe --help failed (stderr: '{}')",
        help.stderr
    );
    assert!(
        help.stdout.contains("--version") && help.stdout.contains("--minimize"),
        "Expected --version and --minimize in GUI --help stdout, got '{}'",
        help.stdout
    );
}

/// E2E-T5-037 [Release & Compliance Invariants]:
/// Verifies split PE manifests (`OmenMon.manifest` = `requireAdministrator`/`2.0.0.0`,
/// `OmenMon-cli.manifest` = `asInvoker`/`2.0.0.0`), `THIRD_PARTY_NOTICES.md` presence & content,
/// and zero hardcoded `"2.0.0"` / `"v2.0.0"` version literals in `crates/omenmon-gui/ui/*.slint`
/// or `crates/omenmon-gui/src/tray.rs`.
#[test]
fn t5_037_release_manifests_notices_and_zero_hardcoded_gui_versions() {
    let root = repo_root();
    let expected_ver = omenmon_core::version();
    let expected_manifest_ver = format!("{}.0", expected_ver);

    // 1. GUI manifest: requireAdministrator + matching version
    let gui_manifest =
        std::fs::read_to_string(root.join("OmenMon.manifest")).expect("Read OmenMon.manifest");
    assert!(gui_manifest.contains("name=\"OmenMon.GUI\""));
    assert!(gui_manifest.contains(&format!("version=\"{}\"", expected_manifest_ver)));
    assert!(gui_manifest.contains("level=\"requireAdministrator\""));
    assert!(gui_manifest.contains("PerMonitorV2"));
    assert!(gui_manifest.contains("<ws19:activeCodePage>UTF-8</ws19:activeCodePage>"));

    // 2. CLI manifest: asInvoker + matching version
    let cli_manifest = std::fs::read_to_string(root.join("OmenMon-cli.manifest"))
        .expect("Read OmenMon-cli.manifest");
    assert!(cli_manifest.contains("name=\"OmenMon.CLI\""));
    assert!(cli_manifest.contains(&format!("version=\"{}\"", expected_manifest_ver)));
    assert!(cli_manifest.contains("level=\"asInvoker\""));
    assert!(cli_manifest.contains("PerMonitorV2"));
    assert!(cli_manifest.contains("<ws19:activeCodePage>UTF-8</ws19:activeCodePage>"));

    // 3. THIRD_PARTY_NOTICES.md exists, is substantial, and covers required upstream attributions
    let notices = std::fs::read_to_string(root.join("THIRD_PARTY_NOTICES.md"))
        .expect("Read THIRD_PARTY_NOTICES.md");
    assert!(
        notices.len() > 1024,
        "THIRD_PARTY_NOTICES.md appears unexpectedly small ({} bytes)",
        notices.len()
    );
    for required_term in ["GPL", "Slint", "PawnIO", "Lucide"] {
        assert!(
            notices.contains(required_term),
            "THIRD_PARTY_NOTICES.md must mention '{}'",
            required_term
        );
    }

    // 4. Zero hardcoded "2.0.0" / "v2.0.0" literals in GUI .slint files or tray.rs
    //    (matching CI gate: ignores `//` comments and example lines containing `e.g.`)
    let mut scan_files: Vec<PathBuf> = std::fs::read_dir(root.join("crates/omenmon-gui/ui"))
        .expect("Read crates/omenmon-gui/ui")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("slint"))
        .collect();
    scan_files.sort();
    let tray_rs = root.join("crates/omenmon-gui/src/tray.rs");
    assert!(tray_rs.is_file(), "Expected crates/omenmon-gui/src/tray.rs");
    scan_files.push(tray_rs);

    let mut hits = Vec::new();
    let plain_ver = expected_ver;
    let v_ver = format!("v{}", expected_ver);
    for path in scan_files {
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("Reading {}: {}", path.display(), e));
        for (idx, line) in content.lines().enumerate() {
            let code_part = line.split("//").next().unwrap_or("");
            if code_part.to_ascii_lowercase().contains("e.g.") {
                continue;
            }
            if code_part.contains(plain_ver) || code_part.contains(&v_ver) {
                hits.push(format!(
                    "{}:{}: {}",
                    path.display(),
                    idx + 1,
                    code_part.trim()
                ));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "Hardcoded '{}' version literal(s) found in GUI UI/tray (bind env!(\"CARGO_PKG_VERSION\") instead): {:?}",
        expected_ver,
        hits
    );
}
