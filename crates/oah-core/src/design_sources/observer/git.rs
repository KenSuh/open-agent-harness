use std::time::{Duration, Instant};

use chrono::Utc;

use crate::fsx::scratch::{ScratchDirectory, create_eval};
use crate::paths::Env;
use crate::proc::tree::TreeError;
use crate::review::snapshot::{BLOB_LIMIT, CollectError, Entry, Tree};
use crate::skills::toolkit::fetch::{self, FetchOptions};

use super::super::release::parse_refs_with_limit;
use super::{
    ADVERTISEMENT_LIMIT, ADVERTISEMENT_TIMEOUT, Advertisement, AdvertisementFailure, FETCH_TIMEOUT,
    FetchedTree, GitObservation, GitRefs, ROW_LIMIT, TransportError, model,
};

pub struct NativeGitObservation<'a> {
    env: &'a Env,
}

impl<'a> NativeGitObservation<'a> {
    pub fn new(env: &'a Env) -> Self {
        Self { env }
    }

    pub(in crate::design_sources) fn supports(spec: &super::SourceSpec) -> bool {
        validate_locator::<()>(spec.locator()).is_ok()
            && match spec.track() {
                "release" => true,
                "commit" => validate_ref::<()>(&spec.verification.reference).is_ok(),
                _ => false,
            }
    }
}

impl GitObservation for NativeGitObservation<'_> {
    fn advertise(
        &self,
        locator: &str,
        refs: GitRefs<'_>,
        timeout: Duration,
        max_bytes: usize,
        max_rows: usize,
    ) -> Result<Advertisement, TransportError<AdvertisementFailure>> {
        use AdvertisementFailure::{Failed, Overflow, Timeout};
        use TransportError::Upstream;

        let deadline = Instant::now() + timeout.min(ADVERTISEMENT_TIMEOUT);
        validate_locator(locator)?;
        let (args, tags_only) = match refs {
            GitRefs::Tags => (vec!["ls-remote", "--tags", "--", locator], true),
            GitRefs::Exact(reference) => {
                validate_ref(reference)?;
                (vec!["ls-remote", "--", locator, reference], false)
            }
        };
        if Instant::now() >= deadline {
            return Err(Upstream(Timeout));
        }
        let started_at = Utc::now();
        let scratch = create_eval(self.env, "oah-ls-remote-").map_err(|_| Upstream(Failed))?;
        let output = fetch::advertise_source(
            self.env,
            scratch.environment_path(),
            &args,
            deadline,
            max_bytes.min(ADVERTISEMENT_LIMIT),
        )
        .map_err(|error| {
            Upstream(match error {
                TreeError::Timeout => Timeout,
                TreeError::TooLarge => Overflow,
                _ => Failed,
            })
        })?;
        if !output.status.success() {
            return Err(Upstream(Failed));
        }
        let raw = output.stdout;
        parse_refs_with_limit(&raw, tags_only, max_rows.min(ROW_LIMIT)).map_err(Upstream)?;
        if Instant::now() >= deadline {
            return Err(Upstream(Timeout));
        }
        Ok(Advertisement {
            raw,
            started_at,
            ended_at: Utc::now(),
        })
    }

    fn fetch(
        &self,
        locator: &str,
        reference: &str,
        options: FetchOptions,
    ) -> Result<FetchedTree<'_>, TransportError<CollectError>> {
        validate_locator(locator)?;
        validate_ref(reference)?;
        if options
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            || options.timeout.is_zero()
        {
            return Err(TransportError::Upstream(collect_failure()));
        }
        let scratch = create_eval(self.env, "oah-source-")
            .map_err(|_| TransportError::Upstream(collect_failure()))?;
        let (object, tree_id, tree) = fetch::fetch_source(
            self.env,
            locator,
            reference,
            scratch.environment_path(),
            FetchOptions {
                deadline: options.deadline,
                timeout: options.timeout.min(FETCH_TIMEOUT),
                follow_redirects: false,
            },
        )
        .map_err(|_| TransportError::Upstream(collect_failure()))?;
        let commit = tree.commit().to_owned();
        if [&object, &commit, &tree_id]
            .into_iter()
            .any(|oid| oid.len() != commit.len() || !model::hex(oid, oid.len()))
        {
            return Err(TransportError::Upstream(collect_failure()));
        }
        Ok(FetchedTree {
            object,
            commit,
            tree_id,
            tree: Box::new(ScratchTree {
                tree,
                _scratch: scratch,
            }),
        })
    }
}

fn validate_locator<E>(locator: &str) -> Result<(), TransportError<E>> {
    if locator
        .strip_prefix("https://github.com/")
        .is_some_and(|path| model::valid_locator("github", "github.com", path))
    {
        return Ok(());
    }
    Err(TransportError::Refused(
        "Git source requires a canonical GitHub HTTPS repository".into(),
    ))
}

fn validate_ref<E>(reference: &str) -> Result<(), TransportError<E>> {
    let named_ref = reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/tags/"));
    if reference == "HEAD"
        || named_ref.is_some_and(|name| {
            (1..=1000).contains(&reference["refs/".len()..].chars().count())
                && !name.ends_with('.')
                && !name.contains("..")
                && !name.contains("@{")
                && !name
                    .bytes()
                    .any(|b| b <= b' ' || b == 0x7f || b"~^:?*[\\".contains(&b))
                && name.split('/').all(|part| {
                    !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock")
                })
        })
    {
        return Ok(());
    }
    Err(TransportError::Refused(
        "Git source requires HEAD or a full branch or tag ref".into(),
    ))
}

fn collect_failure() -> CollectError {
    CollectError {
        message: "Git source collection failed".into(),
    }
}

struct ScratchTree {
    tree: fetch::Tree,
    _scratch: ScratchDirectory,
}

impl Tree for ScratchTree {
    fn entries(&self, path: &str) -> Result<Vec<Entry>, CollectError> {
        collect_entries(self.tree.entries(path))
    }

    fn children(&self, folder: &str) -> Result<Vec<Entry>, CollectError> {
        collect_entries(self.tree.children(folder))
    }

    fn size(&self, blob: &str) -> Result<u64, CollectError> {
        self.tree.size(blob).map_err(|_| collect_failure())
    }

    fn read(&self, blob: &str) -> Result<Vec<u8>, CollectError> {
        self.tree
            .read_bounded(blob, BLOB_LIMIT as usize)
            .map_err(|_| collect_failure())
    }
}

fn collect_entries(
    result: Result<Vec<fetch::Entry>, fetch::FetchError>,
) -> Result<Vec<Entry>, CollectError> {
    let rows = result.map_err(|_| collect_failure())?;
    Ok(rows
        .into_iter()
        .map(|row| Entry {
            mode: row.mode,
            oid: row.oid,
            path: row.path,
        })
        .collect())
}

#[cfg(all(test, unix))]
mod tests;
