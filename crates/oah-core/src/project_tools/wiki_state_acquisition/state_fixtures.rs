use std::fs::{self, File};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::{TempDir, tempdir};

use super::{
    CURRENT, Error, GENERATION, MANIFEST, PENDING, State, acquire, directory, paths, platform,
    private, write,
};

pub(super) struct Fixture {
    pub(super) state: PathBuf,
    pub(super) root: File,
    pub(super) index_id: String,
    pub(super) index: PathBuf,
    pub(super) dir: TempDir,
}

pub(super) fn reference_id(canonical: &Path) -> String {
    #[cfg(unix)]
    let digest = Sha256::digest(canonical.as_os_str().as_bytes());
    #[cfg(windows)]
    let digest = Sha256::digest(
        canonical
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let id = u64::from_be_bytes(digest[..8].try_into().unwrap());
    format!("{id:016x}")
}

impl Fixture {
    pub(super) fn empty() -> Self {
        let dir = tempdir().unwrap();
        let state = dir.path().join("state");
        private(&state);
        let root = directory(&state);
        #[cfg(target_os = "linux")]
        let worktree = dir.path().join(std::ffi::OsStr::from_bytes(b"tree-\xff"));
        #[cfg(any(target_os = "macos", windows))]
        let worktree = dir.path().join("tree-프로젝트");
        private(&worktree);
        let canonical = paths::canonical_folder(&worktree).unwrap();
        let index_id = paths::folder_id(&canonical);
        let index = state.join("wiki-index").join(reference_id(&canonical));
        Self {
            dir,
            state,
            root,
            index_id,
            index,
        }
    }

    pub(super) fn populated() -> Self {
        let fixture = Self::empty();
        populate_index(&fixture.index);
        fixture
    }

    pub(super) fn inspect(&self) -> Result<State, Error> {
        acquire(&self.root, &self.index_id)?.handoff()
    }

    pub(super) fn paths(&self) -> Vec<PathBuf> {
        let mut paths = vec![
            self.state.clone(),
            self.state.join("wiki-index"),
            self.index.clone(),
        ];
        paths.extend(
            [
                "generations",
                GENERATION,
                "current.json",
                "pending.json",
                MANIFEST,
            ]
            .map(|name| self.index.join(name)),
        );
        paths
    }
}

pub(super) fn populate_index(index: &Path) {
    private(index.parent().unwrap());
    private(index);
    private(&index.join("generations"));
    private(&index.join(GENERATION));
    write(&index.join("current.json"), CURRENT);
    write(&index.join("pending.json"), PENDING);
    write(&index.join(MANIFEST), b"manifest bytes");
}

pub(super) fn inventory(root: &Path) -> Vec<(PathBuf, u64, u32, Vec<u8>)> {
    let mut entries = Vec::new();
    for item in fs::read_dir(root).unwrap() {
        let path = item.unwrap().path();
        let meta = path.symlink_metadata().unwrap();
        if meta.is_dir() {
            entries.extend(inventory(&path));
        }
        let bytes = if meta.is_file() {
            fs::read(&path).unwrap()
        } else {
            vec![]
        };
        let (id, mode) = platform::inventory_item(&path, &meta);
        entries.push((path, id, mode, bytes));
    }
    entries.sort();
    entries
}
