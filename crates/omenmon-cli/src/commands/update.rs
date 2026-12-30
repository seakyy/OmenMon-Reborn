use crate::args::UpdateArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table_with_color;
use comfy_table::Cell;
use omenmon_core::os::updater::{
    NetworkPolicy, UpdateCheckOutcome, UpdateError, UpdateTransport, UpdaterService,
    is_cli_binary_path,
};
use serde_json::{Value, json};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Thin adapter allowing `UpdaterService<T>` to wrap a trait-object `Arc<dyn UpdateTransport>`.
struct ArcTransport(Arc<dyn UpdateTransport>);

impl UpdateTransport for ArcTransport {
    fn get_bytes(
        &self,
        url: &str,
        accept: &str,
        policy: NetworkPolicy,
        max_bytes: usize,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, UpdateError> {
        self.0
            .get_bytes(url, accept, policy, max_bytes, cancel, on_progress)
    }
}

fn map_update_err(err: UpdateError) -> CliError {
    match err {
        UpdateError::OfflineModeEnabled => CliError::Task(
            "Offline Mode is enabled (NetworkOfflineMode=true). Run 'omenmon config set offline-mode false' to re-enable update checks.".into(),
        ),
        other => CliError::Task(format!("Update failed: {}", other)),
    }
}

pub fn execute_update_command(ctx: &mut CliContext, args: &UpdateArgs) -> CliResult<Value> {
    let action = args
        .action
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("check")
        .to_ascii_lowercase();

    match action.as_str() {
        "check" | "status" => execute_update_check(ctx, args),
        "install" | "apply" => execute_update_install(ctx, args),
        other => Err(CliError::Usage(format!(
            "Unknown update action '{}'. Valid actions: check, install",
            other
        ))),
    }
}

fn execute_update_check(ctx: &mut CliContext, args: &UpdateArgs) -> CliResult<Value> {
    let policy = NetworkPolicy::from_config(&ctx.config);
    if policy.offline_mode {
        return Err(map_update_err(UpdateError::OfflineModeEnabled));
    }

    let current_ver = omenmon_core::version();
    let include_prerelease = args.prerelease || ctx.config.auto_update_include_prerelease;
    let transport = ctx.update_transport();
    let svc = UpdaterService::new(ArcTransport(transport));
    let (cancel, _ctrlc_guard) = ctx.install_cancel_handler();

    let outcome = svc
        .check_for_update(current_ver, include_prerelease, policy, cancel.as_ref())
        .map_err(map_update_err)?;

    match outcome {
        UpdateCheckOutcome::UpToDate {
            current_version,
            latest_version,
        } => {
            let latest_str = latest_version
                .map(|v| v.to_string())
                .unwrap_or_else(|| current_version.to_string());
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "OmenMon Reborn is up to date (current: v{}, latest: v{}).",
                    current_version, latest_str
                )?;
            }
            Ok(json!({
                "action": "check",
                "offline_mode": false,
                "up_to_date": true,
                "current_version": current_version.to_string(),
                "latest_version": latest_str,
                "include_prerelease": include_prerelease,
            }))
        }
        UpdateCheckOutcome::UpdateAvailable(info) => {
            if !ctx.json {
                let mut table = create_styled_table_with_color(&["Field", "Value"], ctx.color);
                table.add_row(vec![
                    Cell::new("Current Version"),
                    Cell::new(format!("v{}", current_ver)),
                ]);
                table.add_row(vec![
                    Cell::new("Available Version"),
                    Cell::new(format!("{} (v{})", info.tag_name, info.version)),
                ]);
                table.add_row(vec![
                    Cell::new("Pre-release"),
                    Cell::new(if info.prerelease { "Yes" } else { "No" }),
                ]);
                if !info.published_at.is_empty() {
                    table.add_row(vec![Cell::new("Published"), Cell::new(&info.published_at)]);
                }
                table.add_row(vec![Cell::new("Release URL"), Cell::new(&info.html_url)]);
                writeln!(ctx.out, "\n=== OmenMon Update Available ===\n")?;
                writeln!(ctx.out, "{}", table)?;
                writeln!(
                    ctx.out,
                    "\nRun 'omenmon update install --yes' to download, SHA-256 verify, and stage the update."
                )?;
            }
            let assets: Vec<Value> = info
                .assets
                .iter()
                .map(|a| {
                    json!({
                        "name": a.name,
                        "size": a.size,
                        "download_url": a.download_url,
                    })
                })
                .collect();
            Ok(json!({
                "action": "check",
                "offline_mode": false,
                "up_to_date": false,
                "current_version": current_ver,
                "latest_version": info.version.to_string(),
                "tag_name": info.tag_name,
                "name": info.name,
                "prerelease": info.prerelease,
                "html_url": info.html_url,
                "published_at": info.published_at,
                "assets": assets,
            }))
        }
    }
}

fn execute_update_install(ctx: &mut CliContext, args: &UpdateArgs) -> CliResult<Value> {
    let policy = NetworkPolicy::from_config(&ctx.config);
    if policy.offline_mode {
        return Err(map_update_err(UpdateError::OfflineModeEnabled));
    }

    let current_ver = omenmon_core::version();
    let include_prerelease = args.prerelease || ctx.config.auto_update_include_prerelease;
    let transport = ctx.update_transport();
    let svc = UpdaterService::new(ArcTransport(transport));
    let (cancel, _ctrlc_guard) = ctx.install_cancel_handler();

    let outcome = svc
        .check_for_update(current_ver, include_prerelease, policy, cancel.as_ref())
        .map_err(map_update_err)?;

    let release = match outcome {
        UpdateCheckOutcome::UpToDate {
            current_version,
            latest_version,
        } => {
            let latest_str = latest_version
                .map(|v| v.to_string())
                .unwrap_or_else(|| current_version.to_string());
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "OmenMon Reborn is already up to date (v{}).",
                    current_version
                )?;
            }
            return Ok(json!({
                "action": "install",
                "up_to_date": true,
                "installed": false,
                "current_version": current_version.to_string(),
                "latest_version": latest_str,
            }));
        }
        UpdateCheckOutcome::UpdateAvailable(info) => info,
    };

    if !args.yes {
        if ctx.json {
            return Err(CliError::Usage(
                "Pass --yes to confirm update installation in --json mode.".into(),
            ));
        }
        write!(
            ctx.err,
            "Download, SHA-256 verify, and install OmenMon {} (v{})? [y/N]: ",
            release.tag_name, release.version
        )?;
        let _ = ctx.err.flush();
        let reply = ctx.read_stdin_line()?;
        let confirmed = matches!(reply.trim().to_ascii_lowercase().as_str(), "y" | "yes");
        if !confirmed {
            writeln!(ctx.out, "Update installation cancelled.")?;
            return Ok(json!({
                "action": "install",
                "up_to_date": false,
                "installed": false,
                "cancelled": true,
                "tag_name": release.tag_name,
            }));
        }
    }

    let current_exe = match ctx.current_exe_override.clone() {
        Some(p) => p,
        None => std::env::current_exe().map_err(|e| {
            CliError::Task(format!("Failed to resolve current executable path: {}", e))
        })?,
    };
    let primary_is_cli = is_cli_binary_path(&current_exe);

    let mut last_pct: Option<u8> = None;
    let progress_err = &mut ctx.err;
    let is_json = ctx.json;
    let mut on_progress = |prog: omenmon_core::UpdateProgress| {
        if !is_json && last_pct != Some(prog.percent) {
            last_pct = Some(prog.percent);
            let _ = writeln!(
                progress_err,
                "[update {:>3}%] {}",
                prog.percent, prog.message
            );
        }
    };

    let staged = match ctx.update_min_pe_bytes {
        Some(min_pe) => svc
            .download_verify_and_install_with_min_size(
                &release,
                &current_exe,
                policy,
                cancel.as_ref(),
                min_pe,
                &mut on_progress,
            )
            .map_err(map_update_err)?,
        None => svc
            .download_verify_and_install(
                &release,
                &current_exe,
                policy,
                cancel.as_ref(),
                &mut on_progress,
            )
            .map_err(map_update_err)?,
    };

    if !ctx.json {
        writeln!(
            ctx.out,
            "Successfully verified and staged OmenMon {} (v{}).",
            staged.release_tag, staged.version
        )?;
        if let Some(ref cli_path) = staged.updated_cli_exe {
            writeln!(ctx.out, "  CLI binary: {}", cli_path.display())?;
        }
        if !primary_is_cli || staged.updated_gui_exe.is_file() {
            writeln!(
                ctx.out,
                "  GUI binary: {}",
                staged.updated_gui_exe.display()
            )?;
        }
        writeln!(
            ctx.out,
            "Configuration (OmenMon.xml) and AutoCal profiles were preserved."
        )?;
    }

    Ok(json!({
        "action": "install",
        "up_to_date": false,
        "installed": true,
        "primary_is_cli": primary_is_cli,
        "release_tag": staged.release_tag,
        "version": staged.version.to_string(),
        "updated_cli_exe": staged.updated_cli_exe.map(|p| p.display().to_string()),
        "updated_gui_exe": staged.updated_gui_exe.display().to_string(),
        "cli_sha256": staged.cli_sha256,
        "gui_sha256": staged.gui_sha256,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockTaskBackend, SharedBuffer};
    use omenmon_core::config::AppConfig;
    use omenmon_core::sha256_hex;
    use std::collections::HashMap;
    use tempfile::TempDir;

    struct MockUpdateTransport {
        responses: HashMap<String, Vec<u8>>,
    }

    impl UpdateTransport for MockUpdateTransport {
        fn get_bytes(
            &self,
            url: &str,
            _accept: &str,
            policy: NetworkPolicy,
            _max_bytes: usize,
            _cancel: &AtomicBool,
            on_progress: &mut dyn FnMut(u64, Option<u64>),
        ) -> Result<Vec<u8>, UpdateError> {
            if policy.offline_mode {
                return Err(UpdateError::OfflineModeEnabled);
            }
            let bytes = self
                .responses
                .get(url)
                .ok_or_else(|| UpdateError::Network(format!("Unmocked URL: {}", url)))?;
            on_progress(bytes.len() as u64, Some(bytes.len() as u64));
            Ok(bytes.clone())
        }
    }

    fn build_synthetic_pe(marker: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; 256];
        buf[0] = b'M';
        buf[1] = b'Z';
        let n = marker.len().min(buf.len() - 4);
        buf[4..4 + n].copy_from_slice(&marker[..n]);
        buf
    }

    fn mock_release_transport(
        tag: &str,
        cli_bytes: &[u8],
        gui_bytes: &[u8],
    ) -> Arc<dyn UpdateTransport> {
        let cli_sha = sha256_hex(cli_bytes).unwrap();
        let gui_sha = sha256_hex(gui_bytes).unwrap();
        let sums = format!("{}  omenmon.exe\n{}  omenmon-gui.exe\n", cli_sha, gui_sha);

        let cli_url = format!(
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/{}/omenmon.exe",
            tag
        );
        let gui_url = format!(
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/{}/omenmon-gui.exe",
            tag
        );
        let sums_url = format!(
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/{}/SHA256SUMS.txt",
            tag
        );

        let release_json = json!({
            "tag_name": tag,
            "name": format!("OmenMon Reborn {}", tag),
            "draft": false,
            "prerelease": false,
            "html_url": format!("https://github.com/seakyy/OmenMon-Reborn/releases/tag/{}", tag),
            "published_at": "2026-12-30T00:00:00Z",
            "body": "Test release notes",
            "assets": [
                { "name": "SHA256SUMS.txt", "browser_download_url": sums_url, "size": sums.len() },
                { "name": "omenmon.exe", "browser_download_url": cli_url, "size": cli_bytes.len() },
                { "name": "omenmon-gui.exe", "browser_download_url": gui_url, "size": gui_bytes.len() },
            ]
        })
        .to_string();

        let mut responses = HashMap::new();
        responses.insert(
            "https://api.github.com/repos/seakyy/OmenMon-Reborn/releases/latest".into(),
            release_json.into_bytes(),
        );
        responses.insert(sums_url, sums.into_bytes());
        responses.insert(cli_url, cli_bytes.to_vec());
        responses.insert(gui_url, gui_bytes.to_vec());
        Arc::new(MockUpdateTransport { responses })
    }

    #[test]
    fn test_update_honors_offline_mode_killswitch() {
        let cfg = AppConfig {
            network_offline_mode: true,
            ..Default::default()
        };
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_config(cfg);

        let err = execute_update_command(&mut ctx, &UpdateArgs::default()).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(err.to_string().contains("Offline Mode"), "err={}", err);
    }

    #[test]
    fn test_update_check_and_install_cli_binary_with_sha256_and_confirmation() {
        let dir = TempDir::new().unwrap();
        let cli_path = dir.path().join("omenmon.exe");
        let gui_path = dir.path().join("omenmon-gui.exe");
        std::fs::write(&cli_path, build_synthetic_pe(b"OLD_CLI")).unwrap();
        std::fs::write(&gui_path, build_synthetic_pe(b"OLD_GUI")).unwrap();

        let new_cli = build_synthetic_pe(b"NEW_CLI_V9");
        let new_gui = build_synthetic_pe(b"NEW_GUI_V9");
        let transport = mock_release_transport("v9.9.9", &new_cli, &new_gui);

        // 1. Check reports update available
        let out_chk = SharedBuffer::new();
        let mut ctx_chk = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out_chk.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_update_transport(Arc::clone(&transport));

        let chk_val = execute_update_command(
            &mut ctx_chk,
            &UpdateArgs {
                action: Some("check".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(chk_val["up_to_date"], false);
        assert_eq!(chk_val["tag_name"], "v9.9.9");
        assert!(out_chk.as_string().contains("v9.9.9"));

        // 2. Install in --json mode without --yes is rejected cleanly (exit 2)
        let mut ctx_no_yes = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_json(true)
        .with_update_transport(Arc::clone(&transport));
        let err = execute_update_command(
            &mut ctx_no_yes,
            &UpdateArgs {
                action: Some("install".into()),
                yes: false,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);

        // 3. Install with --yes verifies SHA-256 and swaps omenmon.exe + sibling omenmon-gui.exe safely
        let mut ctx_inst = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_json(true)
        .with_update_transport(transport)
        .with_current_exe_override(Some(cli_path.clone()))
        .with_update_min_pe_bytes(Some(64));

        let inst_val = execute_update_command(
            &mut ctx_inst,
            &UpdateArgs {
                action: Some("install".into()),
                yes: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(inst_val["installed"], true);
        assert_eq!(inst_val["primary_is_cli"], true);
        assert_eq!(inst_val["release_tag"], "v9.9.9");
        assert_eq!(std::fs::read(&cli_path).unwrap(), new_cli);
        assert_eq!(std::fs::read(&gui_path).unwrap(), new_gui);
    }
}
