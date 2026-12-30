use crate::args::BatcareArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table_with_color;
use comfy_table::Cell;
use omenmon_core::hw::battery_care::{
    BatteryCareLimit, legacy_get_battery_care, legacy_set_battery_care,
};
use serde_json::{Value, json};
use std::io::Write;

fn resolve_bios_password(ctx: &mut CliContext, args: &BatcareArgs) -> CliResult<Option<String>> {
    if args.password_stdin && args.password.is_some() {
        return Err(CliError::Usage(
            "Specify either --password or --password-stdin, not both.".into(),
        ));
    }

    if args.password_stdin {
        let pw = ctx.read_stdin_line()?;
        if pw.is_empty() {
            return Err(CliError::Usage(
                "No BIOS password received on stdin (--password-stdin).".into(),
            ));
        }
        return Ok(Some(pw));
    }

    if let Some(ref pw) = args.password {
        return Ok(Some(pw.clone()));
    }

    Ok(ctx.bios_password_from_env())
}

pub fn execute_batcare_command(ctx: &mut CliContext, args: &BatcareArgs) -> CliResult<Value> {
    let parsed_limit = match &args.limit {
        Some(raw) => Some(BatteryCareLimit::parse_str(raw).ok_or_else(|| {
            CliError::Usage(format!(
                "Invalid Battery Care limit '{}'. Valid values: 50%, 80%, 100%, on, off",
                raw
            ))
        })?),
        None => None,
    };

    let resolved_password = if parsed_limit.is_some() || args.password_stdin {
        resolve_bios_password(ctx, args)?
    } else {
        None
    };

    if args.legacy {
        return execute_legacy_batcare(ctx, parsed_limit);
    }

    let client = ctx.battery_care().ok_or_else(|| {
        CliError::Bios(
            "HP InstrumentedBIOS WMI interface unavailable (root\\HP\\InstrumentedBIOS). Ensure you are on an HP system and running as Administrator.".into(),
        )
    })?;

    if let Some(limit) = parsed_limit {
        client.set_battery_care_limit(limit, resolved_password.as_deref())?;
        if !ctx.json {
            writeln!(
                ctx.out,
                "Battery Care Function updated to {} (reboot may be required on some models).",
                limit.as_bios_value()
            )?;
        }
        return Ok(json!({
            "mode": "wmi",
            "action": "set",
            "limit": limit.as_bios_value(),
            "percent": limit.as_percent(),
        }));
    }

    let current = client.get_battery_care_limit()?;
    let settings = client.list_battery_settings()?;

    if !ctx.json {
        writeln!(ctx.out, "\n=== HP Battery Care Status ===\n")?;
        writeln!(
            ctx.out,
            "Battery Care Function: {}",
            current
                .map(|l| l.as_bios_value().to_string())
                .unwrap_or_else(|| "Not supported / not reported".into())
        )?;
        if args.list || !settings.is_empty() {
            let mut table = create_styled_table_with_color(
                &["BIOS Setting", "Active Value", "Raw Value"],
                ctx.color,
            );
            for s in &settings {
                table.add_row(vec![
                    Cell::new(&s.name),
                    Cell::new(&s.active_value),
                    Cell::new(&s.raw_value),
                ]);
            }
            writeln!(ctx.out, "\n{}", table)?;
        }
    }

    Ok(json!({
        "mode": "wmi",
        "action": "query",
        "limit": current.map(|l| l.as_bios_value()),
        "percent": current.map(|l| l.as_percent()),
        "settings": settings,
    }))
}

fn execute_legacy_batcare(
    ctx: &mut CliContext,
    limit: Option<BatteryCareLimit>,
) -> CliResult<Value> {
    let bios = ctx.bios().ok_or_else(|| {
        CliError::Bios(
            "BIOS WMI interface unavailable for legacy Battery Care command (0x24).".into(),
        )
    })?;

    if let Some(lim) = limit {
        let enable_80 = match lim {
            BatteryCareLimit::Percent80 => true,
            BatteryCareLimit::Percent100 => false,
            BatteryCareLimit::Percent50 => {
                return Err(CliError::Usage(
                    "Legacy BIOS command 0x24 only supports 80% (on) and 100% (off), not 50%."
                        .into(),
                ));
            }
        };
        legacy_set_battery_care(bios.as_ref(), enable_80)?;
        if !ctx.json {
            writeln!(
                ctx.out,
                "Legacy Battery Care updated to {}.",
                lim.as_bios_value()
            )?;
        }
        return Ok(json!({
            "mode": "legacy",
            "action": "set",
            "limit": lim.as_bios_value(),
            "percent": lim.as_percent(),
        }));
    }

    let enabled_80 = legacy_get_battery_care(bios.as_ref())?;
    let current = if enabled_80 {
        BatteryCareLimit::Percent80
    } else {
        BatteryCareLimit::Percent100
    };
    if !ctx.json {
        writeln!(
            ctx.out,
            "Legacy Battery Care: {} ({})",
            current.as_bios_value(),
            if enabled_80 { "Enabled" } else { "Disabled" }
        )?;
    }

    Ok(json!({
        "mode": "legacy",
        "action": "query",
        "limit": current.as_bios_value(),
        "percent": current.as_percent(),
        "enabled": enabled_80,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockBatteryCare, MockBios, MockTaskBackend, SharedBuffer};

    #[test]
    fn test_batcare_query_and_set_with_password() {
        let bc = MockBatteryCare::new(Some(BatteryCareLimit::Percent100));
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_battery_care(Some(bc.clone()));

        let q = execute_batcare_command(&mut ctx, &BatcareArgs::default()).unwrap();
        assert_eq!(q["limit"], "100%");
        assert!(out.as_string().contains("100%"));

        let s = execute_batcare_command(
            &mut ctx,
            &BatcareArgs {
                limit: Some("80%".into()),
                password: Some("pw123".into()),
                password_stdin: false,
                legacy: false,
                list: false,
            },
        )
        .unwrap();
        assert_eq!(s["percent"], 80);
        assert_eq!(*bc.limit.lock().unwrap(), Some(BatteryCareLimit::Percent80));
        assert_eq!(bc.last_password.lock().unwrap().as_deref(), Some("pw123"));
    }

    #[test]
    fn test_batcare_password_stdin_and_env_fallback_without_leaking_secret() {
        let bc = MockBatteryCare::new(Some(BatteryCareLimit::Percent100));
        let out = SharedBuffer::new();
        let err = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(err.clone()),
        )
        .with_battery_care(Some(bc.clone()))
        .with_stdin(Box::new(std::io::Cursor::new(
            b"SuperSecretStdinPw\r\n".to_vec(),
        )));

        let res = execute_batcare_command(
            &mut ctx,
            &BatcareArgs {
                limit: Some("80%".into()),
                password_stdin: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res["percent"], 80);
        assert_eq!(
            bc.last_password.lock().unwrap().as_deref(),
            Some("SuperSecretStdinPw")
        );
        assert!(!out.as_string().contains("SuperSecretStdinPw"));
        assert!(!err.as_string().contains("SuperSecretStdinPw"));
        assert!(!res.to_string().contains("SuperSecretStdinPw"));

        // Rejects empty stdin
        let mut ctx_empty = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_battery_care(Some(bc.clone()))
        .with_stdin(Box::new(std::io::Cursor::new(b"\r\n".to_vec())));
        let err_empty = execute_batcare_command(
            &mut ctx_empty,
            &BatcareArgs {
                limit: Some("80%".into()),
                password_stdin: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_empty.exit_code(), 2);

        // Rejects specifying both --password and --password-stdin
        let err_both = execute_batcare_command(
            &mut ctx_empty,
            &BatcareArgs {
                limit: Some("80%".into()),
                password: Some("argpw".into()),
                password_stdin: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_both.exit_code(), 2);

        // OMENMON_BIOS_PASSWORD env fallback works when no flag is supplied
        let mut ctx_env = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_battery_care(Some(bc.clone()))
        .with_bios_password_env(Some("EnvSecretPw"));
        execute_batcare_command(
            &mut ctx_env,
            &BatcareArgs {
                limit: Some("50%".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            bc.last_password.lock().unwrap().as_deref(),
            Some("EnvSecretPw")
        );
    }

    #[test]
    fn test_batcare_legacy_mode_and_50_percent_guard() {
        let bios = MockBios::new("8BCD");
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_bios(Some(bios.clone()))
        .with_json(true);

        let set_ok = execute_batcare_command(
            &mut ctx,
            &BatcareArgs {
                limit: Some("80%".into()),
                password: None,
                password_stdin: false,
                legacy: true,
                list: false,
            },
        )
        .unwrap();
        assert_eq!(set_ok["mode"], "legacy");
        assert_eq!(set_ok["percent"], 80);

        let queried = execute_batcare_command(
            &mut ctx,
            &BatcareArgs {
                limit: None,
                password: None,
                password_stdin: false,
                legacy: true,
                list: false,
            },
        )
        .unwrap();
        assert_eq!(queried["enabled"], true);

        let err50 = execute_batcare_command(
            &mut ctx,
            &BatcareArgs {
                limit: Some("50%".into()),
                password: None,
                password_stdin: false,
                legacy: true,
                list: false,
            },
        )
        .unwrap_err();
        assert!(err50.to_string().contains("50%"));
    }
}
