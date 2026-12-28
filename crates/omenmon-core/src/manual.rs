//! Embedded Linux `man`-style reference manual parser and query API.
//!
//! Parses the canonical `docs/MANUAL.md` embedded at compile time via `include_str!`
//! so both `omenmon man` (CLI) and the GUI Help & Manual tab render from the exact
//! same single source of truth with zero runtime file or hardware dependencies.

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Canonical OmenMon manual Markdown embedded directly into the binary at build time.
pub const FULL_MANUAL_MD: &str = include_str!("../../../docs/MANUAL.md");

static PARSED_PAGES: OnceLock<Vec<ManPage>> = OnceLock::new();

/// Normalizes Windows CRLF (`\r\n`) line endings to LF (`\n`) so embedded manual
/// comparisons stay identical across Linux and Windows (`core.autocrlf=true`) checkouts.
pub fn normalize_line_endings(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Structured content block within a parsed manual page (for CLI and Slint GUI rendering).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManBlock {
    Heading { level: u8, text: String },
    Paragraph { text: String },
    CodeBlock { language: String, code: String },
    Bullet { text: String },
    Callout { text: String },
}

/// Copy-ready example extracted from a page's `## EXAMPLES` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManExample {
    pub caption: String,
    pub command: String,
    pub language: String,
}

/// A single manual page parsed from `docs/MANUAL.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManPage {
    pub topic: String,
    pub title: String,
    pub header: String,
    pub section: String,
    pub category: String,
    pub aliases: Vec<String>,
    pub summary: String,
    pub synopsis: String,
    pub examples: Vec<ManExample>,
    pub see_also: Vec<String>,
    pub blocks: Vec<ManBlock>,
    pub markdown: String,
}

/// A ranked full-text search hit across manual pages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManSearchHit {
    pub topic: String,
    pub title: String,
    pub category: String,
    pub summary: String,
    pub matched_in: String,
    pub snippet: String,
    pub score: u32,
}

/// Returns all parsed manual pages in canonical document order.
pub fn all_pages() -> &'static [ManPage] {
    PARSED_PAGES
        .get_or_init(|| parse_manual(FULL_MANUAL_MD))
        .as_slice()
}

/// Returns distinct manual categories in canonical document order.
pub fn categories() -> Vec<&'static str> {
    let mut cats = Vec::new();
    for page in all_pages() {
        let c = page.category.as_str();
        if !cats.contains(&c) {
            cats.push(c);
        }
    }
    cats
}

/// Looks up a manual page by exact topic ID or alias (case-insensitive, tolerating leading `-`/`--`).
pub fn find_page(topic: &str) -> Option<&'static ManPage> {
    let raw = topic.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return all_pages().iter().find(|p| p.topic == "overview");
    }
    let stripped = raw.trim_start_matches('-');

    // 1. Exact topic ID match first
    if let Some(page) = all_pages()
        .iter()
        .find(|p| p.topic.eq_ignore_ascii_case(&raw) || p.topic.eq_ignore_ascii_case(stripped))
    {
        return Some(page);
    }

    // 2. Alias match (checking both raw e.g. `-fan` and dash-stripped e.g. `fan`)
    all_pages().iter().find(|p| {
        p.aliases.iter().any(|a| {
            let al = a.to_ascii_lowercase();
            al == raw || al == stripped || al.trim_start_matches('-') == stripped
        })
    })
}

/// Performs case-insensitive search across all manual pages, returning hits ordered by relevance.
pub fn search(query: &str) -> Vec<ManSearchHit> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }

    let mut hits = Vec::new();

    for (order_idx, page) in all_pages().iter().enumerate() {
        let mut score: u32 = 0;
        let mut matched_in: Option<&'static str> = None;
        let mut snippet: Option<String> = None;

        if page.topic.to_ascii_lowercase() == q {
            score += 100;
            matched_in.get_or_insert("topic");
            snippet.get_or_insert_with(|| page.summary.clone());
        } else if page.topic.to_ascii_lowercase().contains(&q) {
            score += 70;
            matched_in.get_or_insert("topic");
            snippet.get_or_insert_with(|| page.summary.clone());
        }

        if let Some(alias) = page
            .aliases
            .iter()
            .find(|a| a.to_ascii_lowercase().contains(&q))
        {
            score += if alias.eq_ignore_ascii_case(&q) {
                80
            } else {
                45
            };
            matched_in.get_or_insert("alias");
            snippet.get_or_insert_with(|| format!("alias `{}` — {}", alias, page.summary));
        }

        if page.title.to_ascii_lowercase().contains(&q) {
            score += 55;
            matched_in.get_or_insert("title");
            snippet.get_or_insert_with(|| page.title.clone());
        }

        if page.summary.to_ascii_lowercase().contains(&q) {
            score += 45;
            matched_in.get_or_insert("summary");
            snippet.get_or_insert_with(|| page.summary.clone());
        }

        if let Some(ex) = page.examples.iter().find(|e| {
            e.caption.to_ascii_lowercase().contains(&q)
                || e.command.to_ascii_lowercase().contains(&q)
        }) {
            score += 30;
            matched_in.get_or_insert("example");
            snippet.get_or_insert_with(|| {
                if ex.caption.is_empty() {
                    ex.command.lines().next().unwrap_or("").to_string()
                } else {
                    format!(
                        "{}: {}",
                        ex.caption,
                        ex.command.lines().next().unwrap_or("")
                    )
                }
            });
        }

        if let Some(line) = find_matching_line(&page.markdown, &q) {
            score += 20;
            matched_in.get_or_insert("body");
            snippet.get_or_insert(line);
        }

        if score > 0 {
            hits.push((
                score,
                order_idx,
                ManSearchHit {
                    topic: page.topic.clone(),
                    title: page.title.clone(),
                    category: page.category.clone(),
                    summary: page.summary.clone(),
                    matched_in: matched_in.unwrap_or("body").to_string(),
                    snippet: snippet.unwrap_or_else(|| page.summary.clone()),
                    score,
                },
            ));
        }
    }

    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    hits.into_iter().map(|(_, _, hit)| hit).collect()
}

/// Suggests up to 5 closest topic IDs for a misspelled or partial `query`.
pub fn suggest_topics(query: &str) -> Vec<&'static str> {
    let q = query.trim().trim_start_matches('-').to_ascii_lowercase();
    if q.is_empty() {
        return all_pages()
            .iter()
            .take(5)
            .map(|p| p.topic.as_str())
            .collect();
    }

    let mut scored: Vec<(usize, usize, &'static str)> = Vec::new();
    for (idx, page) in all_pages().iter().enumerate() {
        let topic_lower = page.topic.to_ascii_lowercase();
        let mut best_dist = levenshtein_distance(&q, &topic_lower);
        if topic_lower.starts_with(&q) || topic_lower.contains(&q) || q.contains(&topic_lower) {
            best_dist = best_dist.min(1);
        }
        for alias in &page.aliases {
            let al = alias.trim_start_matches('-').to_ascii_lowercase();
            let d = if al.starts_with(&q) || al.contains(&q) || q.contains(&al) {
                1
            } else {
                levenshtein_distance(&q, &al)
            };
            best_dist = best_dist.min(d);
        }
        let max_acceptable = (q.len() / 2).clamp(2, 5);
        if best_dist <= max_acceptable {
            scored.push((best_dist, idx, page.topic.as_str()));
        }
    }

    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(5).map(|(_, _, t)| t).collect()
}

/// Parses a `docs/MANUAL.md`-formatted Markdown document into structured [`ManPage`] entries.
pub fn parse_manual(markdown: &str) -> Vec<ManPage> {
    let mut raw_sections: Vec<(MarkerMeta, Vec<&str>)> = Vec::new();

    for line in markdown.lines() {
        if let Some(meta) = parse_marker_line(line) {
            raw_sections.push((meta, Vec::new()));
        } else if let Some((_, lines)) = raw_sections.last_mut() {
            lines.push(line);
        }
    }

    raw_sections
        .into_iter()
        .map(|(meta, lines)| build_man_page(meta, &lines))
        .collect()
}

struct MarkerMeta {
    topic: String,
    category: String,
    aliases: Vec<String>,
}

fn parse_marker_line(line: &str) -> Option<MarkerMeta> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix("<!--")?.strip_suffix("-->")?.trim();
    let body = inner.strip_prefix("man:")?.trim();

    let mut topic = String::new();
    let mut category = String::from("Reference");
    let mut aliases = Vec::new();

    for token in body.split_whitespace() {
        if let Some(val) = token.strip_prefix("topic=") {
            topic = val.trim().to_string();
        } else if let Some(val) = token.strip_prefix("category=") {
            category = val.trim().to_string();
        } else if let Some(val) = token.strip_prefix("aliases=") {
            aliases = val
                .split(',')
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect();
        }
    }

    if topic.is_empty() {
        return None;
    }

    Some(MarkerMeta {
        topic,
        category,
        aliases,
    })
}

fn build_man_page(meta: MarkerMeta, lines: &[&str]) -> ManPage {
    let markdown = lines.join("\n").trim().to_string();
    let mut header = String::new();
    let mut title = String::new();
    let mut section = String::from("1");
    let mut summary = String::new();
    let mut synopsis = String::new();
    let mut examples: Vec<ManExample> = Vec::new();
    let mut see_also: Vec<String> = Vec::new();
    let mut blocks: Vec<ManBlock> = Vec::new();

    let mut current_section = String::new();
    let mut para_buf: Vec<String> = Vec::new();
    let mut callout_buf: Vec<String> = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();
    let mut code_lines: Vec<String> = Vec::new();
    let mut pending_example_caption = String::new();

    let flush_para = |para_buf: &mut Vec<String>, blocks: &mut Vec<ManBlock>| {
        if !para_buf.is_empty() {
            let text = para_buf.join(" ");
            blocks.push(ManBlock::Paragraph { text });
            para_buf.clear();
        }
    };
    let flush_callout = |callout_buf: &mut Vec<String>, blocks: &mut Vec<ManBlock>| {
        if !callout_buf.is_empty() {
            let text = callout_buf.join("\n");
            blocks.push(ManBlock::Callout { text });
            callout_buf.clear();
        }
    };

    for &raw_line in lines {
        let trimmed = raw_line.trim();

        if in_code {
            if trimmed.starts_with("```") {
                let code = code_lines.join("\n");
                if current_section == "SYNOPSIS" && synopsis.is_empty() {
                    synopsis = code.clone();
                } else if current_section == "EXAMPLES" {
                    let caption = std::mem::take(&mut pending_example_caption);
                    examples.push(ManExample {
                        caption,
                        command: code.clone(),
                        language: code_lang.clone(),
                    });
                }
                blocks.push(ManBlock::CodeBlock {
                    language: std::mem::take(&mut code_lang),
                    code,
                });
                code_lines.clear();
                in_code = false;
            } else {
                code_lines.push(raw_line.trim_end_matches('\r').to_string());
            }
            continue;
        }

        if let Some(fence_rest) = trimmed.strip_prefix("```") {
            flush_para(&mut para_buf, &mut blocks);
            flush_callout(&mut callout_buf, &mut blocks);
            in_code = true;
            code_lang = fence_rest.trim().to_string();
            code_lines.clear();
            continue;
        }

        if trimmed.is_empty() {
            flush_para(&mut para_buf, &mut blocks);
            flush_callout(&mut callout_buf, &mut blocks);
            continue;
        }

        if let Some(quote) = trimmed.strip_prefix('>') {
            flush_para(&mut para_buf, &mut blocks);
            let q = quote.trim();
            if !q.is_empty() {
                callout_buf.push(q.to_string());
            }
            continue;
        } else {
            flush_callout(&mut callout_buf, &mut blocks);
        }

        if let Some(h3) = trimmed.strip_prefix("### ") {
            flush_para(&mut para_buf, &mut blocks);
            blocks.push(ManBlock::Heading {
                level: 3,
                text: h3.trim().to_string(),
            });
            continue;
        }

        if let Some(h2) = trimmed.strip_prefix("## ") {
            flush_para(&mut para_buf, &mut blocks);
            let heading = h2.trim().to_string();
            current_section = heading.to_ascii_uppercase();
            pending_example_caption.clear();
            blocks.push(ManBlock::Heading {
                level: 2,
                text: heading,
            });
            continue;
        }

        if let Some(h1) = trimmed.strip_prefix("# ") {
            flush_para(&mut para_buf, &mut blocks);
            let full = h1.trim();
            if header.is_empty() {
                if let Some((lhs, rhs)) = full.split_once(" — ").or_else(|| full.split_once(" - "))
                {
                    header = lhs.trim().to_string();
                    title = rhs.trim().to_string();
                } else {
                    header = full.to_string();
                    title = full.to_string();
                }
                if let Some(sec) = extract_man_section(&header) {
                    section = sec;
                }
            }
            blocks.push(ManBlock::Heading {
                level: 1,
                text: full.to_string(),
            });
            continue;
        }

        if let Some(bullet) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            flush_para(&mut para_buf, &mut blocks);
            blocks.push(ManBlock::Bullet {
                text: bullet.trim().to_string(),
            });
            continue;
        }

        // Markdown table rows (e.g. `| `bios` | Summary |`): skip alignment dividers and
        // render data rows cleanly as bullets for both CLI and Slint GUI viewers.
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            flush_para(&mut para_buf, &mut blocks);
            if !is_markdown_table_divider(trimmed) {
                let cells: Vec<&str> = trimmed
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim())
                    .filter(|c| !c.is_empty())
                    .collect();
                if !cells.is_empty() && !is_markdown_table_header(&cells) {
                    blocks.push(ManBlock::Bullet {
                        text: cells.join(" — "),
                    });
                }
            }
            continue;
        }

        // Capture NAME summary, EXAMPLES caption, and SEE ALSO topic IDs
        if current_section == "NAME" && summary.is_empty() {
            summary = if let Some((_, rhs)) = trimmed
                .split_once(" - ")
                .or_else(|| trimmed.split_once(" — "))
            {
                rhs.trim().to_string()
            } else {
                trimmed.to_string()
            };
        } else if current_section == "EXAMPLES"
            && trimmed.starts_with("**")
            && (trimmed.ends_with("**") || trimmed.ends_with("**:"))
        {
            pending_example_caption = trimmed
                .trim_matches('*')
                .trim_end_matches(':')
                .trim_matches('*')
                .trim()
                .to_string();
        } else if current_section == "SEE ALSO" {
            for topic in extract_backticked_tokens(trimmed) {
                if !see_also.contains(&topic) {
                    see_also.push(topic);
                }
            }
        }

        para_buf.push(trimmed.to_string());
    }

    flush_para(&mut para_buf, &mut blocks);
    flush_callout(&mut callout_buf, &mut blocks);

    if title.is_empty() {
        title = meta.topic.clone();
    }
    if header.is_empty() {
        header = format!("OMENMON-{}({})", meta.topic.to_ascii_uppercase(), section);
    }

    ManPage {
        topic: meta.topic,
        title,
        header,
        section,
        category: meta.category,
        aliases: meta.aliases,
        summary,
        synopsis,
        examples,
        see_also,
        blocks,
        markdown,
    }
}

fn extract_man_section(header: &str) -> Option<String> {
    let open = header.find('(')?;
    let rest = &header[open + 1..];
    let close = rest.find(')')?;
    let sec = rest[..close].trim();
    if sec.is_empty() {
        None
    } else {
        Some(sec.to_string())
    }
}

fn is_markdown_table_divider(row: &str) -> bool {
    row.trim_matches('|').split('|').all(|cell| {
        let c = cell.trim();
        !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')
    })
}

fn is_markdown_table_header(cells: &[&str]) -> bool {
    matches!(
        cells,
        ["Command", "Summary"] | ["Exit Code", "Category", "Typical Causes"]
    )
}

fn extract_backticked_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        let tok = after[..end].trim();
        if !tok.is_empty() {
            tokens.push(tok.to_string());
        }
        rest = &after[end + 1..];
    }
    tokens
}

fn find_matching_line(markdown: &str, query_lower: &str) -> Option<String> {
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        if trimmed.to_ascii_lowercase().contains(query_lower) {
            return Some(truncate_snippet(trimmed, 140));
        }
    }
    None
}

fn truncate_snippet(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let collected: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{}...", collected.trim_end())
    } else {
        collected
    }
}

fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    if a_chars.is_empty() {
        return b_chars.len();
    }
    if b_chars.is_empty() {
        return a_chars.len();
    }
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];
    for (i, &ca) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED_TOPICS: [&str; 18] = [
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

    #[test]
    fn test_all_18_embedded_topics_parse_cleanly_with_required_sections() {
        let pages = all_pages();
        assert_eq!(pages.len(), 18, "docs/MANUAL.md must contain all 18 topics");

        let topics: Vec<&str> = pages.iter().map(|p| p.topic.as_str()).collect();
        assert_eq!(topics, EXPECTED_TOPICS);
        assert_eq!(categories(), vec!["Overview", "Commands", "Reference"]);

        for page in pages {
            assert!(
                !page.title.is_empty(),
                "Topic '{}' missing title",
                page.topic
            );
            assert!(
                !page.summary.is_empty(),
                "Topic '{}' missing NAME summary",
                page.topic
            );
            assert!(
                !page.synopsis.is_empty(),
                "Topic '{}' missing SYNOPSIS block",
                page.topic
            );
            assert!(
                !page.examples.is_empty(),
                "Topic '{}' missing EXAMPLES",
                page.topic
            );
            assert!(
                !page.blocks.is_empty(),
                "Topic '{}' missing structured blocks",
                page.topic
            );
            assert!(
                !page.see_also.is_empty(),
                "Topic '{}' missing SEE ALSO links",
                page.topic
            );
            // Every SEE ALSO link must resolve to a valid topic
            for target in &page.see_also {
                assert!(
                    find_page(target).is_some(),
                    "Topic '{}' has dangling SEE ALSO reference '{}'",
                    page.topic,
                    target
                );
            }
        }
    }

    #[test]
    fn test_find_page_supports_topic_ids_legacy_dash_aliases_and_case_insensitivity() {
        assert_eq!(find_page("").unwrap().topic, "overview");
        assert_eq!(find_page("FAN").unwrap().topic, "fan");
        assert_eq!(find_page("-Fan").unwrap().topic, "fan");
        assert_eq!(find_page("--batcare").unwrap().topic, "batcare");
        assert_eq!(find_page("battery").unwrap().topic, "batcare");
        assert_eq!(find_page("freeze").unwrap().topic, "safety");
        assert_eq!(find_page("pipes").unwrap().topic, "files");
        assert_eq!(find_page("codes").unwrap().topic, "exit-status");
        assert_eq!(find_page("faq").unwrap().topic, "troubleshooting");
        assert!(find_page("definitely-not-a-topic-xyz").is_none());
    }

    #[test]
    fn test_search_and_suggest_topics_and_json_serialization() {
        let freeze_hits = search("HasMaxFanFreeze");
        assert!(!freeze_hits.is_empty());
        assert!(freeze_hits.iter().any(|h| h.topic == "safety"));
        assert!(freeze_hits.iter().any(|h| h.topic == "fan"));

        let fan_hits = search("fan");
        assert_eq!(fan_hits[0].topic, "fan");
        assert!(search("   ").is_empty());

        let suggestions = suggest_topics("batcar");
        assert!(suggestions.contains(&"batcare"));

        let fan_suggestions = suggest_topics("fna");
        assert!(fan_suggestions.contains(&"fan"));

        // Verify serde Serialize/Deserialize roundtrip preserves all schema fields
        let fan_page = find_page("fan").unwrap();
        let encoded = toml::to_string(fan_page).expect("serialize ManPage");
        let decoded: ManPage = toml::from_str(&encoded).expect("deserialize ManPage");
        assert_eq!(decoded.topic, "fan");
        assert_eq!(decoded.section, "1");
        assert_eq!(decoded.category, "Commands");
        assert!(!decoded.summary.is_empty());
        assert!(!decoded.synopsis.is_empty());
        assert!(!decoded.examples.is_empty());
        assert!(!decoded.markdown.is_empty());
        assert_eq!(decoded, *fan_page);
    }

    #[test]
    fn test_parse_manual_crlf_matches_lf_and_normalized_canonical_markdown() {
        let lf_md = normalize_line_endings(FULL_MANUAL_MD);
        let crlf_md = lf_md.replace('\n', "\r\n");
        assert!(
            crlf_md.contains("\r\n"),
            "CRLF fixture must contain Windows line endings"
        );

        let lf_pages = parse_manual(&lf_md);
        let crlf_pages = parse_manual(&crlf_md);
        assert_eq!(crlf_pages.len(), 18);
        assert_eq!(
            crlf_pages, lf_pages,
            "CRLF and LF checkouts must parse to identical ManPage structs"
        );

        let normalized_crlf = normalize_line_endings(&crlf_md);
        for page in &crlf_pages {
            assert!(
                !page.markdown.contains('\r'),
                "Parsed markdown for topic '{}' must use LF line endings",
                page.topic
            );
            assert!(
                normalized_crlf.contains(page.markdown.as_str()),
                "Topic '{}' raw markdown must match normalized canonical docs/MANUAL.md",
                page.topic
            );
        }
    }
}
