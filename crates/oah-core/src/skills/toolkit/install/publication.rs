use super::super::{
    Bundled, Catalog, CopyAction, InstallLevel, KIT_MARK, MARKER, SkillCopy, UPSTREAM,
    classify_existing, frontmatter, stage, strings, upstream_commit_from,
};
use super::{Env, InstallError, InstallPlan, Installed, Project, io_error};
use crate::Coded;
use crate::fsx::LockOptions;
use crate::fsx::skill_publish::toolkit::{Entry, Payload, Root, Tree};
use crate::fsx::skill_publish::{PublishError, SkillLeaf};
use crate::lease_document::{
    LeaseStart, StateLock, release_owned_lease, start_lease, with_lease_status_entries,
};
use chrono::{SecondsFormat, Utc};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const TASK: &str = "oah-skills";
const AGENT: &str = "oah";
const NOTE: &str = "oah skills install";
const RELEASE_REASON: &str = "oah skills install finished";

pub(in crate::skills::toolkit) struct Lease {
    id: String,
    pub(in crate::skills::toolkit) scope: Vec<String>,
    worktree: String,
}

struct Source {
    parent: Root,
    leaf: SkillLeaf,
    path: PathBuf,
}

impl Source {
    fn capture(&self) -> Result<Tree, InstallError> {
        self.parent
            .capture(&[], &self.leaf)
            .map_err(|error| at(&self.path, error))
    }
}

pub(super) fn apply(
    env: &Env,
    project: &Project,
    plan: &InstallPlan,
    catalog: &Catalog,
) -> Result<Installed, InstallError> {
    let project_level = plan.level == InstallLevel::Project;
    let home =
        Root::open(&plan.publication_home).map_err(|error| at(&plan.publication_home, error))?;
    let root = if project_level {
        &Root::open(&project.root).map_err(|error| at(&project.root, error))?
    } else {
        &home
    };
    let base = if project_level {
        &project.root
    } else {
        &plan.publication_home
    };
    let mut scope = Vec::new();
    let mut targets = Vec::new();
    for copy in &plan.copies {
        let folder = copy.engine.skill_folder();
        if copy.dest
            != super::super::path_spelling(&base.join(folder).join("skills").join(&copy.name))
        {
            return Err(changed(&copy.dest));
        }
        let scope_path = format!("{folder}/skills");
        if !scope.contains(&scope_path) {
            scope.push(scope_path);
        }
        targets.push((copy, [folder, "skills"], leaf(&copy.name)?));
    }
    let sources = plan
        .sources
        .iter()
        .filter_map(|(item, path)| path.as_ref().map(|path| (item, path)))
        .filter(|(item, _)| {
            plan.copies
                .iter()
                .any(|copy| &copy.item == *item && copy.action != CopyAction::Keep)
        })
        .map(|(item, path)| {
            let absolute = env.cwd().join(path);
            let parent = absolute.parent().ok_or_else(|| changed(path))?;
            let parent = Root::open(parent).map_err(|error| at(parent, error))?;
            Ok((
                item.as_str(),
                Source {
                    parent,
                    leaf: leaf(item)?,
                    path: path.clone(),
                },
            ))
        })
        .collect::<Result<BTreeMap<_, _>, InstallError>>()?;
    let state = project.state_dir.parent().expect("located Git state");
    let lease = project_level
        .then(|| take_lease(env, &scope, NOTE))
        .transpose()?;
    let result: Result<_, InstallError> = (|| {
        if targets
            .iter()
            .all(|(copy, _, _)| copy.action == CopyAction::Keep)
        {
            return Ok(Vec::new());
        }
        let state_root = open_or_create(state)?;
        let lock_root = home.ensure(&[".oah"]).map_err(io_error)?;
        let home_state = plan.publication_home.join(".oah");
        let check_roots = || {
            state_root
                .check()
                .and_then(|()| lock_root.check())
                .map_err(io_error)
        };
        let mut source_trees = BTreeMap::new();
        let mut destinations = Vec::new();
        with_locks(state, &home_state, lease.as_ref(), || {
            check_roots()?;
            for (&item, source) in &sources {
                source_trees.insert(item, source.capture()?);
            }
            for (copy, parents, leaf) in &targets {
                let live = root
                    .capture(parents, leaf)
                    .map_err(|error| at(&copy.dest, error))?;
                let action = classify_live(copy, &live, project_level, &plan.commits[&copy.item])?;
                if action != copy.action {
                    return Err(changed(&copy.dest));
                }
                destinations.push(live);
            }
            Ok(())
        })?;
        let now = Utc::now();
        let stamp = now.to_rfc3339_opts(SecondsFormat::Micros, true);
        let mut fetched = BTreeMap::new();
        let mut payloads = Vec::with_capacity(targets.len());
        for ((copy, _, _), live) in targets.iter().zip(&destinations) {
            if copy.action == CopyAction::Keep
                || classify_live(copy, live, !copy.outside_project, &plan.commits[&copy.item])?
                    == CopyAction::Keep
            {
                payloads.push(None);
                continue;
            }
            let item = catalog
                .bundled
                .iter()
                .find(|entry| entry.name == copy.item)
                .ok_or_else(|| changed(&copy.dest))?;
            let key = copy.item.as_str();
            let (path, data) = if let Some(source) = sources.get(key) {
                (source.path.as_path(), &source_trees[key].payload)
            } else {
                let data = match fetched.entry(key) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(stage::fetch_item(env, item, now.date_naive())?)
                    }
                };
                (Path::new(key), &*data)
            };
            payloads.push(Some(build_copy(
                (&copy.skill, &copy.dest),
                item,
                path,
                data,
                &plan.commits[&copy.item],
                &stamp,
                if sources.contains_key(key) {
                    CopyBuild::LocalInstall
                } else {
                    CopyBuild::FetchedInstall
                },
            )?));
        }
        let mut paths = Vec::new();
        with_locks(state, &home_state, lease.as_ref(), || {
            check_roots()?;
            for (&item, source) in &sources {
                if source.capture()? != source_trees[item] {
                    return Err(changed(&source.path));
                }
            }
            for ((copy, parents, leaf), saved) in targets.iter().zip(&destinations) {
                if root
                    .capture(parents, leaf)
                    .map_err(|error| at(&copy.dest, error))?
                    != *saved
                {
                    return Err(changed(&copy.dest));
                }
            }
            for (((copy, parents, leaf), saved), payload) in
                targets.iter().zip(&destinations).zip(&payloads)
            {
                if let Some(payload) = payload {
                    if let Some(lease) = &lease {
                        verify_lease(state, lease)?;
                    }
                    root.publish(parents, leaf, saved, payload)
                        .map_err(|error| at(&copy.dest, error))?;
                    paths.push(copy.dest.clone());
                }
            }
            Ok(())
        })?;
        Ok(paths)
    })();
    let released_scope = if let Some(lease) = lease {
        let release = release_owned_lease(env, TASK, AGENT, RELEASE_REASON, &lease.id);
        match (release, &result) {
            (Ok(_), _) => Some(lease.scope),
            (Err(error), Ok(_)) => return Err(InstallError(error.code(), error.message())),
            (Err(error), Err(original))
                if error.code() == "OAH_SKILLS_LEASE_REQUIRED"
                    || error.code() == "OAH_LEASE_NOT_FOUND" =>
            {
                return Err(InstallError(original.0, original.1.clone()));
            }
            (Err(error), Err(original)) => {
                return Err(InstallError(original.0, format!("{}\n{error}", original.1)));
            }
        }
    } else {
        None
    };
    Ok(Installed {
        paths: result?,
        released_scope,
    })
}

fn classify_live(
    copy: &SkillCopy,
    live: &Tree,
    project: bool,
    commit: &str,
) -> Result<CopyAction, InstallError> {
    if !live.present() {
        return Ok(CopyAction::Install);
    }
    let marker = bytes(&live.payload, MARKER).and_then(|bytes| serde_json::from_slice(bytes).ok());
    let (action, reason) = classify_existing(marker.as_ref(), &copy.item, project, commit);
    if action == CopyAction::Conflict {
        return Err(InstallError("OAH_SKILLS_INSTALL_CONFLICT", reason));
    }
    Ok(action)
}

fn with_locks(
    state: &Path,
    home_state: &Path,
    lease: Option<&Lease>,
    action: impl FnOnce() -> Result<(), InstallError>,
) -> Result<(), InstallError> {
    let guard = project_lock(state, LockOptions::default())?;
    let publication = user_lock(home_state, LockOptions::default())?;
    verify_locks(&guard, state, &publication, home_state)?;
    if let Some(lease) = lease {
        verify_lease(state, lease)?;
    }
    action()
}

pub(in crate::skills::toolkit) fn project_lock(
    state: &Path,
    options: LockOptions,
) -> Result<StateLock, InstallError> {
    let state_lock = OsStr::new(".lock");
    StateLock::acquire_named(state, state_lock, options)
        .map_err(|error| InstallError(error.code(), error.message()))
}

pub(in crate::skills::toolkit) fn user_lock(
    home_state: &Path,
    options: LockOptions,
) -> Result<StateLock, InstallError> {
    let publish_lock = OsStr::new("skills-publish.lock");
    StateLock::acquire_named(home_state, publish_lock, options)
        .map_err(|error| {
            if error.code() == "OAH_STATE_LOCK_TIMEOUT" {
                InstallError("OAH_SKILLS_PUBLISH_BUSY", "another skill install or update is publishing; wait for it to finish, then retry the oah skills command".into())
            } else {
                io_error(error.message())
            }
        })
}

pub(in crate::skills::toolkit) fn verify_locks(
    guard: &StateLock,
    state: &Path,
    publication: &StateLock,
    home_state: &Path,
) -> Result<(), InstallError> {
    guard
        .verify_named(state, OsStr::new(".lock"))
        .map_err(io_error)?;
    publication
        .verify_named(home_state, OsStr::new("skills-publish.lock"))
        .map_err(io_error)
}

pub(in crate::skills::toolkit) fn take_lease(
    env: &Env,
    scope: &[String],
    note: &str,
) -> Result<Lease, InstallError> {
    let started = start_lease(
        env,
        LeaseStart {
            task: TASK,
            agent: AGENT,
            note,
            ttl_hours: 1.0,
            scope,
            gates: &[],
            packet: None,
            draft_revision: None,
            draft_digest: None,
            draft_reason: None,
            json: true,
        },
    )
    .map_err(|error| InstallError(error.code(), error.message()))?;
    let record: Value = serde_json::from_str(&started.output).expect("native lease output is JSON");
    Ok(Lease {
        id: record["id"].as_str().expect("lease id").into(),
        scope: serde_json::from_value(record["scope"].clone()).expect("lease scope"),
        worktree: record["worktree"].as_str().expect("lease worktree").into(),
    })
}

impl Lease {
    pub(in crate::skills::toolkit) fn release(
        self,
        env: &Env,
        reason: &str,
    ) -> Result<Vec<String>, InstallError> {
        release_owned_lease(env, TASK, AGENT, reason, &self.id)
            .map_err(|error| InstallError(error.code(), error.message()))?;
        Ok(self.scope)
    }
}

pub(in crate::skills::toolkit) fn verify_lease(
    state: &Path,
    lease: &Lease,
) -> Result<(), InstallError> {
    let scope = json!(lease.scope);
    let current = with_lease_status_entries(
        state,
        || Utc::now().to_rfc3339(),
        |document, entries| {
            entries
                .iter()
                .filter(|entry| !entry.stale && entry.record.task == TASK.as_bytes())
                .any(|entry| {
                    let record = &document.raw.unwrap_or_default()[entry.record.span.clone()];
                    serde_json::from_slice::<Value>(record).is_ok_and(|record| {
                        record["id"].as_str() == Some(&lease.id)
                            && record["scope"] == scope
                            && record["worktree"].as_str() == Some(&lease.worktree)
                    })
                })
        },
    )
    .map_err(io_error)?;
    if !current {
        return Err(InstallError(
            "OAH_SKILLS_LEASE_REQUIRED",
            "the skill publication lease expired or changed; rerun the skills command".into(),
        ));
    }
    Ok(())
}

pub(in crate::skills::toolkit) fn open_or_create(path: &Path) -> Result<Root, InstallError> {
    let (root, parts) = root_and_missing(path)?;
    root.ensure(&parts).map_err(|error| at(path, error))
}

pub(in crate::skills::toolkit) fn root_and_missing(
    path: &Path,
) -> Result<(Root, Vec<&str>), InstallError> {
    let mut parts = Vec::new();
    let mut parent = path;
    loop {
        match std::fs::symlink_metadata(parent) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = parent
                    .file_name()
                    .and_then(OsStr::to_str)
                    .ok_or_else(|| changed(path))?;
                leaf(name)?;
                parts.push(name);
                parent = parent.parent().ok_or_else(|| changed(path))?;
            }
            Err(error) => return Err(io_error(error)),
        }
    }
    parts.reverse();
    let root = Root::open(parent).map_err(|error| at(path, error))?;
    Ok((root, parts))
}

fn leaf(name: &str) -> Result<SkillLeaf, InstallError> {
    SkillLeaf::new(name).map_err(io_error)
}

fn at(path: &Path, error: PublishError) -> InstallError {
    match error {
        PublishError::Changed | PublishError::Occupied => changed(path),
        _ => io_error(format!("{}: {error}", path.display())),
    }
}

fn changed(path: &Path) -> InstallError {
    InstallError(
        "OAH_SKILLS_INSTALL_CONFLICT",
        format!(
            "{} or its source changed during preparation; run oah skills install again",
            path.display()
        ),
    )
}

pub(in crate::skills::toolkit) fn bytes<'a>(data: &'a Payload, path: &str) -> Option<&'a [u8]> {
    match data.get(path)? {
        Entry::File { bytes, .. } => Some(bytes),
        Entry::Directory => None,
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn copy_below(data: &Payload, folder: &str, to: &str, target: &mut Payload) {
    let prefix = if folder.is_empty() {
        String::new()
    } else {
        format!("{folder}/")
    };
    for (name, entry) in data.range(prefix.clone()..) {
        let Some(relative) = name.strip_prefix(&prefix) else {
            break;
        };
        target.insert(format!("{to}{relative}"), entry.clone());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::skills::toolkit) enum CopyBuild {
    LocalInstall,
    FetchedInstall,
    Update,
}

pub(in crate::skills::toolkit) fn build_copy(
    (relative, destination): (&str, &Path),
    item: &Bundled,
    source: &Path,
    data: &Payload,
    commit: &str,
    stamp: &str,
    build: CopyBuild,
) -> Result<Payload, InstallError> {
    let invalid = |error| {
        InstallError(
            "OAH_TOOLKIT_CATALOG_INVALID",
            format!("{}: {error}", source.join(UPSTREAM).display()),
        )
    };
    let upstream: Value =
        serde_json::from_slice(bytes(data, UPSTREAM).ok_or_else(|| changed(destination))?)
            .map_err(|error| invalid(error.to_string()))?;
    if upstream_commit_from(&upstream).map_err(&invalid)? != commit {
        return Err(changed(destination));
    }
    let record = upstream.as_object().expect("validated toolkit receipt");
    let skill = if relative == "." { "" } else { relative };
    let mut target = Payload::new();
    copy_below(data, skill, "", &mut target);
    if bytes(&target, "SKILL.md").is_none() {
        return Err(InstallError(
            "OAH_SKILLS_BUNDLE_BROKEN",
            format!(
                "{} has no SKILL.md; reinstall oah",
                source.join(skill).display()
            ),
        ));
    }
    target.remove(UPSTREAM);
    let prefix = if skill.is_empty() {
        String::new()
    } else {
        format!("{skill}/")
    };
    let executable_paths = strings(record, "executables").map_err(&invalid)?;
    let mut executables: BTreeSet<_> = executable_paths
        .iter()
        .filter_map(|name| name.strip_prefix(&prefix).map(str::to_owned))
        .collect();
    let license = upstream["license_file"]
        .as_str()
        .expect("validated license path");
    let mut extras = vec![license];
    extras.extend(strings(record, "notice_files").map_err(&invalid)?);
    for &path in &extras {
        if !target.contains_key(basename(path)) {
            let file = data
                .get(path)
                .filter(|entry| matches!(entry, Entry::File { .. }))
                .ok_or_else(|| io_error(format!("{} is missing", source.join(path).display())))?;
            target.insert(basename(path).into(), file.clone());
        }
        if executable_paths.contains(&path) {
            executables.insert(basename(path).into());
        }
    }
    for folder in item.support.get(relative).into_iter().flatten() {
        let name = basename(folder);
        if !target.contains_key(name) {
            if !matches!(data.get(folder), Some(Entry::Directory)) {
                return Err(io_error(format!(
                    "{} is missing",
                    source.join(folder).display()
                )));
            }
            target.insert(name.into(), Entry::Directory);
            copy_below(data, folder, &format!("{name}/"), &mut target);
        }
        let prefix = format!("{folder}/");
        executables.extend(executable_paths.iter().filter_map(|path| {
            path.strip_prefix(&prefix)
                .map(|rest| format!("{name}/{rest}"))
        }));
    }
    let subpath = [upstream["subpath"].as_str().unwrap_or_default(), skill]
        .into_iter()
        .filter(|path| !path.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let marker = json!({
        "kit": KIT_MARK, "item": item.name, "skill": relative, "repository": upstream["repository"],
        "subpath": subpath, "commit": commit, "spdx": upstream["spdx"], "license_file": basename(license),
        "license_sha256": upstream["license_sha256"], "executables": executables, "installed_at": stamp,
    });
    let ordered: BTreeMap<_, _> = marker.as_object().expect("marker object").iter().collect();
    let bytes = format!(
        "{}\n",
        serde_json::to_string_pretty(&ordered).expect("marker JSON")
    );
    target.insert(
        MARKER.into(),
        Entry::File {
            bytes: bytes.into_bytes(),
            mode: if cfg!(unix) { 0o644 } else { 0 },
        },
    );
    for entry in target.values_mut() {
        if let Entry::File { mode, .. } = entry {
            *mode &= if cfg!(unix) { 0o777 } else { 0 };
        }
    }
    if build != CopyBuild::Update {
        verify_skill(&target, &destination.join("SKILL.md"))?;
    }
    if build == CopyBuild::FetchedInstall {
        stage::verify_copy(&target, data, &extras, &executables)?;
    }
    Ok(target)
}

fn verify_skill(payload: &Payload, path: &Path) -> Result<(), InstallError> {
    static LINKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\[[^\]]*\]\(\s*<?([^\s)>]+)>?(?:\s+"[^"]*")?\s*\)"#).expect("link regex")
    });
    static INLINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"`+[^`]*`+").expect("code regex"));
    static SCHEME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[A-Za-z][A-Za-z0-9+.-]*:").expect("scheme regex"));
    let invalid = |problem| InstallError("OAH_SKILLS_VERIFY_FAILED", problem);
    let path = path.display();
    let text = std::str::from_utf8(bytes(payload, "SKILL.md").expect("checked SKILL.md"))
        .map_err(|error| invalid(format!("{path}: cannot be read as UTF-8 ({error})")))?;
    frontmatter::metadata(text, &path.to_string()).map_err(&invalid)?;
    let start = text
        .get(3..)
        .and_then(|tail| tail.find("---"))
        .map_or(0, |index| index + 6);
    let mut fenced = false;
    let mut problems = Vec::new();
    for line in text[start..].lines() {
        let start = line.trim_start();
        if start.starts_with("```") || start.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        for link in LINKS.captures_iter(&INLINE.replace_all(line, "")) {
            let target = &link[1];
            if target.starts_with(['#', '/']) || SCHEME.is_match(target) {
                continue;
            }
            let relative = target.split(['#', '?']).next().unwrap_or_default();
            let mut segments = Vec::new();
            let inside = relative.split('/').all(|part| match part {
                "" | "." => true,
                ".." => segments.pop().is_some(),
                part => {
                    segments.push(part);
                    true
                }
            });
            if !inside {
                problems.push(format!("{path}: link {target} points outside the skill"));
            } else if !segments.is_empty() && !payload.contains_key(&segments.join("/")) {
                problems.push(format!("{path}: link {target} points at a missing file"));
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(invalid(problems.join("; ")))
    }
}

#[cfg(test)]
#[path = "publication/tests.rs"]
mod tests;
