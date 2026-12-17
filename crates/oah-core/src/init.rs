mod agent_files;
#[cfg(any(target_os = "macos", windows))]
mod apply;
mod hook_plan;
mod plan_files;
mod preview;
pub mod render;
mod session_start;
pub use session_start::session_start;

pub use crate::hooks::HookKind;
pub use agent_files::{
    AgentFile, Classification, TierAgents, agent_files, agent_text, classify, tier_agents,
};
pub(crate) use agent_files::{FOOTER as INTENT_FOOTER, agent_path};
#[cfg(any(target_os = "macos", windows))]
pub use apply::apply_local;
pub use hook_plan::{HookAction, HookBackup, HookStep, plan_hooks};
pub use plan_files::{
    FileAction, FileChange, FileGroup, FilePlanError, FilePlanOptions, plan_files,
};
pub use preview::{PreviewError, preview};

use crate::config::{
    ConfigError, JEV_PROVIDER, SourceConfig, SourceTable, SourceValue, Table, Value,
};
use crate::intent::python_space;
use crate::project_tools::jev_project::rerank_settings;
use crate::rules::eol_of;
use crate::rules::{self, BlockBodies, RulesError, RulesFiles, RulesInput, RulesPlan};
use chrono::NaiveDate;
use regex::{Captures, Regex};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::str::Utf8Error;
use std::sync::LazyLock;

const CONFIG: &str = include_str!("../../../src/oah/templates/init/config.toml");
const RERANK_ON: &str = include_str!("../../../src/oah/templates/init/rerank-on.toml");
const RERANK_OFF: &str = include_str!("../../../src/oah/templates/init/rerank-off.toml");
const GITIGNORE: &str = include_str!("../../../src/oah/templates/init/gitignore.txt");
const OBSIDIAN_IGNORE: &str =
    include_str!("../../../src/oah/templates/obsidian/gitignore-snippet.txt");
const UNLAZY_IGNORE: &str = "# The project copy of unlazy that oah init installed; it is a git checkout of its own.\n.agents/skills/unlazy/\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Question {
    pub key: &'static str,
    pub title: &'static str,
    pub what: &'static str,
    pub prompt: &'static str,
    /// The answer on Enter. Jev requires an explicit response.
    pub default: Option<bool>,
    pub recorded: bool,
}

impl Question {
    pub fn flag_yes(self) -> String {
        format!("--with-{}", self.key.replace('_', "-"))
    }

    pub fn flag_no(self) -> String {
        format!("--without-{}", self.key.replace('_', "-"))
    }
}

pub const QUESTIONS: [Question; 10] = [
    Question {
        key: "agents",
        title: "Tier agents",
        what: "Writes .claude/agents/oah-low, -medium, -high and -max.md: Claude Code \
               subagents whose model and effort follow the difficulty tier in .oah/config.toml.",
        prompt: "Add the tier agents?",
        default: Some(true),
        recorded: false,
    },
    Question {
        key: "hooks",
        title: "Hooks",
        what: "Adds oah's hooks: the Claude Code Stop and SessionStart hooks in \
               .claude/settings.local.json, and the git pre-commit, post-commit, post-merge and pre-push hooks. \
               The plan shows each change first.",
        prompt: "Install the hooks?",
        default: Some(true),
        recorded: false,
    },
    Question {
        key: "unlazy",
        title: "unlazy, the gate checker",
        what: "Downloads unlazy from GitHub into .agents/skills/unlazy at the \
               commit oah is tested with, and checks its commit and file digests. Gates need it; it runs on \
               Node.js.",
        prompt: "Install unlazy?",
        default: Some(true),
        recorded: false,
    },
    Question {
        key: "graph",
        title: "Knowledge graph",
        what: "Writes .graphifyignore for graphify (install graphify with \
               `uv tool install graphifyy`); build the graph later with `oah graph update`.",
        prompt: "Write .graphifyignore?",
        default: Some(false),
        recorded: false,
    },
    Question {
        key: "ci",
        title: "CI starter",
        what: "Writes .github/workflows/oah-ci.yml: your tests on GitHub Actions plus a secret \
               scan, shown in full first. Actions minutes on a private repository can cost money.",
        prompt: "Write the CI starter?",
        default: Some(false),
        recorded: false,
    },
    Question {
        key: "orca",
        title: "Orca (optional app)",
        what: "Orca runs coding agents side by side in isolated git worktrees. \
               Installs the app from its official source and asks before each setup step.",
        prompt: "Set up Orca?",
        default: Some(false),
        recorded: false,
    },
    Question {
        key: "aside",
        title: "Aside (optional app)",
        what: "Aside is a browser with an AI agent that Claude Code and Codex use \
               for web tasks through MCP. Installs it from its official source and asks before each setup step.",
        prompt: "Set up Aside?",
        default: Some(false),
        recorded: false,
    },
    Question {
        key: "jev",
        title: "TypeSafe Jev re-ranker (recommended)",
        what: "Jev re-orders the skills and impact results that oah's \
               fixed rules chose; it never adds or drops one. It also judges how hard each task is, and its tier sets \
               the call's tier, never below the floor. Cost: TypeSafe may charge for each request. Data sent: the task \
               kind, the query, and each candidate's name and description (up to 200 characters); to judge difficulty, \
               the four difficulty axes, the task's Intent text (or your request before an Intent exists) and its \
               Scope paths, up to 16,000 characters in all, never code or file contents. Your key is \
               read at run time from ${TYPESAFE_API_KEY} or the OS keychain; oah never asks for it or stores it, and \
               without it Jev stays off. Your answer is recorded in .oah/config.toml.",
        prompt: "Turn on Jev? Yes is recommended. Type y or n:",
        default: None,
        recorded: true,
    },
    Question {
        key: "skill_updates",
        title: "Skill updates",
        what: "Keeps oah's own skill cache current automatically, checked at most \
               once a day. Your project's skill folders never change on their own.",
        prompt: "Turn on automatic skill updates?",
        default: Some(true),
        recorded: true,
    },
    Question {
        key: "tool_updates",
        title: "Tool updates (recommended)",
        what: "Runs each tool's own update command when no task is \
               active; MCP servers are never changed. After oah finish leaves no task or run in flight, at most once a \
               day: claude update, codex update and Claude Code plugin and marketplace updates, each result checked \
               by reading what is installed. Codex plugins are updated manually; oah's skills keep their own daily \
               check (oah skills update). Your answer is recorded in .oah/config.toml.",
        prompt: "Keep Claude Code, Codex and Claude Code plugins up to date after your work finishes?",
        default: Some(true),
        recorded: true,
    },
];

const ASK_ATTEMPTS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerSource {
    Flag,
    Asked,
    Config,
    Default,
}

impl AnswerSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Asked => "asked",
            Self::Config => "config",
            Self::Default => "default",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub value: bool,
    pub source: AnswerSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedAnswers {
    pub jev: bool,
    pub skill_updates: bool,
    pub tool_updates: bool,
}

impl RecordedAnswers {
    fn for_question(self, question: Question) -> Option<bool> {
        match question.key {
            "jev" => Some(self.jev),
            "skill_updates" => Some(self.skill_updates),
            "tool_updates" => Some(self.tool_updates),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerError {
    pub code: &'static str,
    pub exit_code: u8,
    pub message: String,
}

impl fmt::Display for AnswerError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AnswerError {}

pub type Answers = Vec<(&'static str, Answer)>;

/// Resolves answers in question order. Pass recorded settings only when keeping the existing config.
/// The caller owns prompt input and output. A dry run never calls either callback.
pub fn resolve_answers(
    given: &BTreeMap<String, bool>,
    recorded: Option<RecordedAnswers>,
    interactive: bool,
    dry_run: bool,
    mut ask: impl FnMut(&str) -> Option<String>,
    mut out: impl FnMut(&str),
) -> Result<Answers, AnswerError> {
    let resolved = |question: Question| {
        recorded
            .and_then(|answers| answers.for_question(question))
            .map(|value| Answer {
                value,
                source: AnswerSource::Config,
            })
            .or_else(|| {
                given.get(question.key).map(|&value| Answer {
                    value,
                    source: AnswerSource::Flag,
                })
            })
    };
    if !interactive && !dry_run {
        let open: Vec<_> = QUESTIONS
            .into_iter()
            .filter(|&question| resolved(question).is_none())
            .collect();
        if !open.is_empty() {
            let flags = open
                .iter()
                .map(|q| format!("{} or {}", q.flag_yes(), q.flag_no()))
                .collect::<Vec<_>>()
                .join("; ");
            let titles = open.iter().map(|q| q.title).collect::<Vec<_>>().join(", ");
            return Err(AnswerError {
                code: "OAH_INIT_ANSWERS_REQUIRED",
                exit_code: 2,
                message: format!(
                    "oah init has no terminal to ask in, and these questions have no answer: {titles}. Nothing was changed. \
                     Run it again with one flag for each: {flags}. `oah init --dry-run` shows the plan first."
                ),
            });
        }
    }
    QUESTIONS
        .into_iter()
        .map(|question| {
            let answer = match resolved(question) {
                Some(answer) => answer,
                None if dry_run => Answer {
                    value: question.default.unwrap_or(false),
                    source: AnswerSource::Default,
                },
                None => Answer {
                    value: ask_question(question, &mut ask, &mut out)?,
                    source: AnswerSource::Asked,
                },
            };
            Ok((question.key, answer))
        })
        .collect()
}

fn ask_question(
    question: Question,
    ask: &mut impl FnMut(&str) -> Option<String>,
    out: &mut impl FnMut(&str),
) -> Result<bool, AnswerError> {
    let yes = question.flag_yes();
    let no = question.flag_no();
    out("");
    out(&format!("{} ({yes} or {no})", question.title));
    out(&format!("  {}", question.what));
    let choices = match question.default {
        Some(true) => " [Y/n]",
        Some(false) => " [y/N]",
        None => "",
    };
    let prompt = format!("  {}{choices} ", question.prompt);
    let no_answer = |message| AnswerError {
        code: "OAH_INIT_NO_ANSWER",
        exit_code: 1,
        message,
    };
    for _ in 0..ASK_ATTEMPTS {
        let Some(reply) = ask(&prompt) else {
            return Err(no_answer(format!(
                "the input ended before every question had an answer, so nothing was changed. \
                 Run oah init again, or answer this one with {yes} or {no}"
            )));
        };
        match reply.trim_matches(python_space).to_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            "" if question.default.is_some() => return Ok(question.default.unwrap_or(false)),
            _ => out("  Please type y or n."),
        }
    }
    Err(no_answer(format!(
        "no y or n for {}, so nothing was changed. Run oah init again, or pass {yes} or {no}",
        question.title
    )))
}

/// Explains when the existing config took precedence over a conflicting flag, in question order.
pub fn recorded_override_notes(
    answers: &[(&'static str, Answer)],
    given: &BTreeMap<String, bool>,
) -> Vec<String> {
    answers.iter().filter_map(|(key, answer)| {
        let &flag = given.get(*key)?;
        if answer.source != AnswerSource::Config || flag == answer.value {
            return None;
        }
        let prefix = if flag { "with" } else { "without" };
        Some(format!(
            "--{prefix}-{} was not applied: .oah/config.toml already records this answer, and init \
             does not edit an existing config. Edit the file, or pass --force to rewrite it.",
            key.replace('_', "-")
        ))
    }).collect()
}

/// Reads the three init switches from a parsed config, using the release defaults for older files.
pub fn recorded_answers(config: &SourceConfig) -> Result<RecordedAnswers, ConfigError> {
    let rerank = rerank_settings(config)?;
    let skills = config.section("skills", &skills_defaults().into())?;
    let updates = config.section(
        "updates",
        &table([
            ("after_finish", Value::Boolean(false)),
            ("interval_hours", Value::Float(24.0)),
            ("timeout_seconds", Value::Float(600.0)),
        ])
        .into(),
    )?;
    Ok(RecordedAnswers {
        jev: scalar(&rerank, "enabled").and_then(Value::as_bool) == Some(true)
            && scalar(&rerank, "provider").and_then(Value::as_str) == Some(JEV_PROVIDER),
        skill_updates: scalar(&skills, "auto_update").and_then(Value::as_bool) == Some(true),
        tool_updates: scalar(&updates, "after_finish").and_then(Value::as_bool) == Some(true),
    })
}

fn scalar<'a>(settings: &'a SourceTable, key: &str) -> Option<&'a Value> {
    match settings.get(key) {
        Some(SourceValue::Value(leaf)) => Some(leaf.value()),
        _ => None,
    }
}

fn table(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Table {
    let mut table = Table::new();
    for (key, value) in entries {
        table.insert(key, value);
    }
    table
}

pub(crate) fn skills_defaults() -> Table {
    let file_kinds = [
        ".py", ".pyi", ".js", ".mjs", ".cjs", ".ts", ".mts", ".cts", ".tsx", ".jsx", ".md", ".mdx",
        ".sql", ".sh", ".bash", ".zsh", ".ps1", ".psm1", ".toml", ".json", ".yml", ".yaml", ".go",
        ".rs", ".java", ".kt", ".swift", ".c", ".h", ".cpp", ".cc", ".hpp", ".cs", ".rb", ".php",
        ".html", ".css", ".scss", ".web", ".vue", ".svelte",
    ];
    let discovery = table([
        ("enabled", Value::Boolean(true)),
        ("provider", Value::from("skills-sh")),
        ("cache_hours", Value::Float(24.0)),
        ("max_queries", Value::Integer(4)),
        ("license_allow", Value::Array(Vec::new())),
    ]);
    table([
        ("mode", Value::from("reference")),
        ("telemetry", Value::Boolean(true)),
        ("attach_max_bytes", Value::Integer(65536)),
        ("exclude", Value::Array(Vec::new())),
        ("extra_rules", Value::Array(Vec::new())),
        (
            "file_kinds",
            Value::Table(table(file_kinds.map(|key| (key, Value::from(""))))),
        ),
        ("rules", Value::Array(Vec::new())),
        ("discovery", Value::Table(discovery)),
        ("codex_plugin_cache", Value::Boolean(false)),
        ("update_interval_days", Value::Integer(1)),
        ("auto_update", Value::Boolean(true)),
        ("size_jump_ratio", Value::Float(2.0)),
        ("size_jump_min_bytes", Value::Integer(262144)),
        ("pins", Value::Array(Vec::new())),
    ])
}

fn template(source: &str, values: &[(&str, &str)]) -> String {
    static PLACEHOLDER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{\{([A-Z_]+)\}\}").expect("template placeholder"));
    PLACEHOLDER
        .replace_all(&source.replace("\r\n", "\n"), |captures: &Captures<'_>| {
            values
                .iter()
                .find(|(key, _)| *key == &captures[1])
                .expect("known init template field")
                .1
        })
        .into_owned()
}

/// Renders the packaged project configuration with LF endings and one-pass substitutions.
pub fn render_config(
    branch: &str,
    how: &str,
    settings: RecordedAnswers,
    today: NaiveDate,
) -> String {
    let rerank = template(
        if settings.jev { RERANK_ON } else { RERANK_OFF },
        &[("DATE", &today.to_string())],
    );
    let branch = serde_json::to_string(branch).expect("JSON string");
    template(
        CONFIG,
        &[
            ("DEFAULT_BRANCH", &branch),
            ("BRANCH_HOW", how),
            (
                "AUTO_UPDATE",
                if settings.skill_updates {
                    "true"
                } else {
                    "false"
                },
            ),
            (
                "AFTER_FINISH",
                if settings.tool_updates {
                    "true"
                } else {
                    "false"
                },
            ),
            ("RERANK", &rerank),
        ],
    )
}

/// Resolves the branch and its provenance from captured Git output. Failed Git commands have no output.
pub fn default_branch(mut git: impl FnMut(&[&str]) -> Option<String>) -> (String, String) {
    let mut read = |args: &[&str]| {
        git(args)
            .unwrap_or_default()
            .trim_matches(python_space)
            .to_owned()
    };
    let remotes = read(&["remote"]);
    let remotes: Vec<_> = remotes
        .split(python_space)
        .filter(|remote| !remote.is_empty())
        .collect();
    let remote = if remotes.contains(&"origin") {
        Some("origin")
    } else if let [remote] = remotes.as_slice() {
        Some(*remote)
    } else {
        None
    };
    if let Some(remote) = remote {
        let head = read(&[
            "symbolic-ref",
            "--quiet",
            "--short",
            &format!("refs/remotes/{remote}/HEAD"),
        ]);
        if let Some(branch) = head
            .strip_prefix(&format!("{remote}/"))
            .filter(|branch| !branch.is_empty())
        {
            return (branch.to_owned(), format!("from {remote}/HEAD"));
        }
        for name in ["main", "master"] {
            if !read(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/{remote}/{name}"),
            ])
            .is_empty()
            {
                return (name.into(), format!("from {remote}/{name}"));
            }
        }
    }
    for name in ["main", "master"] {
        if !read(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{name}"),
        ])
        .is_empty()
        {
            return (name.into(), format!("the local {name} branch"));
        }
    }
    let current = read(&["symbolic-ref", "--quiet", "--short", "HEAD"]);
    if current.is_empty() {
        (
            "main".into(),
            "a default, because HEAD names no branch".into(),
        )
    } else {
        (current, "the current branch".into())
    }
}

/// Plans the localized managed rules from already captured, separate files.
pub fn plan_rules(files: &RulesFiles, lang: Option<&str>) -> Result<RulesPlan, RulesError> {
    let bodies = BlockBodies {
        en: include_str!("../../../src/oah/templates/rules/block.en.md").replace("\r\n", "\n"),
        ko: include_str!("../../../src/oah/templates/rules/block.ko.md").replace("\r\n", "\n"),
    };
    rules::plan(&RulesInput {
        files,
        lang,
        bodies: &bodies,
    })
}

/// Appends only missing rules using the first existing line ending. A complete list needs no update.
pub fn add_gitignore_entries(
    data: Option<&[u8]>,
    unlazy_copy: bool,
) -> Result<Option<Vec<u8>>, Utf8Error> {
    let data = data.unwrap_or_default();
    let present: HashSet<_> = python_lines(std::str::from_utf8(data)?)
        .map(|line| line.trim_matches(python_space))
        .collect();
    let eol = eol_of(data).as_str().as_bytes();
    let mut block = Vec::new();
    for source in gitignore_sources(unlazy_copy) {
        let mut comment = None;
        for line in source.lines() {
            if line.starts_with('#') {
                comment = Some(line);
            } else {
                let entry = line.trim_matches(python_space);
                if !entry.is_empty() && !present.contains(entry) {
                    if let Some(header) = comment.take() {
                        block.extend_from_slice(header.as_bytes());
                        block.extend_from_slice(eol);
                    }
                    block.extend_from_slice(entry.as_bytes());
                    block.extend_from_slice(eol);
                }
            }
        }
    }
    if block.is_empty() {
        return Ok(None);
    }
    let mut out = data.to_vec();
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.extend_from_slice(eol);
    }
    if out
        .iter()
        .any(|&byte| !matches!(byte, b' ' | b'\t'..=b'\r'))
        && !out
            .strip_suffix(eol)
            .is_some_and(|before| before.ends_with(eol))
    {
        out.extend_from_slice(eol);
    }
    out.extend(block);
    Ok(Some(out))
}

fn gitignore_sources(unlazy_copy: bool) -> impl Iterator<Item = &'static str> {
    [GITIGNORE, OBSIDIAN_IGNORE]
        .into_iter()
        .chain(unlazy_copy.then_some(UNLAZY_IGNORE))
}

fn python_lines(text: &str) -> impl Iterator<Item = &str> {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\r\n|[\n\r\x0b\x0c\x1c-\x1e\x85\u2028\u2029]").expect("Python line breaks")
    });
    let mut lines = BREAK.split(text).peekable();
    std::iter::from_fn(move || {
        let line = lines.next()?;
        (!line.is_empty() || lines.peek().is_some()).then_some(line)
    })
}
