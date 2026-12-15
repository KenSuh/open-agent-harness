use super::{Answer, AnswerSource, FileAction, FileChange, FileGroup};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolFact {
    pub name: String,
    pub requirement: String,
    pub purpose: String,
    pub display: String,
    pub url: String,
    pub note: String,
    pub manual: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInFact {
    pub name: String,
    pub check: String,
    pub login: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFact {
    pub kind: String,
    pub action: String,
    pub path: String,
    pub target: String,
    pub note: String,
    pub diff: String,
    pub before: Option<Vec<u8>>,
    pub data: Option<Vec<u8>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlazyFact {
    pub action: String,
    pub note: String,
    pub backup: String,
    pub digest: String,
    pub runs: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiFact {
    pub action: String,
    pub target: String,
    pub note: String,
    pub before: Option<Vec<u8>>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionFact {
    pub app: String,
    pub title: String,
    pub global_write: bool,
    pub display: Option<String>,
    pub instruction: String,
    pub source: String,
    pub key: String,
    pub check: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFact {
    pub agents: String,
    pub claude: String,
    pub lang: String,
    pub block_bytes: usize,
    pub target_agents: String,
    pub target_claude: String,
    pub agents_before: Option<Vec<u8>>,
    pub agents_after: Option<Vec<u8>>,
    pub claude_before: Option<Vec<u8>>,
    pub claude_after: Option<Vec<u8>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPlan {
    pub root: String,
    pub answers: Vec<(&'static str, Answer)>,
    pub notes: Vec<String>,
    pub tools: Vec<ToolFact>,
    pub tool_steps: Vec<ToolFact>,
    pub sign_ins: Vec<SignInFact>,
    pub files: Vec<FileChange>,
    pub aside_local: Option<FileChange>,
    pub aside_rule_agents: Option<String>,
    pub aside_rule_claude: Option<String>,
    pub aside_rule_bytes: usize,
    pub rules: RuleFact,
    pub hooks_chosen: bool,
    pub hooks: Vec<HookFact>,
    pub unlazy: Option<UnlazyFact>,
    pub ci: Option<CiFact>,
    pub apps: Vec<String>,
    pub companions: Vec<CompanionFact>,
    pub branch: String,
    pub how: String,
    pub jev: bool,
    pub skill_updates: bool,
    pub tool_updates: bool,
    pub map_state: String,
    pub map_reason: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub changed: usize,
    pub pending: Vec<String>,
    pub impact: String,
}

impl RenderPlan {
    pub fn changes(&self) -> usize {
        self.files
            .iter()
            .filter(|f| {
                matches!(
                    f.action,
                    FileAction::Create | FileAction::Replace | FileAction::Update
                )
            })
            .count()
            + usize::from(
                self.aside_rule_agents
                    .as_deref()
                    .unwrap_or(&self.rules.agents)
                    != "unchanged",
            )
            + usize::from(
                self.aside_rule_claude
                    .as_deref()
                    .unwrap_or(&self.rules.claude)
                    != "unchanged",
            )
            + usize::from(self.aside_local.as_ref().is_some_and(|f| {
                matches!(
                    f.action,
                    FileAction::Create | FileAction::Replace | FileAction::Update
                )
            }))
            + self.hooks.iter().filter(|h| h.action == "install").count()
            + usize::from(
                self.unlazy
                    .as_ref()
                    .is_some_and(|u| matches!(u.action.as_str(), "install" | "replace")),
            )
            + usize::from(
                self.ci
                    .as_ref()
                    .is_some_and(|c| matches!(c.action.as_str(), "create" | "replace")),
            )
            + self.tool_steps.iter().filter(|s| !s.manual).count()
    }
    pub fn map_action(&self) -> &'static str {
        match self.map_state.as_str() {
            "unavailable" => "unavailable",
            "missing" => "build",
            "stale" => "refresh",
            _ if self.changes() > 0 => "refresh",
            _ => "fresh",
        }
    }
}

fn metadata(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}
fn file_line(f: &FileChange) -> String {
    let shown = if !f.target.is_empty() && f.target != f.path {
        format!("{} -> {}", metadata(&f.path), metadata(&f.target))
    } else {
        metadata(&f.path)
    };
    format!(
        "  {:<10} {}{}",
        format!("{:?}", f.action).to_lowercase(),
        shown,
        if f.note.is_empty() {
            String::new()
        } else {
            format!(": {}", metadata(&f.note))
        }
    )
}
fn diff(path: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> Vec<String> {
    let (Some(a), Some(b)) = (before, after) else {
        return vec![];
    };
    if a == b {
        return vec![];
    }
    let (Ok(a), Ok(b)) = (std::str::from_utf8(a), std::str::from_utf8(b)) else {
        return vec![format!("             replaces {} bytes", a.len())];
    };
    let old: Vec<_> = a.lines().collect();
    let new: Vec<_> = b.lines().collect();
    if old == new {
        return vec![];
    }
    let mut out = vec![
        format!("             | --- a/{path}"),
        format!("             | +++ b/{path}"),
    ];
    out.push(format!(
        "             | @@ -1,{} +1,{} @@",
        old.len(),
        new.len()
    ));
    for line in old {
        out.push(format!("             | -{line}"))
    }
    for line in new {
        out.push(format!("             | +{line}"))
    }
    out
}
fn wrap(prefix: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = prefix.to_owned();
    for w in text.split(' ') {
        if line.len() + w.len() > 110 && line.trim() != "" {
            out.push(line.trim_end().to_owned());
            line = " ".repeat(prefix.len());
        }
        line.push_str(w);
        line.push(' ');
    }
    out.push(line.trim_end().to_owned());
    out
}
pub fn render_plan(p: &RenderPlan) -> Vec<String> {
    let mut l = vec![format!("Plan for {}:", metadata(&p.root))];
    let names = |k: &str| k.replace('_', "-");
    l.extend(wrap(
        "  Answers: ",
        &p.answers
            .iter()
            .map(|(k, a)| format!("{} {}", names(k), if a.value { "yes" } else { "no" }))
            .collect::<Vec<_>>()
            .join(", "),
    ));
    let mut sources = Vec::new();
    for (src, label) in [
        (AnswerSource::Flag, "your flags"),
        (AnswerSource::Asked, "your answers"),
        (AnswerSource::Config, ".oah/config.toml"),
        (
            AnswerSource::Default,
            "defaults, which a real run asks about",
        ),
    ] {
        let ks: Vec<_> = p
            .answers
            .iter()
            .filter(|(_, a)| a.source == src)
            .map(|(k, _)| names(k))
            .collect();
        if !ks.is_empty() {
            sources.push(format!("{label} ({})", ks.join(", ")));
        }
    }
    l.extend(wrap("  From: ", &sources.join("; ")));
    for n in &p.notes {
        l.push(format!("  Note: {}", metadata(n)))
    }
    l.push("Tools (each installs only after you confirm it, or with --yes; an app you chose above needs no second answer):".into());
    if p.tool_steps.is_empty() {
        l.push("  - every tool oah uses is installed".into())
    }
    for t in &p.tool_steps {
        l.push(format!(
            "  - {} ({}: {}): {}",
            metadata(&t.name),
            metadata(&t.requirement),
            metadata(&t.purpose),
            if t.manual {
                format!("install it yourself from {}", metadata(&t.url))
            } else {
                metadata(&t.display)
            }
        ));
        if !t.note.is_empty() {
            l.push(format!("      {}", metadata(&t.note)))
        }
    }
    l.push(
        "Sign-ins (each tool's own status command; oah never sees a password, key or token):"
            .into(),
    );
    for s in &p.sign_ins {
        l.push(format!("  - {}: checked with `{}`; when you are signed out, init shows `{}` to run in your own terminal",metadata(&s.name),metadata(&s.check),metadata(&s.login)))
    }
    l.push("Files:".into());
    for f in p.files.iter().filter(|f| f.group != FileGroup::Gitignore) {
        l.push(file_line(f));
        l.extend(diff(
            &metadata(&f.path),
            f.before.as_deref(),
            f.data.as_deref(),
        ))
    }
    l.push(
        "Managed content (changed in place; everything else in these files stays as it is):".into(),
    );
    let (agents_action, claude_action) = if p.apps.iter().any(|app| app == "aside") {
        (
            p.aside_rule_agents.as_deref().unwrap_or(&p.rules.agents),
            p.aside_rule_claude.as_deref().unwrap_or(&p.rules.claude),
        )
    } else {
        (p.rules.agents.as_str(), p.rules.claude.as_str())
    };
    for (n, a, target, before, after, what) in [
        (
            "AGENTS.md",
            agents_action,
            &p.rules.target_agents,
            &p.rules.agents_before,
            &p.rules.agents_after,
            format!(
                "the oah rules block ({}, {} bytes)",
                p.rules.lang, p.rules.block_bytes
            ),
        ),
        (
            "CLAUDE.md",
            claude_action,
            &p.rules.target_claude,
            &p.rules.claude_before,
            &p.rules.claude_after,
            "the @AGENTS.md import line".into(),
        ),
    ] {
        let shown = if target != n {
            format!("{n} -> {}", metadata(target))
        } else {
            n.into()
        };
        l.push(format!("  {a:<10} {shown}: {what}"));
        l.extend(diff(n, before.as_deref(), after.as_deref()));
    }
    for f in p.files.iter().filter(|f| f.group == FileGroup::Gitignore) {
        l.push(file_line(f));
        l.extend(diff(
            &metadata(&f.path),
            f.before.as_deref(),
            f.data.as_deref(),
        ))
    }
    if !p.apps.iter().all(|a| a != "aside") {
        l.push(format!(
            "  if Aside gets registered, its web rules go into {} and the AGENTS.md block",
            crate::rules::LOCAL_RULES
        ));
        if let Some(f) = &p.aside_local {
            l.push(file_line(f));
            l.extend(diff(
                &metadata(&f.path),
                f.before.as_deref(),
                f.data.as_deref(),
            ));
        }
        l.push(format!("  {:<10} AGENTS.md: conditional Aside block ({} bytes); original planned file required", p.aside_rule_agents.as_deref().unwrap_or("unchanged"), p.aside_rule_bytes));
    }
    l.push("Hooks:".into());
    if !p.hooks_chosen {
        l.push("  none chosen; `oah hooks install <kind>` adds one later".into())
    }
    for h in &p.hooks {
        let shown = if !h.target.is_empty() && h.target != h.path {
            format!("{} -> {}", metadata(&h.path), metadata(&h.target))
        } else {
            metadata(&h.path)
        };
        l.push(format!(
            "  {:<10} {}{}",
            h.action,
            h.kind,
            if h.path.is_empty() {
                String::new()
            } else {
                format!(" ({shown})")
            },
        ));
        if !h.note.is_empty() {
            let i = l.len() - 1;
            l[i].push_str(&format!(": {}", metadata(&h.note)))
        }
        let d = diff(&h.path, h.before.as_deref(), h.data.as_deref());
        l.extend(d);
        if h.diff.len() > 0 && h.before.is_none() {
            l.extend(h.diff.lines().map(|x| format!("             | {x}")));
        }
    }
    l.push("unlazy:".into());
    if let Some(u) = &p.unlazy {
        l.push(format!("  {:<10} {}", u.action, metadata(&u.note)));
        if !u.backup.is_empty() {
            l.push(format!(
                "             backup position unlazy (sha256 {}); restore by hand if needed",
                u.digest
            ))
        }
        for c in &u.runs {
            l.push(format!("             runs: {}", metadata(c)))
        }
        if !u.runs.is_empty() {
            l.push("             (private 0700 Git state staging; verified files are published individually. Staging is retained in <git common dir>/oah/staging/ for manual cleanup)".into())
        }
    } else {
        l.push(
            "  not chosen; gate commands need it (`oah init --with-unlazy` installs it later)"
                .into(),
        )
    }
    l.push("CI starter:".into());
    if let Some(c) = &p.ci {
        l.push(format!(
            "  {:<10} {}{}",
            c.action,
            metadata(&c.target),
            if c.note.is_empty() {
                String::new()
            } else {
                format!(": {}", metadata(&c.note))
            }
        ));
        if let Some(before) = &c.before {
            l.extend(diff(
                ".github/workflows/oah-ci.yml",
                Some(before),
                Some(c.text.as_bytes()),
            ))
        } else if c.action == "create" {
            l.extend(
                c.text
                    .trim_end_matches('\n')
                    .lines()
                    .map(|x| format!("             | {x}")),
            )
        }
    } else {
        l.push("  not chosen; `oah ci init` writes it later".into())
    }
    l.push("Companion apps:".into());
    if p.apps.is_empty() {
        l.push("  none chosen".into())
    }
    for (i, c) in p.companions.iter().enumerate() {
        l.push(format!(
            "  {}. {}: {}{}; asks first",
            i + 1,
            c.app,
            c.title,
            if c.global_write {
                " [global: changes files in your user folder]"
            } else {
                ""
            }
        ));
        if let Some(d) = &c.display {
            l.push(format!("       runs: {}", metadata(d)))
        } else {
            l.push(format!("       you do it: {}", metadata(&c.instruction)))
        }
        l.push(format!("       source: {}", metadata(&c.source)));
        if let Some(check) = &c.check {
            l.push(format!(
                "       check first: {}; skip when already present; leave pending if unverified",
                metadata(check)
            ))
        }
    }
    l.push("Settings:".into());
    l.push(format!(
        "  default branch: {} ({})",
        metadata(&p.branch),
        metadata(&p.how)
    ));
    l.push(format!(
        "  Jev re-ranker: {}",
        if p.jev {
            "on, with your consent"
        } else {
            "off"
        }
    ));
    l.push(format!(
        "  skill updates: {}",
        if p.skill_updates {
            "on, checked at most once a day"
        } else {
            "off"
        }
    ));
    l.push(format!(
        "  tool updates: {}; MCP servers are never changed",
        if p.tool_updates {
            "on, after oah finish when no task is active, at most once a day"
        } else {
            "off"
        }
    ));
    l.push("Impact map:".into());
    l.push(match p.map_action() {
        "build" => "  build the first map after everything above is written".into(),
        "refresh" => format!(
            "  refresh it after everything above is written ({})",
            metadata(&p.map_reason)
        ),
        "fresh" => "  fresh; nothing to do".into(),
        _ => format!(
            "  unavailable: {} Init still finishes the rest.",
            metadata(&p.map_reason)
        ),
    });
    l
}
pub fn summary(o: &Outcome) -> (Vec<String>, u8) {
    let mut l = vec![String::new()];
    if !o.pending.is_empty() {
        l.push("Some steps are not done yet; each one says above what to do. Then run oah init again: it changes only what is still missing.".into());
        l.push(format!(
            "OAH_INIT_INCOMPLETE changed={} impact={} pending={}",
            o.changed,
            o.impact,
            o.pending.join(",")
        ));
        (l, 1)
    } else if o.changed == 0 && matches!(o.impact.as_str(), "fresh" | "unavailable") {
        l.push(if o.impact=="fresh"{"Nothing to change: every file is in place and the impact map is fresh.".into()}else{"Nothing to change: every file is in place; the impact map is still unavailable (see above).".into()});
        l.push(format!("OAH_INIT_UNCHANGED impact={}", o.impact));
        (l, 0)
    } else {
        if o.changed == 0 {
            l.push(format!(
                "Every file was already in place; only the impact map was {}.",
                o.impact
            ))
        } else {
            l.push("Next: review and commit the new files, then start a task with `oah packet new <task>`.".into())
        }
        l.push(format!(
            "OAH_INIT_DONE changed={} impact={}",
            o.changed, o.impact
        ));
        (l, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            tools: vec![],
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
            hooks_chosen: false,
            hooks: vec![],
            unlazy: None,
            ci: None,
            apps: vec![],
            companions: vec![],
            aside_local: None,
            aside_rule_agents: None,
            aside_rule_claude: None,
            aside_rule_bytes: 0,
            branch: "main".into(),
            how: "current branch".into(),
            jev: false,
            skill_updates: true,
            tool_updates: false,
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
