use std::fmt;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::Path;
use std::sync::LazyLock;

use chrono::{Datelike, NaiveDate};
use regex::Regex;
use serde::Serialize;

use super::{AgentFile, add_gitignore_entries, gitignore_sources, python_lines, template};
use crate::project_tools::wiki::standard_files;
use crate::rules::eol_of;
use crate::wiki::{add_to_index, parse_log};

const CONFIG: &str = ".oah/config.toml";
const GITIGNORE: &str = ".gitignore";
const UNLAZY: &str = ".agents/skills/unlazy";
const GUIDE: &str = "wiki-guide.md";
const TEMPLATE_README: &str =
    include_str!("../../../../src/oah/templates/init/templates-readme.md");
const GRAPHIFYIGNORE: &str = include_str!("../../../../src/oah/templates/init/graphifyignore.txt");
const PACKET: &str = include_str!("../../../../src/oah/templates/packet/PACKET.md");
const GATES: &str = include_str!("../../../../src/oah/templates/gates/GATES.md");
const OBSIDIAN_FILES: [(&str, &str); 3] = [
    (
        ".obsidian/app.json",
        include_str!("../../../../src/oah/templates/obsidian/app.json"),
    ),
    (
        ".obsidian/core-plugins.json",
        include_str!("../../../../src/oah/templates/obsidian/core-plugins.json"),
    ),
    (
        ".obsidian/templates.json",
        include_str!("../../../../src/oah/templates/obsidian/templates.json"),
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileAction {
    Create,
    Replace,
    Update,
    Keep,
    Unchanged,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileGroup {
    Config,
    Templates,
    Wiki,
    Agents,
    Graph,
    Gitignore,
    Rules,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileChange {
    pub path: String,
    pub action: FileAction,
    pub group: FileGroup,
    pub data: Option<Vec<u8>>,
    pub before: Option<Vec<u8>>,
    pub note: String,
    pub target: String,
}

pub struct FilePlanOptions<'a> {
    pub config: &'a [u8],
    pub wiki_dir: &'a str,
    pub agents: &'a [AgentFile],
    pub graph: bool,
    pub unlazy_copy: bool,
    pub force: bool,
    pub today: NaiveDate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilePlanError {
    Destination,
    Link,
    Read,
    Date,
}

impl FilePlanError {
    pub fn exit_code(&self) -> u8 {
        69
    }
}

impl crate::Coded for FilePlanError {
    fn code(&self) -> &'static str {
        match self {
            Self::Date => "OAH_INIT_DATE_INVALID",
            Self::Destination | Self::Link | Self::Read => "OAH_INIT_PATH_UNSAFE",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Destination => "a destination is not a project-relative path. Set [wiki] dir to a folder inside this worktree, without a drive, root or '..', then run oah init again",
            Self::Link => "a link or junction leaves this worktree, is dangling or cannot be resolved. Point it at an existing target inside this worktree, then run oah init again",
            Self::Read => "a project input is linked, changed or cannot be read safely. Replace links and junctions with regular files and check permissions, then run oah init again",
            Self::Date => "today must be a date in years 1 through 9999",
        }
        .into()
    }
}

impl fmt::Display for FilePlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use crate::Coded;
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for FilePlanError {}

/// Inspects the worktree without writing. An owned `Keep` can carry candidate bytes for preview.
/// Paths use `/`, including resolved targets. A blocked change has an empty target.
pub fn plan_files(
    root: &Path,
    options: FilePlanOptions<'_>,
) -> Result<Vec<FileChange>, FilePlanError> {
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    let wiki_dir = relative(options.wiki_dir)?;
    resolved_path(root, &wiki_dir)?;
    let mut changes = Vec::new();
    let owned =
        |path: &str, bytes, group| plan_owned(root, relative(path)?, bytes, group, options.force);
    changes.push(owned(CONFIG, options.config.to_vec(), FileGroup::Config)?);
    let values = &[("WIKI_DIR", wiki_dir.as_str())];
    for (path, bytes) in [
        (".oah/templates/PACKET.md", packaged(PACKET)),
        (".oah/templates/GATES.md", packaged(GATES)),
        (
            ".oah/templates/README.md",
            template(TEMPLATE_README, values).into_bytes(),
        ),
    ] {
        changes.push(owned(path, bytes, FileGroup::Templates)?);
    }

    if !(1..=9999).contains(&options.today.year()) {
        return Err(FilePlanError::Date);
    }
    let scaffold = standard_files(&options.today.to_string()).map_err(|_| FilePlanError::Date)?;
    let wiki_path = |name: &str| format!("{wiki_dir}/{name}");
    let guide_target = resolved_path(root, &wiki_path(GUIDE))?;
    let guide_missing = read_user(root, &guide_target)?.is_none();
    for (name, data) in scaffold {
        let path = wiki_path(name);
        changes.push(match name {
            "index.md" | "log.md" => plan_wiki_content(root, path, data, guide_missing)?,
            _ => owned(&path, data, FileGroup::Wiki)?,
        });
    }
    for (name, source) in OBSIDIAN_FILES {
        changes.push(owned(&wiki_path(name), packaged(source), FileGroup::Wiki)?);
    }
    for agent in options.agents {
        changes.push(owned(&agent.path, agent.bytes.clone(), FileGroup::Agents)?);
    }
    if options.graph {
        changes.push(owned(
            ".graphifyignore",
            template(GRAPHIFYIGNORE, values).into_bytes(),
            FileGroup::Graph,
        )?);
    }
    changes.push(plan_gitignore(root, options.unlazy_copy)?);
    Ok(changes)
}

fn packaged(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\n").into_bytes()
}

fn plan_change(
    root: &Path,
    path: String,
    group: FileGroup,
    plan: impl FnOnce(&mut FileChange) -> Result<(), FilePlanError>,
) -> Result<FileChange, FilePlanError> {
    let mut change = FileChange {
        path,
        action: FileAction::Blocked,
        group,
        data: None,
        before: None,
        note: String::new(),
        target: String::new(),
    };
    match resolved_path(root, &change.path) {
        Ok(target) => {
            change.before = read_user(root, &target)?;
            change.target = target;
            plan(&mut change)?;
        }
        Err(error) => change.note = error.to_string(),
    }
    Ok(change)
}

fn plan_owned(
    root: &Path,
    path: String,
    data: Vec<u8>,
    group: FileGroup,
    force: bool,
) -> Result<FileChange, FilePlanError> {
    plan_change(root, path, group, |change| {
        change.action = match change.before.as_deref() {
            None => FileAction::Create,
            Some(before) if before == data => return unchanged(change),
            Some(_) if force => FileAction::Replace,
            Some(_) => {
                change.note = if change.path == CONFIG {
                    "your settings stay as they are; --force rewrites them with oah's defaults"
                } else {
                    "exists; pass --force to replace it"
                }
                .into();
                FileAction::Keep
            }
        };
        change.data = Some(data);
        Ok(())
    })
}

fn unchanged(change: &mut FileChange) -> Result<(), FilePlanError> {
    change.action = FileAction::Unchanged;
    Ok(())
}

fn plan_wiki_content(
    root: &Path,
    path: String,
    fresh: Vec<u8>,
    guide_missing: bool,
) -> Result<FileChange, FilePlanError> {
    static GUIDE_LINK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[\[wiki-guide[|#\]]").unwrap());
    const KEEP: &str = "wiki content; init never replaces it";
    plan_change(root, path, FileGroup::Wiki, |change| {
        let Some(before) = change.before.as_deref() else {
            change.action = FileAction::Create;
            change.data = Some(fresh);
            return Ok(());
        };
        if before == fresh {
            return unchanged(change);
        }
        change.action = FileAction::Keep;
        change.note = KEEP.into();
        if change.path.ends_with("/index.md") && guide_missing {
            let result = std::str::from_utf8(before).map(|text| {
                (!GUIDE_LINK.is_match(text))
                    .then(|| add_to_index(before, "Notes:", "- [[wiki-guide|How this wiki works]]"))
            });
            match result {
                Ok(Some(Ok(updated))) => {
                    change.action = FileAction::Update;
                    change.data = Some(updated.into_bytes());
                    change.note = format!("add the line for {GUIDE}");
                }
                Err(_) | Ok(Some(Err(_))) => {
                    change.note = format!(
                        "{KEEP}; it is not UTF-8 text, so add [[wiki-guide]] to it by hand"
                    );
                }
                Ok(None) => {}
            }
        }
        if change.path.ends_with("/log.md") && parse_log(before, "log.md").is_err() {
            change.note = format!(
                "{KEEP}; its log format is invalid; repair it before running oah wiki commands"
            );
        }
        Ok(())
    })
}

fn plan_gitignore(root: &Path, unlazy_copy: bool) -> Result<FileChange, FilePlanError> {
    const WHAT: &str = "gate ledgers, Obsidian's UI state and local secret files stay out of git";
    plan_change(root, GITIGNORE.into(), FileGroup::Gitignore, |change| {
        let before = change.before.as_deref();
        let Ok(mut data) = add_gitignore_entries(before, unlazy_copy) else {
            let missing = gitignore_sources(unlazy_copy)
                .flat_map(str::lines)
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .collect::<Vec<_>>()
                .join(", ");
            change.action = FileAction::Keep;
            change.note = format!("it is not UTF-8 text, so add these entries by hand: {missing}");
            return Ok(());
        };
        if unlazy_copy {
            let destination = resolved_path(root, UNLAZY)?;
            if destination != UNLAZY {
                let mut pattern = String::from("/");
                for ch in destination.chars() {
                    if "*?[]#! ".contains(ch) {
                        pattern.push('\\');
                    }
                    pattern.push(ch);
                }
                pattern.push('/');
                let current = data.as_deref().or(before).unwrap_or_default();
                if !python_lines(std::str::from_utf8(current).expect("valid gitignore text"))
                    .any(|line| line == pattern)
                {
                    let eol = eol_of(current).as_str().as_bytes();
                    let mut updated = current.to_vec();
                    if !updated.is_empty() && !updated.ends_with(b"\n") {
                        updated.extend(eol);
                    }
                    updated.extend(eol);
                    updated.extend(b"# The resolved project copy of unlazy.");
                    updated.extend(eol);
                    updated.extend(pattern.as_bytes());
                    updated.extend(eol);
                    data = Some(updated);
                }
            }
        }
        let Some(data) = data else {
            return unchanged(change);
        };
        if let Some(before) = before {
            let count = |bytes| {
                python_lines(std::str::from_utf8(bytes).expect("valid gitignore text")).count()
            };
            change.action = FileAction::Update;
            change.note = format!("append {} lines so {WHAT}", count(&data) - count(before));
        } else {
            change.action = FileAction::Create;
            change.note = WHAT.into();
        }
        change.data = Some(data);
        Ok(())
    })
}

pub(super) fn relative(path: &str) -> Result<String, FilePlanError> {
    static DEVICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:CON|PRN|AUX|NUL|CON[Iİı]N\$|CONOUT\$|(?:COM|LPT)[1-9¹²³])$").unwrap()
    });
    let parts: Vec<_> = path
        .split(['/', '\\'])
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    if path.starts_with(['/', '\\'])
        || parts.is_empty()
        || parts.iter().any(|part| {
            part.contains([':', '\0'])
                || part.ends_with([' ', '.'])
                || DEVICE.is_match(part.split('.').next().unwrap().trim_end_matches(' '))
        })
    {
        return Err(FilePlanError::Destination);
    }
    Ok(parts.join("/"))
}

pub(super) fn resolved_path(root: &Path, path: &str) -> Result<String, FilePlanError> {
    resolve_target(root, path, is_link)
}

pub(super) fn resolve_target(
    root: &Path,
    path: &str,
    is_link: fn(&Path) -> bool,
) -> Result<String, FilePlanError> {
    let path = relative(path)?;
    let mut target = root.to_path_buf();
    let mut linked = false;
    for part in path.split('/') {
        target.push(part);
        if is_link(&target) {
            target = target.canonicalize().map_err(|_| FilePlanError::Link)?;
            linked = true;
        }
    }
    if !linked {
        return Ok(path);
    }
    let canonical_root = root.canonicalize().map_err(|_| FilePlanError::Link)?;
    let target = target
        .strip_prefix(canonical_root)
        .map_err(|_| FilePlanError::Link)?;
    let target = relative(target.to_str().ok_or(FilePlanError::Link)?)?;
    if path_has_link(root, &target, is_link) {
        return Err(FilePlanError::Link);
    }
    Ok(target)
}

pub(super) fn path_has_link(root: &Path, path: &str, is_link: fn(&Path) -> bool) -> bool {
    let mut current = root.to_path_buf();
    path.split('/').any(|part| {
        current.push(part);
        is_link(&current)
    })
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_symlink() || reparse_point(&metadata))
}

pub(super) fn read_user(root: &Path, path: &str) -> Result<Option<Vec<u8>>, FilePlanError> {
    match read_regular(root, path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(FilePlanError::Read),
    }
}

fn read_file(mut file: fs::File) -> io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || reparse_point(&metadata) {
        return Err(io::Error::other("expected a regular init input"));
    }
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}

#[cfg(windows)]
pub(super) fn reparse_point(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub(super) fn reparse_point(_metadata: &Metadata) -> bool {
    false
}

#[cfg(unix)]
fn read_regular(root: &Path, path: &str) -> io::Result<Vec<u8>> {
    use rustix::fs::{Mode, OFlags, open, openat};

    let parents = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut folder = open(root, parents, Mode::empty())?;
    let mut parts = path.rsplitn(2, '/');
    let name = parts.next().expect("nonempty relative path");
    if let Some(parent) = parts.next() {
        for component in parent.split('/') {
            folder = openat(&folder, component, parents, Mode::empty())?;
        }
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    read_file(openat(&folder, name, flags, Mode::empty())?.into())
}

#[cfg(windows)]
fn read_regular(root: &Path, path: &str) -> io::Result<Vec<u8>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

    let target = std::path::absolute(root)?.join(path);
    let _pins = pin_directories(target.parent().expect("init input has a parent"))?;
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(target)?;
    read_file(file)
}

#[cfg(windows)]
pub(super) fn pin_directories(path: &Path) -> io::Result<Vec<fs::File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let mut pins = Vec::new();
    for parent in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let folder = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(parent)?;
        let metadata = folder.metadata()?;
        if !metadata.is_dir() || reparse_point(&metadata) {
            return Err(io::Error::other("expected an ordinary init directory"));
        }
        pins.push(folder);
    }
    Ok(pins)
}

#[cfg(not(any(unix, windows)))]
fn read_regular(_root: &Path, _path: &str) -> io::Result<Vec<u8>> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}
