use super::inventory::{Payload, relative, valid_names};
use super::native::{Dir, FileAccess};
use super::transaction::USER_STATE;
use super::{BundledPreview, Engine, PublishError, SkillLeaf, StarterSkillStatus};
use stage::{CreatedDir, Stage};
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

mod stage;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, PublishError>;

fn at(path: PathBuf, cause: PublishError) -> PublishError {
    PublishError::AtDestination {
        path,
        cause: Box::new(cause),
    }
}

fn race(error: PublishError) -> PublishError {
    match error {
        PublishError::Occupied => PublishError::Changed,
        other => other,
    }
}

fn prefix(home: &Dir, parts: &[&str], create: bool) -> Result<(Dir, usize)> {
    let mut dir = home.clone();
    for (depth, part) in parts.iter().enumerate() {
        dir.check_user_ancestry(home)?;
        let Some(child) = dir.directory(part, create)? else {
            return Ok((dir, depth));
        };
        dir = child;
    }
    dir.check_user_ancestry(home)?;
    Ok((dir, parts.len()))
}

struct Target {
    engine: Engine,
    parent: Dir,
    depth: usize,
}

impl Target {
    fn path(&self, leaf: &SkillLeaf) -> PathBuf {
        let mut path = self.parent.path().to_owned();
        path.extend(self.parts().into_iter().skip(self.depth));
        path.join(&leaf.0)
    }

    fn parts(&self) -> [&'static str; 2] {
        [self.engine.skill_folder(), "skills"]
    }
}

fn targets(home: &Dir, engines: &[Engine], leaf: &SkillLeaf) -> Result<Vec<Target>> {
    engines
        .iter()
        .map(|&engine| {
            let parts = [engine.skill_folder(), "skills"];
            let (parent, depth) = prefix(home, &parts, false)?;
            let target = Target {
                engine,
                parent,
                depth,
            };
            if depth == parts.len() && target.parent.contains(&leaf.0)? {
                return Err(at(target.path(leaf), PublishError::Occupied));
            }
            Ok(target)
        })
        .collect()
}

fn stamps(targets: &[Target]) -> Result<BundledPreview> {
    targets.iter().map(|target| target.parent.stamp()).collect()
}

pub(super) fn preview(home: &Dir, engines: &[Engine], leaf: &SkillLeaf) -> Result<BundledPreview> {
    prefix(home, &USER_STATE, false)?;
    stamps(&targets(home, engines, leaf)?)
}

pub(super) fn starter_status(
    home: &Dir,
    engine: Engine,
    leaf: &SkillLeaf,
) -> Result<StarterSkillStatus> {
    let (live, depth) = prefix(home, &[engine.skill_folder(), "skills"], false)?;
    if depth != 2 {
        return Ok(StarterSkillStatus::Missing);
    }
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
    home: &Dir,
    engine: Engine,
    leaf: &SkillLeaf,
    files: &Payload,
) -> Result<()> {
    if starter_status(home, engine, leaf)? != StarterSkillStatus::Missing {
        return Ok(());
    }
    let preview = match preview(home, &[engine], leaf) {
        Ok(preview) => preview,
        Err(error) if error.code() == PublishError::Occupied.code() => return Ok(()),
        Err(error) => return Err(error),
    };
    install(home, &[engine], leaf, &preview, files).or_else(|error| {
        if error.code() == PublishError::Changed.code()
            && starter_status(home, engine, leaf)? != StarterSkillStatus::Missing
        {
            Ok(())
        } else {
            Err(error)
        }
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    BeforePrepare,
    BeforeMove,
    AfterMove,
}

struct Batch<'a> {
    home: &'a Dir,
    state: &'a Dir,
    leaf: &'a SkillLeaf,
    files: &'a Payload,
    parents: Vec<CreatedDir>,
    stages: Vec<Stage>,
    published: usize,
    unverified: bool,
}

impl Batch<'_> {
    fn prepare(
        &mut self,
        targets: &mut [Target],
        step: &mut impl FnMut(Step, Engine, &Path) -> Result<()>,
    ) -> Result<()> {
        for target in targets {
            let path = target.path(self.leaf);
            step(Step::BeforePrepare, target.engine, &path).map_err(|err| at(path, err))?;
            for part in &target.parts()[target.depth..] {
                let parent = &target.parent;
                parent.check_user_ancestry(self.home)?;
                let child = parent
                    .create_dir_bound(part)
                    .map_err(|error| at(parent.path().join(part), race(error)))?;
                self.parents.push(CreatedDir::new(&child, part, parent));
                child.check_user_ancestry(self.home)?;
                parent.sync()?;
                target.parent = child;
                target.depth += 1;
            }
            self.state.check_user_ancestry(self.home)?;
            let name = format!(
                "starter-{:016x}",
                RandomState::new().hash_one(self.stages.len())
            );
            let root = self
                .state
                .create_dir_bound(&name)
                .map_err(|err| at(self.state.path().join(&name), race(err)))?;
            let mut stage = Stage::new(CreatedDir::new(&root, &name, self.state));
            let staged = self
                .state
                .sync()
                .and_then(|()| stage.fill(self.home, &root, self.files));
            self.stages.push(stage);
            staged?;
        }
        Ok(())
    }

    fn publish(
        &mut self,
        targets: &[Target],
        mut step: impl FnMut(Step, Engine, &Path) -> Result<()>,
    ) -> Result<()> {
        for target in targets {
            target.parent.check_user_ancestry(self.home)?;
            if target.parent.contains(&self.leaf.0)? {
                return Err(at(target.path(self.leaf), PublishError::Changed));
            }
        }
        for (target, stage) in targets.iter().zip(&self.stages) {
            let name = &self.leaf.0;
            let path = target.path(self.leaf);
            step(Step::BeforeMove, target.engine, &path)
                .map_err(|error| at(path.clone(), error))?;
            let dir = stage.open(self.state, &stage.entry.name, self.home)?;
            stage.verify(self.home, &dir, self.files)?;
            drop(dir);
            target.parent.check_user_ancestry(self.home)?;
            let check_installed = || {
                step(Step::AfterMove, target.engine, &path)?;
                let dir = stage.open(&target.parent, name, self.home)?;
                stage.verify(self.home, &dir, self.files)
            };
            match self.state.move_new_and_check(
                &stage.entry.name,
                &target.parent,
                name,
                &stage.entry.id,
                check_installed,
            ) {
                Ok(()) => {}
                Err(error @ PublishError::MovedUnverified { .. }) => {
                    self.published += 1;
                    self.unverified = true;
                    return Err(error);
                }
                Err(error) => {
                    let error = if matches!(target.parent.contains(name), Ok(true)) {
                        PublishError::Changed
                    } else {
                        race(error)
                    };
                    return Err(at(path, error));
                }
            }
            self.published += 1;
        }
        Ok(())
    }

    fn recover(self, targets: Vec<Target>, cause: PublishError) -> PublishError {
        let mut published = Vec::new();
        let mut retained = Vec::new();
        for (index, stage) in self.stages.iter().enumerate().rev() {
            if index < self.published {
                let target = &targets[index];
                if self.unverified && index + 1 == self.published {
                    published.push((target.engine, target.path(self.leaf)));
                    continue;
                }
                if let Err(error) = stage.rollback(self.home, &target.parent, self.leaf, self.files)
                {
                    published.push((target.engine, target.path(self.leaf)));
                    if !matches!(stage.entry.parent.contains(&stage.entry.name), Ok(false))
                        || matches!(error, PublishError::MovedUnverified { .. })
                    {
                        retained.push(stage.entry.path());
                    }
                    continue;
                }
            }
            if stage.remove(self.home).is_err() {
                retained.push(stage.entry.path());
            }
        }
        drop(targets);
        for parent in self.parents.into_iter().rev() {
            if parent.remove(self.home, true).is_err() {
                retained.push(parent.path());
            }
        }
        if published.is_empty() && retained.is_empty() {
            cause
        } else {
            PublishError::BundledRecovery {
                cause: Box::new(cause),
                published,
                retained,
            }
        }
    }
}

pub(super) fn install(
    home: &Dir,
    engines: &[Engine],
    leaf: &SkillLeaf,
    approved: &BundledPreview,
    files: &Payload,
) -> Result<()> {
    install_with(home, engines, leaf, approved, files, |_, _, _| Ok(()))
}

fn install_with(
    home: &Dir,
    engines: &[Engine],
    leaf: &SkillLeaf,
    approved: &BundledPreview,
    files: &Payload,
    mut step: impl FnMut(Step, Engine, &Path) -> Result<()>,
) -> Result<()> {
    if !valid_names(files.keys()) {
        return Err(PublishError::InvalidPayload);
    }
    let recheck = || {
        let targets = targets(home, engines, leaf).map_err(|error| match error {
            PublishError::AtDestination { path, cause } => at(path, race(*cause)),
            other => other,
        })?;
        if &stamps(&targets)? != approved {
            return Err(PublishError::Changed);
        }
        Ok(targets)
    };
    recheck()?;
    let (state, _) = prefix(home, &USER_STATE, true)?;
    let _lock = state.lock()?;
    state.check_user_ancestry(home)?;
    let mut targets = recheck()?;
    let mut batch = Batch {
        home,
        state: &state,
        leaf,
        files,
        parents: Vec::new(),
        stages: Vec::new(),
        published: 0,
        unverified: false,
    };
    match batch
        .prepare(&mut targets, &mut step)
        .and_then(|()| batch.publish(&targets, step))
    {
        Ok(()) => Ok(()),
        Err(error) => Err(batch.recover(targets, error)),
    }
}
