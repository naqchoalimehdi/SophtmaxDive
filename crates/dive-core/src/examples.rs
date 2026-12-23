use crate::skill::{Skill, SkillStep, SkillStore, StepAction, WaitCondition};
use anyhow::Result;
use std::collections::BTreeMap;

/// Optional step that deterministically closes the "Microsoft Office Activation Wizard" popup if it appears.
pub fn dismiss_office_activation_step(id: &str) -> SkillStep {
    SkillStep {
        id: id.to_string(),
        title: "Dismiss Microsoft Office Activation Wizard if shown".to_string(),
        action: StepAction::CloseWindow {
            title_contains: "Activation Wizard".to_string(),
        },
        wait_after: Some(WaitCondition {
            window_title_contains: Some("Word".to_string()),
            element_name: None,
            timeout_ms: 1500,
            settle_ms: 300,
        }),
        save_to: None,
        optional: true,
    }
}

/// Returns the built-in starter pack of 5 SophtmaxDive Skills for quick performance testing.
pub fn default_skills() -> Vec<Skill> {
    vec![
        skill_dawn_to_word(),
        skill_web_research_to_notepad(),
        skill_quick_browse_search(),
        skill_desktop_speed_bench(),
        skill_clipboard_ai_polish(),
    ]
}

pub fn install_default_skills() -> Result<Vec<String>> {
    let store = SkillStore::open_default()?;
    let mut installed = Vec::new();
    for skill in default_skills() {
        store.save(&skill)?;
        installed.push(skill.name);
    }
    Ok(installed)
}

fn skill_dawn_to_word() -> Skill {
    let mut skill = Skill::new(
        "dawn-to-word",
        "Open Dawn Newspaper in Edge, summarize the top 3 news stories, auto-dismiss Office Activation Wizard if shown, and paste into Microsoft Word.",
        vec![
            SkillStep {
                id: "s1".to_string(),
                title: "Open Dawn Newspaper in Microsoft Edge".to_string(),
                action: StepAction::LaunchApp {
                    command: "msedge".to_string(),
                    args: vec!["https://www.dawn.com".to_string()],
                },
                wait_after: None,
                save_to: None,
                optional: true,
            },
            SkillStep {
                id: "s2".to_string(),
                title: "Fetch Dawn front-page stories into working memory".to_string(),
                action: StepAction::FetchPageText {
                    url: "https://www.dawn.com".to_string(),
                    max_chars: 7000,
                },
                wait_after: None,
                save_to: Some("dawn_raw".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s3".to_string(),
                title: "Summarize top 3 Dawn news stories (text-only LLM)".to_string(),
                action: StepAction::LlmTransform {
                    system: Some("You are a concise news editor. Return plain text only (no markdown symbols).".to_string()),
                    prompt: "From this Dawn Newspaper front-page text, pick the top 3 distinct news stories and write a clean numbered summary (Title + 2 sentences each):\n\n{{dawn_raw}}".to_string(),
                    model: None,
                },
                wait_after: None,
                save_to: Some("dawn_summary".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s4".to_string(),
                title: "Copy summary to clipboard".to_string(),
                action: StepAction::SetClipboard {
                    text: "Dawn Newspaper - Top 3 News Summary\n\n{{dawn_summary}}\n".to_string(),
                },
                wait_after: None,
                save_to: None,
                optional: false,
            },
            SkillStep {
                id: "s5".to_string(),
                title: "Launch Microsoft Word directly with a new blank document".to_string(),
                action: StepAction::LaunchApp {
                    command: "winword".to_string(),
                    args: vec!["/q".to_string(), "/n".to_string()],
                },
                wait_after: Some(WaitCondition {
                    window_title_contains: Some("Word".to_string()),
                    element_name: None,
                    timeout_ms: 10000,
                    settle_ms: 900,
                }),
                save_to: None,
                optional: false,
            },
            dismiss_office_activation_step("s6"),
            SkillStep {
                id: "s7".to_string(),
                title: "Open blank document if Word start screen appeared".to_string(),
                action: StepAction::PressKey {
                    chord: "return".to_string(),
                },
                wait_after: Some(WaitCondition {
                    window_title_contains: Some("Document".to_string()),
                    element_name: None,
                    timeout_ms: 2500,
                    settle_ms: 350,
                }),
                save_to: None,
                optional: true,
            },
            dismiss_office_activation_step("s8"),
            SkillStep {
                id: "s9".to_string(),
                title: "Paste summary into Microsoft Word".to_string(),
                action: StepAction::PasteClipboard,
                wait_after: None,
                save_to: None,
                optional: false,
            },
        ],
    );
    skill.tags = vec!["news".to_string(), "word".to_string(), "edge".to_string(), "llm".to_string()];
    skill
}

fn skill_web_research_to_notepad() -> Skill {
    let mut skill = Skill::new(
        "web-research-to-notepad",
        "Browse a news/tech site (default Hacker News), summarize the top 5 stories via LLM, and write them straight into Notepad.",
        vec![
            SkillStep {
                id: "s1".to_string(),
                title: "Open target site in Microsoft Edge".to_string(),
                action: StepAction::LaunchApp {
                    command: "msedge".to_string(),
                    args: vec!["{{url}}".to_string()],
                },
                wait_after: None,
                save_to: None,
                optional: true,
            },
            SkillStep {
                id: "s2".to_string(),
                title: "Fetch page text into working memory".to_string(),
                action: StepAction::FetchPageText {
                    url: "{{url}}".to_string(),
                    max_chars: 7000,
                },
                wait_after: None,
                save_to: Some("page_raw".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s3".to_string(),
                title: "Summarize top 5 items (text-only LLM)".to_string(),
                action: StepAction::LlmTransform {
                    system: Some("Return crisp plain text only, no markdown formatting.".to_string()),
                    prompt: "Extract and summarize the top 5 stories/items from this page in a numbered list (Title + 1 sentence each):\n\n{{page_raw}}".to_string(),
                    model: None,
                },
                wait_after: None,
                save_to: Some("research_summary".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s4".to_string(),
                title: "Copy summary to clipboard".to_string(),
                action: StepAction::SetClipboard {
                    text: "SophtmaxDive Web Research Summary ({{url}})\n\n{{research_summary}}\n".to_string(),
                },
                wait_after: None,
                save_to: None,
                optional: false,
            },
            SkillStep {
                id: "s5".to_string(),
                title: "Launch Notepad".to_string(),
                action: StepAction::LaunchApp {
                    command: "notepad".to_string(),
                    args: vec![],
                },
                wait_after: Some(WaitCondition {
                    window_title_contains: Some("Notepad".to_string()),
                    element_name: None,
                    timeout_ms: 5000,
                    settle_ms: 350,
                }),
                save_to: None,
                optional: false,
            },
            SkillStep {
                id: "s6".to_string(),
                title: "Paste summary into Notepad".to_string(),
                action: StepAction::PasteClipboard,
                wait_after: None,
                save_to: None,
                optional: false,
            },
        ],
    );
    skill.defaults = BTreeMap::from([("url".to_string(), "https://news.ycombinator.com".to_string())]);
    skill.tags = vec!["browsing".to_string(), "notepad".to_string(), "llm".to_string()];
    skill
}

fn skill_quick_browse_search() -> Skill {
    let mut skill = Skill::new(
        "quick-browse-search",
        "100% offline Tier-1 browsing speed test: opens Edge to a search query and reads UIA window text (no LLM key needed).",
        vec![
            SkillStep {
                id: "s1".to_string(),
                title: "Launch Edge with search query".to_string(),
                action: StepAction::LaunchApp {
                    command: "msedge".to_string(),
                    args: vec!["https://www.bing.com/search?q={{query}}".to_string()],
                },
                wait_after: Some(WaitCondition {
                    window_title_contains: Some("Edge".to_string()),
                    element_name: None,
                    timeout_ms: 6000,
                    settle_ms: 800,
                }),
                save_to: None,
                optional: false,
            },
            SkillStep {
                id: "s2".to_string(),
                title: "Read visible browser text via Windows UIA".to_string(),
                action: StepAction::ReadWindowText {
                    window_title_contains: Some("Edge".to_string()),
                    max_chars: 3000,
                },
                wait_after: None,
                save_to: Some("search_screen_text".to_string()),
                optional: false,
            },
        ],
    );
    skill.defaults = BTreeMap::from([("query".to_string(), "SophtmaxDive+AI+automation".to_string())]);
    skill.tags = vec!["offline".to_string(), "browsing".to_string(), "tier1".to_string()];
    skill
}

fn skill_desktop_speed_bench() -> Skill {
    let mut skill = Skill::new(
        "desktop-speed-bench",
        "100% offline Tier-1 computer-use speed test: launches Notepad and writes a benchmark note in under 1 second (no LLM key needed).",
        vec![
            SkillStep {
                id: "s1".to_string(),
                title: "Prepare benchmark text on clipboard".to_string(),
                action: StepAction::SetClipboard {
                    text: "SophtmaxDive (sophtmax.com) — Tier-1 Native Rust Speed Test\nCompleted with 0 LLM calls and sub-second desktop automation.\n".to_string(),
                },
                wait_after: None,
                save_to: Some("bench_note".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s2".to_string(),
                title: "Launch Notepad".to_string(),
                action: StepAction::LaunchApp {
                    command: "notepad".to_string(),
                    args: vec![],
                },
                wait_after: Some(WaitCondition {
                    window_title_contains: Some("Notepad".to_string()),
                    element_name: None,
                    timeout_ms: 5000,
                    settle_ms: 300,
                }),
                save_to: None,
                optional: false,
            },
            SkillStep {
                id: "s3".to_string(),
                title: "Paste benchmark text into Notepad".to_string(),
                action: StepAction::PasteClipboard,
                wait_after: None,
                save_to: None,
                optional: false,
            },
        ],
    );
    skill.tags = vec!["offline".to_string(), "benchmark".to_string(), "tier1".to_string()];
    skill
}

fn skill_clipboard_ai_polish() -> Skill {
    let mut skill = Skill::new(
        "clipboard-ai-polish",
        "Reads whatever text is on your clipboard, polishes it into clear professional English via LLM, and puts it back on your clipboard.",
        vec![
            SkillStep {
                id: "s1".to_string(),
                title: "Read current clipboard text".to_string(),
                action: StepAction::GetClipboard,
                wait_after: None,
                save_to: Some("clip_in".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s2".to_string(),
                title: "Polish text with Tier-3 LLM".to_string(),
                action: StepAction::LlmTransform {
                    system: Some("Rewrite the user's text to be clear, concise, and professional. Return ONLY the rewritten text.".to_string()),
                    prompt: "{{clip_in}}".to_string(),
                    model: None,
                },
                wait_after: None,
                save_to: Some("clip_polished".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s3".to_string(),
                title: "Write polished text back to clipboard".to_string(),
                action: StepAction::SetClipboard {
                    text: "{{clip_polished}}".to_string(),
                },
                wait_after: None,
                save_to: None,
                optional: false,
            },
        ],
    );
    skill.tags = vec!["clipboard".to_string(), "productivity".to_string(), "llm".to_string()];
    skill
}
