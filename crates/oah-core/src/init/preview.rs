use std::{
    collections::BTreeMap,
    fmt,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use chrono::Local;

use super::{
    Answer, FileAction, FileChange, FileGroup, FilePlanError, FilePlanOptions, RecordedAnswers,
    agent_files, default_branch, plan_files,
    plan_files::{read_user, resolved_path},
    plan_hooks, plan_rules, recorded_answers, recorded_override_notes,
    render::{AsideFact, CiFact, RenderPlan, RuleFact, preview::metadata, render_plan},
    render_config, resolve_answers,
};
use crate::{
    Coded,
    ci::{self, Choice},
    config::{ConfigError, SourceConfig, Value},
    fsx::Fingerprint,
    fsx::links::{self, Entry},
    paths::{self, Env, PathsErrorKind},
    proc,
    rules::{self, ProjectFile, RulesFiles},
    stored_models::{SelectionSettings, StoredModels},
};

mod companions;
pub(super) mod tools;
mod unlazy;

const CONFIG: &str = ".oah/config.toml";
const PATH_HINT: &str = "Run oah init inside your project's git repository; `git init` starts one.";

#[derive(Debug)]
pub struct PreviewError {
    pub exit: u8,
    message: String,
}

impl PreviewError {
    pub(super) fn new(exit: u8, message: impl Into<String>) -> Self {
        Self {
            exit,
            message: message.into(),
        }
    }

    pub fn storage() -> Self {
        Self::new(
            69,
            "OAH_INIT_STORAGE_UNAVAILABLE: project state cannot be safely accessed. Check permissions and pending wiki recovery, then run oah init again",
        )
    }

    fn config(code: &str) -> Self {
        Self::new(
            69,
            format!(
                "{code}: the project configuration is invalid. Fix .oah/config.toml, then run oah init again"
            ),
        )
    }

    pub(super) fn rules_or_wiki(code: &str, exit: u8) -> Self {
        Self::new(
            exit,
            format!(
                "{code}: project rules or wiki cannot be safely processed. Check their format and paths, then run oah init again"
            ),
        )
    }
}

impl fmt::Display for PreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<ConfigError> for PreviewError {
    fn from(err: ConfigError) -> Self {
        Self::config(err.code())
    }
}

impl From<FilePlanError> for PreviewError {
    fn from(err: FilePlanError) -> Self {
        Self::new(err.exit_code(), err.to_string())
    }
}

pub fn preview(
    env: &Env,
    given: &BTreeMap<String, bool>,
    lang: Option<&str>,
    force: bool,
    out: impl FnMut(&str),
) -> Result<(), PreviewError> {
    preview_with_mcp(env, given, lang, force, true, out)
}

pub fn preview_with_mcp(
    env: &Env,
    given: &BTreeMap<String, bool>,
    lang: Option<&str>,
    force: bool,
    register_mcp: bool,
    mut out: impl FnMut(&str),
) -> Result<(), PreviewError> {
    let env = env.clone().with("GIT_OPTIONAL_LOCKS", "0");
    let (root, common) = project_paths(&env)?;
    let existing = project_config(&root, force)?;
    out(&format!(
        "oah init: guided setup of {} (dry run: nothing will be written, installed or run)",
        metadata(&root.to_string_lossy())
    ));
    let recorded = existing.as_ref().map(recorded_answers).transpose()?;
    let answers = resolve_answers(given, recorded, false, true, |_| None, |_| {})
        .map_err(|err| PreviewError::new(err.exit_code, err.to_string()))?;
    let notes = recorded_override_notes(&answers, given);
    let plan = build_plan(
        PlanInput {
            env: &env,
            root: &root,
            common: &common,
            existing: existing.as_ref(),
            lang,
            force,
        },
        answers,
        notes,
    )?;
    let plan = plan.render;
    if let Some(reason) = unsupported_apply_reason(given, &plan) {
        show_plan_with_mcp(&plan, None, &mut out);
        out(&format!(
            "OAH_INIT_UNSUPPORTED: native `oah init` cannot apply this plan ({reason}); no MCP writes are planned."
        ));
        out("Dry run: nothing was written, installed or run.");
        out(&format!(
            "OAH_INIT_DRY_RUN changes={} impact={} supported=false",
            plan.changes(),
            plan.map_action()
        ));
        return Ok(());
    }
    let mcp_preview = register_mcp.then(|| super::mcp::preview_detected(&env));
    show_plan_with_mcp(&plan, mcp_preview.as_ref(), &mut out);
    let total_changes = plan.changes()
        + mcp_preview
            .as_ref()
            .map_or(0, super::mcp::McpPreviewReport::planned_writes);
    out("Dry run: nothing was written, installed or run. Run oah init without --dry-run to do it.");
    out(&format!(
        "OAH_INIT_DRY_RUN changes={} impact={}",
        total_changes,
        plan.map_action()
    ));
    Ok(())
}

pub(super) fn unsupported_apply_reason(
    given: &BTreeMap<String, bool>,
    plan: &RenderPlan,
) -> Option<&'static str> {
    if ["orca", "aside"]
        .iter()
        .any(|key| given.get(*key) == Some(&true))
        || plan
            .apps
            .iter()
            .any(|app| matches!(app.as_str(), "orca" | "aside"))
    {
        return Some(
            "companion setup (`--with-orca` or `--with-aside`) is not supported by native `oah init`",
        );
    }
    if !plan.tool_steps.is_empty() {
        return Some("tool installation is not supported by native `oah init`");
    }
    if plan
        .hooks
        .iter()
        .any(|step| !matches!(step.action.as_str(), "installed" | "keep"))
    {
        return Some("hook installation is not supported by native `oah init`");
    }
    if plan
        .unlazy
        .as_ref()
        .is_some_and(|step| step.action != "present")
    {
        return Some("unlazy installation is not supported by native `oah init`");
    }
    None
}

pub(super) fn project_paths(env: &Env) -> Result<(PathBuf, PathBuf), PreviewError> {
    let folder = env.cwd();
    let not_repo = || {
        PreviewError::new(
            69,
            format!(
                "OAH_NOT_A_REPO: {}. {PATH_HINT}",
                metadata(&format!(
                    "{} is not inside a git repository",
                    folder.display()
                ))
            ),
        )
    };
    paths::git_worktree_paths(env)
        .map_err(|err| match err.kind() {
            PathsErrorKind::GitMissing => PreviewError::new(
                69,
                format!("OAH_GIT_MISSING: git was not found on PATH. {PATH_HINT}"),
            ),
            _ => not_repo(),
        })?
        .ok_or_else(not_repo)
}

pub(super) fn project_config(
    root: &Path,
    force: bool,
) -> Result<Option<SourceConfig>, PreviewError> {
    let path = resolved_path(root, CONFIG)?;
    let existing = read_user(root, &path)?
        .map(|data| SourceConfig::parse(data, Some(&root.join(CONFIG)), None));
    if force {
        return Ok(None);
    }
    Ok(existing.transpose()?)
}

pub(super) fn show_plan_with_mcp(
    plan: &RenderPlan,
    mcp: Option<&super::mcp::McpPreviewReport>,
    mut out: impl FnMut(&str),
) {
    out("");
    for line in render_plan(plan) {
        out(&line);
    }
    if let Some(mcp_report) = mcp {
        for line in super::mcp::format_preview_lines(mcp_report) {
            out(&line);
        }
    }
    out("End of plan.");
}

pub(super) struct PlanInput<'a> {
    pub env: &'a Env,
    pub root: &'a Path,
    pub common: &'a Path,
    pub existing: Option<&'a SourceConfig>,
    pub lang: Option<&'a str>,
    pub force: bool,
}

pub(super) struct PlannedInit {
    pub render: RenderPlan,
    #[cfg(any(target_os = "macos", windows))]
    pub state: PathBuf,
    #[cfg(any(target_os = "macos", windows))]
    pub unlazy_copy: bool,
}

pub(super) fn build_plan(
    input: PlanInput<'_>,
    answers: Vec<(&'static str, Answer)>,
    notes: Vec<String>,
) -> Result<PlannedInit, PreviewError> {
    let PlanInput {
        env,
        root,
        common,
        existing,
        lang,
        force,
    } = input;
    let state = wiki_state(env, root, common)?;
    let today = Local::now().date_naive();
    let chosen = |key| {
        answers
            .iter()
            .any(|(name, answer)| *name == key && answer.value)
    };
    let (branch, how) = default_branch(|args| git(env, root, args));
    let config = render_config(
        &branch,
        &how,
        RecordedAnswers {
            jev: chosen("jev"),
            skill_updates: chosen("skill_updates"),
            tool_updates: chosen("tool_updates"),
        },
        today,
    )
    .into_bytes();
    let rendered;
    let effective = match existing {
        Some(config) => config,
        None => {
            rendered = SourceConfig::parse(config.clone(), None, None)?;
            &rendered
        }
    };
    let selection = SelectionSettings::from_source(effective)?;
    let wiki_settings = crate::wiki::LintConfig::section(effective)?;
    let wiki_dir = crate::wiki::LintConfig::from_section(&wiki_settings)
        .map_err(|err| PreviewError::rules_or_wiki(err.code(), err.exit_code()))?
        .dir;
    resolved_path(root, &wiki_dir)?;
    let ci_settings = ci::section(effective)?;
    let apps: Vec<_> = ["orca", "aside"]
        .into_iter()
        .filter(|app| chosen(app))
        .map(str::to_owned)
        .collect();
    let (tool_steps, sign_ins) = tools::plan(env, &apps);
    let (unlazy, unlazy_copy) = if chosen("unlazy") {
        let (plan, copy) = unlazy::plan(env, root)?;
        (Some(plan), copy)
    } else {
        (None, false)
    };
    let agents = if chosen("agents") {
        agent_files(&selection, Some(&StoredModels::read(&state))).into()
    } else {
        Vec::new()
    };
    let files = plan_files(
        root,
        FilePlanOptions {
            config: &config,
            wiki_dir: &wiki_dir,
            agents: &agents,
            graph: chosen("graph"),
            unlazy_copy,
            force,
            today,
        },
    )?;
    let (rules, aside) = rules(root, lang, chosen("aside"))?;
    let hooks = if chosen("hooks") {
        plan_hooks(env, root, force)
            .map_err(|_| PreviewError::storage())?
            .into_iter()
            .map(Into::into)
            .collect()
    } else {
        Vec::new()
    };
    let ci = chosen("ci")
        .then(|| plan_ci(root, &ci_settings, force))
        .transpose()?;
    let companions = companions::plan(env, root, &apps);
    let (map_state, map_reason) = map_status(env, root);
    Ok(PlannedInit {
        render: RenderPlan {
            root: root.to_string_lossy().into_owned(),
            answers,
            notes,
            tool_steps,
            sign_ins,
            files,
            rules,
            hooks,
            unlazy,
            ci,
            apps,
            companions,
            aside,
            branch,
            how,
            map_state,
            map_reason,
        },
        #[cfg(any(target_os = "macos", windows))]
        state,
        #[cfg(any(target_os = "macos", windows))]
        unlazy_copy,
    })
}

fn git(env: &Env, root: &Path, args: &[&str]) -> Option<String> {
    let git = paths::find_git(env).ok()?;
    let output = proc::run_args_in(
        env,
        &git,
        args,
        Duration::from_secs(30),
        64 * 1024,
        Some(root),
        None,
    )
    .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn safe_state_dirs(path: &Path) -> bool {
    #[cfg(any(target_os = "macos", windows))]
    let mut deepest = None;
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match links::inspect(ancestor) {
            Ok(Entry::Missing) => break,
            Ok(Entry::Directory) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let user = rustix::process::getuid().as_raw();
                    let Ok(info) = ancestor.symlink_metadata() else {
                        return false;
                    };
                    if (info.uid() != 0 && info.uid() != user)
                        || (ancestor == path && info.uid() != user)
                        || info.mode() & 0o022 != 0
                            && (ancestor == path || info.mode() & 0o1000 == 0)
                    {
                        return false;
                    }
                }
                #[cfg(any(target_os = "macos", windows))]
                {
                    deepest = Some(ancestor);
                }
            }
            _ => return false,
        }
    }
    #[cfg(target_os = "macos")]
    return deepest.is_some_and(|dir| crate::fsx::open_state_directory(dir).is_ok());
    #[cfg(windows)]
    return deepest
        .is_some_and(|dir| crate::project_tools::verify_wiki_state_dir(dir, dir == path));
    #[cfg(not(any(target_os = "macos", windows)))]
    true
}

pub(super) fn wiki_state(env: &Env, root: &Path, common: &Path) -> Result<PathBuf, PreviewError> {
    let state = env
        .non_empty("OAH_STATE_DIR")
        .map_or_else(|| common.join("oah"), |value| env.cwd().join(value));
    let wiki = state.join("wiki");
    if state.components().any(|part| part == Component::ParentDir)
        || !common
            .ancestors()
            .all(|path| matches!(links::inspect(path), Ok(Entry::Directory)))
        || common.starts_with(root) && !common.starts_with(root.join(".git"))
        || state.starts_with(root) && !state.starts_with(common)
        || !safe_state_dirs(&wiki)
        || [".lock", "rollover-journal.json"].into_iter().any(|name| {
            !matches!(
                links::inspect(&wiki.join(name)),
                Ok(Entry::Missing | Entry::File)
            )
        })
    {
        return Err(PreviewError::new(
            69,
            "OAH_INIT_STATE_UNSAFE: wiki state is linked, inside the worktree or cannot be accessed safely. Set OAH_STATE_DIR to a private directory outside the worktree, remove state links and check permissions, then rerun oah init",
        ));
    }
    Ok(state)
}

fn rules(
    root: &Path,
    lang: Option<&str>,
    aside: bool,
) -> Result<(RuleFact, Option<AsideFact>), PreviewError> {
    let target_agents = resolved_path(root, rules::AGENTS_MD)?;
    let target_claude = resolved_path(root, rules::CLAUDE_MD)?;
    let local = resolved_path(root, rules::LOCAL_RULES)?;
    let file = |target: &str| -> Result<_, PreviewError> {
        Ok(read_user(root, target)?.map_or(ProjectFile::Missing, ProjectFile::Regular))
    };
    let shared = target_agents == target_claude;
    let mut files = RulesFiles {
        agents: file(&target_agents)?,
        claude: if shared {
            ProjectFile::Missing
        } else {
            file(&target_claude)?
        },
        local_rules: read_user(root, &local)?,
    };
    let plan = rules_plan(&files, lang, shared)?;
    let aside = if aside {
        let local = aside_rules(local, files.local_rules.take(), plan.lang);
        let (agents, block_bytes) =
            if matches!(local.action, FileAction::Create | FileAction::Update) {
                files.local_rules = local.data.clone();
                let conditional = rules_plan(&files, Some(plan.lang.as_str()), shared)?;
                (
                    rule_action(
                        conditional.agents_before.as_deref(),
                        &conditional.agents_after,
                    ),
                    conditional.block_bytes,
                )
            } else {
                (
                    rule_action(plan.agents_before.as_deref(), &plan.agents_after),
                    plan.block_bytes,
                )
            };
        Some(AsideFact {
            local,
            agents,
            claude: claude_action(&plan, shared),
            block_bytes,
        })
    } else {
        None
    };
    let fact = RuleFact {
        agents: rule_action(plan.agents_before.as_deref(), &plan.agents_after),
        claude: claude_action(&plan, shared),
        lang: plan.lang.as_str().into(),
        block_bytes: plan.block_bytes,
        target_agents,
        target_claude,
        agents_before: plan.agents_before,
        agents_after: Some(plan.agents_after),
        claude_before: plan.claude_before,
        claude_after: Some(plan.claude_after),
    };
    Ok((fact, aside))
}

fn rules_plan(
    files: &RulesFiles,
    lang: Option<&str>,
    shared: bool,
) -> Result<rules::RulesPlan, PreviewError> {
    let mut plan =
        plan_rules(files, lang).map_err(|err| PreviewError::rules_or_wiki(err.code(), 1))?;
    if shared {
        let agents = ProjectFile::Regular(plan.agents_after);
        let (_, merged) = rules::thin::import_line(&agents, rules::CLAUDE_MD)
            .map_err(|err| PreviewError::rules_or_wiki(err.code(), 1))?;
        if merged.len() > rules::AGENTS_BUDGET {
            return Err(PreviewError::rules_or_wiki("OAH_RULES_BUDGET", 1));
        }
        plan.claude_before = plan.agents_before.clone();
        plan.claude_after = merged.clone();
        plan.agents_after = merged;
    }
    Ok(plan)
}

fn claude_action(plan: &rules::RulesPlan, shared: bool) -> String {
    if shared {
        "unchanged".into()
    } else {
        rule_action(plan.claude_before.as_deref(), &plan.claude_after)
    }
}

fn rule_action(before: Option<&[u8]>, after: &[u8]) -> String {
    match before {
        None => "create",
        Some(before) if before == after => "unchanged",
        Some(_) => "update",
    }
    .into()
}

fn aside_rules(target: String, before: Option<Vec<u8>>, lang: rules::Lang) -> FileChange {
    const BEGIN: &str = "<!-- OAH:COMPANIONS:ASIDE:BEGIN v1 -->";
    const END: &str = "<!-- OAH:COMPANIONS:ASIDE:END -->";
    let current = before.as_deref().unwrap_or_default();
    let text = std::str::from_utf8(current).expect("rules planner validated the local text");
    let (action, data, note) = if text
        .split('\n')
        .any(|line| line.trim_end_matches(crate::intent::python_space) == BEGIN)
    {
        (FileAction::Unchanged, current.to_vec(), String::new())
    } else {
        let eol = rules::eol_of(current).as_str();
        let mut after = text.to_owned();
        if !after.is_empty() && !after.ends_with('\n') {
            after.push_str(eol);
        }
        if !after.trim_matches(crate::intent::python_space).is_empty()
            && !after.ends_with(&format!("{eol}{eol}"))
        {
            after.push_str(eol);
        }
        let block = match lang {
            rules::Lang::En => {
                include_str!("../../templates/companions/rules-aside.en.md")
            }
            rules::Lang::Ko => {
                include_str!("../../templates/companions/rules-aside.ko.md")
            }
        };
        let block = block.replace("\r\n", "\n");
        after.push_str(&format!(
            "{BEGIN}{eol}{}{eol}{END}{eol}",
            block.trim().replace('\n', eol)
        ));
        let (action, note) = if before.is_some() {
            (FileAction::Update, replacement_note(current))
        } else {
            (FileAction::Create, String::new())
        };
        (action, after.into_bytes(), note)
    };
    FileChange {
        path: rules::LOCAL_RULES.into(),
        action,
        group: FileGroup::Rules,
        data: Some(data),
        before,
        note,
        target,
    }
}

fn replacement_note(bytes: &[u8]) -> String {
    format!(
        "replaces {} bytes (sha256 {})",
        bytes.len(),
        Fingerprint::of(bytes).to_hex()
    )
}

fn plan_ci(
    root: &Path,
    settings: &crate::config::SourceTable,
    force: bool,
) -> Result<CiFact, PreviewError> {
    let skipped = |note| CiFact {
        action: "skipped".into(),
        target: String::new(),
        note,
        before: None,
        text: String::new(),
    };
    let unavailable = |code: &str| {
        skipped(format!(
            "{code}: the workflow cannot be safely planned; check its path and project configuration, then run oah ci init"
        ))
    };
    let runners = match super::scalar(settings, "os").and_then(Value::as_array) {
        Some(values) => ci::parse_runners(
            values
                .iter()
                .map(|value| value.as_str().unwrap_or_default()),
        ),
        None => unreachable!("merged CI settings include os"),
    };
    let mut read_error = None;
    let detect = ci::detect_with(root, |path| {
        let data = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .ok_or(FilePlanError::Read)
            .and_then(|path| resolved_path(root, path))
            .and_then(|target| read_user(root, &target));
        match data {
            Ok(bytes) => bytes,
            Err(err) => {
                read_error.get_or_insert(err);
                None
            }
        }
    });
    if let Some(error) = read_error {
        return Err(error.into());
    }
    let runners = match runners {
        Ok(runners) => runners,
        Err(error) => {
            return Ok(unavailable(
                error
                    .to_string()
                    .split(':')
                    .next()
                    .unwrap_or("OAH_CI_OS_INVALID"),
            ));
        }
    };
    let target = resolved_path(root, ci::WORKFLOW_PATH)?;
    let before = read_user(root, &target)?;
    let existing = match before.as_deref().map(std::str::from_utf8).transpose() {
        Ok(existing) => existing,
        Err(_) => return Ok(unavailable("OAH_CI_TARGET_INVALID")),
    };
    let choice = match detect.as_slice() {
        [] => Choice::Placeholder,
        [one] => Choice::Detected(one),
        _ => {
            return Ok(skipped(
                "this project matches several kinds of tests; run `oah ci init` to pick one".into(),
            ));
        }
    };
    let (text, placeholder) = ci::render_workflow(&runners, choice, &[])
        .expect("detected and placeholder CI plans use fixed commands");
    let (action, note) = if existing.is_some_and(|before| before.replace("\r\n", "\n") == text) {
        ("unchanged", String::new())
    } else if let Some(bytes) = &before {
        let mut note = replacement_note(bytes);
        if !force {
            note.push_str("; run `oah ci init` to review the change, or pass --force");
        }
        (if force { "replace" } else { "keep" }, note)
    } else {
        let note = if placeholder {
            "its 'Run tests (edit me)' step fails until you put your test command in it"
        } else {
            ""
        };
        ("create", note.into())
    };
    Ok(CiFact {
        action: action.into(),
        target,
        before,
        note,
        text,
    })
}

pub(super) const NO_COMMIT: &str =
    "OAH_IMPACT_NO_COMMIT: make a first commit, then run oah impact build.";
#[cfg(any(target_os = "macos", windows))]
pub(super) const IMPACT_FAILURE: &str = "OAH_INIT_IMPACT_UNAVAILABLE: impact map checking or building failed; run oah impact build to retry.";

fn map_status(env: &Env, root: &Path) -> (String, String) {
    if git(env, root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_none() {
        return ("unavailable".into(), NO_COMMIT.into());
    }
    observed_map_status(env, root)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn observed_map_status(_: &Env, _: &Path) -> (String, String) {
    ("unavailable".into(), "OAH_INIT_IMPACT_UNAVAILABLE: the native Impact Map status provider is unavailable on this platform.".into())
}

#[cfg(any(target_os = "macos", windows))]
fn observed_map_status(env: &Env, root: &Path) -> (String, String) {
    use crate::{
        app::{self, Session},
        project_tools::impact_map_manifest::{self as impact, Decision},
        tasks::{CancelToken, NoProgress},
    };

    let mut env = env.clone();
    if let Some(value) = env.non_empty("OAH_STATE_DIR") {
        env.set("OAH_STATE_DIR", env.cwd().join(value));
    }
    let session = Session::new(env);
    let stop = CancelToken::new();
    let ctx = session.ctx(&stop, &NoProgress);
    let Ok(project) = app::project_open(&ctx, root) else {
        return ("unavailable".into(), IMPACT_FAILURE.into());
    };
    let (state, reason) = match impact::read_init_status(&ctx, &project.id) {
        Ok((Decision::Fresh, _)) => ("fresh", "fresh"),
        Ok((ref decision, ref stored)) => {
            let stale = stored.is_some()
                || matches!(
                    decision,
                    Decision::ToolChanged | Decision::DigestMismatch | Decision::OtherWorktree
                );
            return (
                if stale { "stale" } else { "missing" }.into(),
                decision.reason().into(),
            );
        }
        Err(impact::Error::NoCommit) => ("unavailable", NO_COMMIT),
        Err(impact::Error::UnsafeGitConfig) => (
            "unavailable",
            "OAH_PROJECT_TOOLS_UNSAFE_CONFIG: native Impact Map status does not support this Git configuration.",
        ),
        Err(_) => ("unavailable", IMPACT_FAILURE),
    };
    (state.into(), reason.into())
}
