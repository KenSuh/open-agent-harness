use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::Path;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::{Value, json};

use crate::dto::rfc3339_utc;
use crate::fsx::skill_publish::{FileRevision, PublishError};
use crate::project_tools::wiki_active_generation::SelectedRecords;
use crate::project_tools::wiki_ollama_http::Ollama;
use crate::project_tools::wiki_ollama_metadata::CheckedModel;
use crate::project_tools::wiki_source_rules::RULE;
use crate::project_tools::wiki_state_acquisition::{RECORD_LIMIT, observe_generation_manifest};

use super::super::{Decision, Plan, check_manifest, fingerprint};
use super::{Error, Result, revision};

pub(in crate::project_tools) struct GenerationEvidence {
    pub(super) directory_stamp: String,
    manifest: FileRevision,
    pub(super) mirror_commit: String,
}

impl GenerationEvidence {
    pub(super) fn read(plan: &Plan<'_>, prepared_manifest: Option<&Value>) -> Result<Self> {
        let manifest = observe_manifest(plan)?;
        let expected = provenance(plan)?;
        let selected = SelectedRecords {
            active: expected.as_object(),
            pending: None,
        };
        let value = check_manifest(&selected, manifest.bytes(), plan.source, worktree(plan)?)?;
        if prepared_manifest.is_some_and(|prepared| prepared != &value) {
            return Err(Error::Changed);
        }
        Ok(Self {
            directory_stamp: plan.folder.stamp()?,
            manifest,
            mirror_commit: value["mirror_commit"]
                .as_str()
                .ok_or(Error::Incomplete)?
                .to_owned(),
        })
    }

    pub(super) fn check(&self, plan: &Plan<'_>) -> Result<()> {
        if self.directory_stamp != plan.folder.stamp()? || self.manifest != observe_manifest(plan)?
        {
            return Err(Error::Changed);
        }
        Ok(())
    }
}

fn observe_manifest(plan: &Plan<'_>) -> Result<FileRevision> {
    plan.checked_path()?;
    let manifest = observe_generation_manifest(plan.folder.handle())?;
    plan.checked_path()?;
    Ok(revision(manifest)?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Phase {
    Mirror,
    Brain,
    Sync,
    Embed,
    Verify,
}

impl Phase {
    pub(in crate::project_tools) fn done(self) -> &'static [&'static str] {
        match self {
            Self::Mirror => &[],
            Self::Brain => &["mirror"],
            Self::Sync => &["mirror", "brain"],
            Self::Embed | Self::Verify => &["mirror", "brain", "sync"],
        }
    }

    pub(super) fn admits(self, next: Self) -> bool {
        self == next
            || matches!(
                (self, next),
                (Self::Mirror, Self::Brain)
                    | (Self::Brain, Self::Sync)
                    | (Self::Sync, Self::Embed)
                    | (Self::Embed, Self::Verify)
            )
    }

    fn resume(done: &Value) -> Self {
        let has = |phase| {
            done.as_array()
                .is_some_and(|done| done.iter().any(|v| v == phase))
        };
        match (has("mirror"), has("brain"), has("sync")) {
            (false, _, _) => Self::Mirror,
            (true, false, _) => Self::Brain,
            (true, true, false) => Self::Sync,
            (true, true, true) => Self::Embed,
        }
    }
}

#[derive(Serialize)]
pub(in crate::project_tools) struct Failure<'a> {
    pub(in crate::project_tools) code: &'a str,
    pub(in crate::project_tools) message: &'a str,
}

pub(super) struct Attempt {
    pub(super) resume_at: Phase,
    started_at: String,
    attempts: u64,
}

impl Attempt {
    pub(super) fn new(decision: &Decision, now: SystemTime) -> Result<Self> {
        let fresh = || Self {
            resume_at: Phase::Mirror,
            started_at: rfc3339_utc(now),
            attempts: 1,
        };
        match decision {
            Decision::Fresh => Ok(fresh()),
            Decision::Resume { record } => {
                let attempts = match &record["attempts"] {
                    Value::Null => 0,
                    value => value.as_u64().ok_or(Error::InvalidProgress)?,
                };
                Ok(Self {
                    resume_at: Phase::resume(&record["done"]),
                    started_at: record["started_at"]
                        .as_str()
                        .map_or_else(|| rfc3339_utc(now), str::to_owned),
                    attempts: attempts.checked_add(1).ok_or(Error::InvalidProgress)?,
                })
            }
            Decision::Reuse => Err(Error::InvalidProgress),
        }
    }

    pub(super) fn record(
        &self,
        plan: &Plan<'_>,
        phase: Phase,
        now: SystemTime,
        failure: Option<Failure<'_>>,
    ) -> Result<Vec<u8>> {
        let mut pending = common(plan)?;
        pending["phase"] = json!(phase);
        pending["done"] = json!(phase.done());
        pending["started_at"] = json!(self.started_at);
        pending["updated_at"] = json!(rfc3339_utc(now));
        pending["attempts"] = json!(self.attempts);
        pending["error"] = json!(failure);
        encode(&pending)
    }
}

pub(in crate::project_tools) struct Completion<'a> {
    pub(in crate::project_tools) model: &'a CheckedModel<'a>,
    pub(in crate::project_tools) mirror_commit: &'a str,
    pub(in crate::project_tools) pages: u64,
    pub(in crate::project_tools) chunks: u64,
    pub(in crate::project_tools) embedded: u64,
    pub(in crate::project_tools) unindexed: Option<Unindexed<'a>>,
    pub(in crate::project_tools) endpoint: SocketAddr,
    pub(in crate::project_tools) command: &'a [String],
    pub(in crate::project_tools) tool_version: &'a str,
    pub(in crate::project_tools) now: SystemTime,
}

#[derive(Serialize)]
pub(in crate::project_tools) struct Unindexed<'a> {
    pub(in crate::project_tools) count: usize,
    pub(in crate::project_tools) paths: &'a [&'a str],
}

impl Completion<'_> {
    pub(super) fn record(&self, plan: &Plan<'_>) -> Result<Vec<u8>> {
        if self.chunks == 0
            || self.embedded != self.chunks
            || fingerprint(&plan.source.wiki_dir, &plan.source.digest, self.model)
                != plan.fingerprint
            || self
                .command
                .first()
                .is_none_or(|program| !Path::new(program).is_absolute())
            || Ollama::new(self.endpoint).is_err()
            || self
                .unindexed
                .as_ref()
                .is_some_and(|unindexed| !unindexed.valid(plan))
        {
            return Err(Error::Incomplete);
        }

        let model = &self.model.model;
        let mut current = provenance(plan)?;
        current["pages"] = json!(self.pages);
        current["chunks"] = json!(self.chunks);
        current["unindexed"] = json!(self.unindexed);
        current["ollama_url"] = json!(format!("http://{}", self.endpoint));
        current["built_at"] = json!(rfc3339_utc(self.now));
        current["model"] = json!({
            "name": model.name, "resolved": model.resolved, "digest": model.digest,
            "dimensions": self.model.dimensions,
        });
        current["tool"] = json!({"command": self.command, "version": self.tool_version});
        encode(&current)
    }
}

impl Unindexed<'_> {
    fn valid(&self, plan: &Plan<'_>) -> bool {
        let entries = &plan.source.entries;
        if self.count > entries.len() || self.paths.len() != self.count.min(50) {
            return false;
        }
        let mut seen = HashSet::new();
        self.paths.iter().all(|path| {
            seen.insert(*path)
                && entries
                    .binary_search_by(|entry| entry.path.as_str().cmp(path))
                    .is_ok()
        })
    }
}

fn common(plan: &Plan<'_>) -> Result<Value> {
    let source = plan.source;
    Ok(json!({
        "schema": 1, "generation": plan.name()?, "fingerprint": plan.fingerprint,
        "commit": source.commit, "wiki_dir": source.wiki_dir, "exclude": source.exclude,
        "manifest_digest": source.digest, "files": source.entries.len(),
    }))
}

fn provenance(plan: &Plan<'_>) -> Result<Value> {
    let mut record = common(plan)?;
    record["rule"] = json!(RULE);
    record["worktree"] = json!(worktree(plan)?);
    record["bytes"] = json!(plan.source.total_bytes);
    Ok(record)
}

fn worktree<'a>(plan: &Plan<'a>) -> Result<&'a str> {
    plan.source.worktree.to_str().ok_or(Error::Incomplete)
}

fn encode(record: &Value) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(record).map_err(|_| PublishError::InvalidPayload)?;
    bytes.push(b'\n');
    if bytes.len() > RECORD_LIMIT {
        return Err(Error::RecordTooLarge);
    }
    Ok(bytes)
}
