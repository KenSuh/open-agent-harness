use super::{Cli, Error, file_error, same};
use crate::app::cli_copy::may_execute;
use std::path::{Path, PathBuf};
use std::{fs, io};

fn unavailable(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::PermissionDenied
    )
}

pub(super) enum Command {
    Launcher,
    Maintained,
    Foreign,
    Unusable,
}

// Directory aliases are allowed in a search. The final entry must itself
// be ours, even if another link or hard link reaches the same executable.
fn same_entry(candidate: &Path, expected: &Path) -> bool {
    matches!(same_location(candidate, expected), Ok(true))
        && fs::symlink_metadata(expected).is_ok_and(|entry| {
            fs::symlink_metadata(candidate).is_ok_and(|actual| same(&actual, &entry))
        })
}

fn same_location(candidate: &Path, expected: &Path) -> io::Result<bool> {
    let (Some(dir), Some(parent)) = (candidate.parent(), expected.parent()) else {
        return Ok(false);
    };
    if candidate.file_name() != expected.file_name() {
        return Ok(false);
    }
    let managed = fs::symlink_metadata(parent)?;
    Ok(managed.is_dir() && fs::metadata(dir).is_ok_and(|actual| same(&actual, &managed)))
}

pub(super) fn prospective_launcher(candidate: &Path, expected: &Path) -> bool {
    match same_location(candidate, expected) {
        Ok(matches) => matches,
        Err(error) => error.kind() == io::ErrorKind::NotFound && candidate == expected,
    }
}

pub(super) fn lookup(path: &Path, link: &Path, cli: &Path) -> io::Result<Command> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() || may_execute(&meta).is_err() {
        return Ok(Command::Unusable);
    }
    let managed = fs::symlink_metadata(cli)?;
    if managed.is_file() && same(&managed, &meta) {
        if same_entry(path, cli) {
            return Ok(Command::Maintained);
        }
        if same_entry(path, link) && fs::read_link(path)?.as_os_str() == cli.as_os_str() {
            return Ok(Command::Launcher);
        }
    }
    Ok(Command::Foreign)
}

pub(super) fn rival(cli: &Cli<'_>, home: &Path, link: &Path) -> Result<Option<PathBuf>, Error> {
    let env = cli.ctx.env;
    let foreign = |path: &Path| match lookup(path, link, cli.path) {
        Ok(command) => Ok(matches!(command, Command::Foreign)),
        Err(err) if unavailable(&err) => Ok(false),
        Err(err) => Err(file_error(path, err)),
    };
    let search = env.var("PATH").into_iter().flat_map(std::env::split_paths);
    let tools = ["UV_TOOL_BIN_DIR", "PIPX_BIN_DIR"]
        .into_iter()
        .filter_map(|k| env.non_empty(k).map(PathBuf::from));
    let python = env
        .non_empty("PYTHONUSERBASE")
        .map(|p| Path::new(p).join("bin"));
    for dir in search.chain(tools).chain(python) {
        let other = env.cwd().join(dir).join("oah");
        if foreign(&other)? {
            return Ok(Some(other));
        }
    }
    let root = home.join("Library/Python");
    let versions = match fs::read_dir(&root) {
        Ok(list) => list,
        Err(err) if unavailable(&err) => return Ok(None),
        Err(err) => return Err(file_error(&root, err)),
    };
    for entry in versions {
        let dir = entry.map_err(|e| file_error(&root, e))?;
        if dir
            .file_name()
            .to_str()
            .is_some_and(|s| s.starts_with("3."))
        {
            let other = dir.path().join("bin/oah");
            if foreign(&other)? {
                return Ok(Some(other));
            }
        }
    }
    Ok(None)
}

#[test]
fn identity_requires_both_the_directory_and_entry() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("bin");
    fs::create_dir(&dir).unwrap();
    let entry = dir.join("oah");
    fs::write(&entry, b"fixture").unwrap();
    symlink(&dir, root.join("alias")).unwrap();
    fs::hard_link(&entry, root.join("oah")).unwrap();
    fs::hard_link(&entry, dir.join("other")).unwrap();
    assert!(same_entry(&root.join("alias/oah"), &entry));
    assert!(!same_entry(&root.join("oah"), &entry));
    assert!(!same_entry(&dir.join("other"), &entry));
}
