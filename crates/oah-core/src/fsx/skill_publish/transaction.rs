use super::inventory::{Payload, validate};
use super::native::{Dir, FileAccess};
use super::{
    Acquisition, BundledPreview, Engine, Fingerprint, LocalSkill, ObjectId, PublishError,
    PublishStatus, ReviewBinding, SkillLeaf, StarterSkillStatus, os,
};
use crate::review::identity::portable_component_key;
use decision::Decision;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::io::Read;

mod decision;

type Result<T> = std::result::Result<T, PublishError>;
const RECEIPT_LIMIT: u64 = 16 << 20;
const IGNORE_RULE: &[u8] = b"*\n";

/// Where a project root keeps its private acquisition receipts.
pub(super) const PROJECT_STATE: [&str; 2] = [".oah", "project-skills-v1"];
/// Where the session home keeps the receipts of installs in the agents' user-level skill folders.
pub(super) const USER_STATE: [&str; 2] = [".oah", "user-skills-v1"];

/// The folder under a root that holds an engine's native `skills` folder.
fn engine_folder(engine: Engine) -> &'static str {
    engine.skill_folder()
}

fn below(dir: &Dir, parts: &[&str], create: bool) -> Result<Option<Dir>> {
    let mut parent = dir.clone();
    for part in parts {
        let Some(child) = parent.directory(part, create)? else {
            return Ok(None);
        };
        parent = child;
    }
    Ok(Some(parent))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Destination {
    project: String,
    engine: Engine,
    leaf: String,
    live_parents: Vec<ObjectId>,
    slot_parents: Vec<ObjectId>,
}

struct Scope {
    target: Destination,
    live: Dir,
    slot: Dir,
}

pub(super) struct Request<'a> {
    pub(super) binding: &'a ReviewBinding,
    pub(super) files: &'a Payload,
    pub(super) expected: Option<&'a str>,
}

impl Scope {
    fn open(
        root: &Dir,
        state: &Dir,
        engine: Engine,
        leaf: &SkillLeaf,
        create: bool,
    ) -> Result<Option<Self>> {
        let parent = engine_folder(engine);
        let hash = Fingerprint::of(portable_component_key(&leaf.0).as_bytes()).to_hex();
        let Some(slot) = below(state, &[parent, &hash], create)? else {
            return Ok(None);
        };
        let Some(live) = below(root, &[parent, "skills"], create)? else {
            return Err(PublishError::Changed);
        };
        let target = Destination {
            project: crate::paths::folder_id(
                &crate::paths::canonical_folder(root.path())
                    .map_err(|_| PublishError::UnsafePath)?,
            ),
            engine,
            leaf: leaf.0.clone(),
            live_parents: live.lineage(root)?,
            slot_parents: slot.lineage(root)?,
        };
        Ok(Some(Self { target, live, slot }))
    }

    fn latest(&self) -> Result<Option<Generation>> {
        let mut count = 0u64;
        let mut last = 0;
        for entry in self.slot.names()? {
            let name = entry.to_str().ok_or(PublishError::InvalidReceipt)?;
            if name.strip_prefix("build-").is_some_and(|id| {
                id.len() == 16
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            }) {
                continue;
            }
            let number = name
                .strip_prefix("generation-")
                .and_then(|n| n.parse::<u64>().ok())
                .filter(|&n| n > 0 && name == generation_name(n))
                .ok_or(PublishError::InvalidReceipt)?;
            count += 1;
            last = last.max(number);
        }
        if count != last {
            return Err(PublishError::InvalidReceipt);
        }
        if last == 0 {
            return Ok(None);
        }
        let dir = self.slot.child(&generation_name(last))?;
        if !dir.contains("receipt.json")? {
            return Err(PublishError::InvalidReceipt);
        }
        let file = dir.regular("receipt.json", FileAccess::Read)?;
        os::plain_payload(&file)?;
        let mut bytes = Vec::new();
        file.take(RECEIPT_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > RECEIPT_LIMIT {
            return Err(PublishError::InvalidReceipt);
        }
        let sealed: Sealed =
            serde_json::from_slice(&bytes).map_err(|_| PublishError::InvalidReceipt)?;
        let record = sealed.record;
        let valid_version = match record.version {
            1 => (last == 1) == record.previous.is_none(),
            2 => last != 1 || record.previous.is_none(),
            _ => false,
        };
        if record.digest()? != sealed.sha256
            || !valid_version
            || record.number != last
            || record.target != self.target
            || record.generation != *dir.id()
            || !record.next.valid()
            || record.previous.as_ref().is_some_and(|old| {
                !old.valid()
                    || !old.binding.same_source(&record.next.binding)
                    || old.binding.review_id == record.next.binding.review_id
            })
        {
            return Err(PublishError::InvalidReceipt);
        }
        let marker = format!("published-{}", sealed.sha256);
        let phase = Phase::read(&dir, &record, &marker)?;
        dir.check()?;
        Ok(Some(Generation {
            dir,
            record,
            marker,
            phase,
        }))
    }

    fn prepare(
        &self,
        number: u64,
        previous: Option<Acquisition>,
        binding: &ReviewBinding,
        files: &Payload,
    ) -> Result<Generation> {
        let draft = format!("build-{:016x}", RandomState::new().hash_one(number));
        let dir = self.slot.create_dir(&draft)?;
        let next = Acquisition::stage(&dir.create_dir("next")?, binding, files)?;
        self.seal(&draft, dir, number, previous, next, false)
    }

    fn seal(
        &self,
        draft: &str,
        dir: Dir,
        number: u64,
        previous: Option<Acquisition>,
        next: Acquisition,
        published: bool,
    ) -> Result<Generation> {
        let record = Record {
            version: 2,
            number,
            generation: dir.id().clone(),
            target: self.target.clone(),
            previous,
            next,
        };
        let sealed = Sealed {
            sha256: record.digest()?,
            record,
        };
        let bytes = serde_json::to_vec(&sealed).map_err(|_| PublishError::InvalidReceipt)?;
        if bytes.len() as u64 > RECEIPT_LIMIT {
            return Err(PublishError::InvalidReceipt);
        }
        dir.write_new("receipt.json", &bytes)?;
        if published {
            dir.write_new(&format!("published-{}", sealed.sha256), &[])?;
        }
        let id = dir.id().clone();
        drop(dir);
        self.slot
            .move_new(draft, &self.slot, &generation_name(number), &id)?;
        self.latest()?
            .filter(|generation| generation.record == sealed.record)
            .ok_or(PublishError::InvalidReceipt)
    }

    fn live_tree(&self) -> Result<Option<Dir>> {
        self.live.directory(&self.target.leaf, false)
    }

    fn require_vacancy(&self, expected: Option<&str>) -> Result<()> {
        if expected.is_some() {
            return Err(PublishError::StaleRevision);
        }
        if self.live.contains(&self.target.leaf)? {
            return Err(PublishError::Occupied);
        }
        Ok(())
    }
}

fn generation_name(n: u64) -> String {
    format!("generation-{n}")
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    number: u64,
    target: Destination,
    generation: ObjectId,
    previous: Option<Acquisition>,
    next: Acquisition,
}

impl Record {
    fn digest(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|_| PublishError::InvalidReceipt)?;
        Ok(Fingerprint::of(&bytes).to_hex())
    }

    fn expected(&self) -> Option<&str> {
        self.previous
            .as_ref()
            .map(|old| old.binding.review_id.as_str())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    record: Record,
    sha256: String,
}

struct Generation {
    dir: Dir,
    record: Record,
    marker: String,
    phase: Phase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backup {
    Previous,
    Pruning,
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Pending {
        parked: bool,
    },
    Unstaged {
        published: bool,
        backup: Option<Backup>,
    },
}

impl Phase {
    fn read(dir: &Dir, record: &Record, marker: &str) -> Result<Self> {
        os::plain_payload(dir.file())?;
        let (mut next, mut published) = (false, false);
        let mut backup = None;
        for name in dir.names()? {
            match name.to_str() {
                Some("receipt.json") => {}
                Some("next") => next = true,
                Some("previous") if backup.is_none() => backup = Some(Backup::Previous),
                Some("pruning") if backup.is_none() => backup = Some(Backup::Pruning),
                Some(name) if name == marker => {
                    let file = dir.regular(marker, FileAccess::Read)?;
                    if file.metadata()?.len() != 0 {
                        return Err(PublishError::InvalidReceipt);
                    }
                    os::plain_payload(&file)?;
                    published = true;
                }
                _ => return Err(PublishError::InvalidReceipt),
            }
        }
        if backup.is_some() && record.previous.is_none() {
            return Err(PublishError::InvalidReceipt);
        }
        match (next, published, backup) {
            (true, false, backup @ (None | Some(Backup::Previous))) => Ok(Self::Pending {
                parked: backup.is_some(),
            }),
            (false, published, backup) => Ok(Self::Unstaged { published, backup }),
            (true, _, _) => Err(PublishError::InvalidReceipt),
        }
    }
}

impl Generation {
    fn mark_published(&self) -> Result<()> {
        self.dir.write_new(&self.marker, &[])?;
        Ok(())
    }

    fn verify_vacant_history(&self, published: bool, backup: Option<Backup>) -> Result<()> {
        if !published {
            return Err(self.recovery(PublishError::Changed));
        }
        match backup {
            Some(Backup::Previous) => self
                .record
                .previous
                .as_ref()
                .ok_or(PublishError::InvalidReceipt)?
                .verify(&self.dir.child("previous")?),
            Some(Backup::Pruning) => Err(PublishError::Pending),
            None => Ok(()),
        }
    }

    fn verified_previous(&self, old: &Acquisition) -> Result<bool> {
        let Some(prior) = self.dir.directory("previous", false)? else {
            return Ok(false);
        };
        old.verify(&prior)?;
        Ok(true)
    }

    fn verify_prunable(&self) -> Result<()> {
        if let Some(old) = &self.record.previous
            && !self.verified_previous(old)?
            && let Some(pruning) = self.dir.directory("pruning", false)?
        {
            old.verify_remaining(&pruning)?;
        }
        Ok(())
    }

    fn prune_previous(&self) -> Result<()> {
        let Some(old) = &self.record.previous else {
            return Ok(());
        };
        if self.verified_previous(old)? {
            self.dir
                .move_new("previous", &self.dir, "pruning", &old.directory)?;
        }
        if let Some(pruning) = self.dir.directory("pruning", false)? {
            old.prune(&pruning)?;
            drop(pruning);
            self.dir.remove_empty("pruning", &old.directory)?;
        }
        Ok(())
    }

    fn verify_staged(&self) -> Result<()> {
        self.record.next.verify(&self.dir.child("next")?)
    }

    fn retirement_source(&self, scope: &Scope) -> Result<Option<&Acquisition>> {
        let Some(old) = &self.record.previous else {
            return Ok(None);
        };
        if self.verified_previous(old)? {
            return Ok(None);
        }
        old.verify(&scope.live_tree()?.ok_or(PublishError::Changed)?)?;
        Ok(Some(old))
    }

    fn retire(&self, scope: &Scope) -> Result<()> {
        let Some(old) = self.retirement_source(scope)? else {
            return Ok(());
        };
        scope
            .live
            .move_new(&scope.target.leaf, &self.dir, "previous", &old.directory)?;
        let prior = self.dir.child("previous")?;
        if prior.id() != &old.directory {
            return Err(PublishError::MovedUnverified {
                path: prior.path().to_owned(),
            });
        }
        let verified = old.verify(&prior);
        drop(prior);
        if let Err(changed) = verified {
            // A local edit can straddle the first move. Return the intact entry only into a vacant live name.
            self.dir
                .move_new("previous", &scope.live, &scope.target.leaf, &old.directory)
                .map_err(|_| PublishError::MovedUnverified {
                    path: self.dir.path().join("previous"),
                })?;
            return Err(changed);
        }
        Ok(())
    }

    fn finish(&self, scope: &Scope) -> Result<PublishStatus> {
        let next = &self.record.next;
        self.verify_staged()?;
        self.retire(scope)?;
        self.dir
            .move_new("next", &scope.live, &scope.target.leaf, &next.directory)?;
        let live = scope.live.child(&scope.target.leaf)?;
        next.verify(&live)?;
        self.mark_published()?;
        Ok(if self.record.previous.is_some() {
            PublishStatus::Updated
        } else {
            PublishStatus::Installed
        })
    }

    fn recovery(&self, cause: PublishError) -> PublishError {
        if let Some(old) = &self.record.previous
            && let Ok(Some(prior)) = self.dir.directory("previous", false)
            && old.verify(&prior).is_ok()
        {
            return PublishError::Recovery {
                path: prior.path().to_owned(),
                cause: Box::new(cause),
            };
        }
        cause
    }

    fn complete(&self, scope: &Scope) -> Result<PublishStatus> {
        match self.finish(scope) {
            Ok(status) => Ok(status),
            Err(cause) => {
                if matches!(cause, PublishError::MovedUnverified { .. }) {
                    return Err(cause);
                }
                let restored = self.restore_if_vacant(scope);
                Err(self.recovery(restored.err().unwrap_or(cause)))
            }
        }
    }

    fn restore_if_vacant(&self, scope: &Scope) -> Result<()> {
        let Some(old) = &self.record.previous else {
            return Ok(());
        };
        if scope.live.contains(&scope.target.leaf)? {
            return Ok(());
        }
        let Some(prior) = self.dir.directory("previous", false)? else {
            return Ok(());
        };
        old.verify(&prior)?;
        drop(prior);
        self.dir
            .move_new("previous", &scope.live, &scope.target.leaf, &old.directory)?;
        old.verify(&scope.live.child(&scope.target.leaf)?)
    }
}

/// The verified acquisition at the live name, or `None` when OAH holds nothing there: no history, or a finished
/// history whose live folder was removed, checked as a write would build on it.
pub(super) fn installed(
    root: &Dir,
    state_dir: &[&str],
    engine: Engine,
    leaf: &SkillLeaf,
) -> Result<Option<Acquisition>> {
    root.check()?;
    let Some(state) = below(root, state_dir, false)? else {
        return Ok(None);
    };
    let Some(scope) = Scope::open(root, &state, engine, leaf, false)? else {
        return Ok(None);
    };
    let Some(gen_record) = scope.latest()? else {
        return Ok(None);
    };
    let pending = matches!(gen_record.phase, Phase::Pending { .. });
    let result = (|| {
        let Some(live) = scope.live_tree()? else {
            return match gen_record.phase {
                Phase::Unstaged { published, backup } => {
                    gen_record.verify_vacant_history(published, backup)?;
                    Ok(None)
                }
                Phase::Pending { .. } => Err(PublishError::Changed),
            };
        };
        let record = &gen_record.record;
        let acquisition = if *live.id() == record.next.directory {
            &record.next
        } else {
            if !pending {
                return Err(PublishError::Changed);
            }
            record
                .previous
                .as_ref()
                .filter(|old| &old.directory == live.id())
                .ok_or(PublishError::Changed)?
        };
        acquisition.verify(&live)?;
        gen_record.dir.check()?;
        Ok(Some(acquisition.clone()))
    })();
    if pending {
        result.map_err(|err| gen_record.recovery(err))
    } else {
        result
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UpdatePreview {
    receipt: String,
    phase: Phase,
}

pub(super) enum PreviewScope {
    Project,
    User,
}

pub(super) fn preview_update(
    root: &Dir,
    target: PreviewScope,
    engine: Engine,
    leaf: &SkillLeaf,
    previous: &ReviewBinding,
    binding: &ReviewBinding,
    files: &Payload,
) -> Result<UpdatePreview> {
    validate(binding, files)?;
    root.check()?;
    let state_dir = match target {
        PreviewScope::Project => &PROJECT_STATE,
        PreviewScope::User => &USER_STATE,
    };
    let missing = || {
        Err(if occupied(root, engine, leaf)? {
            PublishError::Occupied
        } else {
            PublishError::StaleRevision
        })
    };
    let Some(state) = below(root, state_dir, false)? else {
        return missing();
    };
    private_state_ignored(&state)?;
    let Some(scope) = Scope::open(root, &state, engine, leaf, false)? else {
        return missing();
    };
    let Some(generation) = scope.latest()? else {
        return missing();
    };
    let request = Request {
        binding,
        files,
        expected: Some(&previous.review_id),
    };
    let decision = request.decide(&scope, &generation)?;
    let record = &generation.record;
    if record.next.binding != *previous
        && record.previous.as_ref().map(|old| &old.binding) != Some(previous)
    {
        return Err(PublishError::InvalidReceipt);
    }
    verify_update(&scope, &generation, &decision)?;
    match target {
        PreviewScope::Project => {}
        PreviewScope::User => require_existing_writer_lock(&state)?,
    }
    Ok(UpdatePreview {
        receipt: generation.marker,
        phase: generation.phase,
    })
}

fn require_existing_writer_lock(state: &Dir) -> Result<()> {
    if !state.contains("writer.lock")? {
        return Err(PublishError::Changed);
    }
    Ok(())
}

fn verify_update(scope: &Scope, generation: &Generation, decision: &Decision) -> Result<()> {
    match decision {
        Decision::Resume => {
            generation.verify_staged()?;
            if generation.retirement_source(scope)?.is_none()
                && scope.live.contains(&scope.target.leaf)?
            {
                return Err(generation.recovery(PublishError::Occupied));
            }
        }
        Decision::Current { replace: true, .. } => generation.verify_prunable()?,
        Decision::Current { replace: false, .. } | Decision::Previous { .. } => {}
        Decision::Install => return Err(PublishError::StaleRevision),
    }
    Ok(())
}

/// Whether anything holds the live name of `leaf` now, without following a link. Advisory: a write checks the
/// vacancy again under the lock.
pub(super) fn occupied(root: &Dir, engine: Engine, leaf: &SkillLeaf) -> Result<bool> {
    root.check()?;
    match below(root, &[engine_folder(engine), "skills"], false)? {
        Some(live) => live.contains(&leaf.0),
        None => Ok(false),
    }
}

pub(super) fn starter_status(
    root: &Dir,
    engine: Engine,
    leaf: &SkillLeaf,
) -> Result<StarterSkillStatus> {
    let Some(live) = below(root, &[engine_folder(engine), "skills"], false)? else {
        return Ok(StarterSkillStatus::Missing);
    };
    match live.contains(&leaf.0) {
        Ok(false) => Ok(StarterSkillStatus::Missing),
        Ok(true)
            if live
                .child(&leaf.0)
                .and_then(|dir| dir.regular("SKILL.md", FileAccess::Read))
                .is_ok() =>
        {
            Ok(StarterSkillStatus::Present)
        }
        Ok(true) | Err(PublishError::UnsafePath) => Ok(StarterSkillStatus::Occupied),
        Err(error) => Err(error),
    }
}

pub(super) fn install_starter(
    root: &Dir,
    engine: Engine,
    leaf: &SkillLeaf,
    files: &[(&str, &[u8])],
) -> Result<()> {
    if starter_status(root, engine, leaf)? != StarterSkillStatus::Missing {
        return Ok(());
    }
    let state = below(root, &USER_STATE, true)?.ok_or(PublishError::Changed)?;
    state.with_lock(|| {
        if starter_status(root, engine, leaf)? != StarterSkillStatus::Missing {
            return Ok(());
        }
        let live =
            below(root, &[engine_folder(engine), "skills"], true)?.ok_or(PublishError::Changed)?;
        match publish_bundled(&state, &live, leaf, files) {
            Ok(()) | Err(PublishError::Occupied) => Ok(()),
            Err(error) => Err(error),
        }
    })
}

fn verified_prefix(root: &Dir, parts: &[&str], create: bool) -> Result<(Dir, usize)> {
    let mut dir = root.clone();
    for (depth, part) in parts.iter().enumerate() {
        dir.check()?;
        os::verify_user_skill_directory(&dir)?;
        let Some(child) = dir.directory(part, create)? else {
            return Ok((dir, depth));
        };
        dir = child;
    }
    dir.check()?;
    os::verify_user_skill_directory(&dir)?;
    Ok((dir, parts.len()))
}

pub(super) fn preview_bundled(
    root: &Dir,
    engines: &[Engine],
    leaf: &SkillLeaf,
) -> Result<BundledPreview> {
    verified_prefix(root, &USER_STATE, false)?;
    bundled_stamps(&bundled_destinations(root, engines, leaf)?)
}

fn bundled_destinations(
    root: &Dir,
    engines: &[Engine],
    leaf: &SkillLeaf,
) -> Result<Vec<(Dir, usize)>> {
    engines
        .iter()
        .map(|&engine| {
            let parts = [engine_folder(engine), "skills"];
            let (parent, depth) = verified_prefix(root, &parts, false)?;
            if depth == parts.len() && parent.contains(&leaf.0)? {
                return Err(PublishError::Occupied);
            }
            Ok((parent, depth))
        })
        .collect()
}

fn bundled_stamps(destinations: &[(Dir, usize)]) -> Result<BundledPreview> {
    destinations
        .iter()
        .map(|(parent, _)| parent.stamp())
        .collect()
}

pub(super) fn install_bundled(
    root: &Dir,
    engines: &[Engine],
    leaf: &SkillLeaf,
    preview: &BundledPreview,
    files: &[(&str, &[u8])],
    mut installed: impl FnMut(Engine),
) -> Result<()> {
    if &preview_bundled(root, engines, leaf)? != preview {
        return Err(PublishError::Changed);
    }
    let (state, _) = verified_prefix(root, &USER_STATE, true)?;
    state.with_lock(|| {
        let destinations = bundled_destinations(root, engines, leaf)?;
        if &bundled_stamps(&destinations)? != preview {
            return Err(PublishError::Changed);
        }
        for (&engine, (mut live, depth)) in engines.iter().zip(destinations) {
            let parts = [engine_folder(engine), "skills"];
            for part in &parts[depth..] {
                live = live.create_dir(part)?;
                os::verify_user_skill_directory(&live)?;
            }
            publish_bundled(&state, &live, leaf, files)?;
            installed(engine);
        }
        Ok(())
    })
}

fn publish_bundled(
    state: &Dir,
    live: &Dir,
    leaf: &SkillLeaf,
    files: &[(&str, &[u8])],
) -> Result<()> {
    state.check()?;
    let temp = tempfile::tempdir_in(state.path())?;
    let name = temp
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(PublishError::UnsafePath)?;
    let staging = state.child(name)?;
    for (path, bytes) in files {
        let mut parts = path.split('/').collect::<Vec<_>>();
        let file = parts.pop().ok_or(PublishError::InvalidPayload)?;
        let dir = below(&staging, &parts, true)?.ok_or(PublishError::Changed)?;
        dir.write_new(file, bytes)?;
    }
    staging.sync()?;
    let id = staging.id().clone();
    drop(staging);
    state.move_new(name, live, &leaf.0, &id)
}

fn private_state_ignored(state: &Dir) -> Result<bool> {
    if !state.contains(".gitignore")? {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    state
        .regular(".gitignore", FileAccess::Read)?
        .take(3)
        .read_to_end(&mut bytes)?;
    if bytes != IGNORE_RULE {
        return Err(PublishError::Occupied);
    }
    Ok(true)
}

pub(super) fn ignore_private_state(state: &Dir) -> Result<()> {
    if !private_state_ignored(state)? {
        state.write_new(".gitignore", IGNORE_RULE)?;
    }
    Ok(())
}

pub(super) fn adopt(
    root: &Dir,
    engine: Engine,
    leaf: &SkillLeaf,
    local: &LocalSkill,
    binding: &ReviewBinding,
    files: &Payload,
) -> Result<()> {
    validate(binding, files)?;
    let state = below(root, &PROJECT_STATE, true)?.ok_or(PublishError::Changed)?;
    state.with_lock(|| {
        ignore_private_state(&state)?;
        let scope = Scope::open(root, &state, engine, leaf, true)?.ok_or(PublishError::Changed)?;
        let live = scope.live_tree()?.ok_or(PublishError::StaleRevision)?;
        if *live.id() != local.identity {
            return Err(PublishError::StaleRevision);
        }
        let number = if let Some(generation) = scope.latest()? {
            let record = &generation.record;
            if record.next.directory == *live.id() {
                record.next.verify(&live)?;
                return if record.next.matches(binding, files)
                    && matches!(
                        generation.phase,
                        Phase::Unstaged {
                            published: true,
                            ..
                        }
                    ) {
                    Ok(())
                } else {
                    Err(PublishError::Occupied)
                };
            }
            match generation.phase {
                Phase::Unstaged { published, backup } => {
                    generation.verify_vacant_history(published, backup)?;
                }
                Phase::Pending { .. } => return Err(PublishError::Pending),
            }
            record
                .number
                .checked_add(1)
                .ok_or(PublishError::InvalidReceipt)?
        } else {
            1
        };
        let acquisition = Acquisition::capture(&live, binding, files)?;
        let draft = format!("build-{:016x}", RandomState::new().hash_one(number));
        let dir = scope.slot.create_dir(&draft)?;
        scope.seal(&draft, dir, number, None, acquisition, true)?;
        Ok(())
    })
}

pub(super) fn apply(
    root: &Dir,
    state_dir: &[&str],
    engine: Engine,
    leaf: &SkillLeaf,
    request: Request<'_>,
    confirmed: Option<&UpdatePreview>,
) -> Result<PublishStatus> {
    validate(request.binding, request.files)?;
    root.check()?;
    let create = request.expected.is_none();
    if create && confirmed.is_some() {
        return Err(PublishError::StaleRevision);
    }
    let state = below(root, state_dir, create)?.ok_or(PublishError::StaleRevision)?;
    if confirmed.is_some() {
        require_existing_writer_lock(&state)?;
    }
    state.with_lock(|| {
        if confirmed.is_none() {
            ignore_private_state(&state)?;
        }
        let scope =
            Scope::open(root, &state, engine, leaf, create)?.ok_or(PublishError::StaleRevision)?;
        apply_locked(&state, &scope, request, confirmed)
    })
}

fn apply_locked(
    state: &Dir,
    scope: &Scope,
    request: Request<'_>,
    confirmed: Option<&UpdatePreview>,
) -> Result<PublishStatus> {
    let Some(generation) = scope.latest()? else {
        scope.require_vacancy(request.expected)?;
        return scope
            .prepare(1, None, request.binding, request.files)?
            .complete(scope);
    };
    if let Some(approved) = confirmed
        && (generation.marker != approved.receipt || generation.phase != approved.phase)
    {
        return Err(PublishError::Changed);
    }
    let decision = request.decide(scope, &generation)?;
    if confirmed.is_some() {
        verify_update(scope, &generation, &decision)?;
        ignore_private_state(state)?;
    }
    let previous = match decision {
        Decision::Resume => return generation.complete(scope),
        Decision::Install => None,
        Decision::Previous { replace: false } => return Ok(PublishStatus::Unchanged),
        Decision::Previous { replace: true } => generation.record.previous,
        Decision::Current {
            live,
            published,
            replace,
        } => {
            if !published {
                generation.mark_published()?;
            }
            if !replace {
                return Ok(PublishStatus::Unchanged);
            }
            drop(live);
            generation.prune_previous()?;
            Some(generation.record.next)
        }
    };
    let number = generation
        .record
        .number
        .checked_add(1)
        .ok_or(PublishError::InvalidReceipt)?;
    scope
        .prepare(number, previous, request.binding, request.files)?
        .complete(scope)
}

#[cfg(test)]
mod tests {
    use super::super::UserRoot;
    use super::super::tests::{Fixture, binding, files};
    #[cfg(windows)]
    use super::super::tests::{assert_sharing_violation, hold_without_delete_sharing};
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    fn scope(f: &Fixture) -> (Dir, Scope) {
        let root = f.root.project.pin().unwrap();
        let state = below(&root, &[".oah", "project-skills-v1"], false)
            .unwrap()
            .unwrap();
        let scope = Scope::open(&root, &state, Engine::Codex, &f.leaf, false)
            .unwrap()
            .unwrap();
        (state, scope)
    }

    fn preview(f: &Fixture, previous: u8, next: u8) -> Result<UpdatePreview> {
        f.root.preview_update(
            Engine::Codex,
            &f.leaf,
            &binding(previous),
            &binding(next),
            &files(next),
        )
    }

    fn installed_user_fixture() -> (Fixture, UserRoot, PathBuf) {
        let f = Fixture::new();
        let root = UserRoot::open(&f.home).unwrap();
        assert_eq!(
            root.apply(Engine::Codex, &f.leaf, &binding(1), &files(1), None)
                .unwrap(),
            PublishStatus::Installed
        );
        let lock = f
            .home
            .join(".oah")
            .join("user-skills-v1")
            .join("writer.lock");
        (f, root, lock)
    }

    fn fixture_tree(path: &Path) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
        let metadata = fs::metadata(path).unwrap();
        let bytes = metadata.is_file().then(|| fs::read(path).unwrap());
        let mut entries =
            BTreeMap::from([(path.to_path_buf(), (metadata.modified().unwrap(), bytes))]);
        if metadata.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                entries.extend(fixture_tree(&child.unwrap().path()));
            }
        }
        entries
    }

    #[test]
    fn user_update_missing_writer_lock_refuses_preview_without_writes() {
        let (f, root, lock) = installed_user_fixture();
        let fixture_root = f.home.parent().unwrap();
        fs::remove_file(lock).unwrap();
        let before = fixture_tree(fixture_root);

        let result =
            root.preview_update(Engine::Codex, &f.leaf, &binding(1), &binding(2), &files(2));

        assert_eq!(fixture_tree(fixture_root), before);
        assert!(matches!(result, Err(PublishError::Changed)), "{result:?}");
    }

    #[test]
    fn user_update_missing_writer_lock_refuses_confirmed_apply_without_writes() {
        let (f, root, lock) = installed_user_fixture();
        let fixture_root = f.home.parent().unwrap();
        let previous = binding(1);
        let next = binding(2);
        let payload = files(2);
        let approved = root
            .preview_update(Engine::Codex, &f.leaf, &previous, &next, &payload)
            .unwrap();
        fs::remove_file(lock).unwrap();
        let before = fixture_tree(fixture_root);

        let result = root.apply_with_preview(
            Engine::Codex,
            &f.leaf,
            &next,
            &payload,
            Some(&previous.review_id),
            Some(&approved),
        );

        assert_eq!(fixture_tree(fixture_root), before);
        assert!(matches!(result, Err(PublishError::Changed)), "{result:?}");
    }

    #[test]
    fn user_update_checks_the_preview_under_lock_and_resumes_a_confirmed_interruption() {
        let f = Fixture::new();
        let root = super::super::UserRoot::open(&f.home).unwrap();
        let engine = Engine::Codex;
        let live = f.home.join(".agents/skills/notes");
        let old = binding(1);
        let new = binding(2);
        root.apply(engine, &f.leaf, &old, &files(1), None).unwrap();
        let preview = || root.preview_update(engine, &f.leaf, &old, &new, &files(2));
        let apply = |approved: &UpdatePreview| {
            root.apply_with_preview(
                engine,
                &f.leaf,
                &new,
                &files(2),
                Some(&old.review_id),
                Some(approved),
            )
        };
        let initial = preview().unwrap();
        let (staged, note) = root
            .with_home(|dir| {
                let state = below(dir, &USER_STATE, false)?.unwrap();
                state.with_lock(|| {
                    let scope = Scope::open(dir, &state, engine, &f.leaf, false)?.unwrap();
                    let previous = scope.latest()?.unwrap().record.next;
                    let pending = scope.prepare(2, Some(previous), &new, &files(2))?;
                    let staged = preview()?;
                    pending.retire(&scope)?;
                    Ok((
                        staged,
                        pending.dir.path().join("next/references/nested/note.txt"),
                    ))
                })
            })
            .unwrap();
        let parked = preview().unwrap();
        assert_eq!(staged.receipt, parked.receipt);
        assert_ne!(staged.phase, parked.phase);
        for stale in [&initial, &staged] {
            assert!(matches!(apply(stale), Err(PublishError::Changed)));
            assert!(!live.exists());
            assert_eq!(preview().unwrap(), parked);
        }
        fs::write(&note, b"changed").unwrap();
        assert!(apply(&parked).is_err());
        assert!(!live.exists());
        assert_eq!(fs::read(&note).unwrap(), b"changed");
        fs::write(&note, [2, 0, 255]).unwrap();
        assert_eq!(apply(&parked).unwrap(), PublishStatus::Updated);
        assert_eq!(
            fs::read(live.join("references/nested/note.txt")).unwrap(),
            [2, 0, 255]
        );
    }

    #[test]
    fn collision_after_retirement_retains_verified_recovery_and_resumes_after_restart() {
        let f = Fixture::new();
        f.apply(1, None).unwrap();
        let recovered = {
            let (state, scope) = scope(&f);
            state
                .with_lock(|| {
                    let previous = scope.latest()?.unwrap().record.next;
                    let staged = scope.prepare(2, Some(previous), &binding(2), &files(2))?;
                    preview(&f, 1, 2)?;
                    assert!(matches!(
                        f.root.preview_update(
                            Engine::Codex,
                            &f.leaf,
                            &binding(1),
                            &binding(2),
                            &files(3)
                        ),
                        Err(PublishError::InvalidPayload)
                    ));
                    assert!(f.live().is_dir());
                    assert!(staged.dir.path().join("next").is_dir());
                    staged.retire(&scope)?;
                    Ok(staged.dir.path().join("previous"))
                })
                .unwrap()
        };
        assert!(!f.live().exists());
        let approved = preview(&f, 1, 2).unwrap();
        assert!(!f.live().exists());
        assert!(matches!(
            preview(&f, 2, 2),
            Err(PublishError::Recovery { cause, .. }) if matches!(*cause, PublishError::Pending)
        ));
        assert!(matches!(
            preview(&f, 1, 3),
            Err(PublishError::Recovery { cause, .. }) if matches!(*cause, PublishError::Pending)
        ));
        assert!(matches!(
            f.root.preview_update(Engine::Codex, &f.leaf, &binding(1), &binding(2), &files(3)),
            Err(PublishError::Recovery { cause, .. }) if matches!(*cause, PublishError::Pending)
        ));
        assert!(matches!(
            f.apply(3, Some(&binding(1).review_id)),
            Err(PublishError::Recovery { .. })
        ));
        assert!(matches!(
            f.apply(3, None),
            Err(PublishError::Recovery { .. })
        ));
        fs::create_dir(f.live()).unwrap();
        fs::write(f.live().join("keep"), b"intervening directory").unwrap();
        assert!(matches!(
            preview(&f, 1, 2),
            Err(PublishError::Recovery { cause, .. }) if matches!(*cause, PublishError::Occupied)
        ));
        let reopened = super::super::ProjectRoot::open(&f.path, &f.home).unwrap();
        let retry = || {
            reopened.apply(
                Engine::Codex,
                &f.leaf,
                &binding(2),
                &files(2),
                Some(&binding(1).review_id),
            )
        };
        let PublishError::Recovery { path, cause } = retry().unwrap_err() else {
            panic!("missing recovery")
        };
        assert_eq!(path, recovered);
        assert!(matches!(*cause, PublishError::Occupied));
        assert_eq!(
            fs::read(recovered.join("references/nested/note.txt")).unwrap(),
            [1, 0, 255]
        );
        assert_eq!(
            fs::read(f.live().join("keep")).unwrap(),
            b"intervening directory"
        );
        assert!(f.apply(3, Some(&binding(1).review_id)).is_err());
        fs::rename(f.live(), f.path.join("user-kept")).unwrap();
        assert_eq!(preview(&f, 1, 2).unwrap(), approved);
        assert_eq!(retry().unwrap(), PublishStatus::Updated);
        assert_ne!(preview(&f, 1, 2).unwrap(), approved);
        assert_eq!(
            fs::read(f.live().join("references/nested/note.txt")).unwrap(),
            [2, 0, 255]
        );
        assert_eq!(
            fs::read(f.path.join("user-kept/keep")).unwrap(),
            b"intervening directory"
        );
    }

    #[test]
    fn invalid_or_copied_receipt_preserves_every_live_file() {
        let other = Fixture::new();
        other.apply(1, None).unwrap();
        let other_slot = scope(&other)
            .1
            .latest()
            .unwrap()
            .unwrap()
            .dir
            .path()
            .join("receipt.json");
        for bytes in [b"{".to_vec(), fs::read(other_slot).unwrap()] {
            let f = Fixture::new();
            f.apply(1, None).unwrap();
            let slot = scope(&f)
                .1
                .latest()
                .unwrap()
                .unwrap()
                .dir
                .path()
                .join("receipt.json");
            fs::write(&slot, &bytes).unwrap();
            assert!(matches!(
                f.root.installed(Engine::Codex, &f.leaf),
                Err(PublishError::InvalidReceipt)
            ));
            assert!(matches!(
                f.apply(2, Some(&binding(1).review_id)),
                Err(PublishError::InvalidReceipt)
            ));
            assert_eq!(fs::read(slot).unwrap(), bytes);
            for (path, data) in files(1) {
                assert_eq!(fs::read(f.live().join(path)).unwrap(), data);
            }
        }
    }

    fn rolled_back_update() -> (Fixture, Acquisition) {
        let f = Fixture::new();
        f.apply(1, None).unwrap();
        let old = f.root.installed(Engine::Codex, &f.leaf).unwrap().unwrap();
        let next = {
            let (state, scope) = scope(&f);
            state
                .with_lock(|| {
                    Ok(scope
                        .prepare(2, Some(old.clone()), &binding(2), &files(2))?
                        .dir
                        .path()
                        .join("next"))
                })
                .unwrap()
        };
        #[cfg(target_os = "macos")]
        let change_flags = |flag: &str| {
            assert!(
                std::process::Command::new("/usr/bin/chflags")
                    .args([flag])
                    .arg(&next)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        #[cfg(target_os = "macos")]
        change_flags("uchg");
        #[cfg(windows)]
        let hold = hold_without_delete_sharing(&next);
        let failed = f.apply(2, Some(&old.binding.review_id));
        #[cfg(target_os = "macos")]
        change_flags("nouchg");
        #[cfg(windows)]
        drop(hold);
        #[cfg(windows)]
        assert_sharing_violation(failed);
        #[cfg(target_os = "macos")]
        assert!(matches!(failed, Err(PublishError::Io(_))), "{failed:?}");
        assert_eq!(
            f.root.installed(Engine::Codex, &f.leaf).unwrap().unwrap(),
            old
        );
        assert!(!next.parent().unwrap().join("previous").exists());
        (f, old)
    }

    #[test]
    fn a_native_publication_failure_restores_the_old_tree_to_a_vacant_destination() {
        let (f, old) = rolled_back_update();
        assert_eq!(
            f.apply(2, Some(&old.binding.review_id)).unwrap(),
            PublishStatus::Updated
        );
    }

    #[test]
    fn a_different_confirmed_update_can_follow_a_verified_rollback() {
        let (f, old) = rolled_back_update();
        preview(&f, 1, 3).unwrap();
        assert!(matches!(
            preview(&f, 1, 1),
            Err(PublishError::InvalidPayload)
        ));
        assert!(matches!(
            f.apply(1, Some(&old.binding.review_id)),
            Err(PublishError::InvalidPayload)
        ));
        assert!(matches!(
            f.apply(3, Some(&binding(9).review_id)),
            Err(PublishError::StaleRevision)
        ));
        let mut wrong_source = binding(3);
        wrong_source.repo = "fixture/other".into();
        assert!(matches!(
            f.root.apply(
                Engine::Codex,
                &f.leaf,
                &wrong_source,
                &files(3),
                Some(&old.binding.review_id),
            ),
            Err(PublishError::SourceMismatch)
        ));
        assert_eq!(
            f.apply(3, Some(&old.binding.review_id)).unwrap(),
            PublishStatus::Updated
        );
        assert_eq!(
            f.apply(3, Some(&old.binding.review_id)).unwrap(),
            PublishStatus::Unchanged
        );
        let live = f.root.installed(Engine::Codex, &f.leaf).unwrap().unwrap();
        assert_eq!(live.binding, binding(3));
        assert_eq!(
            fs::read(f.live().join("references/nested/note.txt")).unwrap(),
            [3, 0, 255]
        );
    }

    #[test]
    fn a_new_install_can_follow_removal_after_a_verified_rollback() {
        let (f, old) = rolled_back_update();
        let pending = scope(&f).1.latest().unwrap().unwrap().dir.path().to_owned();
        let receipt = pending.join("receipt.json");
        let sealed = fs::read(&receipt).unwrap();

        fs::remove_dir_all(f.live()).unwrap();
        for review in [2, 3] {
            assert!(matches!(
                f.apply(review, Some(&old.binding.review_id)),
                Err(PublishError::Changed)
            ));
        }
        assert_eq!(f.apply(3, None).unwrap(), PublishStatus::Installed);

        let live = f.root.installed(Engine::Codex, &f.leaf).unwrap().unwrap();
        assert_eq!(live.binding, binding(3));
        assert_eq!(fs::read(receipt).unwrap(), sealed);
        for (path, data) in files(2) {
            assert_eq!(fs::read(pending.join("next").join(path)).unwrap(), data);
        }
    }

    #[test]
    fn a_new_install_can_follow_a_verified_unpublished_install() {
        let f = Fixture::new();
        let next = stage_initial_install(&f);
        assert!(next.is_dir());
        assert!(!f.live().exists());
        assert_eq!(f.apply(2, None).unwrap(), PublishStatus::Installed);
        let live = f.root.installed(Engine::Codex, &f.leaf).unwrap().unwrap();
        assert_eq!(live.binding, binding(2));
        assert_eq!(
            fs::read(f.live().join("references/nested/note.txt")).unwrap(),
            [2, 0, 255]
        );
    }

    fn stage_initial_install(f: &Fixture) -> std::path::PathBuf {
        let root = f.root.project.pin().unwrap();
        let state = below(&root, &[".oah", "project-skills-v1"], true)
            .unwrap()
            .unwrap();
        state
            .with_lock(|| {
                let scope = Scope::open(&root, &state, Engine::Codex, &f.leaf, true)?.unwrap();
                let staged = scope.prepare(1, None, &binding(1), &files(1))?;
                Ok(staged.dir.path().join("next"))
            })
            .unwrap()
    }

    #[test]
    fn a_new_install_preserves_unverified_staging_and_foreign_entries() {
        for variant in [
            "staged edit",
            "missing stage",
            "unknown journal entry",
            "foreign leaf",
        ] {
            let f = Fixture::new();
            let next = stage_initial_install(&f);
            let keep = match variant {
                "staged edit" => next.join("SKILL.md"),
                "missing stage" => {
                    let moved = f.path.join("saved");
                    fs::rename(&next, &moved).unwrap();
                    moved.join("SKILL.md")
                }
                "unknown journal entry" => next.with_file_name("local-note"),
                "foreign leaf" => {
                    fs::create_dir(f.live()).unwrap();
                    f.live().join("SKILL.md")
                }
                _ => unreachable!(),
            };
            fs::write(&keep, b"user bytes").unwrap();
            let refused = f.apply(2, None);
            assert!(
                match variant {
                    "staged edit" | "missing stage" =>
                        matches!(refused, Err(PublishError::Changed)),
                    "unknown journal entry" => matches!(refused, Err(PublishError::InvalidReceipt)),
                    "foreign leaf" => matches!(refused, Err(PublishError::Occupied)),
                    _ => unreachable!(),
                },
                "{variant}: {refused:?}"
            );
            assert_eq!(fs::read(keep).unwrap(), b"user bytes");
            if variant != "foreign leaf" {
                assert!(!f.live().exists());
            }
        }
    }

    fn unmarked_publication() -> (Fixture, std::path::PathBuf) {
        let f = Fixture::new();
        f.apply(1, None).unwrap();
        let prior = {
            let (state, scope) = scope(&f);
            state
                .with_lock(|| {
                    let old = scope.latest()?.unwrap().record.next;
                    let mut staged = scope.prepare(2, Some(old), &binding(2), &files(2))?;
                    staged.record.version = 1;
                    let receipt = Sealed {
                        sha256: staged.record.digest()?,
                        record: staged.record,
                    };
                    fs::write(
                        staged.dir.path().join("receipt.json"),
                        serde_json::to_vec(&receipt).unwrap(),
                    )?;
                    let staged = scope.latest()?.unwrap();
                    staged.retire(&scope)?;
                    staged.dir.move_new(
                        "next",
                        &scope.live,
                        &scope.target.leaf,
                        &staged.record.next.directory,
                    )?;
                    Ok(staged.dir.path().join("previous"))
                })
                .unwrap()
        };
        (f, prior)
    }

    #[test]
    fn a_verified_unmarked_publication_accepts_the_live_revision_without_preview_writes() {
        for (next, status) in [(2, PublishStatus::Unchanged), (3, PublishStatus::Updated)] {
            let (f, prior) = unmarked_publication();
            let generation = scope(&f).1.latest().unwrap().unwrap();
            let marker = generation.dir.path().join(&generation.marker);
            preview(&f, 2, next).unwrap();
            assert!(matches!(
                preview(&f, 1, 3),
                Err(PublishError::StaleRevision)
            ));
            assert!(matches!(
                f.apply(3, Some(&binding(1).review_id)),
                Err(PublishError::StaleRevision)
            ));
            assert!(!marker.exists());
            assert_eq!(
                fs::read(prior.join("SKILL.md")).unwrap(),
                files(1)["SKILL.md"]
            );
            assert_eq!(
                fs::read(f.live().join("references/nested/note.txt")).unwrap(),
                [2, 0, 255]
            );
            assert_eq!(f.apply(next, Some(&binding(2).review_id)).unwrap(), status);
            assert!(marker.is_file());
            assert_eq!(
                fs::read(f.live().join("references/nested/note.txt")).unwrap(),
                [next, 0, 255]
            );
        }
    }

    #[test]
    fn a_legacy_publication_needs_verified_live_bytes_before_reinstall_at_vacancy() {
        let (f, prior) = unmarked_publication();
        let live = f.root.installed(Engine::Codex, &f.leaf).unwrap().unwrap();
        assert_eq!(live.binding, binding(2));
        let interrupted = preview(&f, 1, 2).unwrap();
        let saved = f.path.join("saved-live");
        fs::rename(f.live(), &saved).unwrap();
        assert!(matches!(preview(&f, 1, 2), Err(PublishError::Changed)));
        assert!(matches!(
            f.apply(3, None),
            Err(PublishError::Recovery { path, .. }) if path == prior
        ));
        assert_eq!(
            fs::read(prior.join("references/nested/note.txt")).unwrap(),
            [1, 0, 255]
        );
        fs::rename(&saved, f.live()).unwrap();
        assert_eq!(
            f.apply(2, Some(&binding(1).review_id)).unwrap(),
            PublishStatus::Unchanged
        );
        assert_ne!(preview(&f, 1, 2).unwrap(), interrupted);
        fs::remove_dir_all(f.live()).unwrap();
        assert_eq!(f.apply(3, None).unwrap(), PublishStatus::Installed);
        assert_eq!(
            fs::read(prior.join("SKILL.md")).unwrap(),
            files(1)["SKILL.md"]
        );
    }

    #[test]
    fn successful_updates_retain_one_prior_payload_and_refuse_to_prune_an_edited_archive() {
        let f = Fixture::new();
        f.apply(1, None).unwrap();
        f.apply(2, Some(&binding(1).review_id)).unwrap();
        let (_, scope) = scope(&f);
        let old = scope.slot.path().join("generation-2/previous");
        preview(&f, 2, 3).unwrap();
        fs::write(old.join("user-note"), b"keep").unwrap();
        assert!(matches!(preview(&f, 2, 3), Err(PublishError::Changed)));
        preview(&f, 1, 2).unwrap();
        preview(&f, 2, 2).unwrap();
        f.root
            .preview_update(Engine::Codex, &f.leaf, &binding(2), &binding(3), &files(2))
            .unwrap();
        assert!(matches!(
            f.apply(3, Some(&binding(2).review_id)),
            Err(PublishError::Changed)
        ));
        assert_eq!(fs::read(old.join("user-note")).unwrap(), b"keep");
        assert_eq!(
            fs::read(f.live().join("references/nested/note.txt")).unwrap(),
            [2, 0, 255]
        );
        fs::rename(old.join("user-note"), f.path.join("saved")).unwrap();
        for n in 3..=5 {
            assert_eq!(
                f.apply(n, Some(&binding(n - 1).review_id)).unwrap(),
                PublishStatus::Updated
            );
        }
        let backups: Vec<_> = fs::read_dir(scope.slot.path())
            .unwrap()
            .map(|e| e.unwrap().path().join("previous"))
            .filter(|p| p.exists())
            .collect();
        assert_eq!(backups, [scope.slot.path().join("generation-5/previous")]);
        assert_eq!(
            fs::read(backups[0].join("references/nested/note.txt")).unwrap(),
            [4, 0, 255]
        );
    }

    #[test]
    fn published_retries_require_the_full_stored_binding_and_intact_private_state() {
        let f = Fixture::new();
        f.apply(1, None).unwrap();
        f.apply(2, Some(&binding(1).review_id)).unwrap();
        for revision in [1, 2] {
            let mut wrong = binding(revision);
            wrong.snapshot_id = binding(3).snapshot_id;
            assert!(matches!(
                f.root
                    .preview_update(Engine::Codex, &f.leaf, &wrong, &binding(2), &files(2)),
                Err(PublishError::InvalidReceipt)
            ));
        }
        let rule = scope(&f).0.path().join(".gitignore");
        fs::write(&rule, b"custom rule\n").unwrap();
        assert!(matches!(preview(&f, 2, 2), Err(PublishError::Occupied)));
        assert!(matches!(
            f.apply(2, Some(&binding(2).review_id)),
            Err(PublishError::Occupied)
        ));
        assert_eq!(fs::read(rule).unwrap(), b"custom rule\n");
    }

    #[test]
    fn project_lock_excludes_other_engine_writers_until_release() {
        let f = Fixture::new();
        f.apply(1, None).unwrap();
        let (state, _) = scope(&f);
        let apply = || {
            f.root
                .apply(Engine::Claude, &f.leaf, &binding(1), &files(1), None)
        };
        state
            .with_lock(|| {
                assert!(matches!(apply(), Err(PublishError::Busy)));
                assert!(!f.path.join(".claude").exists());
                Ok(())
            })
            .unwrap();
        assert_eq!(apply().unwrap(), PublishStatus::Installed);
    }

    #[test]
    fn interrupted_pruning_checks_surviving_objects_before_resuming() {
        let f = Fixture::new();
        f.apply(1, None).unwrap();
        f.apply(2, Some(&binding(1).review_id)).unwrap();
        let (_, scope) = scope(&f);
        let generation = scope.latest().unwrap().unwrap();
        let old = generation.record.previous.unwrap();
        generation
            .dir
            .move_new("previous", &generation.dir, "pruning", &old.directory)
            .unwrap();
        let pruning = generation.dir.path().join("pruning");
        fs::remove_file(pruning.join("references/nested/note.txt")).unwrap();
        fs::rename(pruning.join("SKILL.md"), f.path.join("kept")).unwrap();
        fs::write(pruning.join("SKILL.md"), b"another file").unwrap();
        assert!(matches!(preview(&f, 2, 3), Err(PublishError::Changed)));
        assert!(f.apply(3, Some(&binding(2).review_id)).is_err());
        assert_eq!(fs::read(pruning.join("SKILL.md")).unwrap(), b"another file");
        fs::rename(pruning.join("SKILL.md"), f.path.join("keep-that-too")).unwrap();
        preview(&f, 2, 3).unwrap();
        assert!(pruning.join("references/nested").is_dir());
        assert_eq!(
            f.apply(3, Some(&binding(2).review_id)).unwrap(),
            PublishStatus::Updated
        );
        assert!(!pruning.exists());
        assert_eq!(fs::read(f.path.join("kept")).unwrap(), files(1)["SKILL.md"]);
    }
}
