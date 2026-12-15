//! Prepare one private generation (schema 1). The build caller must exclusively
//! reserve a fresh, empty generation that no pointer references, and hold the
//! index's build lock across preparation and any subsequent handoff. Git uses
//! named paths, so the caller must prevent other same-user writers from changing
//! those paths. After a crash or error only that reservation is eligible for
//! cleanup. A future publisher must check the source selection and retained
//! generation identity under the lock and publish only after the index is built.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::Value;

use crate::app::Ctx;
use crate::fsx::skill_publish::{Folder, PublishError};

use super::wiki_source_snapshot::{DEADLINE, Error as GitError, Snapshot, remaining};
use super::wiki_state::open_state;
use super::wiki_state_acquisition::{
    Error as StateError, check_generation_child, open_private_generation,
};

mod git;
mod manifest;

#[cfg(test)]
pub(super) use manifest::{Note, verify_notes};

#[derive(Debug)]
pub(super) enum Cause {
    Source(GitError),
    Git(GitError),
    State(StateError),
    Filesystem(PublishError),
    Occupied,
    Manifest,
    Mirror(super::wiki_mirror_reader::ReadError),
    ChangedNote,
}

impl From<GitError> for Cause {
    fn from(error: GitError) -> Self {
        Self::Source(error)
    }
}

impl From<PublishError> for Cause {
    fn from(error: PublishError) -> Self {
        Self::Filesystem(error)
    }
}

impl From<StateError> for Cause {
    fn from(error: StateError) -> Self {
        Self::State(error)
    }
}

#[derive(Debug)]
pub(super) struct Failure {
    pub(super) cause: Cause,
    pub(super) incomplete: Option<PathBuf>,
}

#[derive(Debug)]
pub(super) struct Prepared {
    path: PathBuf,
    directory: Folder,
    mirror: Folder,
    manifest: Value,
}

impl Prepared {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn directory(&self) -> &Folder {
        &self.directory
    }

    pub(super) fn mirror(&self) -> &Folder {
        &self.mirror
    }

    pub(super) fn manifest(&self) -> &Value {
        &self.manifest
    }

    pub(super) fn check_git_config(&self) -> Result<(), Cause> {
        match self.directory.read("gitconfig", 1024)? {
            crate::fsx::skill_publish::Content::Bytes(bytes)
                if bytes == git::config().as_bytes() =>
            {
                Ok(())
            }
            _ => Err(Cause::Manifest),
        }
    }
}

/// The production caller supplies a fresh random salt.
pub(super) fn prepare(
    ctx: &Ctx<'_>,
    snapshot: &Snapshot,
    generation: &Path,
    salt: u64,
) -> Result<Prepared, Failure> {
    let deadline = Instant::now() + DEADLINE;
    let directory = (|| {
        remaining(ctx.cancel, deadline)?;
        let name = generation
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(StateError::Refused)?;
        let parent = generation.parent().ok_or(StateError::Refused)?;
        let parent = open_state(parent)?;
        let held = open_private_generation(&parent, name)?;
        let directory = Folder::open_bound(generation, held)?;
        let contents = directory.list(1)?;
        if !contents.entries.is_empty() || contents.truncated {
            return Err(Cause::Occupied);
        }
        remaining(ctx.cancel, deadline)?;
        Ok(directory)
    })()
    .map_err(|cause| Failure {
        cause,
        incomplete: None,
    })?;

    let (manifest, mirror) = materialize(ctx, snapshot, generation, &directory, deadline, salt)
        .map_err(|cause| Failure {
            cause,
            incomplete: Some(generation.to_owned()),
        })?;
    Ok(Prepared {
        path: generation.to_owned(),
        directory,
        mirror,
        manifest,
    })
}

fn materialize(
    ctx: &Ctx<'_>,
    snapshot: &Snapshot,
    path: &Path,
    directory: &Folder,
    deadline: Instant,
    salt: u64,
) -> Result<(Value, Folder), Cause> {
    let worktree = snapshot.worktree.to_str().ok_or(Cause::Manifest)?;
    let salt = format!("{salt:016x}");
    let mirror = new_child(directory, "mirror")?;
    let home = new_child(directory, "home")?;
    let tmp = new_child(directory, "tmp")?;
    directory.publish_private_new("gitconfig", git::config().as_bytes())?;
    #[cfg(windows)]
    let git_path = crate::paths::simplify_verbatim(path.to_owned());
    #[cfg(windows)]
    let path = git_path.as_path();
    let scratch = path.join("tmp");
    let env = ctx
        .env
        .clone()
        .with("TEMP", &scratch)
        .with("TMP", &scratch)
        .with("TMPDIR", &scratch);
    let source = Ctx { env: &env, ..*ctx };
    let mut entries = Vec::with_capacity(
        snapshot
            .entries
            .len()
            .min(super::wiki_source_snapshot::RELEASED_LIMITS.max_files),
    );
    snapshot.read_blobs(&source, deadline, |entry, data| {
        let note = manifest::Note::new(entry, &salt, data);
        mirror.publish_private_new(&format!("{}.md", note.id), data)?;
        entries.push(note);
        Ok::<(), Cause>(())
    })?;
    let mirror_commit =
        git::MirrorGit::new(ctx, path, &mirror, deadline)?.commit(&snapshot.commit, &entries)?;
    manifest::verify_notes(ctx.cancel, deadline, &mirror, snapshot, &entries)?;
    remaining(ctx.cancel, deadline)?;
    let manifest = manifest::write_and_check(
        directory,
        snapshot,
        worktree,
        &salt,
        &mirror_commit,
        &entries,
    )?;
    for folder in [directory, &mirror, &home, &tmp] {
        folder.check()?;
        check_generation_child(folder.handle())?;
    }
    remaining(ctx.cancel, deadline)?;
    Ok((manifest, mirror))
}

fn new_child(directory: &Folder, name: &str) -> Result<Folder, Cause> {
    let child = directory.create_staging_folder(name)?;
    check_generation_child(child.handle())?;
    Ok(child)
}
