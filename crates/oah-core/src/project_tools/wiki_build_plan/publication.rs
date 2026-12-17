//! The Build lock spans the journal and publication. The provider runs in the
//! planned generation and supplies its completion evidence before current moves.

use std::fs::File;
use std::path::Path;
use std::time::SystemTime;

use crate::fsx::skill_publish::{FileRevision, Folder, PublishError};

use super::{Decision, Error as PlanError, Plan, StateError};
use crate::project_tools::wiki_generation_mirror::Prepared;
use crate::project_tools::wiki_state_acquisition::{BuildPointers, ObservedRecord, RECORD_LIMIT};
use crate::project_tools::wiki_state_decode::decode_state_record;

pub(in crate::project_tools) mod records;
use records::Attempt;
pub(in crate::project_tools) use records::{Completion, Failure, GenerationEvidence, Phase};

const CURRENT: &str = "current.json";
const PENDING: &str = "pending.json";

#[derive(Debug)]
pub(in crate::project_tools) enum Error {
    Plan(PlanError),
    Filesystem(PublishError),
    Changed,
    InvalidProgress,
    Incomplete,
    RecordTooLarge,
    Cancelled,
    Deadline,
    SelectionChanged,
    SettingsChanged,
    CurrentUnconfirmed(PublishError),
}

impl From<PlanError> for Error {
    fn from(error: PlanError) -> Self {
        Self::Plan(error)
    }
}

impl From<StateError> for Error {
    fn from(error: StateError) -> Self {
        Self::Plan(error.into())
    }
}

impl From<PublishError> for Error {
    fn from(error: PublishError) -> Self {
        Self::Filesystem(error)
    }
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub(in crate::project_tools) enum PendingCleanup {
    Removed,
    NoMatch,
    Unconfirmed(Error),
}

#[derive(PartialEq, Eq)]
pub(super) struct Pointers {
    current: Option<FileRevision>,
    pending: Option<FileRevision>,
}

impl Pointers {
    pub(super) fn from_records(
        (current, pending): BuildPointers,
    ) -> std::result::Result<Self, PlanError> {
        Ok(Self {
            current: current.map(revision).transpose()?,
            pending: pending.map(revision).transpose()?,
        })
    }
}

fn revision((file, bytes): ObservedRecord) -> std::result::Result<FileRevision, PublishError> {
    FileRevision::from_file(&file, bytes)
}

pub(in crate::project_tools) struct Writer<'a> {
    plan: Plan<'a>,
    attempt: Attempt,
    phase: Option<Phase>,
}

impl<'a> Writer<'a> {
    pub(in crate::project_tools) fn open(plan: Plan<'a>, now: SystemTime) -> Result<Self> {
        let attempt = Attempt::new(&plan.decision, now)?;
        Ok(Self {
            plan,
            attempt,
            phase: None,
        })
    }

    pub(in crate::project_tools) fn resume_at(&self) -> Phase {
        self.attempt.resume_at
    }

    #[cfg(test)]
    pub(in crate::project_tools) fn checked_path(&self) -> Result<&Path> {
        Ok(self.plan.checked_path()?)
    }

    pub(in crate::project_tools) fn checked_directory(&self) -> Result<(&Path, Folder)> {
        Ok((&self.plan.path, self.plan.checked_directory()?))
    }

    pub(in crate::project_tools) fn generation_name(&self) -> Result<&str> {
        Ok(self.plan.name()?)
    }

    pub(in crate::project_tools) fn note(&mut self, phase: Phase, now: SystemTime) -> Result<()> {
        if !self
            .phase
            .map_or(phase <= self.resume_at(), |last| last.admits(phase))
        {
            return Err(Error::InvalidProgress);
        }
        self.save_progress(phase, now, None)?;
        self.phase = Some(phase);
        Ok(())
    }

    pub(in crate::project_tools) fn fail(
        mut self,
        failure: Failure<'_>,
        now: SystemTime,
    ) -> Result<()> {
        let Some(phase) = self.phase else {
            return Ok(());
        };
        self.save_progress(phase, now, Some(failure))
    }

    fn save_progress(
        &mut self,
        phase: Phase,
        now: SystemTime,
        failure: Option<Failure<'_>>,
    ) -> Result<()> {
        let bytes = self.attempt.record(&self.plan, phase, now, failure)?;
        let pointers = &self.plan.pointers;
        let pending =
            self.plan
                .index
                .write_observed(PENDING, pointers.pending.as_ref(), bytes, |file| {
                    check_write(&self.plan, file)
                })?;
        self.plan.pointers.pending = Some(pending);
        Ok(())
    }

    pub(in crate::project_tools) fn generation(
        &self,
        prepared: &Prepared,
    ) -> Result<GenerationEvidence> {
        let provider_directory = prepared.directory();
        provider_directory.check()?;
        let evidence = GenerationEvidence::read(&self.plan, Some(prepared.manifest()))?;
        if provider_directory.stamp()? != evidence.directory_stamp {
            return Err(Error::Changed);
        }
        Ok(evidence)
    }

    pub(in crate::project_tools) fn publish(
        &mut self,
        generation: &GenerationEvidence,
        completion: Completion<'_>,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<PendingCleanup> {
        self.publish_current(generation, completion, check)?;
        Ok(cleanup(&self.plan, generation))
    }

    fn publish_current(
        &mut self,
        generation: &GenerationEvidence,
        completion: Completion<'_>,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if self.phase != Some(Phase::Verify) || completion.mirror_commit != generation.mirror_commit
        {
            return Err(Error::Incomplete);
        }
        let bytes = completion.record(&self.plan)?;
        let current = self
            .plan
            .index
            .write_observed(
                CURRENT,
                self.plan.pointers.current.as_ref(),
                bytes,
                |file| {
                    generation.check(&self.plan)?;
                    check_write(&self.plan, file)?;
                    check()
                },
            )
            .map_err(|error| match error {
                Error::Filesystem(
                    cause @ (PublishError::MovedUnverified { .. }
                    | PublishError::AtDestination { .. }),
                ) => Error::CurrentUnconfirmed(cause),
                other => other,
            })?;
        self.plan.pointers.current = Some(current);
        Ok(())
    }
}

fn check_write(plan: &Plan<'_>, file: &File) -> Result<()> {
    plan.checked_path()?;
    let index = plan.guard.checked_index()?;
    index.check_record(file)?;
    if Pointers::from_records(index.records()?.check()?)? != plan.pointers {
        return Err(Error::Changed);
    }
    Ok(())
}

/// On reuse, finish an interrupted cleanup only for the already published generation.
pub(in crate::project_tools) fn cleanup_reused(plan: &Plan<'_>) -> Result<PendingCleanup> {
    if plan.decision != Decision::Reuse {
        return Err(Error::InvalidProgress);
    }
    let Some(pending) = &plan.pointers.pending else {
        return Ok(PendingCleanup::NoMatch);
    };
    let pending =
        decode_state_record(pending.bytes(), RECORD_LIMIT).map_err(|_| Error::InvalidProgress)?;
    if pending["generation"] != plan.name()? || pending["fingerprint"] != plan.fingerprint {
        return Ok(PendingCleanup::NoMatch);
    }
    Ok(cleanup(plan, &GenerationEvidence::read(plan, None)?))
}

fn cleanup(plan: &Plan<'_>, generation: &GenerationEvidence) -> PendingCleanup {
    let Some(pending) = &plan.pointers.pending else {
        return PendingCleanup::NoMatch;
    };
    let removed = plan.index.remove_observed(PENDING, pending, |file| {
        generation.check(plan)?;
        let index = plan.guard.checked_index()?;
        index.check_record(file)?;
        let current = index.current_record()?.map(revision).transpose()?;
        if current != plan.pointers.current {
            return Err(Error::Changed);
        }
        Ok(())
    });
    match removed {
        Ok(()) => PendingCleanup::Removed,
        Err(err) => PendingCleanup::Unconfirmed(err),
    }
}

#[cfg(test)]
pub(in crate::project_tools) mod tests;
