use crate::error::{OmenError, Result};
use crate::hw::traits::{TaskKind, TaskSchedulerBackend, TaskStatus};
use crate::os::wmi_event::{
    PermanentSubscriptionSpec, Win32WmiSubscriptionBackend, WmiSubscriptionBackend,
};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// Win32 process creation flag to prevent flashing a console window when invoking `schtasks.exe`.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Default Task Scheduler root folder matching C# `Config.TaskFolder`.
pub const DEFAULT_TASK_FOLDER: &str = "\\";

static TEMP_XML_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns the canonical Windows Task Scheduler task name for a `TaskKind`
/// (matching C# `Config.Task`).
pub const fn task_name(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Gui => "OmenMon",
        TaskKind::Key => "OmenMon Key",
        TaskKind::Mux => "OmenMon Mux",
    }
}

/// Returns the canonical command-line arguments for a `TaskKind`
/// (matching C# `Config.Task`).
pub const fn task_args(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Gui => "-Run Gui",
        TaskKind::Key => "-Run Key",
        TaskKind::Mux => "-Run Mux",
    }
}

/// Returns `true` when the task should include a Windows logon trigger
/// (`TaskKind::Gui` only; `Key` and `Mux` are triggered on demand / via WMI events).
pub const fn task_has_logon_trigger(kind: TaskKind) -> bool {
    matches!(kind, TaskKind::Gui)
}

/// Specification used to construct a Windows Task Scheduler 1.2 XML definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskDefinitionSpec {
    pub kind: TaskKind,
    pub task_name: String,
    pub executable_path: String,
    pub arguments: String,
    pub logon_trigger: bool,
    pub enabled: bool,
}

impl TaskDefinitionSpec {
    pub fn for_kind(kind: TaskKind, executable_path: impl Into<String>) -> Self {
        Self {
            kind,
            task_name: task_name(kind).to_string(),
            executable_path: executable_path.into(),
            arguments: task_args(kind).to_string(),
            logon_trigger: task_has_logon_trigger(kind),
            enabled: true,
        }
    }
}

/// Escapes XML special characters for safe embedding inside Task Scheduler XML elements.
pub fn escape_xml_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Builds a complete Windows Task Scheduler v1.2 XML document matching C# `Library/Os.cs::AddTask`.
///
/// Settings mirror C# `Os.AddTask`:
/// - `Principal`: `InteractiveToken` + `HighestAvailable`
/// - `Triggers`: `<LogonTrigger>` only when `spec.logon_trigger` is `true`
/// - `Settings`: `IgnoreNew`, battery start/stop disabled, `ExecutionTimeLimit=PT0S`,
///   `StartWhenAvailable=true`, `AllowStartOnDemand=true`, `Priority=7` (Normal)
/// - `Actions`: `<Exec>` with XML-escaped `<Command>` and optional `<Arguments>`
pub fn build_task_xml(spec: &TaskDefinitionSpec) -> String {
    let cmd = escape_xml_text(&spec.executable_path);
    let args = escape_xml_text(spec.arguments.trim());
    let enabled_str = if spec.enabled { "true" } else { "false" };

    let triggers_xml = if spec.logon_trigger {
        "  <Triggers>\r\n    <LogonTrigger>\r\n      <Enabled>true</Enabled>\r\n    </LogonTrigger>\r\n  </Triggers>"
    } else {
        "  <Triggers />"
    };

    let args_xml = if args.is_empty() {
        String::new()
    } else {
        format!("\r\n      <Arguments>{}</Arguments>", args)
    };

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo>\r\n\
    <Description>OmenMon task ({desc})</Description>\r\n\
  </RegistrationInfo>\r\n\
{triggers}\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
      <LogonType>InteractiveToken</LogonType>\r\n\
      <RunLevel>HighestAvailable</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <IdleSettings>\r\n\
      <StopOnIdleEnd>false</StopOnIdleEnd>\r\n\
      <RestartOnIdle>false</RestartOnIdle>\r\n\
    </IdleSettings>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>{enabled}</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n\
    <WakeToRun>false</WakeToRun>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>{cmd}</Command>{args}\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n",
        desc = escape_xml_text(&spec.task_name),
        triggers = triggers_xml,
        enabled = enabled_str,
        cmd = cmd,
        args = args_xml,
    )
}

/// Locale-independently extracts `<Settings><Enabled>` from `schtasks.exe /Query /XML` output.
///
/// Per the Windows Task Scheduler XML schema, `<Settings><Enabled>` defaults to `true`
/// when omitted.
pub fn parse_task_enabled_from_xml(xml: &str) -> bool {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<String> = Vec::new();
    let mut in_settings_enabled = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let parent_is_settings = stack
                    .last()
                    .map(|p| p.eq_ignore_ascii_case("Settings"))
                    .unwrap_or(false);
                if parent_is_settings && name.eq_ignore_ascii_case("Enabled") {
                    in_settings_enabled = true;
                }
                stack.push(name);
            }
            Ok(Event::Text(t)) if in_settings_enabled => {
                if let Ok(text) = t.unescape() {
                    let trimmed = text.trim();
                    if trimmed.eq_ignore_ascii_case("false") || trimmed == "0" {
                        return false;
                    }
                    if trimmed.eq_ignore_ascii_case("true") || trimmed == "1" {
                        return true;
                    }
                }
            }
            Ok(Event::End(_)) => {
                stack.pop();
                in_settings_enabled = false;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    true
}

/// Captured stdout/stderr/exit status from a `schtasks.exe` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Mockable command runner abstraction for `schtasks.exe`.
pub trait SchtasksRunner: Send + Sync {
    fn run(&self, args: &[String]) -> Result<CommandOutput>;
}

/// Concrete `schtasks.exe` runner executing with `CREATE_NO_WINDOW`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32SchtasksRunner;

impl SchtasksRunner for Win32SchtasksRunner {
    fn run(&self, args: &[String]) -> Result<CommandOutput> {
        let exe = schtasks_executable_path();
        let output = Command::new(&exe)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| OmenError::Task(format!("Failed to invoke {}: {}", exe.display(), e)))?;

        Ok(CommandOutput {
            success: output.status.success(),
            exit_code: output.status.code(),
            stdout: decode_windows_output(&output.stdout),
            stderr: decode_windows_output(&output.stderr),
        })
    }
}

fn schtasks_executable_path() -> PathBuf {
    if let Ok(sys_root) = std::env::var("SystemRoot") {
        let candidate = PathBuf::from(sys_root)
            .join("System32")
            .join("schtasks.exe");
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("schtasks.exe")
}

/// Decodes UTF-16LE (with optional BOM) or UTF-8 `schtasks.exe` output.
pub fn decode_windows_output(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let words: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&words);
    }
    // Heuristic for BOM-less UTF-16LE XML (e.g. `<?xml` -> `3C 00 3F 00`)
    if bytes.len() >= 4 && bytes[1] == 0 && bytes[3] == 0 {
        let words: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&words);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

struct TempXmlGuard(PathBuf);

impl Drop for TempXmlGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Concrete Windows Task Scheduler backend implementing `hw::traits::TaskSchedulerBackend`.
///
/// Uses `schtasks.exe` with `CREATE_NO_WINDOW` and a full Task Scheduler 1.2 XML definition,
/// and optionally coordinates permanent WMI event subscriptions in `root\subscription` for
/// `TaskKind::Key` and `TaskKind::Mux` (matching C# `Library/Hw.cs::TaskSet`).
pub struct Win32TaskScheduler {
    runner: Box<dyn SchtasksRunner>,
    executable_path: PathBuf,
    folder: String,
    temp_dir: Option<PathBuf>,
    subscription_backend: Option<Box<dyn WmiSubscriptionBackend>>,
}

impl Win32TaskScheduler {
    /// Creates a `Win32TaskScheduler` targeting the current executable, root `\` task folder,
    /// and live `root\subscription` permanent WMI subscriptions for `Key`/`Mux` tasks.
    pub fn new() -> Result<Self> {
        let exe = std::env::current_exe().map_err(|e| {
            OmenError::Task(format!("Failed to resolve current executable path: {}", e))
        })?;
        Ok(Self::with_runner(
            exe,
            DEFAULT_TASK_FOLDER,
            Box::new(Win32SchtasksRunner),
        )
        .with_subscription_backend(Box::new(Win32WmiSubscriptionBackend::new())))
    }

    /// Creates a `Win32TaskScheduler` with explicit executable path, task folder, and command runner.
    pub fn with_runner(
        executable_path: PathBuf,
        folder: impl Into<String>,
        runner: Box<dyn SchtasksRunner>,
    ) -> Self {
        Self {
            runner,
            executable_path,
            folder: normalize_task_folder(&folder.into()),
            temp_dir: None,
            subscription_backend: None,
        }
    }

    /// Attaches a `WmiSubscriptionBackend` used to install/remove permanent `root\subscription`
    /// bindings for `TaskKind::Key` and `TaskKind::Mux`.
    pub fn with_subscription_backend(mut self, backend: Box<dyn WmiSubscriptionBackend>) -> Self {
        self.subscription_backend = Some(backend);
        self
    }

    /// Overrides the temporary directory used to stage Task Scheduler XML files (useful in tests).
    pub fn with_temp_dir(mut self, dir: PathBuf) -> Self {
        self.temp_dir = Some(dir);
        self
    }

    /// Returns the permanent WMI subscription spec for `TaskKind::Key` / `TaskKind::Mux`
    /// (`None` for `TaskKind::Gui`, which uses a `<LogonTrigger>` instead).
    pub fn subscription_spec_for(&self, kind: TaskKind) -> Option<PermanentSubscriptionSpec> {
        let schtasks = schtasks_executable_path().to_string_lossy().into_owned();
        PermanentSubscriptionSpec::for_task(kind, &schtasks)
    }

    /// Queries whether the permanent WMI event subscription for `kind` is installed
    /// (returns `Ok(false)` for `TaskKind::Gui` or when no subscription backend is configured).
    pub fn has_wmi_subscription(&self, kind: TaskKind) -> Result<bool> {
        let (Some(sub), Some(spec)) = (
            self.subscription_backend.as_deref(),
            self.subscription_spec_for(kind),
        ) else {
            return Ok(false);
        };
        sub.has_subscription(&spec)
    }

    /// Returns the fully qualified task path (e.g., `\OmenMon`, `\OmenMon Key`, `\OmenMon Mux`).
    pub fn qualified_task_name(&self, kind: TaskKind) -> String {
        let base = task_name(kind);
        if self.folder == "\\" {
            format!("\\{}", base)
        } else {
            format!("{}\\{}", self.folder.trim_end_matches('\\'), base)
        }
    }

    /// Builds the `TaskDefinitionSpec` for a `TaskKind`.
    pub fn spec_for(&self, kind: TaskKind) -> TaskDefinitionSpec {
        TaskDefinitionSpec::for_kind(kind, self.executable_path.to_string_lossy().into_owned())
    }

    /// Creates or updates (`schtasks /Create /F`) the Windows Scheduled Task for `kind`.
    pub fn register_task(&self, kind: TaskKind) -> Result<()> {
        let spec = self.spec_for(kind);
        let xml = build_task_xml(&spec);

        let stage_dir = self
            .temp_dir
            .clone()
            .unwrap_or_else(std::env::temp_dir);
        let seq = TEMP_XML_SEQ.fetch_add(1, Ordering::Relaxed);
        let xml_path = stage_dir.join(format!(
            "omenmon-task-{}-{}.xml",
            std::process::id(),
            seq
        ));
        std::fs::write(&xml_path, xml.as_bytes()).map_err(|e| {
            OmenError::Task(format!(
                "Failed to write temporary task XML at {}: {}",
                xml_path.display(),
                e
            ))
        })?;
        let _cleanup = TempXmlGuard(xml_path.clone());

        let tn = self.qualified_task_name(kind);
        let args = vec![
            "/Create".to_string(),
            "/TN".to_string(),
            tn.clone(),
            "/XML".to_string(),
            xml_path.to_string_lossy().into_owned(),
            "/F".to_string(),
        ];
        let out = self.runner.run(&args)?;
        if !out.success {
            return Err(OmenError::Task(format!(
                "Failed to register scheduled task '{}': {}",
                tn,
                summarize_command_error(&out)
            )));
        }

        if let (Some(sub), Some(spec)) = (
            self.subscription_backend.as_deref(),
            self.subscription_spec_for(kind),
        ) {
            let _ = sub.remove_subscription(&spec);
            sub.install_subscription(&spec)?;
        }

        Ok(())
    }

    /// Deletes (`schtasks /Delete /F`) the Windows Scheduled Task for `kind` and removes any
    /// associated permanent `root\subscription` WMI binding (`Key` / `Mux`).
    ///
    /// Returns `Ok(())` if the task was deleted or already absent.
    pub fn delete_task(&self, kind: TaskKind) -> Result<()> {
        let tn = self.qualified_task_name(kind);
        let args = vec![
            "/Delete".to_string(),
            "/TN".to_string(),
            tn.clone(),
            "/F".to_string(),
        ];
        let out = self.runner.run(&args)?;
        if !out.success && !is_task_not_found(&out) {
            return Err(OmenError::Task(format!(
                "Failed to delete scheduled task '{}': {}",
                tn,
                summarize_command_error(&out)
            )));
        }

        if let (Some(sub), Some(spec)) = (
            self.subscription_backend.as_deref(),
            self.subscription_spec_for(kind),
        ) {
            sub.remove_subscription(&spec)?;
        }

        Ok(())
    }

    /// Queries (`schtasks /Query /XML`) whether the task exists and whether it is enabled.
    pub fn query_status(&self, kind: TaskKind) -> Result<TaskStatus> {
        let tn = self.qualified_task_name(kind);
        let args = vec![
            "/Query".to_string(),
            "/TN".to_string(),
            tn.clone(),
            "/XML".to_string(),
        ];
        let out = self.runner.run(&args)?;
        if out.success {
            let enabled = parse_task_enabled_from_xml(&out.stdout);
            return Ok(TaskStatus {
                kind,
                exists: true,
                enabled,
            });
        }
        if is_task_not_found(&out) {
            return Ok(TaskStatus {
                kind,
                exists: false,
                enabled: false,
            });
        }
        // Standard schtasks returns exit code 1 when a task does not exist across all locales.
        if out.exit_code == Some(1) && !is_access_denied(&out) {
            return Ok(TaskStatus {
                kind,
                exists: false,
                enabled: false,
            });
        }
        Err(OmenError::Task(format!(
            "Failed to query scheduled task '{}': {}",
            tn,
            summarize_command_error(&out)
        )))
    }
}

impl TaskSchedulerBackend for Win32TaskScheduler {
    fn query_status(&self, kind: TaskKind) -> Result<TaskStatus> {
        Win32TaskScheduler::query_status(self, kind)
    }

    fn set_enabled(&self, kind: TaskKind, enabled: bool) -> Result<()> {
        if enabled {
            self.register_task(kind)
        } else {
            self.delete_task(kind)
        }
    }
}

fn normalize_task_folder(folder: &str) -> String {
    let trimmed = folder.trim();
    if trimmed.is_empty() || trimmed == "\\" || trimmed == "/" {
        "\\".to_string()
    } else {
        let normalized = trimmed.replace('/', "\\");
        if normalized.starts_with('\\') {
            normalized
        } else {
            format!("\\{}", normalized)
        }
    }
}

fn is_task_not_found(out: &CommandOutput) -> bool {
    let combined = format!("{} {}", out.stdout, out.stderr).to_ascii_lowercase();
    combined.contains("cannot find the file")
        || combined.contains("cannot find the path")
        || combined.contains("does not exist")
        || combined.contains("not found")
        || combined.contains("0x80070002")
        || combined.contains("0x80070003")
}

fn is_access_denied(out: &CommandOutput) -> bool {
    let combined = format!("{} {}", out.stdout, out.stderr).to_ascii_lowercase();
    combined.contains("access is denied")
        || combined.contains("zugriff verweigert")
        || combined.contains("0x80070005")
}

fn summarize_command_error(out: &CommandOutput) -> String {
    let err = out.stderr.trim();
    if !err.is_empty() {
        return err.to_string();
    }
    let std = out.stdout.trim();
    if !std.is_empty() {
        return std.to_string();
    }
    format!("exit code {:?}", out.exit_code)
}

/// Validates that a staged XML file path exists during testing or registration.
pub fn validate_xml_well_formed(xml: &str) -> Result<()> {
    let mut reader = Reader::from_str(xml);
    let mut depth = 0usize;
    let mut saw_task = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if depth == 0 && e.name().as_ref() == b"Task" {
                    saw_task = true;
                }
                depth += 1;
            }
            Ok(Event::End(_)) => {
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(OmenError::Task(format!("Invalid task XML: {}", e))),
            _ => {}
        }
    }
    if !saw_task || depth != 0 {
        return Err(OmenError::Task(
            "Task XML missing root <Task> element or unbalanced tags".into(),
        ));
    }
    Ok(())
}

/// Convenience helper for reading a path string safely.
pub fn executable_exists(path: &Path) -> bool {
    path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    struct MockSchtasksRunner {
        tasks: Mutex<HashMap<String, String>>,
        calls: Mutex<Vec<Vec<String>>>,
        force_access_denied: Mutex<bool>,
    }

    impl MockSchtasksRunner {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                tasks: Mutex::new(HashMap::new()),
                calls: Mutex::new(Vec::new()),
                force_access_denied: Mutex::new(false),
            })
        }
    }

    struct SharedRunner(Arc<MockSchtasksRunner>);

    impl SchtasksRunner for SharedRunner {
        fn run(&self, args: &[String]) -> Result<CommandOutput> {
            self.0.calls.lock().unwrap().push(args.to_vec());
            if *self.0.force_access_denied.lock().unwrap() {
                return Ok(CommandOutput {
                    success: false,
                    exit_code: Some(1),
                    stdout: String::new(),
                    stderr: "ERROR: Access is denied. (0x80070005)".into(),
                });
            }

            let verb = args.first().map(|s| s.as_str()).unwrap_or("");
            let tn = args
                .windows(2)
                .find(|w| w[0] == "/TN")
                .map(|w| w[1].clone())
                .unwrap_or_default();

            match verb {
                "/Create" => {
                    let xml_path = args
                        .windows(2)
                        .find(|w| w[0] == "/XML")
                        .map(|w| w[1].clone())
                        .expect("/XML arg");
                    let xml = std::fs::read_to_string(&xml_path)
                        .expect("temp XML file must exist during schtasks /Create");
                    validate_xml_well_formed(&xml).expect("generated XML must be well-formed");
                    self.0.tasks.lock().unwrap().insert(tn, xml);
                    Ok(CommandOutput {
                        success: true,
                        exit_code: Some(0),
                        stdout: "SUCCESS: The scheduled task has successfully been created.".into(),
                        stderr: String::new(),
                    })
                }
                "/Query" => {
                    if let Some(xml) = self.0.tasks.lock().unwrap().get(&tn).cloned() {
                        Ok(CommandOutput {
                            success: true,
                            exit_code: Some(0),
                            stdout: xml,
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
                "/Delete" => {
                    if self.0.tasks.lock().unwrap().remove(&tn).is_some() {
                        Ok(CommandOutput {
                            success: true,
                            exit_code: Some(0),
                            stdout: "SUCCESS: The scheduled task was successfully deleted.".into(),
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
                _ => panic!("Unexpected schtasks verb: {:?}", args),
            }
        }
    }

    #[test]
    fn test_build_task_xml_for_all_three_kinds_and_escaping() {
        let exe = r#"C:\Program Files\Omen & Mon\OmenMon.exe"#;
        for kind in [TaskKind::Gui, TaskKind::Key, TaskKind::Mux] {
            let spec = TaskDefinitionSpec::for_kind(kind, exe);
            let xml = build_task_xml(&spec);
            validate_xml_well_formed(&xml).unwrap();
            assert!(xml.contains("Omen &amp; Mon"));
            assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
            assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
            assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
            assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
            assert!(xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
            assert!(xml.contains(&format!("<Arguments>{}</Arguments>", task_args(kind))));
            if kind == TaskKind::Gui {
                assert!(xml.contains("<LogonTrigger>"));
            } else {
                assert!(!xml.contains("<LogonTrigger>"));
                assert!(xml.contains("<Triggers />"));
            }
            assert!(parse_task_enabled_from_xml(&xml));
        }
    }

    #[test]
    fn test_parse_task_enabled_from_xml_locale_independent() {
        let disabled_xml = r#"<Task><Settings><Enabled>false</Enabled></Settings></Task>"#;
        let enabled_xml = r#"<Task><Settings><Enabled>true</Enabled></Settings></Task>"#;
        let omitted_xml = r#"<Task><Settings><Hidden>false</Hidden></Settings></Task>"#;

        assert!(!parse_task_enabled_from_xml(disabled_xml));
        assert!(parse_task_enabled_from_xml(enabled_xml));
        assert!(parse_task_enabled_from_xml(omitted_xml));
    }

    #[test]
    fn test_win32_task_scheduler_lifecycle_and_temp_xml_cleanup() {
        let dir = TempDir::new().unwrap();
        let mock = MockSchtasksRunner::new();
        let scheduler = Win32TaskScheduler::with_runner(
            PathBuf::from(r"C:\OmenMon\OmenMon.exe"),
            DEFAULT_TASK_FOLDER,
            Box::new(SharedRunner(mock.clone())),
        )
        .with_temp_dir(dir.path().to_path_buf());

        let backend: &dyn TaskSchedulerBackend = &scheduler;

        // Initially absent
        for kind in [TaskKind::Gui, TaskKind::Key, TaskKind::Mux] {
            let st = backend.query_status(kind).unwrap();
            assert_eq!(st.kind, kind);
            assert!(!st.exists);
            assert!(!st.enabled);
        }

        // Register Gui & Key & Mux
        backend.set_enabled(TaskKind::Gui, true).unwrap();
        backend.set_enabled(TaskKind::Key, true).unwrap();
        backend.set_enabled(TaskKind::Mux, true).unwrap();

        // Temporary XML staging files must be cleaned up by TempXmlGuard
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            0,
            "temporary task XML files must be removed after registration"
        );

        for kind in [TaskKind::Gui, TaskKind::Key, TaskKind::Mux] {
            let st = backend.query_status(kind).unwrap();
            assert!(st.exists);
            assert!(st.enabled);
        }

        // Simulate disabled task in Task Scheduler
        {
            let mut tasks = mock.tasks.lock().unwrap();
            let xml = tasks.get_mut(r"\OmenMon Key").unwrap();
            *xml = xml.replace("<Enabled>true</Enabled>", "<Enabled>false</Enabled>");
        }
        let key_st = backend.query_status(TaskKind::Key).unwrap();
        assert!(key_st.exists);
        assert!(!key_st.enabled);

        // Delete Gui and verify idempotent second delete
        backend.set_enabled(TaskKind::Gui, false).unwrap();
        let gui_st = backend.query_status(TaskKind::Gui).unwrap();
        assert!(!gui_st.exists);
        assert!(!gui_st.enabled);
        backend.set_enabled(TaskKind::Gui, false).unwrap();

        // Access denied error propagates cleanly
        *mock.force_access_denied.lock().unwrap() = true;
        let err = backend.query_status(TaskKind::Gui).unwrap_err();
        assert!(matches!(err, OmenError::Task(_)));
    }

    #[test]
    fn test_decode_windows_output_utf16le_and_utf8() {
        let utf8 = b"<Task />";
        assert_eq!(decode_windows_output(utf8), "<Task />");

        let mut utf16_bom = vec![0xFFu8, 0xFE];
        for u in "<Task />".encode_utf16() {
            utf16_bom.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_windows_output(&utf16_bom), "<Task />");
    }

    #[test]
    fn test_task_scheduler_coordinates_permanent_wmi_subscriptions_for_key_and_mux_only() {
        struct MockSubBackend {
            installed: Mutex<HashMap<String, PermanentSubscriptionSpec>>,
            ops: Mutex<Vec<(&'static str, String)>>,
        }
        impl MockSubBackend {
            fn new() -> Arc<Self> {
                Arc::new(Self {
                    installed: Mutex::new(HashMap::new()),
                    ops: Mutex::new(Vec::new()),
                })
            }
        }
        struct SharedSub(Arc<MockSubBackend>);
        impl WmiSubscriptionBackend for SharedSub {
            fn install_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<()> {
                self.0
                    .ops
                    .lock()
                    .unwrap()
                    .push(("install", spec.filter_name.clone()));
                self.0
                    .installed
                    .lock()
                    .unwrap()
                    .insert(spec.filter_name.clone(), spec.clone());
                Ok(())
            }
            fn remove_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<()> {
                self.0
                    .ops
                    .lock()
                    .unwrap()
                    .push(("remove", spec.filter_name.clone()));
                self.0.installed.lock().unwrap().remove(&spec.filter_name);
                Ok(())
            }
            fn has_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<bool> {
                Ok(self
                    .0
                    .installed
                    .lock()
                    .unwrap()
                    .contains_key(&spec.filter_name))
            }
        }

        let dir = TempDir::new().unwrap();
        let runner = MockSchtasksRunner::new();
        let sub = MockSubBackend::new();
        let scheduler = Win32TaskScheduler::with_runner(
            PathBuf::from(r"C:\OmenMon\OmenMon.exe"),
            DEFAULT_TASK_FOLDER,
            Box::new(SharedRunner(runner)),
        )
        .with_temp_dir(dir.path().to_path_buf())
        .with_subscription_backend(Box::new(SharedSub(sub.clone())));

        // Gui uses <LogonTrigger> only — must NEVER touch WMI subscriptions
        scheduler.set_enabled(TaskKind::Gui, true).unwrap();
        assert!(!scheduler.has_wmi_subscription(TaskKind::Gui).unwrap());
        assert!(sub.ops.lock().unwrap().is_empty());

        // Key and Mux register permanent WMI subscriptions in root\subscription
        scheduler.set_enabled(TaskKind::Key, true).unwrap();
        scheduler.set_enabled(TaskKind::Mux, true).unwrap();
        assert!(scheduler.has_wmi_subscription(TaskKind::Key).unwrap());
        assert!(scheduler.has_wmi_subscription(TaskKind::Mux).unwrap());

        // Disabling Key removes its permanent WMI subscription while keeping Mux intact
        scheduler.set_enabled(TaskKind::Key, false).unwrap();
        assert!(!scheduler.has_wmi_subscription(TaskKind::Key).unwrap());
        assert!(scheduler.has_wmi_subscription(TaskKind::Mux).unwrap());

        let ops = sub.ops.lock().unwrap().clone();
        assert_eq!(
            ops,
            vec![
                ("remove", "OmenMonKeyFilter".to_string()),
                ("install", "OmenMonKeyFilter".to_string()),
                ("remove", "OmenMonMuxFilter".to_string()),
                ("install", "OmenMonMuxFilter".to_string()),
                ("remove", "OmenMonKeyFilter".to_string()),
            ]
        );
    }
}
