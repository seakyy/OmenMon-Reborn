use crate::args::{GuiArgs, RunArgs};
use crate::commands::bios::parse_color_table;
use crate::commands::gui::{self, IpcSendStatus};
use crate::commands::{CliContext, prog};
use crate::error::{CliError, CliResult};
use omenmon_core::config::{AppConfig, KeyCustomActionConfig};
use omenmon_core::hw::bios_types::ColorTable;
use omenmon_core::hw::traits::Clock;
use omenmon_core::os::display::{DisplayController, Win32DisplayController, reload_color_settings};
use omenmon_core::os::single_instance::{LOCK_NAME_MUX, RebootOnceLock};
use omenmon_core::os::wmi_event::{NvMuxState, read_nv_mux_state};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::Write;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_START, SERVICE_STATUS,
    SERVICE_STOP, SERVICE_STOPPED, StartServiceW,
};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_USER};
use windows::core::{PCWSTR, w};

/// Win32 Explorer graceful shell restart message matching C# `Os.WM_SHELL_RESTART`.
const WM_SHELL_RESTART: u32 = WM_USER + 0x01B4;
const EXPLORER_CLOSE_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
const EXPLORER_RELAUNCH_SETTLE: Duration = Duration::from_millis(300);

/// Resolves `<WindowsDir>\explorer.exe` via Win32 `GetWindowsDirectoryW` (never trusting
/// mutable environment variables or `PATH`).
pub fn resolve_windows_explorer_path() -> CliResult<PathBuf> {
    let mut buf = vec![0u16; 260];
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 {
        return Err(CliError::Task("GetWindowsDirectoryW failed".into()));
    }
    if len >= buf.len() {
        buf.resize(len + 1, 0);
        let len2 = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
        if len2 == 0 || len2 >= buf.len() {
            return Err(CliError::Task(
                "GetWindowsDirectoryW failed after buffer resize".into(),
            ));
        }
        let dir = OsString::from_wide(&buf[..len2]);
        return Ok(PathBuf::from(dir).join("explorer.exe"));
    }
    let dir = OsString::from_wide(&buf[..len]);
    Ok(PathBuf::from(dir).join("explorer.exe"))
}

/// Mockable OS operations for `-Run Mux` (NVIDIA Advanced Optimus fix).
pub trait MuxOps: Send + Sync {
    fn read_mux_state(&self) -> Option<NvMuxState>;
    fn check_and_mark_once(&self) -> CliResult<bool>;
    fn reload_color_settings(&self) -> CliResult<()>;
    fn close_shell(&self) -> CliResult<()>;
    fn launch_shell(&self) -> CliResult<()>;
    fn restart_shell(&self, clock: &dyn Clock) -> CliResult<()> {
        self.close_shell()?;
        clock.sleep(EXPLORER_RELAUNCH_SETTLE);
        self.launch_shell()
    }
    fn restart_nv_display_service(&self) -> CliResult<()>;
    fn apply_refresh_rate(&self, cfg: &AppConfig, state: NvMuxState) -> Option<u32>;
}

pub struct Win32MuxOps;

impl MuxOps for Win32MuxOps {
    fn read_mux_state(&self) -> Option<NvMuxState> {
        read_nv_mux_state()
    }

    fn check_and_mark_once(&self) -> CliResult<bool> {
        let lock = RebootOnceLock::check_and_mark(LOCK_NAME_MUX)?;
        Ok(lock.is_first_time())
    }

    fn reload_color_settings(&self) -> CliResult<()> {
        reload_color_settings()?;
        Ok(())
    }

    fn close_shell(&self) -> CliResult<()> {
        unsafe {
            let old_hwnd = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
                .map_err(|e| CliError::Task(format!("Shell_TrayWnd lookup failed: {}", e)))?;
            if old_hwnd.is_invalid() || old_hwnd.0.is_null() {
                return Err(CliError::Task("Shell_TrayWnd handle not found".into()));
            }
            PostMessageW(Some(old_hwnd), WM_SHELL_RESTART, WPARAM(0), LPARAM(0)).map_err(|e| {
                CliError::Task(format!("PostMessageW(WM_SHELL_RESTART) failed: {}", e))
            })?;

            // Wait briefly until the old taskbar window exits so relaunch doesn't race it.
            let deadline = Instant::now() + EXPLORER_CLOSE_WAIT_TIMEOUT;
            while Instant::now() < deadline {
                match FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
                    Ok(cur) if !cur.is_invalid() && cur == old_hwnd => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    _ => break,
                }
            }
        }
        Ok(())
    }

    fn launch_shell(&self) -> CliResult<()> {
        // Only spawn Explorer if Windows did not already auto-restart a fresh Shell_TrayWnd.
        let already_running = unsafe {
            matches!(
                FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()),
                Ok(h) if !h.is_invalid() && !h.0.is_null()
            )
        };
        if already_running {
            return Ok(());
        }

        let explorer = resolve_windows_explorer_path()?;
        Command::new(&explorer).spawn().map_err(|e| {
            CliError::Task(format!(
                "Failed to relaunch Explorer at {}: {}",
                explorer.display(),
                e
            ))
        })?;
        Ok(())
    }

    fn restart_nv_display_service(&self) -> CliResult<()> {
        unsafe {
            let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
                .map_err(|e| CliError::Task(format!("OpenSCManagerW failed: {}", e)))?;
            let svc_res = OpenServiceW(
                scm,
                w!("NVDisplay.ContainerLocalSystem"),
                SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS,
            );
            let svc = match svc_res {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseServiceHandle(scm);
                    return Err(CliError::Task(format!(
                        "OpenServiceW(NVDisplay.ContainerLocalSystem) failed: {}",
                        e
                    )));
                }
            };

            let mut status = SERVICE_STATUS::default();
            let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);

            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if QueryServiceStatus(svc, &mut status).is_ok()
                    && status.dwCurrentState == SERVICE_STOPPED
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }

            let start_res = StartServiceW(svc, None);
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);

            start_res.map_err(|e| {
                CliError::Task(format!(
                    "StartServiceW(NVDisplay.ContainerLocalSystem) failed: {}",
                    e
                ))
            })?;
        }
        Ok(())
    }

    fn apply_refresh_rate(&self, cfg: &AppConfig, state: NvMuxState) -> Option<u32> {
        let display = Win32DisplayController::new();
        match state {
            NvMuxState::Discrete => display.set_refresh_rate_high(cfg).ok(),
            NvMuxState::Optimus => display.set_refresh_rate_low(cfg).ok(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadlessTask {
    Gui,
    Key,
    Mux,
    Prog,
}

impl HeadlessTask {
    pub fn parse(raw: &str) -> CliResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gui" => Ok(Self::Gui),
            "key" => Ok(Self::Key),
            "mux" => Ok(Self::Mux),
            "prog" | "program" => Ok(Self::Prog),
            other => Err(CliError::Task(format!(
                "Unknown run task '{}'. Valid tasks: Gui, Key, Mux, Prog",
                other
            ))),
        }
    }
}

pub fn execute_run_command(ctx: &mut CliContext, args: &RunArgs) -> CliResult<Value> {
    let task = HeadlessTask::parse(&args.task)?;
    match task {
        // C# v1.6.2 parity: startup logon autorun launches/wakes GUI minimized to tray.
        HeadlessTask::Gui => gui::execute_gui_command(
            ctx,
            &GuiArgs {
                minimize: true,
                ..Default::default()
            },
        ),
        HeadlessTask::Key => run_omen_key_action(ctx),
        HeadlessTask::Mux => run_mux_refresh_action(ctx),
        HeadlessTask::Prog => {
            let target = args
                .args
                .first()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let def = ctx.config.fan_program_default.trim();
                    if def.is_empty() {
                        None
                    } else {
                        Some(def.to_string())
                    }
                })
                .ok_or_else(|| {
                    CliError::Task(
                        "No fan program specified and FanProgramDefault is empty in OmenMon.xml"
                            .into(),
                    )
                })?;
            prog::activate_program(ctx, &target)
        }
    }
}

/// Executes the configured OMEN Key action strictly in `OmenMon.xml` / C# priority order:
/// 1. `KeyToggleColorPreset` (delegates to running GUI via IPC if active, else cycles BIOS presets)
/// 2. `KeyToggleFanProgram` (delegates to running GUI via IPC if active, else activates/toggles program)
/// 3. `KeyCustomAction` (runs configured command)
/// 4. Default fallback: toggle GUI visibility
fn run_omen_key_action(ctx: &mut CliContext) -> CliResult<Value> {
    // Priority 1: Cycle keyboard RGB color presets
    if ctx.config.key_toggle_color_preset && !ctx.config.color_presets.is_empty() {
        if matches!(
            gui::send_ipc_command(&ctx.gui_pipe_name, "key"),
            Ok(IpcSendStatus::AckOk)
        ) {
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "Delegated Omen Key color preset cycle to running GUI."
                )?;
            }
            return Ok(json!({
                "task": "Key",
                "action": "color_preset",
                "delegated_to_gui": true,
            }));
        }

        let bios = ctx.bios().ok_or_else(|| {
            CliError::Bios("BIOS interface unavailable for keyboard color preset toggle".into())
        })?;

        let presets: Vec<(String, ColorTable)> = ctx
            .config
            .color_presets
            .iter()
            .filter_map(|(name, hex)| {
                parse_color_table(hex, &ctx.config.color_presets)
                    .ok()
                    .map(|tbl| (name.clone(), tbl))
            })
            .collect();

        if presets.is_empty() {
            return Err(CliError::Config(
                "No valid keyboard color presets configured in OmenMon.xml".into(),
            ));
        }

        let current_idx = bios
            .get_color_table()
            .ok()
            .and_then(|cur| presets.iter().position(|(_, tbl)| tbl.zones == cur.zones));
        let next_idx = match current_idx {
            Some(idx) => (idx + 1) % presets.len(),
            None => 0,
        };
        let (preset_name, next_table) = &presets[next_idx];
        bios.set_color_table(next_table)?;

        if !ctx.json {
            writeln!(ctx.out, "Applied color preset '{}'.", preset_name)?;
        }
        return Ok(json!({
            "task": "Key",
            "action": "color_preset",
            "delegated_to_gui": false,
            "preset": preset_name,
            "preset_index": next_idx,
        }));
    }

    // Priority 2: Toggle / cycle fan program
    if ctx.config.key_toggle_fan_program && !ctx.config.fan_programs.is_empty() {
        if matches!(
            gui::send_ipc_command(&ctx.gui_pipe_name, "key"),
            Ok(IpcSendStatus::AckOk)
        ) {
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "Delegated Omen Key fan program toggle to running GUI."
                )?;
            }
            return Ok(json!({
                "task": "Key",
                "action": "fan_program",
                "delegated_to_gui": true,
            }));
        }

        let target = if !ctx.config.fan_program_default.trim().is_empty() {
            ctx.config.fan_program_default.clone()
        } else {
            ctx.config
                .fan_programs
                .keys()
                .next()
                .cloned()
                .unwrap_or_default()
        };
        return prog::activate_program(ctx, &target);
    }

    // Priority 3: Custom executable action from OmenMon.xml
    if let Some((cmd_str, parsed_args, minimized)) =
        prepare_custom_key_action(&ctx.config.key_custom_action)
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut proc = Command::new(&cmd_str);
        if !parsed_args.is_empty() {
            proc.args(&parsed_args);
        }
        if minimized {
            proc.creation_flags(CREATE_NO_WINDOW);
        }
        proc.spawn().map_err(|e| {
            CliError::Task(format!(
                "Failed to launch custom Omen Key command '{}': {}",
                cmd_str, e
            ))
        })?;
        if !ctx.json {
            writeln!(ctx.out, "Executed custom Omen Key action: {}", cmd_str)?;
        }
        return Ok(json!({
            "task": "Key",
            "action": "custom",
            "command": cmd_str,
            "args": parsed_args,
        }));
    }

    // Priority 4 (default fallback): toggle GUI visibility
    gui::execute_gui_command(
        ctx,
        &GuiArgs {
            toggle: true,
            ..Default::default()
        },
    )
}

/// Parses `KeyCustomAction` using Windows `CommandLineToArgvW` quoting rules
/// (`omenmon_core::split_windows_args`) so quoted arguments in `OmenMon.xml` remain intact.
pub(crate) fn prepare_custom_key_action(
    cfg: &KeyCustomActionConfig,
) -> Option<(String, Vec<String>, bool)> {
    if !cfg.enabled {
        return None;
    }
    let cmd = cfg.exec_cmd.trim();
    if cmd.is_empty() {
        return None;
    }
    let parsed_args = omenmon_core::split_windows_args(cfg.exec_args.trim());
    Some((cmd.to_string(), parsed_args, cfg.minimized))
}

fn run_mux_refresh_action(ctx: &mut CliContext) -> CliResult<Value> {
    let ops: Arc<dyn MuxOps> = ctx.mux_ops.clone().unwrap_or_else(|| Arc::new(Win32MuxOps));

    let mux_state = ops.read_mux_state();
    let applied_hz = mux_state.and_then(|s| ops.apply_refresh_rate(&ctx.config, s));

    let mut first_run_this_boot = false;
    let mut color_reloaded = false;
    let mut shell_restarted = false;
    let mut nv_service_restarted = false;
    let mut step_errors: Vec<String> = Vec::new();

    // C# CliOpTask.cs parity: on Discrete GPU mode, apply the once-per-boot Advanced Optimus
    // fix (RebootOnceLock -> WCS color reload -> Explorer restart -> NVDisplay service restart).
    // Attempt all 3 steps even if one fails, then propagate any errors with a non-zero exit code.
    if mux_state == Some(NvMuxState::Discrete) {
        first_run_this_boot = ops.check_and_mark_once()?;
        if first_run_this_boot {
            match ops.reload_color_settings() {
                Ok(()) => color_reloaded = true,
                Err(e) => step_errors.push(format!("reload_color_settings: {}", e)),
            }
            match ops.restart_shell(ctx.clock.as_ref()) {
                Ok(()) => shell_restarted = true,
                Err(e) => step_errors.push(format!("restart_shell: {}", e)),
            }
            match ops.restart_nv_display_service() {
                Ok(()) => nv_service_restarted = true,
                Err(e) => step_errors.push(format!("restart_nv_display_service: {}", e)),
            }
        }
    }

    if !step_errors.is_empty() {
        return Err(CliError::Task(format!(
            "Mux once-per-boot recovery failed ({})",
            step_errors.join("; ")
        )));
    }

    if !ctx.json {
        match mux_state {
            Some(state) => {
                writeln!(
                    ctx.out,
                    "NVIDIA Advanced Optimus Mux state: {:?} (refresh rate: {}, once-per-boot fix: {})",
                    state,
                    applied_hz
                        .map(|hz| format!("{} Hz", hz))
                        .unwrap_or_else(|| "unchanged".into()),
                    if state != NvMuxState::Discrete {
                        "not required"
                    } else if first_run_this_boot {
                        "applied"
                    } else {
                        "already applied this boot"
                    }
                )?;
            }
            None => {
                writeln!(
                    ctx.out,
                    "NVIDIA Advanced Optimus InternalMuxState not present on this system."
                )?;
            }
        }
    }

    Ok(json!({
        "task": "Mux",
        "mux_state": mux_state,
        "applied_refresh_rate_hz": applied_hz,
        "first_run_this_boot": first_run_this_boot,
        "color_reloaded": color_reloaded,
        "shell_restarted": shell_restarted,
        "nv_service_restarted": nv_service_restarted,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{
        InstantClock, MockBios, MockEc, MockTaskBackend, MockWmi, SharedBuffer,
    };
    use omenmon_core::hw::bios_types::RgbColor;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use tempfile::TempDir;
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAGS_AND_ATTRIBUTES, FlushFileBuffers, ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
        PIPE_TYPE_MESSAGE, PIPE_WAIT,
    };

    static RUN_PIPE_SEQ: AtomicU64 = AtomicU64::new(0);

    struct MockMuxOps {
        state: Option<NvMuxState>,
        lock_dir: PathBuf,
        color_calls: AtomicUsize,
        close_shell_calls: AtomicUsize,
        launch_shell_calls: AtomicUsize,
        shell_events: Mutex<Vec<&'static str>>,
        service_calls: AtomicUsize,
    }

    impl MuxOps for MockMuxOps {
        fn read_mux_state(&self) -> Option<NvMuxState> {
            self.state
        }
        fn check_and_mark_once(&self) -> CliResult<bool> {
            let lock = RebootOnceLock::check_and_mark_in_dir(&self.lock_dir, LOCK_NAME_MUX, false)?;
            Ok(lock.is_first_time())
        }
        fn reload_color_settings(&self) -> CliResult<()> {
            self.color_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn close_shell(&self) -> CliResult<()> {
            self.close_shell_calls.fetch_add(1, Ordering::SeqCst);
            self.shell_events.lock().unwrap().push("close");
            Ok(())
        }
        fn launch_shell(&self) -> CliResult<()> {
            self.launch_shell_calls.fetch_add(1, Ordering::SeqCst);
            self.shell_events.lock().unwrap().push("launch");
            Ok(())
        }
        fn restart_nv_display_service(&self) -> CliResult<()> {
            self.service_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn apply_refresh_rate(&self, cfg: &AppConfig, state: NvMuxState) -> Option<u32> {
            Some(match state {
                NvMuxState::Discrete => u32::from(cfg.preset_refresh_rate_high),
                NvMuxState::Optimus => u32::from(cfg.preset_refresh_rate_low),
            })
        }
    }

    #[test]
    fn test_run_invalid_task_returns_exit_code_4() {
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        );

        let err = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "InvalidTask".into(),
                args: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 4);
    }

    #[test]
    fn test_run_prog_activates_default_program() {
        let mut regs = [0u8; 256];
        regs[0x57] = 60;
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(MockBios::new("8BCD")))
        .with_ec(Some(MockEc::new(regs)))
        .with_wmi(Some(MockWmi::new("8BCD", "SER")))
        .with_clock(InstantClock::new());

        let val = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Prog".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(val["program"], "Power");
    }

    #[test]
    fn test_run_key_priority_and_color_preset_cycling() {
        let bios = MockBios::new("8BCD");
        let mut presets = BTreeMap::new();
        presets.insert("Alpha".into(), "FF0000:FF0000:FF0000:FF0000".into());
        presets.insert("Beta".into(), "00FF00:00FF00:00FF00:00FF00".into());
        presets.insert("Gamma".into(), "0000FF:0000FF:0000FF:0000FF".into());

        // Even with ALL THREE flags enabled, KeyToggleColorPreset MUST win (OmenMon.xml priority 1)
        let mut cfg = AppConfig {
            key_toggle_color_preset: true,
            key_toggle_fan_program: true,
            color_presets: presets,
            ..Default::default()
        };
        cfg.key_custom_action.enabled = true;
        cfg.key_custom_action.exec_cmd = "nonexistent_should_not_run.exe".into();

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios.clone()))
        .with_config(cfg)
        .with_gui_pipe_name(r"\\.\pipe\OmenMon_Nonexistent_Test_Pipe_XYZ")
        .with_json(true);

        let r1 = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Key".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(r1["action"], "color_preset");
        assert_eq!(r1["preset"], "Alpha");
        assert_eq!(
            bios.color_table.lock().unwrap().zones[0],
            RgbColor::new(255, 0, 0)
        );

        let r2 = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Key".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(r2["preset"], "Beta");
        assert_eq!(
            bios.color_table.lock().unwrap().zones[0],
            RgbColor::new(0, 255, 0)
        );

        let r3 = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Key".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(r3["preset"], "Gamma");

        // Wraps back around to Alpha
        let r4 = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Key".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(r4["preset"], "Alpha");

        // When color toggle is disabled, KeyToggleFanProgram takes priority over KeyCustomAction
        let mut regs = [0u8; 256];
        regs[0x57] = 55;
        let mut cfg2 = AppConfig {
            key_toggle_color_preset: false,
            key_toggle_fan_program: true,
            ..Default::default()
        };
        cfg2.key_custom_action.enabled = true;
        cfg2.key_custom_action.exec_cmd = "nonexistent_should_not_run.exe".into();

        let mut ctx2 = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios))
        .with_ec(Some(MockEc::new(regs)))
        .with_wmi(Some(MockWmi::new("8BCD", "SER")))
        .with_config(cfg2)
        .with_gui_pipe_name(r"\\.\pipe\OmenMon_Nonexistent_Test_Pipe_XYZ")
        .with_clock(InstantClock::new())
        .with_json(true);

        let r_fan = execute_run_command(
            &mut ctx2,
            &RunArgs {
                task: "Key".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(r_fan["program"], "Power");
    }

    #[test]
    fn test_run_gui_minimizes_and_key_delegates_to_running_gui_ipc() {
        let id = RUN_PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\OmenMon_RunTest_{}_{}", std::process::id(), id);
        let srv_pipe = pipe_name.clone();
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let rx_clone = Arc::clone(&received);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        let server = std::thread::spawn(move || {
            let wide: Vec<u16> = srv_pipe.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(0x0000_0003),
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    1,
                    512,
                    512,
                    0,
                    None,
                )
            };
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let _ = ready_tx.send(());

            for _ in 0..2 {
                let _ = unsafe { ConnectNamedPipe(handle, None) };
                let mut buf = [0u8; 128];
                let mut read = 0u32;
                let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None).is_ok() };
                if ok && read > 0 {
                    rx_clone.lock().unwrap().push(
                        String::from_utf8_lossy(&buf[..read as usize])
                            .trim()
                            .to_string(),
                    );
                    let mut written = 0u32;
                    let _ = unsafe { WriteFile(handle, Some(b"OK\n"), Some(&mut written), None) };
                    let _ = unsafe { FlushFileBuffers(handle) };
                }
                let _ = unsafe { DisconnectNamedPipe(handle) };
            }
            let _ = unsafe { CloseHandle(handle) };
        });

        ready_rx.recv().unwrap();

        let cfg = AppConfig {
            key_toggle_color_preset: true,
            ..Default::default()
        };
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_config(cfg)
        .with_gui_pipe_name(&pipe_name)
        .with_json(true);

        let v_gui = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Gui".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(v_gui["command"], "minimize");

        let v_key = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Key".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(v_key["delegated_to_gui"], true);

        server.join().unwrap();
        assert_eq!(*received.lock().unwrap(), vec!["minimize", "key"]);
    }

    #[test]
    fn test_run_mux_discrete_reboot_once_lock_and_optimus_noop() {
        let dir = TempDir::new().unwrap();
        let ops = Arc::new(MockMuxOps {
            state: Some(NvMuxState::Discrete),
            lock_dir: dir.path().to_path_buf(),
            color_calls: AtomicUsize::new(0),
            close_shell_calls: AtomicUsize::new(0),
            launch_shell_calls: AtomicUsize::new(0),
            shell_events: Mutex::new(Vec::new()),
            service_calls: AtomicUsize::new(0),
        });

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_mux_ops(ops.clone())
        .with_clock(InstantClock::new())
        .with_json(true);

        // First run in Discrete executes color reload + Explorer close & relaunch + NVDisplay restart
        let first = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Mux".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(first["first_run_this_boot"], true);
        assert_eq!(first["color_reloaded"], true);
        assert_eq!(first["shell_restarted"], true);
        assert_eq!(first["nv_service_restarted"], true);
        assert_eq!(ops.color_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ops.close_shell_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ops.launch_shell_calls.load(Ordering::SeqCst), 1);
        assert_eq!(*ops.shell_events.lock().unwrap(), vec!["close", "launch"]);
        assert_eq!(ops.service_calls.load(Ordering::SeqCst), 1);

        // Second run in the same boot skips the once-per-boot fix
        let second = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Mux".into(),
                args: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(second["first_run_this_boot"], false);
        assert_eq!(second["color_reloaded"], false);
        assert_eq!(ops.color_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ops.close_shell_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ops.launch_shell_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ops.service_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_resolve_windows_explorer_path_uses_get_windows_directory() {
        let explorer = resolve_windows_explorer_path().unwrap();
        assert!(explorer.is_absolute(), "path={:?}", explorer);
        assert_eq!(
            explorer
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_ascii_lowercase()),
            Some("explorer.exe".to_string())
        );
    }

    #[test]
    fn test_run_key_custom_action_preserves_quoted_windows_args() {
        // Explicit custom action fixture (default KeyCustomAction is empty/disabled by design).
        let custom = KeyCustomActionConfig {
            enabled: true,
            exec_cmd: "cmd.exe".into(),
            exec_args: r#"/c start /min "" powershell -NoProfile -Command "Write-Host ok""#.into(),
            minimized: true,
        };
        let (cmd, args, minimized) = prepare_custom_key_action(&custom).expect("enabled action");
        assert_eq!(cmd, "cmd.exe");
        assert!(minimized);
        // Empty title `""` in `/c start /min "" powershell ...` must become an empty string arg,
        // NOT literal `\"\"`!
        assert_eq!(args[0], "/c");
        assert_eq!(args[1], "start");
        assert_eq!(args[2], "/min");
        assert_eq!(args[3], "");
        assert_eq!(args[4], "powershell");

        let quoted = KeyCustomActionConfig {
            enabled: true,
            exec_cmd: r"C:\Program Files\My App\tool.exe".into(),
            exec_args: r#"--config "C:\Program Files\OmenMon\my profile.xml" --flag"#.into(),
            minimized: false,
        };
        let (q_cmd, q_args, q_min) = prepare_custom_key_action(&quoted).unwrap();
        assert_eq!(q_cmd, r"C:\Program Files\My App\tool.exe");
        assert_eq!(
            q_args,
            vec![
                "--config",
                r"C:\Program Files\OmenMon\my profile.xml",
                "--flag"
            ]
        );
        assert!(!q_min);
    }

    #[test]
    fn test_run_mux_propagates_step_errors_with_exit_code_4() {
        struct FailingMuxOps {
            lock_dir: PathBuf,
            color_calls: AtomicUsize,
            shell_calls: AtomicUsize,
            service_calls: AtomicUsize,
        }

        impl MuxOps for FailingMuxOps {
            fn read_mux_state(&self) -> Option<NvMuxState> {
                Some(NvMuxState::Discrete)
            }
            fn check_and_mark_once(&self) -> CliResult<bool> {
                let lock =
                    RebootOnceLock::check_and_mark_in_dir(&self.lock_dir, LOCK_NAME_MUX, false)?;
                Ok(lock.is_first_time())
            }
            fn reload_color_settings(&self) -> CliResult<()> {
                self.color_calls.fetch_add(1, Ordering::SeqCst);
                Err(CliError::Task("WCS reload failed".into()))
            }
            fn close_shell(&self) -> CliResult<()> {
                self.shell_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn launch_shell(&self) -> CliResult<()> {
                Ok(())
            }
            fn restart_nv_display_service(&self) -> CliResult<()> {
                self.service_calls.fetch_add(1, Ordering::SeqCst);
                Err(CliError::Task("NVDisplay service access denied".into()))
            }
            fn apply_refresh_rate(&self, _cfg: &AppConfig, _state: NvMuxState) -> Option<u32> {
                Some(165)
            }
        }

        let dir = TempDir::new().unwrap();
        let ops = Arc::new(FailingMuxOps {
            lock_dir: dir.path().to_path_buf(),
            color_calls: AtomicUsize::new(0),
            shell_calls: AtomicUsize::new(0),
            service_calls: AtomicUsize::new(0),
        });

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_mux_ops(ops.clone())
        .with_clock(InstantClock::new());

        let err = execute_run_command(
            &mut ctx,
            &RunArgs {
                task: "Mux".into(),
                args: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.to_string().contains("reload_color_settings"));
        assert!(err.to_string().contains("restart_nv_display_service"));
        // All 3 recovery steps were attempted despite earlier error
        assert_eq!(ops.color_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ops.shell_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ops.service_calls.load(Ordering::SeqCst), 1);
    }
}
