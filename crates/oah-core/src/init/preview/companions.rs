use std::{path::Path, sync::LazyLock};

use regex::Regex;

use crate::{
    init::render::{CompanionFact, preview::metadata},
    intent::python_space,
    paths::Env,
};

const ORCA_CLI: &str = "https://www.onorca.dev/docs/cli/overview";
const ORCA_PROJECT: &str = "orca project setup-existing-folder --help";
const ASIDE_DEV: &str = "https://docs.aside.com/help/developers";
pub(super) const ASIDE_INSTALL: &str = "curl -fsSL https://releases.aside.com/install.sh | bash";
const CONTEXT_MODE_UPSTREAM: &str = crate::context_mode::UPSTREAM_URL;

impl CompanionFact {
    fn manual(app: &str, title: &str, instruction: impl Into<String>, source: &str) -> Self {
        Self {
            app: app.into(),
            title: title.into(),
            global_write: false,
            display: None,
            instruction: instruction.into(),
            source: source.into(),
            key: String::new(),
            check: None,
            project: None,
        }
    }

    fn command(app: &str, title: &str, display: impl Into<String>, source: &str) -> Self {
        Self {
            global_write: true,
            display: Some(display.into()),
            ..Self::manual(app, title, "", source)
        }
    }
}

pub(super) fn plan(env: &Env, root: &Path, apps: &[String]) -> Vec<CompanionFact> {
    let mut steps = Vec::new();
    for app in apps {
        match app.as_str() {
            "orca" => steps.extend(orca(env, root)),
            "aside" => steps.extend(aside()),
            "context-mode" => steps.extend(context_mode_steps()),
            _ => unreachable!("known companion question"),
        }
    }
    steps
}

fn orca(env: &Env, root: &Path) -> [CompanionFact; 3] {
    static GITHUB: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"\A(?:(?:https?|ssh)://(?:[^@/]+@)?github\.com/|git@github\.com:)([A-Za-z0-9-]+)/([A-Za-z0-9._-]+?)(?:\.git)?/?\z"
    ).expect("GitHub remote pattern")
    });
    let root_text = root.to_string_lossy();
    let shown_root = metadata(&root_text);
    let mut skills = CompanionFact::command(
        "orca",
        "Add Orca's agent guides for your coding agents",
        "orca skills install --all",
        "orca skills install --help",
    );
    skills.key = "orca-skills".into();
    skills.check = Some(
        ["orca", "skills", "installed", "--json"]
            .map(str::to_owned)
            .into(),
    );
    let origin = super::git(env, root, &["remote", "get-url", "origin"]).unwrap_or_default();
    let title = "Register this project in Orca";
    let project = if let Some(slug) = GITHUB.captures(origin.trim_matches(python_space)) {
        let locator = format!("github:{}/{}", &slug[1], &slug[2]);
        let shown_path = if root_text.chars().any(python_space) {
            format!("\"{shown_root}\"")
        } else {
            shown_root
        };
        let shown_locator = metadata(&locator);
        let display = format!(
            "orca project setup-existing-folder --project {shown_locator} --host local --path {shown_path} --kind git"
        );
        let mut stage = CompanionFact::command("orca", title, display, ORCA_PROJECT);
        stage.key = "orca-project".into();
        stage.check = Some(
            [
                "orca",
                "project",
                "setups",
                "--project",
                &locator,
                "--host",
                "local",
                "--json",
            ]
            .map(str::to_owned)
            .into(),
        );
        stage.project = Some(locator);
        stage
    } else {
        let mut stage = CompanionFact::manual(
            "orca",
            title,
            format!(
                "This project has no GitHub remote, so oah cannot name it for Orca. Open Orca and add this folder from its sidebar: {shown_root}"
            ),
            ORCA_PROJECT,
        );
        stage.global_write = true;
        stage
    };
    [
        CompanionFact::manual(
            "orca",
            "Turn on the orca command",
            "Open Orca, go to Settings > General > Orca CLI and register the orca command. If Orca is not installed yet, install it first with `python -m oah.setup` or from https://www.onorca.dev/download.",
            ORCA_CLI,
        ),
        skills,
        project,
    ]
}

fn aside() -> Vec<CompanionFact> {
    const TITLE: &str = "Install the aside command (Aside's CLI)";
    if cfg!(target_os = "linux") {
        return vec![CompanionFact::manual(
            "aside",
            TITLE,
            "Aside does not support Linux, so there is nothing to set up here.",
            ASIDE_DEV,
        )];
    }
    let installer = if cfg!(windows) {
        include_str!("../../../../../src/oah/templates/companions/aside-cli-install.ps1")
            .trim()
            .replace("\r\n", "\n")
    } else {
        ASIDE_INSTALL.into()
    };
    vec![
        CompanionFact::command("aside", TITLE, installer, ASIDE_DEV),
        CompanionFact::manual(
            "aside",
            "Sign in to Aside",
            "1. Open Aside and sign in inside the app (a free plan exists). 2. In a new terminal window, run: aside login 3. Approve the code it shows in Aside: Settings > Account > Devices. Your account stays with Aside; oah checks only the sign-in status column from `aside account status`.",
            ASIDE_DEV,
        ),
        CompanionFact::command(
            "aside",
            "Let Claude Code use Aside (MCP server)",
            "claude mcp add --scope user --transport stdio aside -- aside mcp",
            ASIDE_DEV,
        ),
        CompanionFact::command(
            "aside",
            "Let Codex use Aside (MCP server)",
            "codex mcp add aside -- aside mcp",
            ASIDE_DEV,
        ),
    ]
}

pub fn context_mode_steps() -> Vec<CompanionFact> {
    vec![
        CompanionFact::command(
            "context-mode",
            "Install the context-mode CLI (npm package, Elastic-2.0)",
            crate::context_mode::INSTALL_COMMAND,
            CONTEXT_MODE_UPSTREAM,
        ),
        CompanionFact::command(
            "context-mode",
            "Preview Option A stdio MCP registration for Claude Code, Codex, and Antigravity",
            "oah context-mode on --dry-run",
            CONTEXT_MODE_UPSTREAM,
        ),
        CompanionFact::command(
            "context-mode",
            "Register Option A stdio MCP after review (PreToolUse hooks stay OFF)",
            "oah context-mode on --yes",
            CONTEXT_MODE_UPSTREAM,
        ),
        CompanionFact::manual(
            "context-mode",
            "Keep Option A boundaries active",
            "Never run `context-mode setup` (it installs PreToolUse hooks). Use `ctx_batch`/`ctx_search` for large logs or exploratory output only; keep URL fetch unused (web lookup stays with Aside/browser) and run gate, test, and CLI evidence commands directly for raw output.",
            CONTEXT_MODE_UPSTREAM,
        ),
    ]
}
