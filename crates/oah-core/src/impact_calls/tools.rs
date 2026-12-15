use super::{Analysis, Error, snapshot::Snapshot};
use crate::paths::{Env, canonical_folder, native_git_path};
use crate::proc::{
    resolve::{Resolution, Resolved, Rule, resolve_checked},
    tree::{TreeError, TreeRun, run_tree_input},
};
use crate::tasks::CancelToken;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);
const NULL: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
const DEFAULT_PATH: &str = if cfg!(windows) {
    r".;C:\bin"
} else {
    "/bin:/usr/bin"
};
const RUNTIME_HINT: &str = concat!(
    "install Node.js and TypeScript 5.9 or newer on your PATH, or pass --typescript with a trusted ",
    "absolute lib/typescript.js path outside this repository"
);
const ANALYZER: &str = concat!(
    "const host = { exports: {} };\n",
    "((require, module) => {\n",
    include_str!("../../../../src/oah/impact/ts_project_host.cjs"),
    "\n})(require, host);\n",
    "((require) => {\n",
    include_str!("../../../../src/oah/impact/ts_call_sites.cjs"),
    "\n})(name => name === './ts_project_host.cjs' ? host.exports : require(name));\n",
);

pub(super) struct Git {
    pub root: PathBuf,
    identity: (u64, u64),
    search: Env,
    program: PathBuf,
}

pub(super) fn not_in_repo() -> Error {
    Error::new(
        "OAH_IMPACT_CALL_REPO",
        "run this query inside a Git worktree",
        69,
    )
}

impl Git {
    pub fn open(env: &Env, cwd: &Path) -> Result<Self, Error> {
        let root = cwd
            .ancestors()
            .find(|folder| folder.join(".git").exists())
            .ok_or_else(not_in_repo)?;
        let identity = directory_identity(root).ok_or_else(not_in_repo)?;
        let search_path = env.var("PATH").unwrap_or_else(|| OsStr::new(DEFAULT_PATH));
        let dirs =
            std::env::split_paths(search_path).filter(|path| outside(path, identity).is_some());
        let search = Env::new(cwd).expect("canonical cwd is absolute");
        let mut search = search.with("PATH", std::env::join_paths(dirs).unwrap_or_default());
        for key in ["PATHEXT", "SystemRoot", "WINDIR", "TMPDIR", "TEMP", "TMP"] {
            if let Some(value) = env.var(key) {
                search.set(key, value);
            }
        }
        let git = Self {
            root: root.to_path_buf(),
            identity,
            program: native_tool(&search, "git", identity).ok_or_else(|| {
                Error::new(
                    "OAH_IMPACT_CALL_GIT_MISSING",
                    "install Git on an absolute PATH entry outside this worktree",
                    69,
                )
            })?,
            search,
        };
        let reported = git.read(&["rev-parse", "--show-toplevel"], &[], 64 << 10)?;
        let line = reported.strip_suffix(b"\n").unwrap_or(&reported);
        let path = native_git_path(line.strip_suffix(b"\r").unwrap_or(line)).ok();
        if !path
            .is_some_and(|path| path.is_absolute() && directory_identity(&path) == Some(identity))
        {
            return Err(Error::new(
                "OAH_IMPACT_CALL_REPO",
                "Git returned a different worktree root",
                69,
            ));
        }
        Ok(git)
    }

    pub fn read(&self, args: &[&str], input: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
        let mut argv = vec![
            OsStr::new("--no-optional-locks"),
            OsStr::new("--no-pager"),
            OsStr::new("-C"),
            self.root.as_os_str(),
        ];
        argv.extend(args.iter().map(OsStr::new));
        let mut env = tool_environment(&self.search);
        env.extend(
            [
                ("GIT_NO_LAZY_FETCH", "1"),
                ("GIT_NO_REPLACE_OBJECTS", "1"),
                ("GIT_ALLOW_PROTOCOL", ""),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", NULL),
            ]
            .map(|(key, value)| (key.into(), value.into())),
        );
        match capture(&self.program, &argv, &env, input, limit) {
            Ok(output) if output.status.success() => Ok(output.stdout),
            Err(TreeError::Timeout) => Err(Error::new(
                "OAH_IMPACT_CALL_GIT_TIMEOUT",
                format!("git {} exceeded 30 seconds", args[0]),
                75,
            )),
            Ok(_) if args.starts_with(&["rev-parse", "--verify"]) => Err(Error::new(
                "OAH_IMPACT_BAD_REF",
                "the requested revision is not a local Git commit",
                1,
            )),
            _ => Err(git_failed(args[0])),
        }
    }
}

pub(super) fn git_failed(command: &str) -> Error {
    Error::new(
        "OAH_IMPACT_CALL_GIT_FAILED",
        format!("git {command} could not read the local revision"),
        69,
    )
}

pub(super) struct Compiler {
    node: PathBuf,
    module: PathBuf,
    env: Vec<(OsString, OsString)>,
}

impl Compiler {
    pub fn find(git: &Git, explicit: Option<&Path>) -> Result<Self, Error> {
        let missing = || runtime_error(RUNTIME_HINT);
        let node = native_tool(&git.search, "node", git.identity).ok_or_else(missing)?;
        let outside_repo = |path: &Path| outside(path, git.identity);
        let module = match explicit {
            Some(path) => path.to_owned(),
            None => {
                let compiler = path_tool(&git.search, "tsc", git.identity).ok_or_else(missing)?;
                let script = outside_repo(Path::new(compiler.argv.last().ok_or_else(missing)?))
                    .ok_or_else(missing)?;
                let bin = script.parent().ok_or_else(missing)?;
                if script.file_name() != Some(OsStr::new("tsc"))
                    || bin.file_name() != Some(OsStr::new("bin"))
                {
                    return Err(missing());
                }
                bin.parent().ok_or_else(missing)?.join("lib/typescript.js")
            }
        };
        if module.file_name() != Some(OsStr::new("typescript.js")) {
            return Err(missing());
        }
        let module = outside_repo(&module)
            .filter(|path| path.is_file())
            .ok_or_else(missing)?;
        Ok(Self {
            node,
            module,
            env: tool_environment(&git.search),
        })
    }

    pub fn analyze(
        &self,
        snapshot: &Snapshot,
        definition: &str,
        name: &str,
        top: u64,
    ) -> Result<Analysis, Error> {
        let args = [
            OsStr::new("--max-old-space-size=768"),
            OsStr::new("--input-type=commonjs"),
            OsStr::new("--eval"),
            OsStr::new(ANALYZER),
            OsStr::new("--"),
            OsStr::new("oah-typescript-call-sites"),
            self.module.as_os_str(),
        ];
        let input = snapshot.request(definition, name, top);
        let failed = || {
            runtime_error(
                "could not analyze this revision with the trusted TypeScript installation",
            )
        };
        let result = match capture(&self.node, &args, &self.env, &input, 16 << 20) {
            Ok(result) if result.status.success() => result,
            Err(TreeError::Timeout) => {
                return Err(Error::new(
                    "OAH_IMPACT_CALL_TIMEOUT",
                    "TypeScript analysis exceeded 30 seconds",
                    75,
                ));
            }
            _ => return Err(failed()),
        };
        let analysis: Analysis = serde_json::from_slice(&result.stdout)
            .map_err(|_| runtime_error("the TypeScript analyzer returned invalid output"))?;
        Ok(analysis)
    }
}

fn runtime_error(message: &str) -> Error {
    Error::new("OAH_IMPACT_CALL_RUNTIME", message, 69)
}

fn capture(
    program: &Path,
    args: &[&OsStr],
    env: &[(OsString, OsString)],
    input: &[u8],
    limit: usize,
) -> Result<crate::proc::Output, TreeError> {
    run_tree_input(
        &TreeRun {
            program,
            args,
            env,
            cwd: program.parent().expect("absolute executable has a parent"),
            deadline: TIMEOUT,
            stdout_limit: limit,
            stderr_limit: 64 << 10,
            grace: Duration::ZERO,
        },
        &CancelToken::new(),
        input,
    )
}

fn tool_environment(env: &Env) -> Vec<(OsString, OsString)> {
    ["SystemRoot", "WINDIR", "TMPDIR", "TEMP", "TMP"]
        .into_iter()
        .filter_map(|key| env.var(key).map(|value| (key.into(), value.to_owned())))
        .collect()
}

fn native_tool(env: &Env, name: &str, root: (u64, u64)) -> Option<PathBuf> {
    let found = path_tool(env, name, root)?;
    let [program] = found.argv.as_slice() else {
        return None;
    };
    let program = outside(Path::new(program), root)?;
    (!cfg!(windows)
        || program
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("com")))
    .then_some(program)
}

fn path_tool(env: &Env, name: &str, root: (u64, u64)) -> Option<Resolved> {
    match resolve_checked(env, name, Rule::host(), &|path| {
        outside(path, root).is_some()
    }) {
        Resolution::Found(found) => Some(found),
        _ => None,
    }
}

fn outside(path: &Path, root: (u64, u64)) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let physical = canonical_folder(path).ok()?;
    let start = if physical.is_dir() {
        physical.as_path()
    } else {
        physical.parent()?
    };
    for folder in start.ancestors() {
        if directory_identity(folder)? == root {
            return None;
        }
    }
    Some(physical)
}

#[cfg(unix)]
fn directory_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path).ok()?;
    meta.is_dir().then(|| (meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn directory_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
        GetFileInformationByHandle,
    };
    let directory = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The handle stays open while Win32 writes the file identity.
    let ok = unsafe { GetFileInformationByHandle(directory.as_raw_handle(), &mut info) };
    if ok == 0 || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return None;
    }
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Some((u64::from(info.dwVolumeSerialNumber), index))
}
