use std::cmp::Ordering;
use std::fmt::Write as _;
use std::path::Path;
use std::time::SystemTime;

mod head;
pub(crate) use head::read_only_env;

use super::{Intent, Problem, Status, binding::source_path, parse, read_source};
use crate::dto::rfc3339_utc;
use crate::lease_document::{
    LeaseStatusSnapshotError, intent_design_line, with_lease_status_entries,
};
use crate::packet_check::{packet_path, task_of};
use crate::paths::{Env, PathsErrorKind, ProjectKind, locate_project};

pub enum Target<'a> {
    Task(&'a str),
    File(&'a Path),
}

pub enum ReadError {
    Target(Problem),
    Environment(String),
}

type Result<T> = std::result::Result<T, ReadError>;

pub fn run(env: &Env, target: Target<'_>, check: bool) -> Result<(String, bool)> {
    let file = match target {
        Target::File(path) if path.to_str().is_none() => {
            return Err(unsupported("the non-UTF-8 packet path"));
        }
        Target::File(path) if !path.as_os_str().is_empty() => {
            Some(source_path(path, env.cwd()).ok_or_else(|| unsupported("the packet path"))?)
        }
        _ => None,
    };
    let folder = file
        .as_deref()
        .and_then(Path::parent)
        .filter(|parent| parent.is_dir())
        .unwrap_or_else(|| env.cwd());
    let git_env = head::read_only_env(env);
    let project = match locate_project(&git_env, folder) {
        Ok(project) if matches!(project.kind, ProjectKind::Git { .. }) => Some(project),
        Ok(_) => None,
        Err(error) if error.kind() == PathsErrorKind::HomeUnavailable => None,
        Err(error)
            if error.kind() == PathsErrorKind::GitProbeFailed
                && error
                    .message()
                    .ends_with("this operation must be run in a work tree") =>
        {
            None
        }
        Err(error) if error.kind() == PathsErrorKind::GitMissing => {
            return Err(ReadError::Environment(
                "OAH_GIT_MISSING: git was not found on PATH".into(),
            ));
        }
        Err(error) => return Err(ReadError::Environment(error.to_string())),
    };
    let Some(project) = project else {
        return match file {
            Some(path) => Readout::unbound(&path, None, task_of(&path), "not in a repository")
                .render(&git_env, check),
            None => Err(ReadError::Environment(format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                folder.display()
            ))),
        };
    };
    let ProjectKind::Git { common_dir } = &project.kind else {
        unreachable!("repository already checked");
    };

    let task = match target {
        Target::Task(task) => Some(task),
        Target::File(_) => file.as_deref().and_then(task_of),
    };
    let path = match file.as_deref() {
        Some(path) => path.to_path_buf(),
        None => packet_path(&project.root, task.unwrap_or_default()).map_err(ReadError::Target)?,
    };
    let Some(task) = task else {
        return Readout::unbound(
            &path,
            Some(&project.root),
            None,
            "no task is known for this file, so no lease binding applies",
        )
        .render(&git_env, check);
    };
    let override_dir = env.non_empty("OAH_STATE_DIR").map(Path::new);
    let state = project.state_dir.parent().expect("lease state root");
    let result = with_lease_status_entries(state, comparison_time, |document, entries| {
        let entry = entries
            .iter()
            .find(|entry| entry.record.task.as_ref() == task.as_bytes());
        let binding = entry
            .map(|entry| entry.intent_binding())
            .transpose()
            .map_err(|_| unsupported("the checked lease's Intent binding"))?
            .flatten();
        let reason = if entry.is_some() {
            format!("the lease for {task} has no intent binding (oah start --packet binds one)")
        } else {
            format!("no lease for task {task}")
        };
        let mut readout = Readout::unbound(&path, Some(&project.root), Some(task), &reason);
        let bound_path;
        let worktree;
        if let (Some(entry), Some(binding)) = (entry, &binding) {
            worktree = entry.worktree();
            let root = std::str::from_utf8(&worktree)
                .map(Path::new)
                .map_err(|_| unsupported("the checked lease's worktree"))?;
            let (state, reason) = binding
                .judgment(root)
                .ok_or_else(|| unsupported("the checked lease's Intent binding"))?;
            if file.is_none() {
                bound_path = source_path(Path::new(&binding.source), root)
                    .ok_or_else(|| unsupported("the checked lease's Intent source"))?;
                readout.path = &bound_path;
                readout.root = Some(root);
                readout.bound_target = true;
            }
            readout.state = state;
            readout.reason = reason;
            readout.bound = Some(format!(
                "INTENT {}@r{} {} source={}",
                binding.id, binding.revision_decimal, binding.digest, binding.source
            ));
            readout.earlier = Some(Earlier {
                label: "the lease binding",
                id: &binding.id,
                revision: binding.revision_decimal,
                digest: &binding.digest,
                accepted: true,
            });
        }
        readout.design = intent_design_line(&git_env, common_dir, state, document, task, entry);
        readout.render(&git_env, check)
    });
    match result {
        Ok(output) => output,
        Err(LeaseStatusSnapshotError::Storage(error)) => Err(ReadError::Environment(
            error.status_diagnostic(override_dir),
        )),
        Err(LeaseStatusSnapshotError::Comparison(error)) => Err(ReadError::Environment(format!(
            "OAH_STATE_UNSUPPORTED: {error}"
        ))),
    }
}

fn comparison_time() -> String {
    let now = SystemTime::now();
    let micros = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_micros();
    let stamp = rfc3339_utc(now);
    format!("{}.{micros:06}Z", stamp.trim_end_matches('Z'))
}

fn unsupported(detail: &str) -> ReadError {
    ReadError::Environment(format!("OAH_INTENT_UNSUPPORTED: cannot represent {detail}"))
}

struct Readout<'a> {
    path: &'a Path,
    root: Option<&'a Path>,
    task: Option<&'a str>,
    state: &'static str,
    reason: String,
    bound: Option<String>,
    bound_target: bool,
    earlier: Option<Earlier<'a>>,
    design: Option<String>,
}

impl<'a> Readout<'a> {
    fn unbound(
        path: &'a Path,
        root: Option<&'a Path>,
        task: Option<&'a str>,
        reason: &str,
    ) -> Self {
        Self {
            path,
            root,
            task,
            state: "unbound",
            reason: reason.into(),
            bound: None,
            bound_target: false,
            earlier: None,
            design: None,
        }
    }

    fn render(self, env: &Env, check: bool) -> Result<(String, bool)> {
        let parsed = read_source(self.path)
            .map_err(|problem| vec![problem])
            .and_then(|text| parse(&text).map_err(|error| error.problems));
        let mut out = format!("state={} ({})\n", self.state, self.reason);
        let mut relative = None;
        if let Ok(current) = &parsed {
            if self.bound_target
                && self.state == "current"
                && self
                    .earlier
                    .as_ref()
                    .is_some_and(|binding| binding.digest != current.digest)
            {
                return Err(ReadError::Environment(format!(
                    "OAH_INTENT_SOURCE_CHANGED: {} changed after checking the binding; run the command again",
                    self.path.display()
                )));
            }
            relative = self
                .root
                .map(|root| relative_path(root, self.path))
                .transpose()?
                .flatten();
            let status = if current.status == Status::Accepted {
                "accepted"
            } else {
                "draft"
            };
            let source = relative
                .clone()
                .unwrap_or_else(|| self.path.to_string_lossy().into_owned());
            let acs = current.acs().collect::<Vec<_>>().join(",");
            writeln!(
                out,
                "intent={} revision={} status={status}\ndigest={}\nsource={source}\nacs={acs}\n{}",
                current.id,
                current.revision,
                current.digest,
                current.line()
            )
            .unwrap();
        }
        if let Some(binding) = &self.bound {
            writeln!(out, "bound={binding}").unwrap();
        }
        if let Some(design) = &self.design {
            writeln!(out, "{design}").unwrap();
        }
        let problems = match parsed {
            Ok(current) if check => {
                let head = match (self.root, relative.as_deref()) {
                    (Some(root), Some(rel)) => head::read(env, root, rel)?,
                    _ => None,
                };
                let problems = self.check(&current, head.as_ref());
                if problems.is_empty() {
                    writeln!(
                        out,
                        "OAH_INTENT_OK {}@r{} state={}",
                        current.id, current.revision, self.state
                    )
                    .unwrap();
                }
                problems
            }
            Ok(_) => Vec::new(),
            Err(problems) => problems,
        };
        for problem in &problems {
            writeln!(out, "error {problem}").unwrap();
        }
        Ok((out, problems.is_empty()))
    }

    fn check(&self, current: &Intent, head: Option<&Intent>) -> Vec<Problem> {
        let mut problems = Vec::new();
        if current.status != Status::Accepted {
            problems.push(Problem::new(
                "OAH_INTENT_NOT_ACCEPTED",
                "Status is draft; change it to accepted once the intent says what you want",
            ));
        }
        if let Some(task) = self.task
            && current.id != task
        {
            problems.push(Problem::new("OAH_INTENT_ID_CHANGED", format!(
                "Intent-ID is {} but the task is {task}. Keep Intent-ID: {task}; a changed goal raises Revision instead", current.id
            )));
        }
        let head_revision = head.map(|head| head.revision.to_string());
        let head = head
            .zip(head_revision.as_deref())
            .map(|(head, revision)| Earlier {
                label: "the version at HEAD",
                id: &head.id,
                revision,
                digest: &head.digest,
                accepted: head.status == Status::Accepted,
            });
        let revision = current.revision.to_string();
        for earlier in self.earlier.iter().chain(head.iter()) {
            if let Some(problem) = earlier.compare(current, &revision)
                && !problems.contains(&problem)
            {
                problems.push(problem);
            }
        }
        if matches!(self.state, "missing" | "stale") {
            problems.push(Problem::new("OAH_INTENT_NOT_CURRENT", format!(
                "the bound intent is {}: {}. Restore the bound packet, or bind the new revision with oah start --packet",
                self.state, self.reason
            )));
        }
        problems
    }
}

fn relative_path(root: &Path, path: &Path) -> Result<Option<String>> {
    let root = root
        .canonicalize()
        .map_err(|_| unsupported("the resolved repository root"))?;
    let path = path
        .canonicalize()
        .map_err(|_| unsupported("the resolved packet path"))?;
    let Ok(rel) = path.strip_prefix(root) else {
        return Ok(None);
    };
    let rel = rel
        .to_str()
        .ok_or_else(|| unsupported("the resolved packet path"))?;
    #[cfg(windows)]
    let rel = rel.replace('\\', "/");
    #[cfg(not(windows))]
    let rel = rel.to_owned();
    Ok(Some(rel))
}

struct Earlier<'a> {
    label: &'static str,
    id: &'a str,
    revision: &'a str,
    digest: &'a str,
    accepted: bool,
}

impl Earlier<'_> {
    fn compare(&self, current: &Intent, revision: &str) -> Option<Problem> {
        let Self {
            label,
            id,
            revision: previous,
            digest,
            accepted,
        } = *self;
        if current.id != id {
            return Some(Problem::new(
                "OAH_INTENT_ID_CHANGED",
                format!(
                    "Intent-ID is {}, but {label} says {id}. Keep the ID: a changed goal raises Revision of {id}",
                    current.id
                ),
            ));
        }
        match (revision.len(), revision).cmp(&(previous.len(), previous)) {
            Ordering::Less => Some(Problem::new(
                "OAH_INTENT_REVISION_INVALID",
                format!(
                    "Revision {revision} is lower than {previous} in {label}; revisions only go up"
                ),
            )),
            Ordering::Equal if accepted && current.digest != digest => {
                let next = &current.revision + 1u32;
                Some(Problem::new(
                    "OAH_INTENT_REVISION_REQUIRED",
                    format!(
                        "the intent changed since {label}, but it is still revision {previous}. Set Revision: {next}, then Status: accepted again once you approve it"
                    ),
                ))
            }
            _ => None,
        }
    }
}
