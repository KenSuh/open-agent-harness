use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::app::Ctx;
use crate::config::SourceConfig;
use crate::dto::rfc3339_utc;
use crate::error::Coded;
use crate::fsx::skill_publish::{Content, PublishError};

use super::super::canonical_json::canonical;
use super::super::impact_map_manifest::{self as manifest, Current, Generator};
use super::super::impact_map_validate::{
    Decision, ExpectedManifest, ManifestKind, MapRead, canonical_digest, validate,
};
use super::super::wiki_state_decode::MAX_STATE_NESTING;
use super::{Error, MAP_LIMIT, Worktree, child, map_name};

pub(super) mod files;

const ATTEMPTS: usize = 3;
const MAX_LOCK_WAIT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshAction {
    Fresh,
    Built,
    Refreshed,
}

#[derive(Debug)]
pub struct RefreshResult {
    pub path: PathBuf,
    pub action: RefreshAction,
    pub changed: usize,
    pub reason: String,
    pub stored: Value,
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    pub(in crate::project_tools) graph_file: String,
}

pub struct Prior<'a> {
    pub data: &'a Value,
    pub inputs: &'a Map<String, Value>,
}

#[derive(Debug)]
pub enum RefreshError<E> {
    Selection(Error),
    Capture(manifest::Error),
    LockTimeout { path: PathBuf, wait: Duration },
    InputsMoved,
    SavedMapTooLarge,
    InvalidData,
    Build(E),
    Store(PublishError),
}

impl<E> From<Error> for RefreshError<E> {
    fn from(err: Error) -> Self {
        Self::Selection(err)
    }
}

impl<E> From<PublishError> for RefreshError<E> {
    fn from(err: PublishError) -> Self {
        Self::Store(err)
    }
}

impl<E: Coded> Coded for RefreshError<E> {
    fn code(&self) -> &'static str {
        match self {
            Self::Selection(err) => err.code(),
            Self::Capture(err) => err.code(),
            Self::LockTimeout { .. } => "OAH_STATE_LOCK_TIMEOUT",
            Self::InputsMoved => "OAH_IMPACT_STALE",
            Self::SavedMapTooLarge => "OAH_IMPACT_INPUT_LIMIT",
            Self::InvalidData => "OAH_IMPACT_INVALID_DATA",
            Self::Build(err) => err.code(),
            Self::Store(
                PublishError::MovedUnverified { .. } | PublishError::AtDestination { .. },
            ) => "OAH_IMPACT_PUBLICATION_UNVERIFIED",
            Self::Store(_) => "OAH_STATE_IO",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Selection(err) => err.message(),
            Self::Capture(err) => err.message(),
            Self::Build(err) => err.message(),
            Self::LockTimeout { .. } => "Another command holds the Impact Map writer lock.".into(),
            Self::InputsMoved => {
                "The Impact Map inputs kept changing. Retry in a stable worktree.".into()
            }
            Self::SavedMapTooLarge => "The saved Impact Map exceeds the native read limit.".into(),
            Self::InvalidData => {
                "The builder returned data outside the supported v2 map format.".into()
            }
            Self::Store(_) => {
                "The Impact Map store operation failed. Check the map and retry.".into()
            }
        }
    }
}

pub fn refresh_map(
    ctx: &Ctx<'_>,
    project_id: &str,
    generator: Generator,
    force: bool,
) -> Result<RefreshResult, RefreshError<manifest::Error>> {
    check_cancel(ctx)?;
    let worktree = Worktree::open(ctx.session, project_id)?;
    match manifest::capture(ctx, project_id, generator) {
        Ok(_) | Err(manifest::Error::ChangedDuringCapture) => {}
        Err(error) => return Err(RefreshError::Capture(error)),
    }
    refresh_worktree(
        ctx,
        project_id,
        &worktree,
        generator,
        force,
        |_, current, prior| {
            manifest::build_data(
                ctx,
                project_id,
                current,
                generator,
                prior.map(|prior| (prior.data, prior.inputs)),
            )
            .map_err(|error| match error {
                manifest::Error::ChangedDuringCapture => RefreshError::InputsMoved,
                other => RefreshError::Build(other),
            })
        },
    )
}

/// Refresh the selected worktree under the shared writer lock. The callback may
/// run again after input movement. Return data for the supplied snapshot and
/// use `prior` only as an optional basis for incremental work.
pub fn refresh<E>(
    ctx: &Ctx<'_>,
    project_id: &str,
    generator: Generator,
    force: bool,
    mut build: impl FnMut(&Path, &Current, Option<Prior<'_>>) -> Result<Map<String, Value>, E>,
) -> Result<RefreshResult, RefreshError<E>> {
    check_cancel(ctx)?;
    let worktree = Worktree::open(ctx.session, project_id)?;
    refresh_worktree(
        ctx,
        project_id,
        &worktree,
        generator,
        force,
        |root, current, prior| build(root, current, prior).map_err(RefreshError::Build),
    )
}

pub(in crate::project_tools) fn refresh_worktree<E>(
    ctx: &Ctx<'_>,
    project_id: &str,
    worktree: &Worktree<'_>,
    generator: Generator,
    force: bool,
    mut build: impl FnMut(
        &Path,
        &Current,
        Option<Prior<'_>>,
    ) -> Result<Map<String, Value>, RefreshError<E>>,
) -> Result<RefreshResult, RefreshError<E>> {
    let wait = lock_wait(worktree).map_err(RefreshError::Capture)?;
    check_cancel(ctx)?;
    worktree.check()?;
    let state = files::ensure_state(worktree)?;
    let impact = files::ensure_child(state.folder.as_ref().expect("materialized state"), "impact")?;
    let lock = files::Lock::acquire(&impact, &state.path.join("impact"), ".lock", wait, || {
        worktree.check_selection()?;
        check_cancel(ctx)
    })?;
    worktree.check()?;
    state.check(&worktree.state()?)?;
    let maps = files::ensure_child(&impact, "maps")?;
    let name = map_name(&worktree.digest);
    let path = state.map_path(&name);
    let check = || {
        worktree.check()?;
        state.check(&worktree.state()?)?;
        lock.check()?;
        maps.check()?;
        check_cancel(ctx)
    };
    let capture = || {
        check()?;
        let current = manifest::capture(ctx, project_id, generator).map_err(|err| match err {
            manifest::Error::ChangedDuringCapture => RefreshError::InputsMoved,
            other => RefreshError::Capture(other),
        })?;
        check()?;
        Ok(current)
    };
    for _ in 0..ATTEMPTS {
        let current = match capture() {
            Err(RefreshError::InputsMoved) => continue,
            result => result?,
        };
        let before = files::map_revision(&maps, &name)?;
        let manifest = json!(current.manifest);
        let inputs = json!(current.inputs);
        let saved = before
            .as_ref()
            .map_or(MapRead::Missing, |old| MapRead::Bytes(old.bytes()));
        let judgment = validate(saved, expected_manifest(&manifest), MAP_LIMIT);
        let mut reason = judgment.decision().reason().to_owned();
        let mut prior = judgment.incremental().and_then(|(data, keys)| {
            (data.as_object().is_some_and(map_shape) && keys.values().all(Value::is_string))
                .then_some(Prior { data, inputs: keys })
        });
        if *judgment.decision() == Decision::Fresh {
            if let Some(prior) = &prior
                && Some(prior.inputs) == inputs.as_object()
            {
                if !force {
                    check()?;
                    return Ok(RefreshResult {
                        path,
                        action: RefreshAction::Fresh,
                        changed: 0,
                        reason,
                        stored: judgment.stored.expect("validated map"),
                        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
                        graph_file: current.graph_file,
                    });
                }
            } else {
                reason = "invalid saved data or inputs".to_owned();
                prior = None;
            }
        }
        let prior = if force { None } else { prior };
        let changed = prior.as_ref().map(|prior| {
            current
                .inputs
                .iter()
                .filter(|(path, key)| {
                    prior.inputs.get(path.as_str()).and_then(Value::as_str) != Some(key.as_str())
                })
                .count()
                + prior
                    .inputs
                    .keys()
                    .filter(|path| !current.inputs.contains_key(*path))
                    .count()
        });
        check()?;
        let mut data = match build(&worktree.root, &current, prior) {
            Err(RefreshError::InputsMoved) => continue,
            result => result?,
        };
        drop(judgment);
        check()?;
        data.insert(
            "excluded_paths".into(),
            json!(current.manifest.excluded_paths),
        );
        if !map_shape(&data) {
            return Err(RefreshError::InvalidData);
        }
        let (action, changed) = changed.map_or_else(
            || {
                (
                    RefreshAction::Built,
                    data["files"].as_object().expect("checked files").len(),
                )
            },
            |changed| (RefreshAction::Refreshed, changed),
        );
        let data = Value::Object(data);
        let result = bounded_depth(&data, MAX_STATE_NESTING - 1)
            .then(|| canonical_digest(&data))
            .flatten()
            .ok_or(RefreshError::InvalidData)?;
        let mut stored = json!({
            "schema": 2,
            "commit": current.manifest.head,
            "tool": current.manifest.tool,
            "manifest": manifest,
            "manifest_digest": canonical_digest(&manifest).expect("integer manifest"),
            "inputs": inputs,
            "result": result,
            "updated_at": timestamp(),
        });
        stored["data"] = data;
        let mut bytes = canonical(&stored).into_bytes();
        bytes.push(b'\n');
        if *validate(
            MapRead::Bytes(&bytes),
            expected_manifest(&stored["manifest"]),
            MAP_LIMIT,
        )
        .decision()
            != Decision::Fresh
        {
            return Err(RefreshError::InvalidData);
        }
        let commit = maps.write_observed(&name, before.as_ref(), bytes, |_| {
            if capture()? != current {
                return Err(RefreshError::InputsMoved);
            }
            Ok(())
        });
        if matches!(commit, Err(RefreshError::InputsMoved)) {
            continue;
        }
        commit?;
        if reason.is_empty() {
            reason = "forced".to_owned();
        }
        return Ok(RefreshResult {
            path,
            action,
            changed,
            reason,
            stored,
            #[cfg(any(target_os = "macos", target_os = "linux", windows))]
            graph_file: current.graph_file,
        });
    }
    Err(RefreshError::InputsMoved)
}

fn expected_manifest(manifest: &Value) -> ExpectedManifest<'_> {
    ExpectedManifest::new(
        manifest.as_object().expect("manifest object"),
        ManifestKind::Worktree,
    )
    .expect("native manifest has the v2 identity fields")
}

fn check_cancel<E>(ctx: &Ctx<'_>) -> Result<(), RefreshError<E>> {
    ctx.cancel
        .check()
        .map_err(|_| RefreshError::Capture(manifest::Error::Cancelled))
}

fn lock_wait(worktree: &Worktree<'_>) -> Result<Duration, manifest::Error> {
    let Some(config) = child(&worktree.folder, ".oah")? else {
        return Ok(Duration::from_secs(120));
    };
    let bytes = match config.read_working_file("config.toml", 1 << 20) {
        Ok(Content::Bytes(bytes)) => bytes,
        Err(PublishError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Duration::from_secs(120));
        }
        _ => return Err(manifest::Error::Config),
    };
    let source = SourceConfig::parse(bytes, None, None).map_err(|_| manifest::Error::Config)?;
    let values = source.file().values();
    let seconds = match values.get_path(&["impact", "lock_timeout"]) {
        None => 120.0,
        Some(value) => value
            .as_float()
            .or_else(|| value.as_integer().map(|n| n as f64))
            .filter(|seconds| *seconds > 0.0)
            .ok_or(manifest::Error::Config)?,
    };
    Ok(Duration::from_secs_f64(
        seconds.min(MAX_LOCK_WAIT.as_secs_f64()),
    ))
}

fn map_shape(data: &Map<String, Value>) -> bool {
    ["files", "hits", "db_hits"]
        .iter()
        .all(|key| data.get(*key).is_some_and(Value::is_object))
        && data.get("history").is_some_and(Value::is_array)
        && data
            .get("db")
            .is_some_and(|db| db.is_object() || db.is_null())
}

fn bounded_depth(value: &Value, remaining: usize) -> bool {
    match value {
        Value::Array(items) => {
            remaining > 0 && items.iter().all(|item| bounded_depth(item, remaining - 1))
        }
        Value::Object(items) => {
            remaining > 0
                && items
                    .values()
                    .all(|item| bounded_depth(item, remaining - 1))
        }
        _ => true,
    }
}

fn timestamp() -> String {
    let now = SystemTime::now();
    let mut iso = rfc3339_utc(now);
    iso.pop();
    let micros = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_micros());
    if micros != 0 {
        iso.push_str(&format!(".{micros:06}"));
    }
    iso.push_str("+00:00");
    iso
}
