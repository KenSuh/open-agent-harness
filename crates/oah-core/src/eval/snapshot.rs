use super::{Failure, inputs::Case};
use crate::{
    intent::python_repr,
    paths::{Env, find_git},
    proc,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::Path,
    time::Duration,
};

pub(super) const MAX_FILE: usize = 128 << 20;
const MAX_TREE: usize = 256 << 20;

pub(super) enum Entry {
    Directory,
    File(Vec<u8>, bool),
    Link(String),
}

pub(super) type Tree = BTreeMap<String, Entry>;

fn error(case: &Case, message: impl std::fmt::Display) -> Failure {
    Failure::new("OAH_EVAL_SNAPSHOT", format!("case {}: {message}", case.id))
}

pub(super) fn git_metadata(name: &str) -> bool {
    use unicode_general_category::{GeneralCategory, get_general_category};
    let folded = super::casefold(name)
        .chars()
        .filter(|&c| get_general_category(c) != GeneralCategory::Format)
        .collect::<String>();
    let folded = folded
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.']);
    folded == ".git"
        || folded
            .strip_prefix("git~")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn member(case: &Case, name: &str) -> Result<String, Failure> {
    let path = name.replace('\\', "/");
    let parts: Vec<_> = path
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    if path.starts_with('/')
        || parts.is_empty()
        || parts.iter().any(|part| {
            *part == ".."
                || part.contains([':', '\0'])
                || part.trim_end_matches([' ', '.']).is_empty()
                || git_metadata(part)
        })
    {
        return Err(error(
            case,
            format!(
                "archive member {} is outside the snapshot or is git metadata; recreate the archive with git archive",
                python_repr(name)
            ),
        ));
    }
    Ok(parts.join("/"))
}

pub(super) fn read_bounded(reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE {
        return Err(io::Error::other(
            "file exceeds the preregistration scan limit",
        ));
    }
    Ok(bytes)
}

struct Builder {
    tree: Tree,
    total: usize,
}

impl Builder {
    fn new() -> Self {
        Self {
            tree: Tree::new(),
            total: 0,
        }
    }

    fn insert(&mut self, case: &Case, name: String, entry: Entry) -> Result<(), Failure> {
        if let Entry::File(bytes, _) = &entry {
            self.total += bytes.len();
            if self.total > MAX_TREE {
                return Err(super::channels::refusal("git-blob", true));
            }
        }
        let mut parent = name.as_str();
        while let Some((dir, _)) = parent.rsplit_once('/') {
            if !matches!(
                self.tree.entry(dir.into()).or_insert(Entry::Directory),
                Entry::Directory
            ) {
                return Err(error(
                    case,
                    "snapshot contains a file where a directory is required",
                ));
            }
            parent = dir;
        }
        if self.tree.get(&name).is_some_and(|existing| {
            matches!(existing, Entry::Directory) != matches!(entry, Entry::Directory)
        }) {
            return Err(error(
                case,
                "snapshot contains a file where a directory is required",
            ));
        }
        self.tree.insert(name, entry);
        Ok(())
    }
}

pub(super) fn load(case: &Case, env: &Env, scratch: &Path) -> Result<Tree, Failure> {
    match case.format.as_str() {
        "tar" => tar(case),
        "zip" => zip(case),
        _ => bundle(case, env, scratch),
    }
}

fn archive_error(case: &Case, message: impl std::fmt::Display) -> Failure {
    error(
        case,
        format!(
            "{} is not a readable {} archive ({message}); recreate it",
            case.snapshot.display(),
            case.format
        ),
    )
}

fn archive_commit(case: &Case, comment: &str) -> Result<(), Failure> {
    let recorded = comment.trim().to_ascii_lowercase();
    if super::inputs::commit_id(&recorded) && recorded != case.commit {
        return Err(error(
            case,
            format!(
                "{} was made from commit {recorded}, not {}; correct [snapshot] commit or recreate the archive",
                case.snapshot
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                case.commit
            ),
        ));
    }
    Ok(())
}

fn special(case: &Case) -> Failure {
    error(
        case,
        "archive holds a link or special file; use a bundle snapshot for repositories with links",
    )
}

fn tar(case: &Case) -> Result<Tree, Failure> {
    use flate2::read::MultiGzDecoder;
    use std::io::{BufRead, BufReader};
    let file = File::open(&case.snapshot).map_err(|error| archive_error(case, error))?;
    let mut reader = BufReader::new(file);
    let magic = reader
        .fill_buf()
        .map_err(|error| archive_error(case, error))?;
    if magic.is_empty() {
        return Err(archive_error(case, "empty file"));
    }
    let reader: Box<dyn Read> = if magic.starts_with(&[0x1f, 0x8b]) {
        Box::new(MultiGzDecoder::new(reader))
    } else {
        Box::new(reader)
    };
    let mut archive = tar::Archive::new(reader);
    let mut result = Builder::new();
    for item in archive
        .entries()
        .map_err(|error| archive_error(case, error))?
    {
        let mut item = item.map_err(|error| archive_error(case, error))?;
        let kind = item.header().entry_type();
        if kind.is_pax_global_extensions() {
            if let Some(extensions) = item
                .pax_extensions()
                .map_err(|error| archive_error(case, error))?
            {
                for extension in extensions {
                    let extension = extension.map_err(|error| archive_error(case, error))?;
                    if extension.key_bytes() == b"comment" {
                        archive_commit(case, &String::from_utf8_lossy(extension.value_bytes()))?;
                    } else if matches!(extension.key_bytes(), b"path" | b"linkpath" | b"size") {
                        return Err(super::channels::refusal("git-blob", true));
                    }
                }
            }
            continue;
        }
        let path = item.path_bytes();
        let name =
            std::str::from_utf8(&path).map_err(|_| super::channels::refusal("git-blob", true))?;
        let name = member(case, name)?;
        let executable = item
            .header()
            .mode()
            .map_err(|error| archive_error(case, error))?
            & 0o111
            != 0;
        let entry = if kind.is_dir() {
            Entry::Directory
        } else if kind.is_file() {
            Entry::File(
                read_bounded(item).map_err(|_| super::channels::refusal("git-blob", true))?,
                executable,
            )
        } else {
            return Err(special(case));
        };
        result.insert(case, name, entry)?;
    }
    Ok(result.tree)
}

fn zip(case: &Case) -> Result<Tree, Failure> {
    let file = File::open(&case.snapshot).map_err(|error| archive_error(case, error))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|_| archive_error(case, "File is not a zip file"))?;
    archive_commit(case, &String::from_utf8_lossy(archive.comment()))?;
    let mut result = Builder::new();
    for index in 0..archive.len() {
        let item = archive
            .by_index(index)
            .map_err(|error| archive_error(case, error))?;
        let name = member(
            case,
            &item.name().map_err(|error| archive_error(case, error))?,
        )?;
        if !matches!(
            item.unix_mode().unwrap_or_default() & 0o170000,
            0 | 0o100000 | 0o040000
        ) {
            return Err(special(case));
        }
        let executable = item.unix_mode().unwrap_or_default() & 0o111 != 0;
        let entry = if item.is_dir() {
            Entry::Directory
        } else {
            Entry::File(
                read_bounded(item).map_err(|_| super::channels::refusal("git-blob", true))?,
                executable,
            )
        };
        result.insert(case, name, entry)?;
    }
    Ok(result.tree)
}

fn bundle(case: &Case, env: &Env, scratch: &Path) -> Result<Tree, Failure> {
    let git = find_git(env).map_err(|_| {
        Failure::new(
            "OAH_EVAL_GIT",
            "git was not found on PATH; install git and run again",
        )
        .with_exit(69)
    })?;
    let mut clean = Env::new(scratch).map_err(|error| Failure::environment(error.to_string()))?;
    for (key, value) in env.vars() {
        if !key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            clean.set(key, value);
        }
    }
    let config = if cfg!(windows) { "NUL" } else { "/dev/null" };
    clean.set("GIT_CONFIG_GLOBAL", config);
    clean.set("GIT_CONFIG_SYSTEM", config);
    clean.set("GIT_TERMINAL_PROMPT", "0");
    let repo = scratch.join("history.git");
    let run = |cwd: &Path, args: &[OsString], limit| {
        proc::run_args_in(
            &clean,
            &git,
            args,
            Duration::from_secs(300),
            limit,
            Some(cwd),
            None,
        )
        .map_err(|_| super::channels::refusal("git-blob", true))
    };
    let checked = |cwd: &Path, args: &[&str], limit| {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let result = run(cwd, &args, limit)?;
        if result.status.success() {
            Ok(result.stdout)
        } else {
            Err(error(
                case,
                format!(
                    "git {} could not read the snapshot",
                    args[0].to_string_lossy()
                ),
            ))
        }
    };
    let mut init = vec![
        "init".into(),
        "--quiet".into(),
        "--bare".into(),
        "--template=".into(),
    ];
    if case.commit.len() == 64 {
        init.push("--object-format=sha256".into());
    }
    init.push(repo.clone().into_os_string());
    if !run(scratch, &init, 1 << 20)?.status.success() {
        return Err(
            Failure::new("OAH_EVAL_GIT", "git init failed while opening the snapshot")
                .with_exit(69),
        );
    }
    if !run(
        &repo,
        &[
            "bundle".into(),
            "unbundle".into(),
            case.snapshot.clone().into_os_string(),
        ],
        1 << 20,
    )?
    .status
    .success()
    {
        return Err(error(
            case,
            format!(
                "{} is not a readable git bundle (git bundle failed); recreate it with git bundle create",
                case.snapshot.display()
            ),
        ));
    }
    let commit = format!("{}^{{commit}}", case.commit);
    if checked(&repo, &["cat-file", "-e", &commit], 1 << 20).is_err() {
        return Err(error(
            case,
            format!(
                "commit {} is not in {}; include it in the bundle or correct [snapshot] commit",
                case.commit,
                case.snapshot
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            ),
        ));
    }
    let listing = checked(&repo, &["ls-tree", "-rzt", &commit], 16 << 20)?;
    let listing =
        std::str::from_utf8(&listing).map_err(|_| super::channels::refusal("git-blob", true))?;
    let mut result = Builder::new();
    for line in listing.split_terminator('\0') {
        let (info, name) = line
            .split_once('\t')
            .ok_or_else(|| super::channels::refusal("git-blob", true))?;
        let (mode, id) = info
            .split_once(' ')
            .and_then(|(mode, rest)| rest.rsplit_once(' ').map(|(_, id)| (mode, id)))
            .filter(|(_, id)| super::inputs::commit_id(id))
            .ok_or_else(|| super::channels::refusal("git-blob", true))?;
        let name = member(case, name)?;
        let entry = match mode {
            "040000" | "160000" => Entry::Directory,
            "100644" | "100755" => Entry::File(
                checked(&repo, &["cat-file", "blob", id], MAX_FILE)?,
                mode == "100755",
            ),
            "120000" => Entry::Link(
                String::from_utf8(checked(&repo, &["cat-file", "blob", id], 1 << 20)?)
                    .map_err(|_| super::channels::refusal("git-blob", true))?,
            ),
            _ => return Err(super::channels::refusal("git-blob", true)),
        };
        result.insert(case, name, entry)?;
    }
    Ok(result.tree)
}
