mod diff;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use diff::changed_lines;
mod facts;
pub(super) mod preview;
mod sections;

pub use facts::{
    AsideFact, CiFact, CompanionFact, HookFact, Outcome, RenderPlan, RuleFact, SignInFact,
    ToolFact, UnlazyFact,
};

use super::AnswerSource;
use crate::intent::python_space;
use preview::metadata;

fn wrap(prefix: &str, text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = prefix.to_owned();
    for word in text.split(' ') {
        if current.chars().count() + word.chars().count() > 110
            && !current.trim_matches(python_space).is_empty()
        {
            lines.push(current.trim_end_matches(python_space).to_owned());
            current = " ".repeat(prefix.chars().count());
        }
        current.push_str(word);
        current.push(' ');
    }
    lines.push(current.trim_end_matches(python_space).to_owned());
    lines
}

fn indented<'a>(text: &'a str, prefix: &'a str) -> impl Iterator<Item = String> + 'a {
    (!text.is_empty())
        .then_some(text)
        .into_iter()
        .flat_map(|text| text.trim_end_matches('\n').split('\n'))
        .map(move |line| format!("{prefix}{line}"))
}

pub fn render_plan(plan: &RenderPlan) -> Vec<String> {
    let mut lines = vec![format!("Plan for {}:", metadata(&plan.root))];
    let names = |key: &str| key.replace('_', "-");
    let answers = plan
        .answers
        .iter()
        .map(|(key, answer)| format!("{} {}", names(key), if answer.value { "yes" } else { "no" }))
        .collect::<Vec<_>>()
        .join(", ");
    lines.extend(wrap("  Answers: ", &answers));

    let mut sources = Vec::new();
    for (source, label) in [
        (AnswerSource::Flag, "your flags"),
        (AnswerSource::Asked, "your answers"),
        (AnswerSource::Config, ".oah/config.toml"),
        (
            AnswerSource::Default,
            "defaults, which a real run asks about",
        ),
    ] {
        let keys: Vec<_> = plan
            .answers
            .iter()
            .filter(|(_, answer)| answer.source == source)
            .map(|(key, _)| names(key))
            .collect();
        if !keys.is_empty() {
            sources.push(format!("{label} ({})", keys.join(", ")));
        }
    }
    lines.extend(wrap("  From: ", &sources.join("; ")));
    lines.extend(plan.notes.iter().map(|note| format!("  Note: {note}")));

    sections::tools(&mut lines, plan);
    sections::files(&mut lines, plan);
    sections::hooks(&mut lines, plan);
    sections::unlazy(&mut lines, plan);
    sections::ci(&mut lines, plan);
    sections::companions(&mut lines, plan);

    lines.push("Settings:".into());
    lines.push(format!(
        "  default branch: {} ({})",
        metadata(&plan.branch),
        metadata(&plan.how)
    ));
    lines.push(format!(
        "  Jev re-ranker: {}",
        if plan.chosen("jev") {
            "on, with your consent"
        } else {
            "off"
        }
    ));
    lines.push(format!(
        "  skill updates: {}",
        if plan.chosen("skill_updates") {
            "on, checked at most once a day"
        } else {
            "off"
        }
    ));
    lines.push(format!(
        "  tool updates: {}; automated tool updates never change MCP servers",
        if plan.chosen("tool_updates") {
            "on, after oah finish when no task is active, at most once a day"
        } else {
            "off"
        }
    ));
    lines.push("Impact map:".into());
    lines.push(match plan.map_action() {
        "build" => "  build the first map after everything above is written".into(),
        "refresh" => format!(
            "  refresh it after everything above is written ({})",
            plan.map_reason
        ),
        "unavailable" => format!(
            "  unavailable: {} Init still finishes the rest.",
            plan.map_reason
        ),
        _ => "  fresh; nothing to do".into(),
    });
    lines
}

pub fn summary(outcome: &Outcome) -> (Vec<String>, u8) {
    let mut lines = vec![String::new()];
    let Outcome {
        changed,
        pending,
        impact,
    } = outcome;
    if !pending.is_empty() {
        lines.push("Some steps are not done yet; each one says above what to do. Then run oah init again: it changes only what is still missing.".into());
        lines.push(format!(
            "OAH_INIT_INCOMPLETE changed={changed} impact={impact} pending={}",
            pending.join(",")
        ));
        return (lines, 1);
    }
    if *changed == 0 && matches!(impact.as_str(), "fresh" | "unavailable") {
        lines.push(if impact == "fresh" {
            "Nothing to change: every file is in place and the impact map is fresh.".into()
        } else {
            "Nothing to change: every file is in place; the impact map is still unavailable (see above).".into()
        });
        lines.push(format!("OAH_INIT_UNCHANGED impact={impact}"));
    } else {
        if *changed == 0 {
            lines.push(format!(
                "Every file was already in place; only the impact map was {impact}."
            ));
        } else {
            lines.push("Next: review and commit the new files, then start a task with `oah packet new <task>`.".into());
        }
        lines.push(format!("OAH_INIT_DONE changed={changed} impact={impact}"));
    }
    (lines, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init::{Answer, FileAction, FileChange, FileGroup};

    fn plan() -> RenderPlan {
        RenderPlan {
            root: "프로젝트".into(),
            answers: vec![(
                "agents",
                Answer {
                    value: true,
                    source: AnswerSource::Flag,
                },
            )],
            notes: vec![],
            tool_steps: vec![],
            sign_ins: vec![],
            files: vec![],
            rules: RuleFact {
                agents: "unchanged".into(),
                claude: "unchanged".into(),
                lang: "ko".into(),
                block_bytes: 0,
                target_agents: "AGENTS.md".into(),
                target_claude: "CLAUDE.md".into(),
                agents_before: None,
                agents_after: None,
                claude_before: None,
                claude_after: None,
            },
            hooks: vec![],
            unlazy: None,
            ci: None,
            apps: vec![],
            companions: vec![],
            aside: None,
            branch: "main".into(),
            how: "current branch".into(),
            map_state: "fresh".into(),
            map_reason: String::new(),
        }
    }

    #[test]
    fn unicode_metadata_and_unchanged_summary_are_rendered() {
        let p = plan();
        assert_eq!(p.changes(), 0);
        assert_eq!(p.map_action(), "fresh");
        let lines = render_plan(&p);
        assert!(lines[0].contains("프로젝트"));
        assert!(lines.contains(&"  Answers: agents yes".into()));
        assert!(lines.contains(&"  From: your flags (agents)".into()));
        assert_eq!(
            summary(&Outcome {
                changed: 0,
                pending: vec![],
                impact: "fresh".into()
            }),
            (
                vec![
                    String::new(),
                    "Nothing to change: every file is in place and the impact map is fresh.".into(),
                    "OAH_INIT_UNCHANGED impact=fresh".into()
                ],
                0
            )
        );
    }

    #[test]
    fn partial_outcome_preserves_pending_and_exit_code() {
        assert_eq!(summary(&Outcome { changed: 2, pending: vec!["hooks".into(), "ci".into()], impact: "stale".into() }), (vec![String::new(), "Some steps are not done yet; each one says above what to do. Then run oah init again: it changes only what is still missing.".into(), "OAH_INIT_INCOMPLETE changed=2 impact=stale pending=hooks,ci".into()], 1));
    }

    #[test]
    fn changed_plan_and_refresh_summary_are_counted() {
        let mut p = plan();
        p.files.push(FileChange {
            path: ".graphifyignore".into(),
            action: FileAction::Create,
            group: FileGroup::Graph,
            data: Some(b"ignored\n".to_vec()),
            before: None,
            note: String::new(),
            target: String::new(),
        });
        assert_eq!(p.changes(), 1);
        assert_eq!(p.map_action(), "refresh");
        assert_eq!(
            summary(&Outcome {
                changed: 1,
                pending: vec![],
                impact: "built".into()
            })
            .1,
            0
        );
        assert!(
            summary(&Outcome {
                changed: 1,
                pending: vec![],
                impact: "built".into()
            })
            .0[2]
                .contains("OAH_INIT_DONE changed=1 impact=built")
        );
    }
}
