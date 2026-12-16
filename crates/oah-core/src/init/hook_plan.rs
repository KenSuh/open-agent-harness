use std::collections::HashSet;
use std::fmt::{self, Write as _};
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use super::plan_files::{path_has_link, read_user, relative, reparse_point, resolve_target};
use super::render::{HookFact, preview::metadata};
use crate::ci::unified_diff;
use crate::fsx::Fingerprint;
use crate::hooks::{
    BACKUP_SUFFIX, CLAUDE_SETTINGS, HookKind, backup_path, claude_group, claude_installed,
    git_hook, render_settings, valid_settings,
};
use crate::paths::{Env, find_git, git_hook_path};
use crate::proc;
use crate::python_json::{self, Document};

const OUTSIDE: &str = "OAH_INIT_HOOK_LOCATION_UNSAFE: git hooks must be inside this worktree. Select a project-local core.hooksPath and run oah init again";
const LINKED_ROOT: &str = "OAH_INIT_HOOK_LOCATION_UNSAFE: git hooks must be inside this worktree. Select a project-local folder with `git config core.hooksPath .githooks`, then run oah init again";
const BACKUP_LINK: &str = "OAH_INIT_HOOK_SETTINGS_UNSAFE: local settings or their backup has an unsafe link. Point it inside this worktree and run oah init again";
const TRACKED: &str = "OAH_INIT_HOOK_SETTINGS_UNSAFE: local settings or their backup may be tracked. Remove them from the index with git rm --cached, keep them ignored, then run oah init again";
const SETTINGS_LINK: &str = "OAH_INIT_HOOK_SETTINGS_UNSAFE: local settings or their backup is a link; remove the link and retry";
const GIT_UTF8: &str =
    "OAH_HOOKS_SETTINGS_INVALID: the hook is not UTF-8; save it as UTF-8, then run oah init again";
const KEEP: &str = "a hook oah did not write is there; pass --force to replace it (restore the private state-folder backup by hand if you later remove the hook)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookAction {
    Install,
    Installed,
    Keep,
    Refused,
    Unavailable,
}

impl HookAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Installed => "installed",
            Self::Keep => "keep",
            Self::Refused => "refused",
            Self::Unavailable => "unavailable",
        }
    }
}

/// A proposed location relative to the Git common directory's `oah/backups`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookBackup {
    pub run: String,
    pub position: usize,
}

/// A proposed hook decision. Use the init renderer to display it because `before` and `data`
/// can contain private settings or existing hook text.
#[derive(Clone, PartialEq, Eq)]
pub struct HookStep {
    pub kind: HookKind,
    pub action: HookAction,
    pub path: String,
    pub target: String,
    pub note: String,
    pub diff: String,
    pub backup: Option<HookBackup>,
    pub before: Option<Vec<u8>>,
    pub data: Option<Vec<u8>>,
}

impl fmt::Debug for HookStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HookStep")
            .field("kind", &self.kind)
            .field("action", &self.action)
            .field("path", &metadata(&self.path))
            .field("target", &metadata(&self.target))
            .field("note", &self.note)
            .field("backup", &self.backup)
            .finish_non_exhaustive()
    }
}

impl From<HookStep> for HookFact {
    fn from(step: HookStep) -> Self {
        Self {
            kind: step.kind.as_str().into(),
            action: step.action.as_str().into(),
            path: step.path,
            target: step.target,
            note: step.note,
            diff: step.diff,
            before: step.before,
            data: step.data,
        }
    }
}

impl HookStep {
    fn new(kind: HookKind, action: HookAction) -> Self {
        Self {
            kind,
            action,
            path: String::new(),
            target: String::new(),
            note: String::new(),
            diff: String::new(),
            backup: None,
            before: None,
            data: None,
        }
    }

    fn with_backup(&mut self, original: Option<&[u8]>, run: &str, position: usize, first: bool) {
        if let Some(data) = original {
            let digest = Fingerprint::of(data).to_hex();
            self.note = format!("replaces {} bytes (sha256 {digest})", data.len());
            if first {
                let _ = write!(
                    self.note,
                    "; private backup position {position} in <git common dir>/oah/backups/<run>/ (sha256 {digest}); restore by hand if needed"
                );
                self.backup = Some(HookBackup {
                    run: run.into(),
                    position,
                });
            }
        }
    }
}

/// Inspects a Git worktree and returns the proposed hook changes without publishing them.
/// A random run identifier groups the proposed private backups. Filesystem and Git errors
/// are reported on each affected step. Only failure to obtain the run identifier aborts the plan.
pub fn plan_hooks(env: &Env, root: &Path, force: bool) -> Result<Vec<HookStep>, getrandom::Error> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce)?;
    let mut run = String::with_capacity(32);
    for byte in nonce {
        let _ = write!(run, "{byte:02x}");
    }
    let git_env = env.clone().with("GIT_OPTIONAL_LOCKS", "0");
    let mut settings = None;
    Ok(HookKind::ALL
        .into_iter()
        .enumerate()
        .map(|(index, kind)| {
            let position = index + 1;
            if !kind.available() {
                let mut step = HookStep::new(kind, HookAction::Unavailable);
                step.note = format!(
                    "this oah version does not provide `oah hook {}` yet",
                    kind.as_str()
                );
                return step;
            }
            let step = if let Some((event, matcher)) = kind.claude() {
                settings
                    .get_or_insert_with(|| read_settings(&git_env, root))
                    .as_mut()
                    .map_err(|problem| problem.clone())
                    .and_then(|settings| settings.plan(kind, event, matcher, &run, position))
            } else {
                plan_git_hook(&git_env, root, kind, force, &run, position)
            };
            step.unwrap_or_else(|note| {
                let mut step = HookStep::new(kind, HookAction::Refused);
                step.note = note;
                step
            })
        })
        .collect())
}

fn hook_error(code: &str) -> String {
    format!(
        "{code}: the hook cannot be safely planned; check its settings and backup, then run oah init again"
    )
}

fn link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|info| info.is_symlink() || reparse_point(&info))
}

fn plan_git_hook(
    env: &Env,
    root: &Path,
    kind: HookKind,
    force: bool,
    run: &str,
    position: usize,
) -> Result<HookStep, String> {
    let path =
        git_hook_path(env, root, kind.as_str()).map_err(|_| hook_error("OAH_HOOK_GIT_FAILED"))?;
    let relative_path = path.strip_prefix(root).map_err(|_| OUTSIDE.to_owned())?;
    let path_text = relative_path
        .to_str()
        .ok_or_else(|| super::FilePlanError::Destination.to_string())?;
    let path_text = relative(path_text).map_err(|error| error.to_string())?;
    let target = resolve_target(root, &path_text, link).map_err(|error| error.to_string())?;
    if link(root) || path_has_link(root, &target, link) {
        return Err(LINKED_ROOT.into());
    }
    let original = read_user(root, &target).map_err(|error| error.to_string())?;
    if original
        .as_deref()
        .is_some_and(|bytes| str::from_utf8(bytes).is_err())
    {
        return Err(GIT_UTF8.into());
    }
    let canonical = git_hook(kind.as_str());
    let action = match original.as_deref() {
        Some(before) if before == canonical.as_bytes() => HookAction::Installed,
        Some(_) if !force => HookAction::Keep,
        Some(_) if legacy_backup_exists(&path) => return Err(hook_error("OAH_HOOK_BACKUP_EXISTS")),
        _ => HookAction::Install,
    };
    let mut step = HookStep::new(kind, action);
    step.path = path_text;
    step.target = target;
    match action {
        HookAction::Keep => step.note = KEEP.into(),
        HookAction::Install => {
            step.with_backup(original.as_deref(), run, position, true);
            step.diff = unified_diff(
                "",
                &canonical,
                "/dev/null",
                &format!("b/{} (canonical hook only)", metadata(&step.path)),
            );
        }
        HookAction::Installed => return Ok(step),
        _ => unreachable!("Git hook action was decided above"),
    }
    step.before = original;
    step.data = Some(canonical.into_bytes());
    Ok(step)
}

fn legacy_backup_exists(path: &Path) -> bool {
    match fs::symlink_metadata(backup_path(path)) {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

struct Settings {
    target: String,
    original: Option<Vec<u8>>,
    previous: Option<Vec<u8>>,
    data: Document,
}

fn read_settings(env: &Env, root: &Path) -> Result<Settings, String> {
    let target = resolve_target(root, CLAUDE_SETTINGS, link).map_err(|error| error.to_string())?;
    let backup = format!("{CLAUDE_SETTINGS}{BACKUP_SUFFIX}");
    let backup_target = resolve_target(root, &backup, link).map_err(|_| BACKUP_LINK.to_owned())?;
    let mut paths = vec![CLAUDE_SETTINGS, &backup];
    for path in [&target, &backup_target] {
        if !paths.contains(&path.as_str()) {
            paths.push(path);
        }
    }
    let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "--"];
    args.extend(paths);
    let tracked = find_git(env).ok().and_then(|git| {
        proc::run_args_in(
            env,
            &git,
            &args,
            Duration::from_secs(30),
            64 * 1024,
            Some(root),
            None,
        )
        .ok()
    });
    if !tracked.is_some_and(|out| out.status.success() && out.stdout.is_empty()) {
        return Err(TRACKED.into());
    }
    if [&target, &backup_target]
        .into_iter()
        .any(|path| path_has_link(root, path, link))
    {
        return Err(SETTINGS_LINK.into());
    }
    let original = read_user(root, &target).map_err(|error| error.to_string())?;
    let data = original
        .as_deref()
        .map_or(Some("{}"), |bytes| str::from_utf8(bytes).ok())
        .and_then(|text| python_json::parse(text).ok())
        .filter(valid_settings)
        .ok_or_else(|| hook_error("OAH_HOOKS_SETTINGS_INVALID"))?;
    Ok(Settings {
        target,
        original,
        previous: None,
        data,
    })
}

impl Settings {
    fn plan(
        &mut self,
        kind: HookKind,
        event: &str,
        matcher: Option<&str>,
        run: &str,
        position: usize,
    ) -> Result<HookStep, String> {
        let name = kind.as_str();
        let mut step = HookStep::new(kind, HookAction::Installed);
        step.path = CLAUDE_SETTINGS.into();
        step.target = self.target.clone();
        if claude_installed(&self.data, name, event) {
            return Ok(step);
        }

        let group = claude_group(name, matcher);
        let invalid = |_| hook_error("OAH_HOOKS_SETTINGS_INVALID");
        let addition = python_json::parse(&format!(r#"{{"hooks":{{"{event}":[{group}]}}}}"#))
            .and_then(|data| render_settings(&data, &HashSet::new(), None))
            .map_err(invalid)?;
        self.data
            .append_entry(&["hooks", event], &group)
            .map_err(invalid)?;
        let original = self.original.as_deref();
        let original_text = original.and_then(|bytes| str::from_utf8(bytes).ok());
        let updated = render_settings(&self.data, &HashSet::new(), original_text)
            .map_err(invalid)?
            .into_bytes();

        step.action = HookAction::Install;
        step.diff = unified_diff(
            "",
            &addition,
            "/dev/null",
            &format!("b/{CLAUDE_SETTINGS} (hook addition only)"),
        );
        step.with_backup(original, run, position, self.previous.is_none());
        step.before = self
            .previous
            .replace(updated.clone())
            .or_else(|| self.original.clone());
        step.data = Some(updated);
        Ok(step)
    }
}
