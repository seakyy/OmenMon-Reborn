use crate::args::{TaskArgs, parse_cli_bool};
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table_with_color;
use comfy_table::Cell;
use omenmon_core::hw::traits::TaskKind;
use omenmon_core::os::check_task_path_safety;
use omenmon_core::os::task_scheduler::task_name;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;

const ALL_TASK_KINDS: [TaskKind; 3] = [TaskKind::Gui, TaskKind::Key, TaskKind::Mux];

pub fn parse_task_kind(raw: &str) -> CliResult<TaskKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "gui" => Ok(TaskKind::Gui),
        "key" => Ok(TaskKind::Key),
        "mux" => Ok(TaskKind::Mux),
        other => Err(CliError::Task(format!(
            "Unknown scheduled task '{}'. Valid tasks: Gui, Key, Mux",
            other
        ))),
    }
}

pub fn execute_task_command(ctx: &mut CliContext, args: &TaskArgs) -> CliResult<Value> {
    if args.ops.is_empty() || (args.ops.len() == 1 && args.ops[0].eq_ignore_ascii_case("list")) {
        return list_tasks(ctx);
    }

    // Modern `add <Kind>` / `remove <Kind>` syntax
    let first_lower = args.ops[0].trim().to_ascii_lowercase();
    if first_lower == "add" || first_lower == "enable" {
        if args.ops.len() < 2 {
            return Err(CliError::Task(
                "Usage: omenmon task add <Gui|Key|Mux>".into(),
            ));
        }
        let mut updates = Vec::new();
        for tok in &args.ops[1..] {
            updates.push((parse_task_kind(tok)?, true));
        }
        return apply_task_updates(ctx, &updates);
    }
    if first_lower == "remove" || first_lower == "delete" || first_lower == "disable" {
        if args.ops.len() < 2 {
            return Err(CliError::Task(
                "Usage: omenmon task remove <Gui|Key|Mux>".into(),
            ));
        }
        let mut updates = Vec::new();
        for tok in &args.ops[1..] {
            updates.push((parse_task_kind(tok)?, false));
        }
        return apply_task_updates(ctx, &updates);
    }

    // C# v1.6.2 `<Gui|Key|Mux>=<bool>` (or single `<Gui|Key|Mux>` query)
    let mut updates: Vec<(TaskKind, bool)> = Vec::new();
    let mut queries: Vec<TaskKind> = Vec::new();

    for op in &args.ops {
        if let Some((k, v)) = op.split_once('=') {
            let kind = parse_task_kind(k)?;
            let enabled = parse_cli_bool(v).map_err(|e| {
                CliError::Task(format!("Invalid value for task '{}': {}", k.trim(), e))
            })?;
            updates.push((kind, enabled));
        } else {
            queries.push(parse_task_kind(op)?);
        }
    }

    if !updates.is_empty() && !queries.is_empty() {
        let updated = apply_task_updates_rows(ctx, &updates)?;
        let queried = query_specific_tasks_rows(ctx, &queries)?;
        return Ok(json!({
            "updated": updated,
            "tasks": queried,
        }));
    }

    if !updates.is_empty() {
        return apply_task_updates(ctx, &updates);
    }

    query_specific_tasks(ctx, &queries)
}

fn list_tasks(ctx: &mut CliContext) -> CliResult<Value> {
    query_specific_tasks(ctx, &ALL_TASK_KINDS)
}

fn query_specific_tasks(ctx: &mut CliContext, kinds: &[TaskKind]) -> CliResult<Value> {
    let rows = query_specific_tasks_rows(ctx, kinds)?;
    Ok(json!({ "tasks": rows }))
}

fn query_specific_tasks_rows(ctx: &mut CliContext, kinds: &[TaskKind]) -> CliResult<Vec<Value>> {
    let backend = ctx.tasks()?;
    let mut table =
        create_styled_table_with_color(&["Task", "Scheduled Name", "Exists", "Enabled"], ctx.color);
    let mut rows = Vec::with_capacity(kinds.len());

    for &kind in kinds {
        let status = backend.query_status(kind)?;
        let sched_name = task_name(kind);
        table.add_row(vec![
            Cell::new(format!("{:?}", kind)),
            Cell::new(sched_name),
            Cell::new(if status.exists { "Yes" } else { "No" }),
            Cell::new(if status.enabled {
                "Enabled"
            } else {
                "Disabled"
            }),
        ]);
        rows.push(json!({
            "kind": format!("{:?}", kind),
            "name": sched_name,
            "exists": status.exists,
            "enabled": status.enabled,
        }));
    }

    if !ctx.json {
        writeln!(ctx.out, "\n=== OmenMon Scheduled Tasks ===\n")?;
        writeln!(ctx.out, "{}", table)?;
    }

    Ok(rows)
}

fn apply_task_updates(ctx: &mut CliContext, updates: &[(TaskKind, bool)]) -> CliResult<Value> {
    let results = apply_task_updates_rows(ctx, updates)?;
    Ok(json!({ "updated": results }))
}

fn resolve_task_target_exe(ctx: &CliContext, kind: TaskKind) -> Option<PathBuf> {
    let base_exe = ctx
        .current_exe_override
        .clone()
        .or_else(|| std::env::current_exe().ok())?;
    match kind {
        TaskKind::Gui => base_exe
            .parent()
            .map(|p| p.join("omenmon-gui.exe"))
            .or(Some(base_exe)),
        TaskKind::Key | TaskKind::Mux => Some(base_exe),
    }
}

fn apply_task_updates_rows(
    ctx: &mut CliContext,
    updates: &[(TaskKind, bool)],
) -> CliResult<Vec<Value>> {
    let backend = ctx.tasks()?;
    let mut results = Vec::with_capacity(updates.len());

    for &(kind, enabled) in updates {
        let security_warning = if enabled {
            resolve_task_target_exe(ctx, kind)
                .and_then(|exe_path| check_task_path_safety(&exe_path))
        } else {
            None
        };

        if let Some(ref warn_msg) = security_warning {
            writeln!(ctx.err, "Warning: {}", warn_msg)?;
        }

        backend.set_enabled(kind, enabled)?;
        let sched_name = task_name(kind);
        if !ctx.json {
            writeln!(
                ctx.out,
                "Scheduled task '{}' ({:?}) {}.",
                sched_name,
                kind,
                if enabled {
                    "registered/enabled"
                } else {
                    "removed/disabled"
                }
            )?;
        }
        let mut item = json!({
            "kind": format!("{:?}", kind),
            "name": sched_name,
            "enabled": enabled,
        });
        if let Some(warn_msg) = security_warning {
            item["security_warning"] = json!(warn_msg);
        }
        results.push(item);
    }

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockTaskBackend, SharedBuffer};

    #[test]
    fn test_task_rejects_invalid_kind_and_invalid_bool_with_exit_4() {
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        );

        let e1 = execute_task_command(
            &mut ctx,
            &TaskArgs {
                ops: vec!["Foo=true".into()],
            },
        )
        .unwrap_err();
        assert_eq!(e1.exit_code(), 4);

        let e2 = execute_task_command(
            &mut ctx,
            &TaskArgs {
                ops: vec!["Gui=notabool".into()],
            },
        )
        .unwrap_err();
        assert_eq!(e2.exit_code(), 4);
    }

    #[test]
    fn test_task_add_remove_and_list_json() {
        let backend = MockTaskBackend::new();
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            backend.clone(),
            Box::new(out),
            Box::new(SharedBuffer::new()),
        )
        .with_json(true);

        execute_task_command(
            &mut ctx,
            &TaskArgs {
                ops: vec!["Gui=true".into(), "Key=false".into()],
            },
        )
        .unwrap();

        let listed = execute_task_command(&mut ctx, &TaskArgs::default()).unwrap();
        let arr = listed["tasks"].as_array().unwrap();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["kind"], "Gui");
        assert_eq!(arr[0]["enabled"], true);
        assert_eq!(arr[1]["kind"], "Key");
        assert_eq!(arr[1]["enabled"], false);
    }

    #[test]
    fn test_task_mixed_updates_and_queries_applies_and_outputs_both() {
        let backend = MockTaskBackend::new();
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            backend.clone(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        );

        let val = execute_task_command(
            &mut ctx,
            &TaskArgs {
                ops: vec!["Gui=true".into(), "Key".into(), "Gui".into()],
            },
        )
        .unwrap();

        let text = out.as_string();
        assert!(text.contains("registered/enabled"), "text={}", text);
        assert!(text.contains("OmenMon Scheduled Tasks"), "text={}", text);
        assert!(text.contains("Key"), "text={}", text);

        let updated = val["updated"].as_array().unwrap();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0]["kind"], "Gui");
        assert_eq!(updated[0]["enabled"], true);

        let queried = val["tasks"].as_array().unwrap();
        assert_eq!(queried.len(), 2);
        assert_eq!(queried[0]["kind"], "Key");
        assert_eq!(queried[0]["enabled"], false);
        assert_eq!(queried[1]["kind"], "Gui");
        assert_eq!(queried[1]["enabled"], true);
    }

    #[test]
    fn test_task_registration_warns_for_user_writable_path_and_stays_clean_for_program_files() {
        let err_user = SharedBuffer::new();
        let mut ctx_user = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(err_user.clone()),
        )
        .with_json(true)
        .with_current_exe_override(Some(PathBuf::from(
            r"C:\Users\alice\Downloads\OmenMon\omenmon.exe",
        )));

        let val_user = execute_task_command(
            &mut ctx_user,
            &TaskArgs {
                ops: vec!["add".into(), "Gui".into()],
            },
        )
        .unwrap();
        assert!(
            err_user.as_string().contains("Warning:"),
            "stderr={}",
            err_user.as_string()
        );
        assert!(val_user["updated"][0]["security_warning"].is_string());

        let err_pf = SharedBuffer::new();
        let mut ctx_pf = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(err_pf.clone()),
        )
        .with_json(true)
        .with_current_exe_override(Some(PathBuf::from(r"C:\Program Files\OmenMon\omenmon.exe")));

        let val_pf = execute_task_command(
            &mut ctx_pf,
            &TaskArgs {
                ops: vec!["add".into(), "Key".into()],
            },
        )
        .unwrap();
        assert!(
            err_pf.as_string().is_empty(),
            "unexpected warning for Program Files: {}",
            err_pf.as_string()
        );
        assert!(val_pf["updated"][0].get("security_warning").is_none());
    }
}
