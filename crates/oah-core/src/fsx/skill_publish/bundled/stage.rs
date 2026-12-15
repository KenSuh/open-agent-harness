use super::super::inventory::{Payload, layout};
use super::super::native::{Dir, FileAccess, Kind};
use super::super::{ObjectId, PublishError, SkillLeaf, os};
use super::{Result, relative};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;

pub(super) struct CreatedDir {
    pub(super) parent: Dir,
    pub(super) name: String,
    pub(super) id: ObjectId,
}

impl CreatedDir {
    pub(super) fn new(dir: &Dir, name: &str, parent: &Dir) -> Self {
        Self {
            parent: parent.clone(),
            name: name.to_owned(),
            id: dir.id().clone(),
        }
    }

    pub(super) fn path(&self) -> PathBuf {
        self.parent.path().join(&self.name)
    }

    pub(super) fn remove(&self, home: &Dir, preserve_nonempty: bool) -> Result<()> {
        self.parent.check_user_ancestry(home)?;
        if !self.parent.contains(&self.name)? {
            return Err(PublishError::Changed);
        }
        let dir = self.parent.child(&self.name)?;
        if dir.id() != &self.id {
            return Err(PublishError::Changed);
        }
        dir.check_user_ancestry(home)?;
        if preserve_nonempty && !dir.names()?.is_empty() {
            return Ok(());
        }
        drop(dir);
        self.parent.remove_empty(&self.name, &self.id)
    }
}

pub(super) struct Stage {
    pub(super) entry: CreatedDir,
    entries: BTreeMap<String, (Kind, ObjectId)>,
}

impl Stage {
    pub(super) fn new(entry: CreatedDir) -> Self {
        Self {
            entry,
            entries: BTreeMap::new(),
        }
    }

    pub(super) fn open(&self, parent: &Dir, name: &str, home: &Dir) -> Result<Dir> {
        if !parent.contains(name)? {
            return Err(PublishError::Changed);
        }
        let dir = parent.child(name)?;
        if dir.id() != &self.entry.id {
            return Err(PublishError::Changed);
        }
        dir.check_user_ancestry(home)?;
        Ok(dir)
    }

    fn descend(&self, root: &Dir, path: &str) -> Result<Dir> {
        let mut dir = root.clone();
        let mut relative = String::new();
        for part in path.split('/').filter(|part| !part.is_empty()) {
            if !relative.is_empty() {
                relative.push('/');
            }
            relative.push_str(part);
            dir = dir.child(part)?;
            if !matches!(self.entries.get(&relative), Some((Kind::Dir, id)) if id == dir.id()) {
                return Err(PublishError::Changed);
            }
        }
        Ok(dir)
    }

    pub(super) fn fill(&mut self, home: &Dir, root: &Dir, files: &Payload) -> Result<()> {
        for (parent, names) in layout(files.keys()) {
            let dir = self.descend(root, parent)?;
            dir.check_user_ancestry(home)?;
            for name in names {
                let path = relative(parent, name);
                if let Some(bytes) = files.get(&path) {
                    let mut file = dir.regular(name, FileAccess::Create)?;
                    self.entries
                        .insert(path, (Kind::File, os::identity(&file)?));
                    file.write_all(bytes)?;
                    file.sync_all()?;
                } else {
                    let child = dir.create_dir_bound(name)?;
                    self.entries.insert(path, (Kind::Dir, child.id().clone()));
                }
            }
            dir.sync()?;
        }
        self.verify(home, root, files)
    }

    pub(super) fn verify(&self, home: &Dir, root: &Dir, files: &Payload) -> Result<()> {
        for (parent, names) in layout(files.keys()) {
            let dir = self.descend(root, parent)?;
            dir.check_user_ancestry(home)?;
            os::plain_payload(dir.file())?;
            let actual = dir.names()?;
            if actual.len() != names.len()
                || actual
                    .iter()
                    .any(|name| name.to_str().is_none_or(|s| !names.contains(s)))
            {
                return Err(PublishError::Changed);
            }
            for name in names {
                let path = relative(parent, name);
                if let Some(expected) = files.get(&path) {
                    let file = dir.regular(name, FileAccess::Read)?;
                    let id = os::identity(&file)?;
                    let length =
                        u64::try_from(expected.len()).map_err(|_| PublishError::InvalidPayload)?;
                    if self.entries.get(&path) != Some(&(Kind::File, id))
                        || file.metadata()?.len() != length
                    {
                        return Err(PublishError::Changed);
                    }
                    os::plain_payload(&file)?;
                    let mut actual = Vec::new();
                    file.take(length + 1).read_to_end(&mut actual)?;
                    if actual != *expected {
                        return Err(PublishError::Changed);
                    }
                }
            }
        }
        root.check_user_ancestry(home)
    }

    pub(super) fn remove(&self, home: &Dir) -> Result<()> {
        let root = self.open(&self.entry.parent, &self.entry.name, home)?;
        for (path, (kind, id)) in self.entries.iter().rev() {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let dir = self.descend(&root, parent)?;
            dir.check_user_ancestry(home)?;
            match kind {
                Kind::Dir => CreatedDir {
                    parent: dir,
                    name: name.to_owned(),
                    id: id.clone(),
                }
                .remove(home, false)?,
                Kind::File => dir.remove_regular(name, id)?,
                Kind::Other => return Err(PublishError::UnsafePath),
            }
        }
        drop(root);
        self.entry.remove(home, false)
    }

    pub(super) fn rollback(
        &self,
        home: &Dir,
        live: &Dir,
        leaf: &SkillLeaf,
        files: &Payload,
    ) -> Result<()> {
        let installed = self.open(live, &leaf.0, home)?;
        self.verify(home, &installed, files)?;
        drop(installed);
        self.entry.parent.check_user_ancestry(home)?;
        live.move_new(
            &leaf.0,
            &self.entry.parent,
            &self.entry.name,
            &self.entry.id,
        )?;
        let restored = self.open(&self.entry.parent, &self.entry.name, home)?;
        self.verify(home, &restored, files)
    }
}
