use std::cell::Cell;
use std::io;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::review::license::discover;
use crate::review::snapshot::{CollectError, Tree, read_paths};
use crate::skills::toolkit::fetch::FetchOptions;

use super::release::{
    ADVERTISEMENT_LIMIT, ADVERTISEMENT_TIMEOUT, Advertisement, AdvertisementFailure,
    ContentEvidence, HttpFailure, MetadataRequest, PriorRelease, ROW_LIMIT, ReleaseTransport,
    SelectionError, SelectionOutcome, Selector, SelectorOptions, digest, parse_refs,
};
use super::{
    CheckClock, Observation, ObservationError, ObservationKind, SourceObserver, SourceReader,
};
use super::{SourceSpec, State, model};

mod git;
pub use git::NativeGitObservation;

const FETCH_TIMEOUT: Duration = Duration::from_secs(300);

pub enum TransportError<E> {
    Upstream(E),
    /// A policy refusal with a diagnostic safe to return to the caller.
    Refused(String),
}

pub enum GitRefs<'a> {
    Tags,
    Exact(&'a str),
}

/// The fetched ref, its peeled commit and tree, and access to that commit's objects.
pub struct FetchedTree<'a> {
    pub object: String,
    pub commit: String,
    pub tree_id: String,
    pub tree: Box<dyn Tree + 'a>,
}

/// Git operations for a validated source locator. Enforce the supplied limits during
/// collection and use credential-free Git with redirects disabled. Keep any scratch
/// repository alive for the lifetime of the returned tree.
pub trait GitObservation {
    fn advertise(
        &self,
        locator: &str,
        refs: GitRefs<'_>,
        timeout: Duration,
        max_bytes: usize,
        max_rows: usize,
    ) -> Result<Advertisement, TransportError<AdvertisementFailure>>;

    /// Limit both fetch and subsequent tree reads by the absolute deadline in `options`.
    fn fetch(
        &self,
        locator: &str,
        reference: &str,
        options: FetchOptions,
    ) -> Result<FetchedTree<'_>, TransportError<CollectError>>;
}

/// Credential-free, same-origin JSON requests for the selector, retaining exact response bytes.
/// Enforce the request's time and byte limits while reading and report redirects as `moved`.
pub trait MetadataObservation {
    fn get(&mut self, request: MetadataRequest<'_>)
    -> Result<Vec<u8>, TransportError<HttpFailure>>;
}

pub struct NativeSourceObserver<'a> {
    reader: &'a SourceReader,
    git: &'a dyn GitObservation,
    metadata: &'a mut dyn MetadataObservation,
    clock: &'a dyn CheckClock,
}

impl SourceReader {
    /// Build a Git-backed observer for `check_one` or `check`. Use the same clock for publication.
    pub fn native_observer<'a>(
        &'a self,
        git: &'a dyn GitObservation,
        metadata: &'a mut dyn MetadataObservation,
        clock: &'a dyn CheckClock,
    ) -> NativeSourceObserver<'a> {
        NativeSourceObserver {
            reader: self,
            git,
            metadata,
            clock,
        }
    }
}

impl SourceObserver for NativeSourceObserver<'_> {
    fn observe(&mut self, spec: &SourceSpec, head: Option<&Value>, deadline: Instant) -> Observed {
        let state = &self.reader.state;
        let verified = head
            .and_then(|head| head["verified"]["snapshot"].as_str())
            .and_then(|id| state.record("snapshots", id).ok().flatten())
            .map(|(_, record)| record);
        let attempt = Attempt {
            state,
            git: self.git,
            clock: self.clock,
            deadline,
        };
        match spec.track() {
            "release" => attempt.release(
                spec,
                verified.as_ref(),
                self.metadata,
                self.reader.source_timeout,
            ),
            "commit" => attempt.commit(spec, verified.as_ref()),
            _ => Err(ObservationError::Refused(
                "Native source observation requires a Git track".into(),
            )),
        }
    }
}

type Observed = Result<Observation, ObservationError>;

struct Attempt<'a> {
    state: &'a State,
    git: &'a dyn GitObservation,
    clock: &'a dyn CheckClock,
    deadline: Instant,
}

struct ReleaseIo<'a> {
    git: &'a dyn GitObservation,
    metadata: &'a mut dyn MetadataObservation,
    refusal: &'a Cell<Option<String>>,
}

impl ReleaseTransport for ReleaseIo<'_> {
    fn advertise_tags(
        &mut self,
        locator: &str,
        timeout: Duration,
        max_bytes: usize,
        max_rows: usize,
    ) -> Result<Advertisement, AdvertisementFailure> {
        self.git
            .advertise(locator, GitRefs::Tags, timeout, max_bytes, max_rows)
            .map_err(|error| match error {
                TransportError::Upstream(error) => error,
                TransportError::Refused(message) => {
                    self.refusal.set(Some(message));
                    AdvertisementFailure::Failed
                }
            })
    }

    fn get(&mut self, request: MetadataRequest<'_>) -> Result<Vec<u8>, HttpFailure> {
        self.metadata.get(request).map_err(|error| match error {
            TransportError::Upstream(error) => error,
            TransportError::Refused(message) => {
                self.refusal.set(Some(message));
                git_failure("network")
            }
        })
    }
}

enum AttemptError {
    Selection(SelectionError),
    Upstream(HttpFailure),
    Local,
    Refused(String),
}

impl From<SelectionError> for AttemptError {
    fn from(error: SelectionError) -> Self {
        Self::Selection(error)
    }
}

impl From<super::StateError> for AttemptError {
    fn from(_: super::StateError) -> Self {
        Self::Local
    }
}

struct Files {
    files: Value,
    license: Value,
    problems: Vec<String>,
}

impl Attempt<'_> {
    fn remaining(&self) -> Result<Duration, AttemptError> {
        let left = self
            .deadline
            .saturating_duration_since(self.clock.monotonic());
        if left.is_zero() {
            return Err(AttemptError::Upstream(git_failure("timeout")));
        }
        Ok(left)
    }

    fn fetch(&self, spec: &SourceSpec, reference: &str) -> Result<FetchedTree<'_>, AttemptError> {
        let fetched = self.git.fetch(
            spec.locator(),
            reference,
            FetchOptions {
                timeout: self.remaining()?.min(FETCH_TIMEOUT),
                deadline: Some(self.deadline),
                follow_redirects: false,
            },
        );
        self.remaining()?;
        let fetched = fetched.map_err(|error| match error {
            TransportError::Upstream(_) => AttemptError::Upstream(git_failure("git-failed")),
            TransportError::Refused(message) => AttemptError::Refused(message),
        })?;
        for oid in [&fetched.object, &fetched.commit, &fetched.tree_id] {
            if !matches!(oid.len(), 40 | 64) || !model::hex(oid, oid.len()) {
                return Err(AttemptError::Upstream(git_failure("git-failed")));
            }
        }
        Ok(fetched)
    }

    fn files(&self, spec: &SourceSpec, tree: &dyn Tree) -> Result<Files, AttemptError> {
        self.remaining()?;
        let mut store_failed = false;
        let mut store = |data: Vec<u8>| {
            self.state.put_blob(&data).map_err(|error| {
                store_failed = true;
                CollectError {
                    message: error.to_string(),
                }
            })
        };
        let paths = &spec.verification.paths;
        let result = read_paths(tree, paths, &mut store).and_then(|(files, problems)| {
            let license = discover(
                tree,
                paths,
                spec.verification.manifest_path.as_deref(),
                &mut store,
            )?;
            Ok(Files {
                files: json!(files),
                license,
                problems,
            })
        });
        self.remaining()?;
        result.map_err(|_| {
            if store_failed {
                AttemptError::Local
            } else {
                AttemptError::Upstream(git_failure("git-failed"))
            }
        })
    }

    fn finish(
        &self,
        prior: Option<&Value>,
        manifest: Value,
        seen: String,
        selection: Option<String>,
    ) -> Result<Observation, AttemptError> {
        self.remaining()?;
        let verified = manifest["verified"] == true;
        let kind =
            if verified && prior.is_some_and(|old| old["content_key"] == manifest["content_key"]) {
                ObservationKind::Unchanged
            } else {
                let digest = self.state.put_record("snapshots", &manifest)?;
                self.remaining()?;
                ObservationKind::Snapshot {
                    digest,
                    verified,
                    problems: serde_json::from_value(manifest["problems"].clone())
                        .expect("snapshot problems"),
                }
            };
        let mut observation = observation(kind);
        observation.seen = Some(seen);
        observation.selection = selection;
        Ok(observation)
    }

    fn commit(&self, spec: &SourceSpec, prior: Option<&Value>) -> Observed {
        let run = || {
            let reference = &spec.verification.reference;
            let ad = self
                .git
                .advertise(
                    spec.locator(),
                    GitRefs::Exact(reference),
                    self.remaining()?.min(ADVERTISEMENT_TIMEOUT),
                    ADVERTISEMENT_LIMIT,
                    ROW_LIMIT,
                )
                .map_err(|error| match error {
                    TransportError::Upstream(error) => {
                        AttemptError::Upstream(advertisement_failure(error))
                    }
                    TransportError::Refused(message) => AttemptError::Refused(message),
                })?;
            self.remaining()?;
            if ad.raw.len() > ADVERTISEMENT_LIMIT {
                return Err(AttemptError::Upstream(git_failure("git-failed")));
            }
            let refs = parse_refs(&ad.raw, false)
                .map_err(|error| AttemptError::Upstream(advertisement_failure(error)))?;
            let Some(&commit) = refs.get(reference.as_str()) else {
                return Ok(blocked(["ref-missing"]));
            };
            if prior.is_some_and(|old| old["observed"]["commit"] == commit) {
                let mut result = observation(ObservationKind::Unchanged);
                result.seen = Some(commit.into());
                return Ok(result);
            }
            let fetched = self.fetch(spec, reference)?;
            let mut files = self.files(spec, &*fetched.tree)?;
            if fetched.commit != commit {
                files.problems.push("ref-mismatch".into());
            }
            let mut content =
                json!({"spec": spec.spec_digest, "files": files.files, "license": files.license});
            if spec.verification.paths.is_empty() {
                content["commit"] = json!(fetched.commit);
            }
            let observed = json!({"commit": fetched.commit, "tree": fetched.tree_id, "ref": reference, "release": null});
            self.finish(
                prior,
                manifest(spec, observed, files, content, &[]),
                fetched.commit,
                None,
            )
        };
        run().or_else(report_error)
    }

    fn release(
        &self,
        spec: &SourceSpec,
        prior: Option<&Value>,
        metadata: &mut dyn MetadataObservation,
        http_timeout: Duration,
    ) -> Observed {
        let refusal = Cell::new(None);
        let mut transport = ReleaseIo {
            git: self.git,
            metadata,
            refusal: &refusal,
        };
        let mut store = |bytes: &[u8]| {
            self.state
                .put_blob(bytes)
                .map_err(|error| io::Error::other(error.to_string()))
        };
        let mut selector = Selector::new(
            spec,
            SelectorOptions {
                api_base: "https://api.github.com",
                git_url: spec.locator(),
                deadline: self.deadline,
                http_timeout,
            },
            &mut transport,
            &mut store,
            self.clock,
        )
        .ok_or(ObservationError::AttemptFailed)?;
        let old = prior
            .map(|old| &old["observed"]["release"])
            .unwrap_or(&Value::Null);
        let attempt = self.release_content(spec, prior, old, &mut selector);
        if let Some(message) = refusal.take() {
            return Err(ObservationError::Refused(message));
        }
        self.finish_release(spec, prior, &mut selector, attempt)
    }

    fn finish_release(
        &self,
        spec: &SourceSpec,
        prior: Option<&Value>,
        selector: &mut Selector<'_>,
        attempt: Result<ReleaseContent, AttemptError>,
    ) -> Observed {
        let (files, fetched, tree) = match attempt {
            Ok(ReleaseContent::Missing) => {
                let mut result = blocked(["no-matching-release"]);
                if selector.tag_disappeared() {
                    result = blocked(["no-matching-release", "tag-disappeared"]);
                }
                return self.with_selection(selector, SelectionOutcome::NoMatchingRelease, result);
            }
            Ok(ReleaseContent::NotesTooLarge) => {
                return self.with_selection(
                    selector,
                    SelectionOutcome::NotesTooLarge,
                    blocked(["release-notes-too-large"]),
                );
            }
            Ok(ReleaseContent::Collected {
                files,
                fetched,
                tree,
            }) => (files, fetched, tree),
            Err(AttemptError::Selection(SelectionError::Storage(_))) => {
                return Err(ObservationError::AttemptFailed);
            }
            Err(AttemptError::Selection(error)) => {
                let result = match &error {
                    SelectionError::Changed => blocked(["changed-during-check"]),
                    SelectionError::Incomplete(_) => blocked(["selection-incomplete"]),
                    SelectionError::Advertisement(error) => failed(advertisement_failure(*error)),
                    SelectionError::Http(error) => failed(error.clone()),
                    SelectionError::Storage(_) => unreachable!("handled above"),
                };
                return self.with_selection(selector, SelectionOutcome::Failed(&error), result);
            }
            Err(AttemptError::Upstream(error)) => {
                return self.with_selection(selector, SelectionOutcome::Unavailable, failed(error));
            }
            Err(error) => return report_error(error),
        };
        let persist = || -> Result<Observation, AttemptError> {
            let release = selector
                .release_observation_record()?
                .expect("confirmed release");
            let release_id = self.state.put_record("release-observations", &release)?;
            let evidence = ContentEvidence {
                commit: &fetched,
                tree: &tree,
                release_observation_digest: &release_id,
            };
            let outcome = if files.problems.is_empty() {
                SelectionOutcome::LatestObserved(evidence)
            } else {
                SelectionOutcome::Unverified(evidence)
            };
            let selection = self
                .state
                .put_record("selections", &selector.record(outcome))?;
            let chosen = selector.selected().expect("confirmed release");
            let commit = chosen.commit();
            let identity = json!({"id": chosen.fields.id, "tag": chosen.fields.tag,
                "tag_object": chosen.peeled_commit.map(|_| chosen.tag_object), "commit": commit,
                "metadata_digest": release["metadata_digest"]});
            let mut info = identity.clone();
            info["tree"] = json!(tree);
            info["prerelease"] = json!(chosen.fields.prerelease);
            info["published_at"] = json!(chosen.fields.published_at);
            info["release_observation"] = json!(release_id);
            info["notes"] = release["notes"].clone();
            info["selection"] = json!(selection);
            let notices: &[_] = if selector.tag_disappeared() {
                &["tag-disappeared"]
            } else {
                &[]
            };
            let observed = json!({"commit": commit, "ref": null, "release": info});
            let content = json!({"spec": spec.spec_digest, "release": identity, "files": files.files, "license": files.license});
            self.finish(
                prior,
                manifest(spec, observed, files, content, notices),
                commit.into(),
                Some(selection),
            )
        };
        persist().or_else(report_error)
    }

    fn release_content(
        &self,
        spec: &SourceSpec,
        prior: Option<&Value>,
        old: &Value,
        selector: &mut Selector<'_>,
    ) -> Result<ReleaseContent, AttemptError> {
        let Some(chosen) = selector.observe(old["tag"].as_str())? else {
            selector.confirm()?;
            return Ok(ReleaseContent::Missing);
        };
        if chosen.notes_too_large() {
            return Ok(ReleaseContent::NotesTooLarge);
        }
        let commit = chosen.commit();
        let tag_object = chosen.peeled_commit.map(|_| chosen.tag_object);
        let moved = old["tag"].as_str().is_some_and(|tag| {
            chosen.tag_moved(PriorRelease {
                tag,
                commit: old["commit"].as_str(),
                tag_object: old["tag_object"].as_str(),
            })
        });
        let (mut files, fetched, tree) = match (prior, old["tree"].as_str()) {
            (Some(prior), Some(tree))
                if !moved
                    && old["commit"] == commit
                    && old["tag_object"].as_str() == tag_object
                    && prior["spec_digest"] == spec.spec_digest =>
            {
                (
                    Files {
                        files: prior
                            .get("files")
                            .filter(|files| files.is_array())
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                        license: prior["license"].clone(),
                        problems: Vec::new(),
                    },
                    commit.to_owned(),
                    tree.to_owned(),
                )
            }
            _ => {
                let fetched = self.fetch(spec, &format!("refs/tags/{}", chosen.fields.tag))?;
                let mut files = self.files(spec, &*fetched.tree)?;
                if fetched.commit != commit || fetched.object != chosen.tag_object {
                    files.problems.push("ref-mismatch".into());
                }
                (files, fetched.commit, fetched.tree_id)
            }
        };
        if moved {
            files.problems.push("tag-moved".into());
        }
        selector.confirm()?;
        Ok(ReleaseContent::Collected {
            files,
            fetched,
            tree,
        })
    }

    fn with_selection(
        &self,
        selector: &Selector<'_>,
        outcome: SelectionOutcome<'_>,
        mut result: Observation,
    ) -> Observed {
        result.selection = Some(
            self.state
                .put_record("selections", &selector.record(outcome))
                .map_err(|_| ObservationError::AttemptFailed)?,
        );
        Ok(result)
    }
}

enum ReleaseContent {
    Missing,
    NotesTooLarge,
    Collected {
        files: Files,
        fetched: String,
        tree: String,
    },
}

fn manifest(
    spec: &SourceSpec,
    observed: Value,
    mut files: Files,
    content: Value,
    notices: &[&str],
) -> Value {
    files.problems.sort_unstable();
    files.problems.dedup();
    json!({"version": 1, "kind": "oah-source-snapshot", "spec": spec.verification,
        "spec_digest": spec.spec_digest, "observed": observed, "files": files.files,
        "license": files.license, "document": null, "verified": files.problems.is_empty(),
        "problems": files.problems, "notices": notices, "content_key": digest(&content)})
}

fn observation(kind: ObservationKind) -> Observation {
    Observation {
        kind,
        http: None,
        seen: None,
        selection: None,
    }
}

fn blocked<const N: usize>(problems: [&str; N]) -> Observation {
    observation(ObservationKind::Blocked {
        problems: problems.into_iter().map(str::to_owned).collect(),
    })
}

fn git_failure(code: &'static str) -> HttpFailure {
    HttpFailure {
        code,
        http: None,
        retry_after: None,
    }
}

fn advertisement_failure(error: AdvertisementFailure) -> HttpFailure {
    git_failure(if error == AdvertisementFailure::Timeout {
        "timeout"
    } else {
        "git-failed"
    })
}

fn failed(error: HttpFailure) -> Observation {
    let mut result = observation(ObservationKind::Failed {
        code: error.code.into(),
        retry_after: error.retry_after,
    });
    result.http = error.http.map(i64::from);
    result
}

fn report_error(error: AttemptError) -> Observed {
    match error {
        AttemptError::Upstream(error) => Ok(failed(error)),
        AttemptError::Refused(message) => Err(ObservationError::Refused(message)),
        AttemptError::Local | AttemptError::Selection(_) => Err(ObservationError::AttemptFailed),
    }
}
