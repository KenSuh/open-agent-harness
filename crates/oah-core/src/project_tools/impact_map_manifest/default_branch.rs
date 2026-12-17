use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;
use serde_json::Value;

use crate::error::Coded;
use crate::fsx::skill_publish::Folder;
use crate::paths::Env;

use super::super::impact_map_store::{self as store, Observation, RefreshError};
use super::{
    Budget, CONTENT_LIMIT, Ctx, DEADLINE, Error, Gate, Generator, MAX_RECORDS, git, read_settings,
    revision, selected, settings::Settings,
};

mod cache;
mod network;

pub type QueryError = RefreshError<Error>;

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub offline: bool,
    pub no_refresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Fresh,
    Stale,
    Unavailable,
}

#[derive(Debug)]
pub struct DefaultBranch {
    pub state: State,
    pub reason: String,
    pub remote: Option<String>,
    pub branch: Option<String>,
    pub commit: Option<String>,
    map: Option<Value>,
    map_change: Option<MapChange>,
    generation: Option<String>,
    source: Option<PathBuf>,
}

#[derive(Debug)]
pub struct MapChange {
    pub action: &'static str,
    pub changed: usize,
    pub reason: String,
}

impl DefaultBranch {
    pub fn data(&self) -> Option<&Value> {
        self.map.as_ref()?.get("data")
    }

    pub fn map_record(&self) -> Option<(&Value, &MapChange)> {
        Some((self.map.as_ref()?, self.map_change.as_ref()?))
    }

    pub fn report_manifest_digest(&self) -> Option<String> {
        let mut manifest = self.map.as_ref()?.get("manifest")?.clone();
        manifest.as_object_mut()?.remove("generation");
        super::super::impact_map_validate::canonical_digest(&manifest)
    }

    pub fn reference(&self) -> Option<String> {
        self.commit.as_ref()?;
        Some(format!(
            "refs/remotes/{}/{}",
            self.remote.as_ref()?,
            self.branch.as_ref()?
        ))
    }

    /// Use this bare repository only for reads performed inside the query callback.
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    fn fallback(
        previous: Option<Self>,
        reason: &str,
        remote: Option<&str>,
        branch: Option<String>,
    ) -> Self {
        if let Some(mut prior) = previous {
            prior.reason = reason.into();
            prior
        } else {
            Self {
                state: State::Unavailable,
                reason: reason.into(),
                remote: remote.map(str::to_owned),
                branch,
                commit: None,
                map: None,
                map_change: None,
                generation: None,
                source: None,
            }
        }
    }
}

/// Refresh the confirmed remote HEAD and run the reader under the mirror lock.
/// Transport or map failures use the last recorded data if present. A stale map
/// remains usable when its objects are missing. Selection and lock errors are returned.
pub fn with_query<T>(
    ctx: &Ctx<'_>,
    project_id: &str,
    generator: Generator,
    options: Options,
    read: impl FnOnce(&DefaultBranch) -> T,
) -> Result<T, QueryError> {
    let worktree = selected(ctx, project_id).map_err(QueryError::Capture)?;
    let gate = Gate {
        worktree: &worktree,
        cancel: ctx.cancel,
        deadline: Instant::now() + DEADLINE,
    };
    let check = || {
        ctx.cancel
            .check()
            .map_err(|_| QueryError::Capture(Error::Cancelled))?;
        worktree.check()?;
        Ok(())
    };
    let mut budget = Budget {
        gate: &gate,
        remaining_bytes: CONTENT_LIMIT,
        remaining_entries: MAX_RECORDS,
    };
    let (settings, _) =
        read_settings(&gate, generator, &mut budget).map_err(QueryError::Capture)?;
    let env = ctx.session.env();
    let git = git::Git::open(&gate, env).map_err(QueryError::Capture)?;
    let remote = || {
        let config = git.local_config()?;
        let branch = git.symbolic_branch()?;
        Ok::<_, Error>((config, branch))
    };
    let state = worktree.state()?;
    if let Ok((config, branch)) = remote()
        && matches!(network::remote(&config, branch.as_deref()), Ok(None))
        && prior(&state, &worktree.digest)?.is_none()
    {
        check()?;
        let result = read(&DefaultBranch::fallback(None, "no remote", None, None));
        check()?;
        return Ok(result);
    }

    let state = store::ensure_state(&worktree)?;
    let impact = store::ensure_child(state.folder.as_ref().expect("materialized state"), "impact")?;
    let mirrors = store::ensure_child(&impact, "mirrors")?;
    let mirror_path = state.path.join("impact").join("mirrors");
    let key = &worktree.digest[..16];
    let lock_name = format!("{key}.lock");
    let lock = store::Lock::acquire(
        &mirrors,
        &mirror_path,
        &lock_name,
        settings.lock_timeout,
        check,
    )?;
    let check = || {
        check()?;
        state.check(&worktree.state()?)?;
        lock.check()?;
        Ok(())
    };
    check()?;
    let mut previous = prior(&state, &worktree.digest)?;
    if let Some(prior) = &mut previous {
        prior.source = cache::source(prior, &mirrors, &mirror_path, key);
    }
    let config = remote();
    let remote = config
        .as_ref()
        .map_err(|_| ())
        .and_then(|(config, branch)| network::remote(config, branch.as_deref()).map_err(|_| ()));
    let outcome = match remote {
        Err(()) => DefaultBranch::fallback(previous, "fetch failed", None, None),
        Ok(None) => DefaultBranch::fallback(previous, "no remote", None, None),
        Ok(Some(remote)) => {
            let skip = if options.no_refresh {
                "no-refresh"
            } else if options.offline {
                "offline"
            } else if !settings.refresh_default_branch {
                "refresh_default_branch=false"
            } else {
                ""
            };
            if skip.is_empty() {
                let refresh = Refresh {
                    gate: &gate,
                    git: &git,
                    settings: &settings,
                    env,
                };
                let target = Target {
                    impact: &impact,
                    mirrors: &mirrors,
                    path: &mirror_path,
                    check: &check,
                };
                refresh.fetch(target, budget, &remote, previous)
            } else {
                DefaultBranch::fallback(previous, skip, Some(remote.name), None)
            }
        }
    };
    check()?;
    let result = read(&outcome);
    check()?;
    Ok(result)
}

fn prior(state: &store::State, digest: &str) -> Result<Option<DefaultBranch>, QueryError> {
    Ok(match state.default_map(digest)? {
        Observation::Bytes(bytes) => cache::saved(&bytes, digest),
        _ => None,
    })
}

struct Target<'a> {
    impact: &'a Folder,
    mirrors: &'a Folder,
    path: &'a Path,
    check: &'a dyn Fn() -> Result<(), QueryError>,
}

struct Refresh<'a> {
    gate: &'a Gate<'a>,
    git: &'a git::Git<'a>,
    settings: &'a Settings,
    env: &'a Env,
}

impl Refresh<'_> {
    fn fetch(
        &self,
        target: Target<'_>,
        budget: Budget<'_>,
        remote: &network::Remote<'_>,
        previous: Option<DefaultBranch>,
    ) -> DefaultBranch {
        let mut branch = None;
        let result = self.try_fetch(target, budget, remote, previous.as_ref(), &mut branch);
        result.unwrap_or_else(|reason| {
            DefaultBranch::fallback(previous, &reason, Some(remote.name), branch)
        })
    }

    fn try_fetch(
        &self,
        target: Target<'_>,
        budget: Budget<'_>,
        remote: &network::Remote<'_>,
        previous: Option<&DefaultBranch>,
        branch: &mut Option<String>,
    ) -> Result<DefaultBranch, String> {
        let fetch_failed = |_| "fetch failed".to_owned();
        let url = remote
            .url
            .filter(|url| !url.is_empty())
            .ok_or_else(|| "fetch failed".to_owned())?;
        let width = match remote.format {
            "sha1" => 40,
            "sha256" => 64,
            _ => return Err("fetch failed".into()),
        };
        let digest = &self.gate.worktree.digest;
        let home_name = format!("{}.generations", &digest[..16]);
        let home =
            store::ensure_child::<Error>(target.mirrors, &home_name).map_err(fetch_failed)?;
        let path = target.path.join(home_name);
        let maps = store::ensure_child::<Error>(target.impact, "maps").map_err(fetch_failed)?;
        let name = store::default_map_name(digest);
        let before = store::map_revision::<Error>(&maps, &name).map_err(map_failure)?;
        if (before.is_none() || previous.is_some())
            && cache::collect(
                &home,
                &path,
                previous.and_then(|prior| prior.generation.as_deref()),
            )
            .is_err()
        {
            return Err("cache cleanup pending".into());
        }
        let network = network::Network::new(self.gate, self.env, self.settings.timeout)
            .map_err(network_failure)?;
        let generation = cache::Generation::allocate(&home, &path).map_err(network_failure)?;
        let result = (|| {
            let url = network
                .prepare(&generation, remote, url)
                .map_err(network_failure)?;
            *branch = Some(
                previous
                    .and_then(|prior| prior.branch.clone())
                    .unwrap_or_else(|| "main".into()),
            );
            let discovered = network
                .discover(&generation, &url)
                .map_err(network_failure)?
                .ok_or_else(|| "default branch lookup failed".to_owned())?;
            let reference = format!("refs/remotes/{}/{discovered}", remote.name);
            *branch = Some(discovered.clone());
            let commit = network
                .fetch(&generation, &url, &discovered, &reference)
                .map_err(network_failure)?;
            let build = || {
                self.git.worktree_head(width)?;
                let reader = git::Committed::from_mirror(
                    self.git,
                    &generation.folder,
                    &generation.path,
                    &commit,
                )?;
                let mut inputs = BTreeMap::new();
                let map = revision::build_snapshot(
                    self.gate,
                    &reader,
                    &commit,
                    self.settings,
                    budget,
                    Some(&mut inputs),
                )?;
                Ok::<_, Error>(cache::record(
                    digest,
                    remote.name,
                    &reference,
                    &generation.name,
                    inputs,
                    map,
                ))
            };
            let record = build().map_err(map_failure)?;
            Ok((discovered, commit, record))
        })();
        let settled = generation.settle();
        let cache::Generation {
            name: generation_name,
            path: source,
            folder,
        } = generation;
        drop(folder);
        let (branch, commit, record) = match result {
            Ok(result) => {
                settled.map_err(network_failure)?;
                result
            }
            Err(reason) => {
                if settled.is_ok() && home.check().is_ok() {
                    let _ = fs::remove_dir_all(&source);
                }
                return Err(reason);
            }
        };
        let map_change = cache::map_change(previous.and_then(|prior| prior.map.as_ref()), &record);
        let map_lock = store::Lock::acquire(
            target.impact,
            target.path.parent().expect("mirrors in impact"),
            ".lock",
            self.settings.lock_timeout,
            target.check,
        )
        .map_err(map_failure)?;
        cache::publish(&maps, &name, before.as_ref(), &record, || {
            (target.check)()?;
            map_lock.check()?;
            home.check()?;
            Ok(())
        })
        .map_err(map_failure)?;
        drop(map_lock);
        let _ = cache::collect(&home, &path, Some(&generation_name));
        Ok(DefaultBranch {
            state: State::Fresh,
            reason: String::new(),
            remote: Some(remote.name.into()),
            branch: Some(branch),
            commit: Some(commit),
            map: Some(record),
            map_change: Some(map_change),
            generation: Some(generation_name),
            source: Some(source),
        })
    }
}

fn network_failure(error: Error) -> String {
    if error == Error::TimedOut {
        "fetch timed out".into()
    } else {
        "fetch failed".into()
    }
}

fn map_failure(error: impl Coded) -> String {
    format!("map failed: {}", error.code())
}

fn valid_ref(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || ":~^?*[\\".contains(c))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}
