use crate::fsx::skill_publish::{Content, EntryKind, Folder};
use crate::paths::{canonical_folder, native_git_path};
use crate::tasks::CancelToken;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

pub(super) const GIT_LAYOUT: &str = "OAH_PROJECT_TOOLS_GIT_LAYOUT";
const POINTER_LIMIT: u64 = 4096;
const WORKTREE_LIMIT: usize = 65_536;

pub(super) struct Worktrees {
    pub(super) common: Folder,
    common_path: PathBuf,
    linked: HashMap<PathBuf, Vec<String>>,
}

impl Worktrees {
    pub(super) fn read(common_path: &Path, cancel: &CancelToken) -> Option<Self> {
        let common = Folder::open_checked(common_path).ok()?;
        let mut linked = HashMap::<_, Vec<_>>::new();
        if let Some(kind) = common.entry_kind("worktrees").ok()? {
            if kind != EntryKind::Folder {
                return None;
            }
            let admins = common.folder("worktrees").ok()?;
            let listing = admins.list(WORKTREE_LIMIT).ok()?;
            if listing.truncated {
                return None;
            }
            for entry in listing.entries {
                cancel.check().ok()?;
                if entry.kind != EntryKind::Folder {
                    continue;
                }
                let dir = common_path.join("worktrees").join(&entry.name);
                if let Ok(admin) = common.git_worktree_admin(&entry.name)
                    && let Some(marker) =
                        pointer(&admin, "gitdir").and_then(|target| resolve(&dir, &target))
                    && marker.file_name().is_some_and(|name| name == ".git")
                    && let Some(root) = marker.parent()
                {
                    linked.entry(path_key(root)).or_default().push(entry.name);
                }
            }
            admins.check().ok()?;
        }
        Some(Self {
            common,
            common_path: common_path.to_owned(),
            linked,
        })
    }

    pub(super) fn bind(&self, worktree: &str) -> Option<(PathBuf, Folder)> {
        let path = Path::new(worktree);
        if !path.is_absolute() {
            return None;
        }
        let root = canonical_folder(path).ok()?;
        let key = path_key(&root);
        if self.main(&root) || self.linked.contains_key(&key) {
            let folder = Folder::open_checked(&root).ok()?;
            if self.accepts(&root, &folder) {
                return Some((root, folder));
            }
        }
        None
    }

    fn main(&self, root: &Path) -> bool {
        path_key(&root.join(".git")) == path_key(&self.common_path)
    }

    pub(super) fn accepts(&self, root: &Path, folder: &Folder) -> bool {
        self.check_layout(root, folder).is_some()
    }

    fn check_layout(&self, root: &Path, folder: &Folder) -> Option<()> {
        folder.check().ok()?;
        self.common.check().ok()?;
        if matches!(
            folder.entry_kind("HEAD").ok()?,
            Some(EntryKind::File | EntryKind::Other)
        ) && matches!(
            folder.entry_kind("objects").ok()?,
            Some(EntryKind::Folder | EntryKind::Other)
        ) {
            return None;
        }
        match folder.entry_kind(".git").ok()? {
            Some(EntryKind::Folder) if self.main(root) => {
                if self.common.entry_kind("commondir").ok()?.is_some() {
                    return None;
                }
            }
            Some(EntryKind::File) => {
                let pointer_text = pointer(folder, ".git")?;
                let target = resolve(root, pointer_text.strip_prefix("gitdir: ")?)?;
                let name = self.linked.get(&path_key(root))?.iter().find(|name| {
                    path_key(&self.common_path.join("worktrees").join(name)) == path_key(&target)
                })?;
                let admin = self.common.git_worktree_admin(name).ok()?;
                let marker = resolve(&target, &pointer(&admin, "gitdir")?)?;
                let common = resolve(&target, &pointer(&admin, "commondir")?)?;
                if path_key(&marker) != path_key(&root.join(".git"))
                    || path_key(&common) != path_key(&self.common_path)
                {
                    return None;
                }
                admin.check().ok()?;
            }
            _ => return None,
        }
        folder.check().ok()?;
        self.common.check().ok()
    }
}

fn pointer(folder: &Folder, name: &str) -> Option<String> {
    let content = if name == ".git" {
        folder.read_git_pointer(POINTER_LIMIT)
    } else {
        folder.read_working_file(name, POINTER_LIMIT)
    };
    let Content::Bytes(bytes) = content.ok()? else {
        return None;
    };
    let text = std::str::from_utf8(&bytes)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    (!text.is_empty() && !text.contains(['\n', '\r', '\0'])).then(|| text.to_owned())
}

fn resolve(base: &Path, pointer: &str) -> Option<PathBuf> {
    if pointer.is_empty() {
        return None;
    }
    let path = native_git_path(pointer.as_bytes()).ok()?;
    let mut absolute = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::ParentDir if !absolute.pop() => return None,
            Component::ParentDir | Component::CurDir => {}
            _ => absolute.push(part),
        }
    }
    absolute.is_absolute().then_some(absolute)
}

fn path_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    return PathBuf::from(windows_key(&path.to_string_lossy()));
    #[cfg(target_os = "macos")]
    path.to_owned()
}

#[cfg(windows)]
pub(super) fn windows_key(text: &str) -> String {
    let text = text.replace('/', "\\");
    let text = if let Some(tail) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{tail}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
    };
    text.to_lowercase()
}
