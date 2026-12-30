use crate::args::ManArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::create_styled_table_with_color;
use comfy_table::Cell;
use omenmon_core::manual::{
    FULL_MANUAL_MD, ManBlock, ManPage, all_pages, categories, find_page, search, suggest_topics,
};
use serde_json::{Value, json};
use std::io::Write;

/// Executes `omenmon man` / `omenmon -Man` entirely offline from the embedded
/// `omenmon_core::manual` parser without initializing WMI, BIOS, EC, or Task Scheduler.
pub fn execute_man_command(ctx: &mut CliContext, args: &ManArgs) -> CliResult<Value> {
    if args.all {
        if !ctx.json {
            write!(ctx.out, "{}", FULL_MANUAL_MD)?;
            if !FULL_MANUAL_MD.ends_with('\n') {
                writeln!(ctx.out)?;
            }
        }
        let topics: Vec<&str> = all_pages().iter().map(|p| p.topic.as_str()).collect();
        return Ok(json!({
            "mode": "all",
            "topic_count": topics.len(),
            "topics": topics,
            "markdown": FULL_MANUAL_MD,
        }));
    }

    if args.list {
        let pages = all_pages();
        if !ctx.json {
            writeln!(ctx.out, "\n=== OmenMon Reference Manual Topics ===\n")?;
            for cat in categories() {
                writeln!(ctx.out, "{}", cat.to_ascii_uppercase())?;
                let mut table = create_styled_table_with_color(
                    &["Topic", "Sec", "Summary", "Aliases"],
                    ctx.color,
                );
                for page in pages.iter().filter(|p| p.category == cat) {
                    table.add_row(vec![
                        Cell::new(&page.topic),
                        Cell::new(format!("({})", page.section)),
                        Cell::new(&page.summary),
                        Cell::new(page.aliases.join(", ")),
                    ]);
                }
                writeln!(ctx.out, "{}\n", table)?;
            }
            writeln!(
                ctx.out,
                "Tip: run 'omenmon man <topic>' to view a page, 'omenmon man --search <query>' to search, or 'omenmon man --all' for full Markdown."
            )?;
        }

        let items: Vec<Value> = pages
            .iter()
            .map(|p| {
                json!({
                    "topic": p.topic,
                    "title": p.title,
                    "header": p.header,
                    "section": p.section,
                    "category": p.category,
                    "aliases": p.aliases,
                    "summary": p.summary,
                })
            })
            .collect();
        return Ok(Value::Array(items));
    }

    if let Some(ref raw_query) = args.search {
        let query = raw_query.trim();
        if query.is_empty() {
            return Err(CliError::Usage(
                "Search query must not be empty. Usage: omenmon man --search <query>".into(),
            ));
        }

        let hits = search(query);
        if !ctx.json {
            if hits.is_empty() {
                writeln!(ctx.out, "No manual pages matched '{}'.", query)?;
                let hints = suggest_topics(query);
                if !hints.is_empty() {
                    writeln!(ctx.out, "Closest topics: {}", hints.join(", "))?;
                }
                writeln!(ctx.out, "Run 'omenmon man --list' to view all topics.")?;
            } else {
                writeln!(
                    ctx.out,
                    "\n=== Manual Search Results for '{}' ({} match{}) ===\n",
                    query,
                    hits.len(),
                    if hits.len() == 1 { "" } else { "es" }
                )?;
                let mut table = create_styled_table_with_color(
                    &["Topic", "Category", "Match", "Snippet"],
                    ctx.color,
                );
                for hit in &hits {
                    table.add_row(vec![
                        Cell::new(&hit.topic),
                        Cell::new(&hit.category),
                        Cell::new(&hit.matched_in),
                        Cell::new(&hit.snippet),
                    ]);
                }
                writeln!(ctx.out, "{}", table)?;
                writeln!(
                    ctx.out,
                    "\nRun 'omenmon man <topic>' to read the full page."
                )?;
            }
        }
        return Ok(serde_json::to_value(&hits)?);
    }

    let raw_topic = args.topic.as_deref().map(str::trim).unwrap_or("");
    let include_compact_index = raw_topic.is_empty();

    let page = if include_compact_index {
        find_page("overview").ok_or_else(|| {
            CliError::Config("Embedded manual is missing the 'overview' topic".into())
        })?
    } else {
        match find_page(raw_topic) {
            Some(p) => p,
            None => {
                let suggestions = suggest_topics(raw_topic);
                let hint = if suggestions.is_empty() {
                    format!(
                        "Run 'omenmon man --list' to see all {} available topics.",
                        all_pages().len()
                    )
                } else {
                    format!(
                        "Did you mean: {}? Run 'omenmon man --list' to see all topics.",
                        suggestions.join(", ")
                    )
                };
                return Err(CliError::Usage(format!(
                    "Unknown manual topic '{}'. {}",
                    raw_topic, hint
                )));
            }
        }
    };

    if !ctx.json {
        render_man_page(ctx.out.as_mut(), page)?;
        if include_compact_index {
            render_compact_index(ctx.out.as_mut())?;
        }
    }

    let mut val = serde_json::to_value(page)?;
    if include_compact_index && let Some(obj) = val.as_object_mut() {
        let index: Vec<Value> = all_pages()
            .iter()
            .map(|p| {
                json!({
                    "topic": p.topic,
                    "category": p.category,
                    "section": p.section,
                    "summary": p.summary,
                })
            })
            .collect();
        obj.insert("index".into(), Value::Array(index));
    }

    Ok(val)
}

fn render_man_page(out: &mut dyn Write, page: &ManPage) -> CliResult<()> {
    let banner = format!("{}  —  {}", page.header, page.title);
    let rule = "=".repeat(banner.chars().count().clamp(40, 88));
    writeln!(out, "\n{}", banner)?;
    writeln!(out, "{}", rule)?;

    for block in &page.blocks {
        match block {
            ManBlock::Heading { level: 1, .. } => {
                // Already rendered in the Linux man-style banner above.
            }
            ManBlock::Heading { level: 2, text } => {
                writeln!(out, "\n{}", text.to_ascii_uppercase())?;
            }
            ManBlock::Heading { level: _, text } => {
                writeln!(out, "\n    {}", text)?;
            }
            ManBlock::Paragraph { text } => {
                writeln!(out, "    {}", strip_inline_md(text))?;
            }
            ManBlock::Bullet { text } => {
                writeln!(out, "      * {}", strip_inline_md(text))?;
            }
            ManBlock::CodeBlock { code, .. } => {
                for line in code.lines() {
                    writeln!(out, "        {}", line)?;
                }
            }
            ManBlock::Callout { text } => {
                for line in text.lines() {
                    writeln!(out, "    [!] {}", strip_inline_md(line))?;
                }
            }
        }
    }

    writeln!(out)?;
    Ok(())
}

fn render_compact_index(out: &mut dyn Write) -> CliResult<()> {
    writeln!(out, "MANUAL TOPIC INDEX")?;
    for cat in categories() {
        writeln!(out, "    {}:", cat)?;
        for page in all_pages().iter().filter(|p| p.category == cat) {
            writeln!(out, "      {:<16} {}", page.topic, page.summary)?;
        }
    }
    writeln!(
        out,
        "\n    Run 'omenmon man <topic>' for full details, or 'omenmon man --search <query>' to search.\n"
    )?;
    Ok(())
}

fn strip_inline_md(s: &str) -> String {
    s.replace("**", "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockTaskBackend, SharedBuffer};

    #[test]
    fn test_man_omitted_topic_renders_overview_and_compact_index_without_hardware() {
        let out = SharedBuffer::new();
        let err = SharedBuffer::new();
        // No BIOS, EC, WMI, or BatteryCare injected — verifies zero hardware init!
        let mut ctx =
            CliContext::mock(MockTaskBackend::new(), Box::new(out.clone()), Box::new(err));

        let val = execute_man_command(&mut ctx, &ManArgs::default()).unwrap();
        let text = out.as_string();
        assert!(text.contains("OMENMON(1)"), "text={}", text);
        assert!(text.contains("SYNOPSIS"));
        assert!(text.contains("MANUAL TOPIC INDEX"));
        assert!(text.contains("batcare"));
        assert!(text.contains("troubleshooting"));

        assert_eq!(val["topic"], "overview");
        assert_eq!(val["index"].as_array().unwrap().len(), 18);
    }

    #[test]
    fn test_man_specific_topic_alias_and_json_schema() {
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_json(true);

        // Look up via alias (`-Fan` / `battery`)
        let val = execute_man_command(
            &mut ctx,
            &ManArgs {
                topic: Some("battery".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            out.as_string().is_empty(),
            "JSON mode must not write text directly"
        );
        assert_eq!(val["topic"], "batcare");
        assert_eq!(val["section"], "1");
        assert_eq!(val["category"], "Commands");
        assert!(!val["summary"].as_str().unwrap().is_empty());
        assert!(!val["synopsis"].as_str().unwrap().is_empty());
        assert!(!val["examples"].as_array().unwrap().is_empty());
        assert!(!val["markdown"].as_str().unwrap().is_empty());
    }

    #[test]
    fn test_man_list_search_and_all_modes_text_and_json() {
        // --list --json returns a JSON array of all 18 topics
        let mut ctx_list = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_json(true);
        let list_val = execute_man_command(
            &mut ctx_list,
            &ManArgs {
                list: true,
                ..Default::default()
            },
        )
        .unwrap();
        let list_arr = list_val
            .as_array()
            .expect("--list --json must return array");
        assert_eq!(list_arr.len(), 18);
        assert!(list_arr.iter().any(|item| item["topic"] == "man"));

        // --list text renders categorized tables
        let list_out = SharedBuffer::new();
        let mut ctx_list_txt = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(list_out.clone()),
            Box::new(SharedBuffer::new()),
        );
        execute_man_command(
            &mut ctx_list_txt,
            &ManArgs {
                list: true,
                ..Default::default()
            },
        )
        .unwrap();
        let list_txt = list_out.as_string();
        assert!(list_txt.contains("OVERVIEW"));
        assert!(list_txt.contains("COMMANDS"));
        assert!(list_txt.contains("REFERENCE"));

        // --search --json returns ranked JSON array
        let mut ctx_search = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_json(true);
        let hits = execute_man_command(
            &mut ctx_search,
            &ManArgs {
                search: Some("HasMaxFanFreeze".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let hit_arr = hits.as_array().expect("--search --json must return array");
        assert!(!hit_arr.is_empty());
        assert!(hit_arr.iter().any(|h| h["topic"] == "safety"));

        // Empty --search returns CliError::Usage (exit 2)
        let err = execute_man_command(
            &mut ctx_search,
            &ManArgs {
                search: Some("   ".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);

        // --all outputs FULL_MANUAL_MD verbatim
        let all_out = SharedBuffer::new();
        let mut ctx_all = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(all_out.clone()),
            Box::new(SharedBuffer::new()),
        );
        let all_val = execute_man_command(
            &mut ctx_all,
            &ManArgs {
                all: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(all_val["topic_count"], 18);
        assert!(all_out.as_string().contains(FULL_MANUAL_MD));
    }

    #[test]
    fn test_man_unknown_topic_returns_usage_exit_2_with_suggestions() {
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        );

        let err = execute_man_command(
            &mut ctx,
            &ManArgs {
                topic: Some("batcar".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let msg = err.to_string();
        assert!(msg.contains("Unknown manual topic 'batcar'"), "msg={}", msg);
        assert!(
            msg.contains("batcare"),
            "expected suggestion in msg={}",
            msg
        );
    }

    #[test]
    fn test_man_drift_guard_every_cli_subcommand_has_embedded_page() {
        for cmd in [
            "bios", "ec", "ecmon", "fan", "probe", "diag", "prog", "task", "run", "cal", "batcare",
            "gui", "man",
        ] {
            let page = find_page(cmd)
                .unwrap_or_else(|| panic!("CLI subcommand '{}' missing from docs/MANUAL.md", cmd));
            assert_eq!(page.topic, cmd);
            assert!(!page.summary.is_empty());
            assert!(!page.synopsis.is_empty());
            assert!(!page.examples.is_empty());
        }
    }
}
