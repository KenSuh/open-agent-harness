use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::time::Duration;

use crate::{
    Coded,
    agents::{Probe, Resolution, SystemProbe, catalog, signed_in},
    app::{self, Session},
    ci,
    fsx::{
        LockOptions,
        skill_publish::{Folder, PublishError},
    },
    intent::python_space,
    lease_document::StateLock,
    paths::Env,
    project_tools::{
        impact_map_manifest::{self as impact, Generator},
        impact_map_store::{self as store, RefreshAction, RefreshError},
    },
    rules,
    tasks::{CancelToken, NoProgress},
};

use super::{
    FileAction, FileGroup, PreviewError, QUESTIONS,
    preview::{self, IMPACT_FAILURE, NO_COMMIT, PlanInput, PlannedInit},
    recorded_answers, recorded_override_notes,
    render::{Outcome, RenderPlan, preview::metadata, summary},
    resolve_answers,
};

mod ignore;

const GENERATOR: Generator = Generator::Oah1_7_14;
const WIKI_LOCK: &str = ".lock";

/// Checks and applies a native local plan. `ask` is available only on a terminal;
/// it must flush the prompt before reading and return `None` at end of input.
/// A return value of `None` from `apply_local` means the native local apply path does not support the plan.
pub fn apply_local(
    env: &Env,
    given: &BTreeMap<String, bool>,
    lang: Option<&str>,
    force: bool,
    out: impl FnMut(&str),
    ask: Option<impl FnOnce(&str) -> io::Result<Option<String>>>,
) -> Option<Result<u8, PreviewError>> {
    apply_local_with_mcp(env, given, lang, force, true, out, ask)
}

/// Checks and applies a native local plan, optionally previewing and registering `oah mcp serve`
/// across detected agent configurations through the shared completion path.
pub fn apply_local_with_mcp(
    env: &Env,
    given: &BTreeMap<String, bool>,
    lang: Option<&str>,
    force: bool,
    register_mcp: bool,
    mut out: impl FnMut(&str),
    ask: Option<impl FnOnce(&str) -> io::Result<Option<String>>>,
) -> Option<Result<u8, PreviewError>> {
    if QUESTIONS
        .iter()
        .any(|q| (!q.recorded || force) && !given.contains_key(q.key))
        || ["orca", "aside"]
            .iter()
            .any(|key| given.get(*key) == Some(&true))
        || !preview::tools::plan(env, &[]).0.is_empty()
    {
        return None;
    }

    let planning = env.clone().with("GIT_OPTIONAL_LOCKS", "0");
    let optional_setup = ["hooks", "unlazy"]
        .iter()
        .any(|key| given.get(*key) == Some(&true));
    let local_refusal = given.len() == QUESTIONS.len() && !optional_setup;
    let (root, common) = match preview::project_paths(&planning) {
        Ok(paths) => paths,
        Err(error) => return local_refusal.then_some(Err(error)),
    };
    let scratch = crate::paths::canonical_folder(&std::env::temp_dir())
        .ok()
        .filter(|path| {
            !path.starts_with(&root) && common.parent().is_none_or(|main| !path.starts_with(main))
        });
    #[cfg(target_os = "macos")]
    scratch.as_ref()?;
    let existing = match preview::project_config(&root, force) {
        Ok(config) => config,
        Err(error) => return local_refusal.then_some(Err(error)),
    };
    let banner = format!(
        "oah init: guided setup of {}",
        metadata(&root.to_string_lossy())
    );
    let recorded = match existing.as_ref().map(recorded_answers).transpose() {
        Ok(answers) => answers,
        Err(error) if local_refusal => {
            out(&banner);
            return Some(Err(error.into()));
        }
        Err(_) => return None,
    };
    let answers = resolve_answers(given, recorded, false, false, |_| None, |_| {}).ok()?;
    let notes = recorded_override_notes(&answers, given);
    let plan = match preview::build_plan(
        PlanInput {
            env: &planning,
            root: &root,
            common: &common,
            existing: existing.as_ref(),
            lang,
            force,
        },
        answers,
        notes,
    ) {
        Ok(plan) => plan,
        Err(error) if !optional_setup => {
            out(&banner);
            return Some(Err(error));
        }
        Err(_) => return None,
    };
    let render = &plan.render;
    if !render.tool_steps.is_empty()
        || render
            .hooks
            .iter()
            .any(|step| !matches!(step.action.as_str(), "installed" | "keep"))
        || render
            .unlazy
            .as_ref()
            .is_some_and(|step| step.action != "present")
    {
        return None;
    }
    #[cfg(target_os = "macos")]
    if !replacements(render).all(|(target, _)| {
        crate::fsx::open_regular_file(&root.join(target))
            .is_ok_and(|file| crate::fsx::check_preservable_access(&file).is_ok())
    }) {
        return None;
    }
    let folder = Folder::open_checked(&root);
    #[cfg(windows)]
    let scratch = scratch.filter(|path| {
        ask.is_none()
            || crate::paths::canonical_folder(&plan.state).map_or_else(
                |_| !path.starts_with(&plan.state),
                |state| !path.starts_with(state),
            )
    });
    #[cfg(windows)]
    match preflight_windows_replacements(&root, folder.as_ref(), scratch.as_deref(), render) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(error) => return Some(Err(error)),
    }
    let mut impact_env = planning.clone();
    if let Some(value) = env.non_empty("OAH_STATE_DIR") {
        impact_env.set("OAH_STATE_DIR", env.cwd().join(value));
    }
    let session = Session::new(impact_env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let project = if render.map_reason == NO_COMMIT {
        None
    } else {
        let project = app::project_open(&ctx, &root).ok()?;
        match impact::capture(&ctx, &project.id, GENERATOR) {
            Ok(_) => {}
            Err(impact::Error::Config | impact::Error::ConfigValue(_)) if !force => {}
            Err(_) => return None,
        }
        Some(project.id)
    };
    if !signed_in_tools(env) {
        return None;
    }
    let folder = folder.ok()?;

    let mcp_preview = register_mcp.then(|| super::mcp::preview_detected(env));
    out(&banner);
    preview::show_plan_with_mcp(render, mcp_preview.as_ref(), &mut out);
    let has_planned_changes = render.changes() != 0
        || mcp_preview
            .as_ref()
            .is_some_and(|report| report.planned_writes() > 0);
    if let Some(ask) = ask
        && has_planned_changes
        && let Err(error) = confirm(ask)
    {
        return Some(Err(error));
    }
    out("");
    out("Sign-in:");
    for check in &render.sign_ins {
        out(&format!("  {}: signed in", check.name));
    }
    let mut outcome = Outcome {
        changed: 0,
        pending: Vec::new(),
        impact: String::new(),
    };
    if let Err(error) = apply_files(
        &planning,
        &root,
        &common,
        &folder,
        &plan,
        &mut outcome,
        &mut out,
    ) {
        return Some(Err(error));
    }
    apply_ci(&folder, render, &mut outcome, &mut out);
    let ignore_problems = ignore::problems(&planning, &root, plan.unlazy_copy);
    if !ignore_problems.is_empty() {
        outcome.pending.push("gitignore".into());
        for line in ignore_problems {
            out(&line);
        }
    }
    let refreshed = project
        .as_ref()
        .map_or(Err(RefreshError::Capture(impact::Error::NoCommit)), |id| {
            store::refresh_map(&ctx, id, GENERATOR, false)
        });
    out("");
    match refreshed {
        Ok(refreshed) => {
            let action = match refreshed.action {
                RefreshAction::Fresh => "fresh",
                RefreshAction::Built => "built",
                RefreshAction::Refreshed => "refreshed",
            };
            let commit = refreshed.stored["manifest"]["head"]
                .as_str()
                .unwrap_or_default();
            let result = refreshed.stored["result"].as_str().unwrap_or_default();
            let short = |value: &str| value.chars().take(12).collect::<String>();
            out(&format!(
                "Impact map: {action} (commit={} result={})",
                short(commit),
                short(result)
            ));
            outcome.impact = action.into();
        }
        Err(error) => {
            let detail = match error {
                RefreshError::Capture(impact::Error::NoCommit)
                | RefreshError::Build(impact::Error::NoCommit) => NO_COMMIT,
                _ => IMPACT_FAILURE,
            };
            outcome.impact = "unavailable".into();
            out(&format!(
                "OAH_INIT_IMPACT_UNAVAILABLE: {detail} The rest of init is done; once that is fixed, build the map with `oah impact build`."
            ));
        }
    }
    if register_mcp {
        let mcp_report = super::mcp::register_detected(env);
        out("");
        for line in super::mcp::format_apply_lines(&mcp_report) {
            out(&line);
        }
        outcome.changed += mcp_report.changed_count();
        if mcp_report.has_failures() {
            outcome.pending.push("mcp".into());
        }
    }
    let (lines, exit) = summary(&outcome);
    for line in lines {
        out(&line);
    }
    Some(Ok(exit))
}

fn confirm(ask: impl FnOnce(&str) -> io::Result<Option<String>>) -> Result<(), PreviewError> {
    match ask("Apply this plan? [Y/n] ") {
        Ok(Some(reply)) => {
            let reply = reply.trim_matches(python_space);
            if reply.is_empty()
                || reply.eq_ignore_ascii_case("y")
                || reply.eq_ignore_ascii_case("yes")
            {
                return Ok(());
            }
        }
        Ok(None) => {}
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
        Err(_) => return Err(PreviewError::storage()),
    }
    Err(PreviewError::new(
        1,
        "OAH_INIT_DECLINED: nothing was changed. Run oah init again when you are ready; oah init --dry-run shows the plan without asking",
    ))
}

#[cfg(windows)]
fn preflight_windows_replacements(
    root: &Path,
    folder: Result<&Folder, &PublishError>,
    scratch: Option<&Path>,
    render: &RenderPlan,
) -> Result<bool, PreviewError> {
    let mut native = folder.is_ok() && scratch.is_some();
    for (target, before) in replacements(render) {
        match (folder, scratch) {
            (Err(PublishError::Unsupported), _) | (Ok(_), None) => {}
            (Err(error), _) => return Err(replacement_error(target, error)),
            (Ok(folder), Some(scratch)) => {
                let verified = destination(folder, target, false)
                    .and_then(|(parent, name)| {
                        parent.preflight_init_replacement(name, before, scratch)
                    })
                    .map_err(|error| replacement_error(target, &error))?;
                native &= verified;
            }
        }
    }
    if !native {
        for (target, before) in replacements(render) {
            Folder::check_init_handoff(&root.join(target), before)
                .map_err(|error| replacement_error(target, &error))?;
        }
    }
    Ok(native)
}

fn signed_in_tools(env: &Env) -> bool {
    let probe = SystemProbe::new(env);
    catalog()
        .into_iter()
        .filter_map(|tool| tool.sign_in.map(|status| (tool.name, status)))
        .all(|(name, status)| {
            let Resolution::Found(command) = probe.resolve(name) else {
                return false;
            };
            probe
                .run(&command, status.args, Duration::from_secs(30))
                .is_ok_and(|output| signed_in(output.exit, &output.stdout))
        })
}

fn replacements(plan: &RenderPlan) -> impl Iterator<Item = (&str, &[u8])> {
    let rules = &plan.rules;
    plan.files
        .iter()
        .filter(|file| matches!(file.action, FileAction::Replace | FileAction::Update))
        .map(|file| {
            (
                file.target.as_str(),
                file.before.as_deref().expect("replacement bytes"),
            )
        })
        .chain(
            [
                (&rules.agents, &rules.target_agents, &rules.agents_before),
                (&rules.claude, &rules.target_claude, &rules.claude_before),
            ]
            .into_iter()
            .filter(|(action, _, _)| *action == "update")
            .map(|(_, target, before)| {
                (
                    target.as_str(),
                    before.as_deref().expect("replacement bytes"),
                )
            }),
        )
        .chain(
            plan.ci
                .iter()
                .filter(|ci| ci.action == "replace")
                .map(|ci| {
                    (
                        ci.target.as_str(),
                        ci.before.as_deref().expect("replacement bytes"),
                    )
                }),
        )
}

#[cfg(windows)]
fn replacement_error(target: &str, cause: &PublishError) -> PreviewError {
    let detail = match cause {
        PublishError::Changed => "the file differs from the one read for the plan".into(),
        _ => metadata(&cause.to_string()),
    };
    PreviewError::new(
        69,
        format!(
            "OAH_INIT_REPLACEMENT_UNSAFE: cannot verify that replacing {} preserves its existing data and access protection ({detail})",
            metadata(target),
        ),
    )
}

fn write_problem(path: &str, error: PublishError, changed: impl FnOnce() -> String) -> String {
    match error {
        PublishError::Changed => changed(),
        _ => format!(
            "OAH_INIT_WRITE_FAILED: {}: {}",
            metadata(path),
            metadata(&error.to_string()),
        ),
    }
}

fn apply_files(
    env: &Env,
    root: &Path,
    common: &Path,
    folder: &Folder,
    plan: &PlannedInit,
    outcome: &mut Outcome,
    mut out: impl FnMut(&str),
) -> Result<(), PreviewError> {
    let render = &plan.render;
    let pending = render.files.iter().filter_map(|file| {
        let verb = match file.action {
            FileAction::Create => "created",
            FileAction::Replace => "replaced",
            FileAction::Update => "updated",
            _ => return None,
        };
        Some((file, verb))
    });
    let state = plan.state.join("wiki");
    let (wiki, other): (Vec<_>, Vec<_>) =
        pending.partition(|(file, _)| file.group == FileGroup::Wiki);
    let lock = if wiki.is_empty() {
        None
    } else {
        if preview::wiki_state(env, root, common)
            .map_err(|_| state_changed())?
            .join("wiki")
            != state
        {
            return Err(state_changed());
        }
        Some(wiki_lock(&state)?)
    };
    let mut written = Vec::new();
    let mut problems = Vec::new();
    for (file, verb) in other.into_iter().chain(wiki) {
        if let Some(lock) = &lock {
            lock.verify_named(&state, OsStr::new(WIKI_LOCK))
                .map_err(|_| state_changed())?;
        }
        match publish(
            folder,
            &file.target,
            file.before.as_deref(),
            file.data.as_deref().expect("planned bytes"),
        )
        {
            Ok(()) => written.push(format!("  {verb} {}", metadata(&file.path))),
            Err(error) => problems.push(format!("  {}", write_problem(&file.path, error, || {
                format!("OAH_INIT_CHANGED: {} changed after the plan was shown, so init left it as it is. Run oah init again to see the new plan.", metadata(&file.path))
            }))),
        }
    }
    drop(lock);
    let changed = written.len();
    let mut rules_written = Vec::new();
    for (name, action, target, before, after, label) in [
        (
            rules::AGENTS_MD,
            &render.rules.agents,
            &render.rules.target_agents,
            &render.rules.agents_before,
            &render.rules.agents_after,
            "the oah rules block",
        ),
        (
            rules::CLAUDE_MD,
            &render.rules.claude,
            &render.rules.target_claude,
            &render.rules.claude_before,
            &render.rules.claude_after,
            "@AGENTS.md",
        ),
    ] {
        if action == "unchanged" {
            continue;
        }
        match publish(
            folder,
            target,
            before.as_deref(),
            after.as_deref().expect("planned rules bytes"),
        ) {
            Ok(()) => rules_written.push(format!("  updated {name} ({label})")),
            Err(error) => {
                problems.push(format!(
                    "  {}",
                    write_problem(name, error, || format!(
                        "OAH_INIT_CHANGED: {name} changed; run oah init again to see the new plan"
                    ))
                ));
                rules_written.clear();
                break;
            }
        }
    }
    outcome.changed += changed + rules_written.len();
    let blocked: Vec<_> = render
        .files
        .iter()
        .filter(|file| file.action == FileAction::Blocked)
        .collect();
    if !written.is_empty()
        || !rules_written.is_empty()
        || !blocked.is_empty()
        || !problems.is_empty()
    {
        out("");
        out("Files:");
    }
    for line in written.into_iter().chain(rules_written) {
        out(&line);
    }
    for file in &blocked {
        out(&format!(
            "  not written: {}: {}",
            metadata(&file.path),
            file.note
        ));
    }
    if !problems.is_empty() || !blocked.is_empty() {
        outcome.pending.push("files".into());
    }
    for problem in problems {
        out(&problem);
    }
    Ok(())
}

fn apply_ci(folder: &Folder, plan: &RenderPlan, outcome: &mut Outcome, mut out: impl FnMut(&str)) {
    let Some(step) = plan
        .ci
        .as_ref()
        .filter(|step| matches!(step.action.as_str(), "create" | "replace" | "skipped"))
    else {
        return;
    };
    out("");
    out("CI starter:");
    let problem = if step.action == "skipped" {
        format!("not written: {}", step.note)
    } else {
        match publish(
            folder,
            &step.target,
            step.before.as_deref(),
            step.text.as_bytes(),
        ) {
            Ok(()) => {
                outcome.changed += 1;
                out(&format!("  wrote {}", ci::WORKFLOW_PATH));
                return;
            }
            Err(error) => write_problem(ci::WORKFLOW_PATH, error, || {
                "OAH_INIT_CHANGED: the CI workflow or its parents changed; run oah init again"
                    .into()
            }),
        }
    };
    out(&format!("  {problem}"));
    outcome.pending.push("ci".into());
}

fn publish(
    root: &Folder,
    target: &str,
    before: Option<&[u8]>,
    bytes: &[u8],
) -> Result<(), PublishError> {
    let (folder, name) = destination(root, target, true)?;
    match before {
        None => folder.publish_init_file(name, bytes),
        Some(before) => folder.replace_init_file(name, before, bytes),
    }
}

fn destination<'a>(
    root: &Folder,
    target: &'a str,
    create: bool,
) -> Result<(Folder, &'a str), PublishError> {
    let (parents, name) = target.rsplit_once('/').unwrap_or(("", target));
    let mut folder = root.clone();
    for part in parents.split('/').filter(|part| !part.is_empty()) {
        folder = if create {
            child_or_create(&folder, part, false)?
        } else {
            folder.folder(part)?
        };
    }
    Ok((folder, name))
}

fn child_or_create(parent: &Folder, name: &str, private: bool) -> Result<Folder, PublishError> {
    match parent.folder(name) {
        Err(PublishError::Io(error)) if error.kind() == io::ErrorKind::NotFound => match if private
        {
            parent.create_init_state_folder(name)
        } else {
            parent.create_folder(name)
        } {
            Err(PublishError::Occupied) => parent.folder(name),
            result => result,
        },
        result => result,
    }
}

fn state_changed() -> PreviewError {
    PreviewError::new(
        69,
        "OAH_INIT_STATE_UNSAFE: wiki state changed or cannot be accessed safely. Remove state links, check private state permissions, then rerun oah init",
    )
}

fn wiki_lock(state: &Path) -> Result<StateLock, PreviewError> {
    let private_from = state.parent().ok_or_else(state_changed)?;
    let mut missing = Vec::new();
    let mut cursor = state;
    let mut folder = loop {
        match Folder::open_checked(cursor) {
            Ok(folder) => break folder,
            Err(PublishError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(
                    cursor
                        .file_name()
                        .and_then(OsStr::to_str)
                        .ok_or_else(state_changed)?,
                );
                cursor = cursor.parent().ok_or_else(state_changed)?;
            }
            Err(_) => return Err(state_changed()),
        }
    };
    let verify_private = |folder: &Folder, path: &Path| {
        folder.verify_init_state_folder(path).map_err(|_| PreviewError::new(
            69,
            "OAH_INIT_STATE_UNSAFE: private Git state permissions cannot be verified. Restrict the state directory to your account, then rerun oah init",
        ))
    };
    if cursor == state {
        let parent = Folder::open_checked(private_from).map_err(|_| state_changed())?;
        verify_private(&parent, private_from)?;
    }
    if cursor.starts_with(private_from) {
        verify_private(&folder, cursor)?;
    }
    let mut path = cursor.to_path_buf();
    for name in missing.into_iter().rev() {
        folder = child_or_create(&folder, name, true).map_err(|_| state_changed())?;
        path.push(name);
        verify_private(&folder, &path)?;
    }
    folder.check().map_err(|_| state_changed())?;
    if folder
        .entry_kind(WIKI_LOCK)
        .map_err(|_| state_changed())?
        .is_none()
    {
        match folder.publish_init_file(WIKI_LOCK, b"") {
            Ok(()) | Err(PublishError::Occupied) => {}
            Err(_) => return Err(state_changed()),
        }
    }
    let lock = StateLock::acquire_named(state, OsStr::new(WIKI_LOCK), LockOptions::default())
        .map_err(|error| {
            if error.code() == "OAH_STATE_LOCK_TIMEOUT" {
                PreviewError::rules_or_wiki("OAH_WIKI_BUSY", 1)
            } else {
                state_changed()
            }
        })?;
    folder.check().map_err(|_| state_changed())?;
    if folder
        .entry_kind("rollover-journal.json")
        .map_err(|_| state_changed())?
        .is_some()
    {
        return Err(PreviewError::rules_or_wiki("OAH_WIKI_RECOVERY_PENDING", 69));
    }
    Ok(lock)
}
