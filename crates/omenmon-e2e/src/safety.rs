use crate::Result;
use crate::mocks::{BiosCallRecord, MockEcLockBackend, MockEcPortIo};
use crate::validators::OmenMonXmlSummary;
use omenmon_core::hw::autodetector::AutoDetector;
use omenmon_core::hw::ec::EmbeddedController;
use omenmon_core::hw::preset::{MAX_FAN_FREEZE_BOARDS, PlatformPreset, has_max_fan_freeze};
use std::path::Path;

/// Runs `EmbeddedController::dump()` over a write-forbidding `MockEcPortIo` and feeds the
/// result into `AutoDetector::detect_heuristic`, verifying zero EC writes occur.
pub fn run_readonly_autodetect(
    dump: [u8; 256],
    product_id: &str,
) -> Result<(Option<PlatformPreset>, u64)> {
    let port = Box::new(MockEcPortIo::new(dump).forbid_writes());
    let lock = Box::new(MockEcLockBackend::new());
    let ec = EmbeddedController::with_backends(port, lock);

    let ec_dump = ec.dump().map_err(|e| format!("EC dump failed: {}", e))?;
    let detected = AutoDetector::detect_heuristic(&ec_dump, product_id);
    let trace = ec.trace_snapshot();
    let writes = trace
        .iter()
        .filter(|e| matches!(e.op, omenmon_core::hw::ec_trace::EcTraceOp::Write))
        .count() as u64;

    if writes != 0 {
        return Err(format!("AutoDetector path triggered {} EC writes!", writes));
    }

    Ok((detected, writes))
}

/// Verifies all 23 boards in `MAX_FAN_FREEZE_BOARDS` enforce safe ceiling <= 54.
pub fn assert_max_fan_freeze_23_boards() -> Result<()> {
    if MAX_FAN_FREEZE_BOARDS.len() != 23 {
        return Err(format!(
            "Expected 23 MAX_FAN_FREEZE_BOARDS, found {}",
            MAX_FAN_FREEZE_BOARDS.len()
        ));
    }

    for board in MAX_FAN_FREEZE_BOARDS {
        if !has_max_fan_freeze(board) {
            return Err(format!("has_max_fan_freeze('{}') returned false", board));
        }
        let mut preset = PlatformPreset::default_2022();
        preset.product_id = board.to_string();
        if !preset.has_max_fan_freeze() {
            return Err(format!(
                "PlatformPreset::has_max_fan_freeze() false for {}",
                board
            ));
        }
        let ceiling = preset.effective_max_fan_level_safe(55);
        if ceiling != 54 {
            return Err(format!(
                "Board {} expected safe ceiling 54, got {}",
                board, ceiling
            ));
        }
    }
    Ok(())
}

/// Verifies `TNT2`..`TNT5` have `Use="false"` and `BIOS` has `Use="true"` in `OmenMon.xml`.
pub fn assert_tnt_sensors_disabled(summary: &OmenMonXmlSummary) -> Result<()> {
    for tnt in ["TNT2", "TNT3", "TNT4", "TNT5"] {
        let sensor = summary
            .sensors
            .iter()
            .find(|s| s.name == tnt)
            .ok_or_else(|| format!("Missing sensor {} in OmenMon.xml", tnt))?;
        if sensor.use_flag != Some(false) {
            return Err(format!(
                "Safety invariant violation: {} must have Use=\"false\", found {:?}",
                tnt, sensor.use_flag
            ));
        }
    }

    let bios = summary
        .sensors
        .iter()
        .find(|s| s.name == "BIOS")
        .ok_or_else(|| "Missing BIOS sensor in OmenMon.xml".to_string())?;
    if bios.use_flag != Some(true) {
        return Err(format!(
            "BIOS sensor expected Use=\"true\", found {:?}",
            bios.use_flag
        ));
    }
    Ok(())
}

/// Verifies zero BIOS transport calls occurred for `8E41` protected operations.
pub fn assert_zero_bios_calls(calls: &[BiosCallRecord]) -> Result<()> {
    if !calls.is_empty() {
        return Err(format!(
            "8E41 safety violation: expected 0 BiosTransport calls, recorded {}: {:?}",
            calls.len(),
            calls
        ));
    }
    Ok(())
}

/// Scans `Cargo.toml`, `Cargo.lock`, and `crates/omenmon-{core,cli,gui}/src` for outbound
/// network crates/APIs, enforces that WinHTTP usage is strictly confined to
/// `crates/omenmon-core/src/os/updater.rs`, and verifies the static hard offline kill-switch
/// (`if policy.offline_mode`) invariant in `updater.rs`.
pub fn scan_workspace_zero_network_telemetry(repo_root: &Path) -> Result<Vec<String>> {
    let mut hits = Vec::new();

    let forbidden_crates = [
        "reqwest",
        "ureq",
        "hyper",
        "isahc",
        "attohttpc",
        "surf",
        "curl",
        "tokio-tungstenite",
        "tungstenite",
        "winhttp",
        "wininet",
    ];

    for manifest_name in ["Cargo.toml", "Cargo.lock"] {
        let path = repo_root.join(manifest_name);
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Reading {}: {}", path.display(), e))?;
        let lower = content.to_ascii_lowercase();
        for crate_name in forbidden_crates {
            if lower.contains(&format!("\"{}\"", crate_name))
                || lower.contains(&format!("{} =", crate_name))
            {
                hits.push(format!(
                    "{}: forbidden crate '{}'",
                    manifest_name, crate_name
                ));
            }
        }
    }

    let globally_forbidden_symbols = [
        "std::net::TcpStream",
        "std::net::UdpSocket",
        "std::net::TcpListener",
        "TcpStream::connect",
        "UdpSocket::bind",
        "InternetOpen",
        "HttpClient",
        "WebClient",
    ];

    // WinHTTP calls are exclusively confined to the audited GitHub Releases updater module.
    let updater_only_winhttp_symbols = ["WinHttpOpen", "WinHttpConnect", "WinHttpSendRequest"];

    let allowed_winhttp_file = repo_root
        .join("crates")
        .join("omenmon-core")
        .join("src")
        .join("os")
        .join("updater.rs");
    let allowed_winhttp_canon = std::fs::canonicalize(&allowed_winhttp_file)
        .unwrap_or_else(|_| allowed_winhttp_file.clone());

    for crate_dir in ["omenmon-core", "omenmon-cli", "omenmon-gui"] {
        let src_dir = repo_root.join("crates").join(crate_dir).join("src");
        scan_dir_recursive(
            &src_dir,
            &globally_forbidden_symbols,
            &updater_only_winhttp_symbols,
            &allowed_winhttp_file,
            &allowed_winhttp_canon,
            &mut hits,
        )?;
    }

    // Statically guard the hard offline kill-switch inside crates/omenmon-core/src/os/updater.rs.
    if !allowed_winhttp_file.is_file() {
        hits.push(format!(
            "{}: missing audited updater module",
            allowed_winhttp_file.display()
        ));
    } else {
        let updater_src = std::fs::read_to_string(&allowed_winhttp_file)
            .map_err(|e| format!("Reading {}: {}", allowed_winhttp_file.display(), e))?;
        let mut first_offline_gate_line: Option<usize> = None;
        let mut first_winhttp_open_call_line: Option<usize> = None;
        let mut has_offline_error = false;

        for (line_no, line) in updater_src.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if first_offline_gate_line.is_none() && trimmed.contains("if policy.offline_mode") {
                first_offline_gate_line = Some(line_no + 1);
            }
            if first_winhttp_open_call_line.is_none() && trimmed.contains("WinHttpOpen(") {
                first_winhttp_open_call_line = Some(line_no + 1);
            }
            if trimmed.contains("UpdateError::OfflineModeEnabled") {
                has_offline_error = true;
            }
        }

        match first_offline_gate_line {
            None => hits.push(format!(
                "{}: missing required hard offline gate ('if policy.offline_mode')",
                allowed_winhttp_file.display()
            )),
            Some(gate_line) => {
                if let Some(open_line) = first_winhttp_open_call_line
                    && gate_line >= open_line
                {
                    hits.push(format!(
                        "{}: hard offline gate ('if policy.offline_mode' at line {}) must precede WinHttpOpen( at line {})",
                        allowed_winhttp_file.display(),
                        gate_line,
                        open_line
                    ));
                }
            }
        }

        if !has_offline_error {
            hits.push(format!(
                "{}: missing UpdateError::OfflineModeEnabled return for offline kill-switch",
                allowed_winhttp_file.display()
            ));
        }
    }

    Ok(hits)
}

fn scan_dir_recursive(
    dir: &Path,
    globally_forbidden_symbols: &[&str],
    updater_only_winhttp_symbols: &[&str],
    allowed_winhttp_file: &Path,
    allowed_winhttp_canon: &Path,
    hits: &mut Vec<String>,
) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("Reading dir {}: {}", dir.display(), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Dir entry error: {}", e))?;
        let path = entry.path();
        if path.is_dir() {
            scan_dir_recursive(
                &path,
                globally_forbidden_symbols,
                updater_only_winhttp_symbols,
                allowed_winhttp_file,
                allowed_winhttp_canon,
                hits,
            )?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let is_allowed_winhttp_file = std::fs::canonicalize(&path)
                .map(|p| p == allowed_winhttp_canon)
                .unwrap_or_else(|_| path == allowed_winhttp_file);
            let content = std::fs::read_to_string(&path)
                .map_err(|e| format!("Reading {}: {}", path.display(), e))?;
            for (line_no, line) in content.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                for sym in globally_forbidden_symbols {
                    if trimmed.contains(sym) {
                        hits.push(format!("{}:{}: {}", path.display(), line_no + 1, sym));
                    }
                }
                if !is_allowed_winhttp_file {
                    for sym in updater_only_winhttp_symbols {
                        if trimmed.contains(sym) {
                            hits.push(format!(
                                "{}:{}: {} (WinHTTP is strictly confined to crates/omenmon-core/src/os/updater.rs)",
                                path.display(),
                                line_no + 1,
                                sym
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Verifies all required shipped assets under `Resources/` and repository root exist and are non-empty.
pub fn verify_shipped_resources(repo_root: &Path) -> Result<()> {
    let required_resources = [
        "LpcACPIEC.bin",
        "IoMon.ttf",
        "Icon.ico",
        "IconTray.ico",
        "IconTrayOutline.ico",
        "Keyboard.png",
        "KeyboardOff.png",
        "Logo.png",
        "Logo128.png",
    ];
    let res_dir = repo_root.join("Resources");
    for file in required_resources {
        let path = res_dir.join(file);
        if !path.is_file() {
            return Err(format!("Missing required asset: {}", path.display()));
        }
        let meta =
            std::fs::metadata(&path).map_err(|e| format!("Stat {}: {}", path.display(), e))?;
        if meta.len() == 0 {
            return Err(format!("Asset {} is empty (0 bytes)", path.display()));
        }
    }

    let required_root_files = [
        "OmenMon.xml",
        "OmenMon.manifest",
        "OmenMon-cli.manifest",
        "LICENSE.md",
        "THIRD_PARTY_NOTICES.md",
        "SECURITY.md",
        "README.md",
        "docs/MANUAL.md",
    ];
    for rel in required_root_files {
        let path = repo_root.join(rel);
        if !path.is_file() {
            return Err(format!("Missing required shipped file: {}", path.display()));
        }
        let meta =
            std::fs::metadata(&path).map_err(|e| format!("Stat {}: {}", path.display(), e))?;
        if meta.len() == 0 {
            return Err(format!(
                "Shipped file {} is empty (0 bytes)",
                path.display()
            ));
        }
    }
    Ok(())
}
