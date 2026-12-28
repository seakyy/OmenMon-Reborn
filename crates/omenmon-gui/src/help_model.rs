use crate::slint_ui::{HelpBlockItem, HelpExampleItem, HelpTopicItem, MainWindow};
use omenmon_core::manual::{self, FULL_MANUAL_MD, ManBlock, ManPage};
use slint::{ModelRc, SharedString, VecModel};

/// Converts a parsed [`ManPage`] into formatted [`HelpBlockItem`] entries, skipping sections
/// already showcased in dedicated top/bottom cards (`NAME`, `SYNOPSIS`, `EXAMPLES`, `SEE ALSO`)
/// so the reader displays crisp, non-repetitive Linux `man`-style documentation.
pub fn build_help_blocks(page: &ManPage) -> Vec<HelpBlockItem> {
    let mut out = Vec::new();
    let mut skip_section = false;

    for blk in &page.blocks {
        match blk {
            ManBlock::Heading { level, text } => {
                if *level == 2 {
                    let upper = text.trim().to_ascii_uppercase();
                    skip_section = matches!(
                        upper.as_str(),
                        "NAME" | "SYNOPSIS" | "EXAMPLES" | "SEE ALSO"
                    );
                    if skip_section {
                        continue;
                    }
                }
                if !skip_section {
                    out.push(HelpBlockItem {
                        kind: "heading".into(),
                        level: i32::from(*level),
                        text: text.clone().into(),
                        language: String::new().into(),
                    });
                }
            }
            ManBlock::Paragraph { text } if !skip_section => {
                out.push(HelpBlockItem {
                    kind: "paragraph".into(),
                    level: 0,
                    text: text.clone().into(),
                    language: String::new().into(),
                });
            }
            ManBlock::Bullet { text } if !skip_section => {
                out.push(HelpBlockItem {
                    kind: "bullet".into(),
                    level: 0,
                    text: text.clone().into(),
                    language: String::new().into(),
                });
            }
            ManBlock::Callout { text } if !skip_section => {
                out.push(HelpBlockItem {
                    kind: "callout".into(),
                    level: 0,
                    text: text.clone().into(),
                    language: String::new().into(),
                });
            }
            ManBlock::CodeBlock { language, code } if !skip_section => {
                out.push(HelpBlockItem {
                    kind: "code".into(),
                    level: 0,
                    text: code.clone().into(),
                    language: language.clone().into(),
                });
            }
            _ => {}
        }
    }

    out
}

/// Builds topic list items for either default browsing (empty query) or ranked full-text search.
pub fn build_topic_items(query: &str) -> Vec<HelpTopicItem> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        manual::all_pages()
            .iter()
            .map(|p| HelpTopicItem {
                id: p.topic.clone().into(),
                title: p.title.clone().into(),
                category: p.category.clone().into(),
                summary: p.summary.clone().into(),
                snippet: String::new().into(),
            })
            .collect()
    } else {
        manual::search(trimmed)
            .into_iter()
            .map(|hit| HelpTopicItem {
                id: hit.topic.into(),
                title: hit.title.into(),
                category: hit.category.into(),
                summary: hit.summary.into(),
                snippet: hit.snippet.into(),
            })
            .collect()
    }
}

/// Populates the active manual page properties on `window` from `omenmon_core::manual`.
pub fn load_help_topic(window: &MainWindow, topic_id: &str) -> bool {
    let Some(page) = manual::find_page(topic_id).or_else(|| manual::find_page("overview")) else {
        return false;
    };

    let blocks = build_help_blocks(page);
    let examples: Vec<HelpExampleItem> = page
        .examples
        .iter()
        .map(|ex| HelpExampleItem {
            caption: ex.caption.clone().into(),
            command: ex.command.clone().into(),
        })
        .collect();
    let see_also: Vec<SharedString> = page
        .see_also
        .iter()
        .map(|s| SharedString::from(s.as_str()))
        .collect();

    window.set_help_active_topic(page.topic.clone().into());
    window.set_help_page_header(page.header.clone().into());
    window.set_help_page_title(page.title.clone().into());
    window.set_help_page_category(page.category.clone().into());
    window.set_help_page_summary(page.summary.clone().into());
    window.set_help_page_synopsis(page.synopsis.clone().into());
    window.set_help_page_blocks(ModelRc::new(VecModel::from(blocks)));
    window.set_help_page_examples(ModelRc::new(VecModel::from(examples)));
    window.set_help_page_see_also(ModelRc::new(VecModel::from(see_also)));
    window.set_help_page_markdown(page.markdown.clone().into());
    true
}

/// Initializes the Help & Manual view on startup (`overview` page + full topic list).
pub fn init_help_view(window: &MainWindow) {
    let items = build_topic_items("");
    window.set_help_topics(ModelRc::new(VecModel::from(items)));
    load_help_topic(window, "overview");
}

/// Updates filtered search results and switches preview to the top hit when appropriate.
pub fn update_help_search(window: &MainWindow, query: &str) {
    let items = build_topic_items(query);
    let current = window.get_help_active_topic().to_string();
    let top_id = items.first().map(|h| h.id.to_string());
    let current_in_hits = items.iter().any(|h| h.id.as_str() == current);

    window.set_help_topics(ModelRc::new(VecModel::from(items)));
    if !query.trim().is_empty()
        && !current_in_hits
        && let Some(first) = top_id
    {
        load_help_topic(window, &first);
    }
}

/// Returns the complete canonical `docs/MANUAL.md` text for clipboard copy.
pub fn full_manual_markdown() -> &'static str {
    FULL_MANUAL_MD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_help_model_builds_all_18_topics_and_non_duplicate_blocks() {
        let all = build_topic_items("");
        assert_eq!(all.len(), 18);
        assert_eq!(all[0].id.as_str(), "overview");

        let fan_page = manual::find_page("fan").expect("fan manual page");
        let blocks = build_help_blocks(fan_page);
        assert!(!blocks.is_empty());
        // Dedicated cards handle NAME / SYNOPSIS / EXAMPLES / SEE ALSO, so blocks start at DESCRIPTION
        assert!(
            !blocks
                .iter()
                .any(|b| b.kind.as_str() == "heading" && b.text.as_str() == "SYNOPSIS")
        );
        assert!(
            blocks
                .iter()
                .any(|b| b.kind.as_str() == "heading" && b.text.as_str() == "DESCRIPTION")
        );
        assert!(blocks.iter().any(|b| b.kind.as_str() == "callout"));
    }

    #[test]
    fn test_help_model_search_finds_freeze_and_exit_codes() {
        let freeze_hits = build_topic_items("freeze");
        assert!(!freeze_hits.is_empty());
        assert!(freeze_hits.iter().any(|h| h.id.as_str() == "safety"));

        let exit_hits = build_topic_items("exit");
        assert!(exit_hits.iter().any(|h| h.id.as_str() == "exit-status"));
    }
}
