//! Target selection over already acquired Impact Maps and read-only Git and lease state.

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::Coded;
use crate::fsx::links::{Entry, inspect};
use crate::intent::{python_repr, python_space};
use crate::lease_document::{LeaseStatusSnapshotError, with_lease_status_entries};
use crate::paths::{self, Env, ProjectKind, canonical_folder};
use crate::proc::{self, Output, ProcError};
use crate::project_tools::runner::QueryTargetKind;

pub fn normalize_entity(target: &str) -> Option<String> {
    entity(target).map(|(_, normalized)| normalized)
}

pub(crate) fn entity(text: &str) -> Option<(QueryTargetKind, String)> {
    let (prefix, name) = text.split_once(':')?;
    let kind = match prefix {
        "db_table" => QueryTargetKind::DbTable,
        "db_routine" => QueryTargetKind::DbRoutine,
        "db_grant" => QueryTargetKind::DbGrant,
        _ => return None,
    };
    if name.is_empty() {
        return None;
    }
    Some((
        kind,
        format!(
            "{prefix}:{}",
            name.trim_matches(python_space).to_lowercase()
        ),
    ))
}

pub fn select_scope<'a>(
    scope: &[&str],
    files: &'a Map<String, Value>,
    kinds: &[&str],
) -> (Vec<&'a str>, Vec<String>) {
    use crate::scope::key;

    let whole_repo = scope.is_empty() || scope.contains(&"repo");
    let keys: Vec<_> = scope
        .iter()
        .map(|entry| key(entry.trim_end_matches('/')))
        .collect();
    let mut paths: Vec<_> = files
        .iter()
        .filter(|(path, kind)| {
            let selected = whole_repo || {
                let path = key(path);
                keys.iter().any(|key| {
                    path.strip_prefix(key)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
            };
            selected
                && (kinds.is_empty() || kind.as_str().is_some_and(|kind| kinds.contains(&kind)))
        })
        .map(|(path, _)| path.as_str())
        .collect();
    paths.sort_unstable();
    let mut warnings = Vec::new();
    if scope.is_empty() {
        warnings.push("OAH_SCOPE_EMPTY: the task's Scope lists no paths, so impact selects the whole repository instead. Add paths with oah renew --scope <path>.".into());
    }
    if paths.is_empty() {
        let what = if kinds.is_empty() {
            String::new()
        } else {
            format!("{} ", kinds.join("/"))
        };
        let scope = if scope.is_empty() {
            "(empty)".into()
        } else {
            scope.join(", ")
        };
        warnings.push(format!("OAH_SCOPE_NO_MATCH: no tracked {what}files match Scope {scope}, so nothing was selected. Widen the Scope with oah renew --scope, or drop --kind."));
    }
    (paths, warnings)
}

#[derive(Default)]
pub struct Request<'a> {
    pub targets: &'a [&'a str],
    pub task: Option<&'a str>,
    pub kinds: &'a [&'a str],
    pub changed_since: Option<&'a str>,
    /// The resolved primary snapshot commit for an explicit ref query.
    pub ref_commit: Option<&'a str>,
}

impl Request<'_> {
    pub fn validate(&self) -> Result<(), Error> {
        let has_task = self.task.is_some_and(|task| !task.is_empty());
        if !self.kinds.is_empty() && !has_task {
            return Err(Error::new(
                "OAH_IMPACT_USAGE",
                "--kind only filters a task's Scope; add --task <task>",
                1,
            ));
        }
        if self.targets.is_empty() && !has_task && self.changed_since.is_none_or(str::is_empty) {
            return Err(Error::new(
                "OAH_IMPACT_USAGE",
                "name at least one file, folder or db_table:NAME entity, or use \
                 --changed-since REV or --task TASK (try: oah impact src/app.py)",
                1,
            ));
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Selection {
    pub targets: Vec<String>,
    pub since: Option<String>,
    pub changed: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
    pub exit_code: u8,
}

impl Error {
    fn new(code: &'static str, message: impl Into<String>, exit_code: u8) -> Self {
        Self {
            code,
            message: message.into(),
            exit_code,
        }
    }
}

impl Coded for Error {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

/// Use the invocation directory for relative arguments and return a literal map key.
pub fn relative(raw: &str, root: &Path, cwd: &Path) -> Result<String, Error> {
    let raw_path = Path::new(raw);
    #[cfg(windows)]
    let raw_path = {
        let mut parts = raw_path.components();
        match (parts.next(), cwd.components().next()) {
            (Some(Component::Prefix(raw_drive)), Some(Component::Prefix(cwd_drive)))
                if !raw_path.has_root()
                    && raw_drive
                        .as_os_str()
                        .eq_ignore_ascii_case(cwd_drive.as_os_str()) =>
            {
                parts.as_path()
            }
            _ => raw_path,
        }
    };
    let mut absolute = PathBuf::new();
    fold_path(&cwd.join(raw_path), &mut absolute, &mut 0);
    let path = strip_root(&absolute, root).or_else(|| {
        let root = canonical_folder(root).ok()?;
        let resolved = canonical_folder(&absolute).unwrap_or_else(|_| {
            let mut path = PathBuf::new();
            fold_path(&absolute, &mut path, &mut 40);
            path
        });
        strip_root(&resolved, &root)
    });
    path.ok_or_else(|| {
        Error::new(
            "OAH_IMPACT_PATH",
            format!(
                "{} is outside this repository; pass paths inside it",
                python_repr(raw)
            ),
            1,
        )
    })
}

fn fold_path(path: &Path, result: &mut PathBuf, links_left: &mut u8) {
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            _ => {
                result.push(component.as_os_str());
                if *links_left > 0
                    && matches!(component, Component::Normal(_))
                    && let Ok(Entry::Symlink { target } | Entry::Junction { target }) =
                        inspect(result)
                {
                    *links_left -= 1;
                    result.pop();
                    #[cfg(windows)]
                    let target = paths::simplify_verbatim(target);
                    fold_path(&target, result, links_left);
                }
            }
        }
    }
}

fn strip_root(path: &Path, root: &Path) -> Option<String> {
    let mut parts = path.components();
    for expected in root.components() {
        let actual = parts.next()?;
        if actual != expected
            && !(cfg!(windows)
                && actual.as_os_str().to_str()?.to_lowercase()
                    == expected.as_os_str().to_str()?.to_lowercase())
        {
            return None;
        }
    }
    let names: Option<Vec<_>> = parts.map(|part| part.as_os_str().to_str()).collect();
    Some(names?.join("/"))
}

/// An exact file wins within one map. Otherwise select its slash-delimited descendants.
pub fn expand<'a>(relative: &str, files: &'a Map<String, Value>) -> Vec<&'a str> {
    if let Some((path, _)) = files.get_key_value(relative) {
        return vec![path];
    }
    let prefix = if relative.is_empty() {
        String::new()
    } else {
        format!("{relative}/")
    };
    let mut paths: Vec<_> = files
        .keys()
        .filter(|path| path.starts_with(&prefix))
        .map(String::as_str)
        .collect();
    paths.sort_unstable();
    paths
}

pub fn resolve_revision(env: &Env, root: &Path, revision: &str) -> Result<String, Error> {
    let commit = format!("{revision}^{{commit}}");
    let output = git(
        env,
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit,
        ],
        30,
        &[0, 1],
    )?;
    let sha = String::from_utf8_lossy(&output.stdout);
    let sha = sha.trim();
    if sha.is_empty() {
        return Err(Error::new(
            "OAH_IMPACT_BAD_REF",
            format!(
                "{} is not a commit in this repository; check the name with git log",
                python_repr(revision)
            ),
            1,
        ));
    }
    Ok(sha.to_owned())
}

/// List paths changed since a pinned commit, including nonignored untracked files for worktree queries.
pub fn changed(
    env: &Env,
    root: &Path,
    since: &str,
    reference: Option<&str>,
) -> Result<Vec<String>, Error> {
    let reference = reference.filter(|value| !value.is_empty());
    let mut args = vec![
        "diff",
        "--no-renames",
        "--name-only",
        "-z",
        "--end-of-options",
        since,
    ];
    args.extend(reference);
    args.push("--");
    let diff = git(env, root, &args, 60, &[0])?;
    let mut names = BTreeSet::new();
    add_git_names(&mut names, &diff.stdout);
    if reference.is_none() {
        let untracked = git(
            env,
            root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            60,
            &[0],
        )?;
        add_git_names(&mut names, &untracked.stdout);
    }
    Ok(names.into_iter().collect())
}

fn add_git_names(names: &mut BTreeSet<String>, output: &[u8]) {
    names.extend(
        output
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned()),
    );
}

fn git(
    env: &Env,
    root: &Path,
    args: &[&str],
    seconds: u64,
    codes: &[i32],
) -> Result<Output, Error> {
    let program =
        paths::find_git(env).map_err(|error| Error::new(error.code(), error.message(), 69))?;
    let mut argv = vec![
        "--literal-pathspecs",
        "--no-optional-locks",
        "-c",
        "core.quotepath=false",
        "-C",
    ]
    .into_iter()
    .map(OsStr::new)
    .collect::<Vec<_>>();
    argv.push(root.as_os_str());
    argv.extend(args.iter().map(OsStr::new));
    let env = env
        .clone()
        .with("GIT_NO_LAZY_FETCH", "1")
        .with("GIT_ALLOW_PROTOCOL", "");
    let command = args[0];
    let root = root.display();
    let failed = |detail: &str| {
        Error::new(
            "OAH_IMPACT_GIT_FAILED",
            format!("git {command} failed in {root}: {detail}"),
            69,
        )
    };
    match proc::run_args(
        &env,
        &program,
        &argv,
        Duration::from_secs(seconds),
        64 << 20,
    ) {
        Ok(output)
            if output
                .status
                .code()
                .is_some_and(|code| codes.contains(&code)) =>
        {
            Ok(output)
        }
        Ok(output) => Err(failed(String::from_utf8_lossy(&output.stderr).trim())),
        Err(ProcError::Timeout) => Err(Error::new(
            "OAH_IMPACT_GIT_TIMEOUT",
            format!(
                "git {command} took longer than {seconds}s in {root}; raise [impact] git_timeout and retry"
            ),
            69,
        )),
        Err(error) => Err(failed(&error.to_string())),
    }
}

/// Read the matching lease's stored scope. Expired leases still contribute their scope.
pub fn task_scope(env: &Env, root: &Path, task: &str) -> Result<Vec<String>, Error> {
    let project = paths::locate_project(env, root)
        .map_err(|error| Error::new(error.code(), error.message(), 69))?;
    let ProjectKind::Git { common_dir } = project.kind else {
        return Err(Error::new(
            "OAH_NOT_A_REPO",
            format!("{} is not inside a git repository", root.display()),
            69,
        ));
    };
    let override_dir = env.non_empty("OAH_STATE_DIR").map(Path::new);
    let state = override_dir.map_or_else(|| common_dir.join("oah"), |dir| env.cwd().join(dir));
    let scope = with_lease_status_entries(
        &state,
        || chrono::Utc::now().to_rfc3339(),
        |_, entries| {
            entries
                .iter()
                .find(|entry| entry.record.task.as_ref() == task.as_bytes())
                .map(|entry| entry.scope())
                .transpose()
        },
    )
    .map_err(|error| match error {
        LeaseStatusSnapshotError::Storage(error) => {
            let code = error.code();
            let diagnostic = error.status_diagnostic(override_dir);
            let message = diagnostic
                .strip_prefix(code)
                .and_then(|tail| tail.strip_prefix(": "))
                .unwrap_or(&diagnostic);
            Error::new(code, message, 69)
        }
        LeaseStatusSnapshotError::Comparison(error) => {
            Error::new("OAH_STATE_UNSUPPORTED", error.to_string(), 69)
        }
    })?
    .map_err(|error| Error::new(error.code(), error.message(), 69))?;
    scope.ok_or_else(|| {
        Error::new(
            "OAH_IMPACT_NO_TASK",
            format!(
                "no lease for task {}; start one with oah start, or pass paths instead",
                python_repr(task)
            ),
            1,
        )
    })
}

/// Join explicit, lease and changed targets in that order, with first occurrence winning.
pub fn gather(
    env: &Env,
    root: &Path,
    request: &Request<'_>,
    primary: &Map<String, Value>,
    default_branch: Option<&Map<String, Value>>,
) -> Result<Selection, Error> {
    request.validate()?;
    let since = request
        .changed_since
        .filter(|rev| !rev.is_empty())
        .map(|rev| resolve_revision(env, root, rev))
        .transpose()?;
    prepare(env, root, request)?.select(env, root, since, primary, default_branch)
}

pub struct Prepared<'a> {
    requested: Vec<String>,
    scope: Option<Vec<String>>,
    kinds: &'a [&'a str],
    ref_commit: Option<&'a str>,
}

pub fn prepare<'a>(env: &Env, root: &Path, request: &Request<'a>) -> Result<Prepared<'a>, Error> {
    request.validate()?;
    let requested = request
        .targets
        .iter()
        .map(|raw| normalize_entity(raw).map_or_else(|| relative(raw, root, env.cwd()), Ok))
        .collect::<Result<_, _>>()?;
    let scope = request
        .task
        .filter(|task| !task.is_empty())
        .map(|task| task_scope(env, root, task))
        .transpose()?;
    Ok(Prepared {
        requested,
        scope,
        kinds: request.kinds,
        ref_commit: request.ref_commit,
    })
}

impl Prepared<'_> {
    pub fn select(
        self,
        env: &Env,
        root: &Path,
        since: Option<String>,
        primary: &Map<String, Value>,
        default_branch: Option<&Map<String, Value>>,
    ) -> Result<Selection, Error> {
        let mut targets = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |target: &str| {
            if seen.insert(target.to_owned()) {
                targets.push(target.to_owned());
            }
        };
        for target in &self.requested {
            if normalize_entity(target).is_some() {
                add(target);
                continue;
            }
            let mut paths = std::iter::once(primary)
                .chain(default_branch)
                .flat_map(|files| expand(target, files))
                .peekable();
            if paths.peek().is_none() {
                add(target);
            }
            paths.for_each(&mut add);
        }
        let mut warnings = Vec::new();
        if let Some(scope) = self.scope {
            let scope: Vec<_> = scope.iter().map(String::as_str).collect();
            let merged;
            let files = if let Some(branch) = default_branch {
                merged = branch
                    .iter()
                    .chain(primary)
                    .map(|(path, kind)| (path.clone(), kind.clone()))
                    .collect();
                &merged
            } else {
                primary
            };
            let (selected, notes) = select_scope(&scope, files, self.kinds);
            selected.into_iter().for_each(&mut add);
            warnings = notes;
        }
        let changed = since
            .as_deref()
            .map(|rev| changed(env, root, rev, self.ref_commit))
            .transpose()?
            .unwrap_or_default();
        changed.iter().map(String::as_str).for_each(add);
        Ok(Selection {
            targets,
            since,
            changed,
            warnings,
        })
    }
}
