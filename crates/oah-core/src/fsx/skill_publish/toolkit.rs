use super::native::{Dir, FileAccess, Kind};
use super::{ObjectId, PublishError, SkillLeaf, os};
use crate::fsx::scratch::ScratchDirectory;
use crate::review::identity::portable_component_key;
use std::collections::{BTreeMap, HashSet, hash_map::RandomState};
use std::hash::BuildHasher;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

type Result<T> = std::result::Result<T, PublishError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Directory,
    File { bytes: Vec<u8>, mode: u32 },
}

pub(crate) type Payload = BTreeMap<String, Entry>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Tree {
    parent: String,
    depth: usize,
    root: Option<(ObjectId, u32)>,
    members: BTreeMap<String, (ObjectId, u32)>,
    pub(crate) payload: Payload,
}

impl Tree {
    pub(crate) fn present(&self) -> bool {
        self.root.is_some()
    }

    fn same_contents(&self, other: &Self) -> bool {
        self.root == other.root && self.members == other.members && self.payload == other.payload
    }
}

pub(crate) struct Root(Dir);

impl Root {
    pub(crate) fn stage_in_scratch(
        scratch: &ScratchDirectory,
        workspace: &str,
        name: &SkillLeaf,
        payload: &Payload,
    ) -> Result<()> {
        let workspace = SkillLeaf::new(workspace)?;
        #[cfg(windows)]
        let root = Self(Dir::from_scratch(scratch)?.child(&workspace.0)?);
        #[cfg(target_os = "macos")]
        let root = Self::open(&scratch.environment_path().join(&workspace.0))?;
        let empty = root.capture(&[], name)?;
        if empty.present() {
            return Err(PublishError::Occupied);
        }
        root.publish(&[], name, &empty, payload)
    }

    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut current = PathBuf::new();
        for part in path.components() {
            if part == Component::ParentDir {
                Dir::open(&current)?.check()?;
                current.pop();
            } else {
                current.push(part);
            }
        }
        Dir::open(&current).map(Self)
    }

    pub(crate) fn check(&self) -> Result<()> {
        self.0.check()
    }

    fn descend(&self, parents: &[&str], create: bool) -> Result<(Dir, usize)> {
        self.0.check()?;
        let mut dir = self.0.clone();
        for (depth, name) in parents.iter().enumerate() {
            let Some(child) = dir.directory(name, create)? else {
                return Ok((dir, depth));
            };
            dir = child;
        }
        dir.check()?;
        Ok((dir, parents.len()))
    }

    pub(crate) fn ensure(&self, parents: &[&str]) -> Result<Self> {
        self.descend(parents, true).map(|(dir, _)| Self(dir))
    }

    pub(crate) fn capture(&self, parents: &[&str], name: &SkillLeaf) -> Result<Tree> {
        let (parent, depth) = self.descend(parents, false)?;
        let mut snapshot = Tree {
            parent: parent.stamp()?,
            depth,
            root: None,
            members: BTreeMap::new(),
            payload: BTreeMap::new(),
        };
        if depth == parents.len() && parent.contains(&name.0)? {
            let child = parent.child(&name.0)?;
            snapshot.root = Some((child.id().clone(), os::permissions(child.file())?));
            read_tree(&child, "", &mut snapshot, &mut 0)?;
        }
        parent.check()?;
        Ok(snapshot)
    }

    /// The caller holds the state and per-user publication locks. Each rename binds the source
    /// incarnation and refuses an occupied name, including during recovery.
    pub(crate) fn publish(
        &self,
        parents: &[&str],
        name: &SkillLeaf,
        expected: &Tree,
        payload: &Payload,
    ) -> Result<()> {
        let (ancestor, depth) = self.descend(&parents[..expected.depth], false)?;
        if depth != expected.depth || ancestor.stamp()? != expected.parent {
            return Err(PublishError::Changed);
        }
        let (parent, _) = Self(ancestor).descend(&parents[depth..], true)?;
        let live = self.capture(parents, name)?;
        if !live.same_contents(expected) || live.parent != parent.stamp()? {
            return Err(PublishError::Changed);
        }
        let key = RandomState::new().hash_one(&name.0);
        let staging = SkillLeaf(format!(".oah-skill-new-{key:016x}"));
        let backup = SkillLeaf(format!(".oah-skill-old-{key:016x}"));
        let recovery = |cause| PublishError::Recovery {
            path: parent.path().join(&backup.0),
            cause: Box::new(cause),
        };
        let stage = parent.create_dir_bound(&staging.0)?;
        let id = stage.id().clone();
        let mut staged_entries = BTreeMap::new();
        let prepared = write_tree(&stage, payload, &mut staged_entries);
        drop(stage);
        if let Err(error) = prepared {
            remove_tree(&parent, &staging.0, &id, &staged_entries)?;
            return Err(error);
        }
        let result = (|| {
            let parent_root = Self(parent.clone());
            let staged = parent_root.capture(&[], &staging)?;
            if self.capture(parents, name)? != live || staged.payload != *payload {
                return Err(PublishError::Changed);
            }
            if let Some((old, _)) = &live.root {
                parent.move_new(&name.0, &parent, &backup.0, old)?;
            }
            let moved = parent.move_new_and_check(&staging.0, &parent, &name.0, &id, || {
                if parent_root.capture(&[], name)? != staged {
                    return Err(PublishError::Changed);
                }
                Ok(())
            });
            if let Err(error) = moved {
                if matches!(error, PublishError::MovedUnverified { .. }) {
                    return Err(if live.root.is_some() {
                        recovery(error)
                    } else {
                        error
                    });
                }
                if let Some((old, _)) = &live.root {
                    parent
                        .move_new(&backup.0, &parent, &name.0, old)
                        .map_err(recovery)?;
                }
                return Err(error);
            }
            if let Some((old, _)) = &live.root {
                if !parent_root
                    .capture(&[], &backup)
                    .map_err(recovery)?
                    .same_contents(&live)
                {
                    return Err(recovery(PublishError::Changed));
                }
                remove_tree(&parent, &backup.0, old, &live.members).map_err(recovery)?;
            }
            Ok(())
        })();
        if result.is_err() && parent.contains(&staging.0)? {
            remove_tree(&parent, &staging.0, &id, &staged_entries)?;
        }
        result
    }
}

fn read_tree(dir: &Dir, prefix: &str, tree: &mut Tree, total: &mut u64) -> Result<()> {
    const ENTRIES: usize = 16_384;
    const BYTES: u64 = 128 * 1024 * 1024;
    if prefix.len() > 2048 {
        return Err(PublishError::InvalidPayload);
    }
    let (entries, truncated) = dir.entries(ENTRIES)?;
    if truncated || entries.len() + tree.members.len() > ENTRIES {
        return Err(PublishError::InvalidPayload);
    }
    let mut names = HashSet::new();
    for (name, kind) in entries {
        if tree.members.len() >= ENTRIES {
            return Err(PublishError::InvalidPayload);
        }
        let name = name.into_string().map_err(|_| PublishError::UnsafePath)?;
        SkillLeaf::new(&name)?;
        if !names.insert(portable_component_key(&name)) {
            return Err(PublishError::UnsafePath);
        }
        let path = super::inventory::relative(prefix, &name);
        let (id, mode, entry) = match kind {
            Kind::Dir => {
                let child = dir.child(&name)?;
                let id = child.id().clone();
                let mode = os::permissions(child.file())?;
                tree.members.insert(path.clone(), (id.clone(), mode));
                read_tree(&child, &path, tree, total)?;
                (id, mode, Entry::Directory)
            }
            Kind::File => {
                let file = dir.regular(&name, FileAccess::Read)?;
                os::plain_payload(&file)?;
                let mode = os::permissions(&file)?;
                let id = os::identity(&file)?;
                let mut bytes = Vec::new();
                file.take(BYTES - *total + 1).read_to_end(&mut bytes)?;
                *total += bytes.len() as u64;
                if *total > BYTES {
                    return Err(PublishError::InvalidPayload);
                }
                (id, mode, Entry::File { bytes, mode })
            }
            Kind::Other => return Err(PublishError::UnsafePath),
        };
        tree.members.insert(path.clone(), (id, mode));
        tree.payload.insert(path, entry);
    }
    dir.check()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn stages_under_live_private_scratch_without_reopening_its_delete_pin() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let env = crate::paths::Env::new(&base)
            .unwrap()
            .with("HOME", &base)
            .with("LOCALAPPDATA", &base);
        let scratch = crate::fsx::scratch::create_eval(&env, "oah-stage-test-").unwrap();
        let work = scratch.environment_path().join("0");
        fs::create_dir(&work).unwrap();
        #[cfg(windows)]
        assert!(matches!(
            Root::open(&work),
            Err(PublishError::Io(error)) if error.raw_os_error() == Some(32),
        ));
        let name = SkillLeaf::new("staged").unwrap();
        let payload = Payload::from([(
            "SKILL.md".into(),
            Entry::File {
                bytes: b"synthetic skill".to_vec(),
                mode: if cfg!(unix) { 0o644 } else { 0 },
            },
        )]);
        Root::stage_in_scratch(&scratch, "0", &name, &payload).unwrap();
        assert_eq!(
            fs::read(scratch.environment_path().join("0/staged/SKILL.md")).unwrap(),
            b"synthetic skill",
        );
        assert!(matches!(
            Root::stage_in_scratch(&scratch, "0", &name, &payload),
            Err(PublishError::Occupied),
        ));
    }

    #[test]
    fn publication_rechecks_a_changed_file_and_accepts_a_fresh_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().canonicalize().unwrap();
        let root = Root::open(&path).unwrap();
        let name = SkillLeaf::new("fixture").unwrap();
        let initial = root.capture(&["skills"], &name).unwrap();
        let payload = Payload::from([(
            "SKILL.md".into(),
            Entry::File {
                bytes: b"new skill".to_vec(),
                mode: if cfg!(unix) { 0o644 } else { 0 },
            },
        )]);
        root.publish(&["skills"], &name, &initial, &payload)
            .unwrap();
        let before = root.capture(&["skills"], &name).unwrap();
        let live = path.join("skills/fixture/SKILL.md");
        fs::write(&live, b"local revision").unwrap();
        assert!(matches!(
            root.publish(&["skills"], &name, &before, &payload),
            Err(PublishError::Changed)
        ));
        assert_eq!(fs::read(&live).unwrap(), b"local revision");
        let fresh = root.capture(&["skills"], &name).unwrap();
        root.publish(&["skills"], &name, &fresh, &payload).unwrap();
        assert_eq!(fs::read(&live).unwrap(), b"new skill");
        assert_eq!(fs::read_dir(path.join("skills")).unwrap().count(), 1);
    }
}

fn below<'a>(root: &Dir, path: &'a str) -> Result<(Dir, &'a str)> {
    let (parents, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut dir = root.clone();
    for part in parents.split('/').filter(|part| !part.is_empty()) {
        dir = dir.child(part)?;
    }
    Ok((dir, name))
}

fn write_tree(
    root: &Dir,
    payload: &Payload,
    entries: &mut BTreeMap<String, (ObjectId, u32)>,
) -> Result<()> {
    for (path, entry) in payload {
        let (dir, name) = below(root, path)?;
        match entry {
            Entry::Directory => {
                let child = dir.create_shared_dir(name)?;
                entries.insert(path.clone(), (child.id().clone(), 0));
            }
            Entry::File { bytes, mode } => {
                let mut file = dir.regular(name, FileAccess::Create)?;
                entries.insert(path.clone(), (os::identity(&file)?, *mode));
                file.write_all(bytes)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    file.set_permissions(std::fs::Permissions::from_mode(*mode & 0o777))?;
                }
                file.sync_all()?;
                dir.sync()?;
            }
        }
    }
    root.sync()
}

fn remove_tree(
    parent: &Dir,
    name: &str,
    id: &ObjectId,
    entries: &BTreeMap<String, (ObjectId, u32)>,
) -> Result<()> {
    let root = parent.child(name)?;
    if root.id() != id {
        return Err(PublishError::Changed);
    }
    for (path, (id, _)) in entries.iter().rev() {
        let (dir, leaf) = below(&root, path)?;
        match dir.child(leaf) {
            Ok(child) if child.id() == id => {
                drop(child);
                dir.remove_empty(leaf, id)?;
            }
            Ok(_) => return Err(PublishError::Changed),
            Err(_) => dir.remove_regular(leaf, id)?,
        }
    }
    drop(root);
    parent.remove_empty(name, id)
}
