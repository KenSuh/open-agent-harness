use crate::fsx::{Fingerprint, open_regular, validate_private_copy};
use crate::paths::{Env, canonical_folder, find_git, git_worktree_root, oah_home, user_home};
use crate::proc::tree::{TreeError, TreeRun, run_tree_input};
use crate::proc::{
    self,
    resolve::{self, Resolution, Rule},
};
use crate::tasks::CancelToken;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const PINNED_COMMIT: &str = "16671491f6679ad9378f52604d3bc2415b4120c7";
const NODE_HINT: &str =
    "install Node.js from https://nodejs.org (the LTS installer), then open a new terminal";
const STATUS_TIMEOUT: Duration = Duration::from_secs(120);
const REVERIFY_TIMEOUT: Duration = Duration::from_secs(3600);
const LIMIT: usize = 8 * 1024 * 1024;

// The complete call closure from the public Python pin, including the Stop entry point.
const PIN: [(&str, &str); 8] = [
    (
        "scripts/gate-check.mjs",
        "29dee3acfdf566c24eedace85163a4e7a66eda01b712c5b4b76a99eae1eda8a1",
    ),
    (
        "scripts/gate-lint.mjs",
        "12fedaa4ad7bcfacf6da8d66f4ead0d186115e03fe941d3d20efd361dec7ee7e",
    ),
    (
        "scripts/stop-hook.mjs",
        "f18f2f189a3be2ff1bcdd01b09eea0ac53edcf9a3f9d9b1ba64817661ce4b683",
    ),
    (
        "scripts/lib/gates.mjs",
        "12758e27c415e619a93148fb71cd217d0c1b81de39fe932b2dda344fac778809",
    ),
    (
        "scripts/lib/dispatch.mjs",
        "101cc06361f2eae77946d5fa1d9dd5dd9effcfc039f376967565951909ad1baf",
    ),
    (
        "scripts/lib/process-tree.mjs",
        "2b6c28613b2686e3afaa32a0196eaa3c67fafa283fbbba11df872f4deb993682",
    ),
    (
        "scripts/lib/check-supervisor.mjs",
        "2bf15a383c0e64f77024820fedf9da8045c02cca9051ec0e6444e85814eb8c3b",
    ),
    (
        "scripts/lib/regex-worker.mjs",
        "76a9448f3c1b15b4904239608bd50381ee609e1edf0c6ac281d3f30473b36e0b",
    ),
];

#[derive(Debug)]
pub struct ToolError {
    pub code: &'static str,
    detail: String,
    pub(crate) legacy_finish_binding: bool,
}

impl ToolError {
    pub(super) fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            legacy_finish_binding: false,
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ToolError {}

#[derive(Debug)]
pub enum GateTools {
    Unavailable(String),
    Available(Unlazy),
}

#[derive(Debug)]
pub struct Unlazy {
    folder: PathBuf,
    node: Vec<OsString>,
    scripts: Vec<(&'static str, Vec<u8>)>,
}

impl GateTools {
    pub fn find(root: &Path, env: &Env) -> Result<Self, ToolError> {
        let home = user_home(env).ok();
        let configured = env.non_empty("OAH_UNLAZY_DIR");
        let Some(folder) = candidates(root, env, home.as_deref())
            .into_iter()
            .find(|path| path.join("scripts/gate-check.mjs").is_file())
        else {
            let target = home
                .as_deref()
                .unwrap_or(Path::new("~"))
                .join(".agents")
                .join("skills")
                .join("unlazy");
            let reason = if configured.is_some() {
                "OAH_UNLAZY_DIR has no scripts/gate-check.mjs"
            } else {
                "unlazy not found"
            };
            return Ok(Self::Unavailable(format!(
                "{reason}; install the pinned copy: {}",
                install_hint(&target)
            )));
        };
        let folder = canonical_folder(&folder).unwrap_or(folder);
        let scripts = pinned_scripts(env, &folder)?;
        let Some(node) = node(env)? else {
            return Ok(Self::Unavailable(format!(
                "node was not found on PATH; {NODE_HINT}"
            )));
        };
        Ok(Self::Available(Unlazy {
            folder,
            node,
            scripts,
        }))
    }
}

fn candidates(root: &Path, env: &Env, home: Option<&Path>) -> Vec<PathBuf> {
    if let Some(path) = env.non_empty("OAH_UNLAZY_DIR") {
        return vec![env.cwd().join(path)];
    }
    [Some(root), home]
        .into_iter()
        .flatten()
        .flat_map(|base| {
            [
                base.join(".agents/skills/unlazy"),
                base.join(".claude/skills/unlazy"),
            ]
        })
        .collect()
}

pub(super) fn finish_tool_paths(root: &Path, env: &Env) -> (Vec<PathBuf>, Option<PathBuf>) {
    let mut folders = candidates(root, env, user_home(env).ok().as_deref());
    let selected = folders
        .iter()
        .position(|path| path.join(PIN[0].0).is_file())
        .map(|index| {
            folders.truncate(index + 1);
            folders[index].clone()
        });
    let paths = folders
        .into_iter()
        .flat_map(|folder| PIN.map(|(path, _)| folder.join(path)))
        .chain(
            node(env)
                .ok()
                .flatten()
                .into_iter()
                .flatten()
                .flat_map(|arg| [env.cwd().join(&arg), root.join(arg)]),
        )
        .collect();
    (paths, selected)
}

impl Unlazy {
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn node(&self) -> &[OsString] {
        &self.node
    }

    pub(super) fn input_identity(&self) -> String {
        let scripts: std::collections::BTreeMap<_, _> = self
            .scripts
            .iter()
            .map(|(path, bytes)| (path, Fingerprint::of(bytes).to_hex()))
            .collect();
        super::inputs::digest_json(&serde_json::json!([PINNED_COMMIT, scripts]))
    }

    pub fn status(&self, env: &Env, root: &Path, ledger: &Path) -> Result<ToolResult, ToolError> {
        self.run(
            env,
            "scripts/gate-check.mjs",
            &[
                OsStr::new("--status"),
                OsStr::new("--root"),
                root.as_os_str(),
                OsStr::new("--"),
                ledger.as_os_str(),
            ],
            ToolMode::Check,
            STATUS_TIMEOUT,
            env.cwd(),
        )
    }

    pub(super) fn reverify(
        &self,
        env: &Env,
        root: &Path,
        ledger: &Path,
        approve: bool,
        timeout: i64,
    ) -> Result<ToolResult, ToolError> {
        let timeout = timeout.to_string();
        let mut args = vec![OsStr::new("--reverify")];
        if approve {
            args.push(OsStr::new("--approve"));
        }
        args.extend([
            OsStr::new("--timeout"),
            OsStr::new(&timeout),
            OsStr::new("--cwd"),
            root.as_os_str(),
            OsStr::new("--root"),
            root.as_os_str(),
            OsStr::new("--"),
            ledger.as_os_str(),
        ]);
        self.run(
            env,
            "scripts/gate-check.mjs",
            &args,
            ToolMode::Check,
            REVERIFY_TIMEOUT,
            root,
        )
    }

    pub fn lint(&self, env: &Env, ledger: &Path, strict: bool) -> Result<ToolResult, ToolError> {
        let mut args = Vec::new();
        if strict {
            args.push(OsStr::new("--strict"));
        }
        args.extend([OsStr::new("--"), ledger.as_os_str()]);
        self.run(
            env,
            "scripts/gate-lint.mjs",
            &args,
            ToolMode::Lint,
            STATUS_TIMEOUT,
            env.cwd(),
        )
    }

    pub(super) fn stop(
        &self,
        env: &Env,
        root: &Path,
        payload: &[u8],
    ) -> Result<ToolResult, ToolError> {
        self.run(
            env,
            "scripts/stop-hook.mjs",
            &[],
            ToolMode::Stop(payload),
            STATUS_TIMEOUT,
            root,
        )
    }

    fn run(
        &self,
        env: &Env,
        script: &str,
        args: &[&OsStr],
        mode: ToolMode<'_>,
        timeout: Duration,
        cwd: &Path,
    ) -> Result<ToolResult, ToolError> {
        if env.non_empty("NODE_OPTIONS").is_some() {
            return Err(ToolError::new(
                "OAH_NODE_OPTIONS_REFUSED",
                concat!(
                    "Clear NODE_OPTIONS before running gates or the Stop hook; ",
                    "unverified Node preloads and runtime flags are not permitted"
                ),
            ));
        }
        let snapshot_error = |detail: &dyn fmt::Display| {
            ToolError::new(
                "OAH_UNLAZY_SNAPSHOT_FAILED",
                format!("cannot prepare or protect the private unlazy copy: {detail}"),
            )
        };
        let home = oah_home(env).map_err(|error| snapshot_error(&error))?;
        validate_private_copy(
            &home,
            OsStr::new("pin.json"),
            PINNED_COMMIT.as_bytes(),
            |marker| {
                // The snapshot lives under the verified owner-only directory for the entire child lifetime.
                let directory = tempfile::Builder::new()
                    .prefix("unlazy-")
                    .tempdir_in(marker.parent().expect("private marker has a parent"))
                    .map_err(|error| snapshot_error(&error))?;
                fs::create_dir_all(directory.path().join("scripts/lib"))
                    .map_err(|error| snapshot_error(&error))?;
                for (path, bytes) in &self.scripts {
                    fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(directory.path().join(path))
                        .and_then(|mut file| file.write_all(bytes))
                        .map_err(|error| snapshot_error(&error))?;
                }
                let entry = directory.path().join(script);
                #[cfg(windows)]
                let entry = crate::paths::simplify_verbatim(entry);
                let (program, prefix) = self.node.split_first().expect("node argv has a program");
                let argv: Vec<&OsStr> = prefix
                    .iter()
                    .map(OsString::as_os_str)
                    .chain([entry.as_os_str()])
                    .chain(args.iter().copied())
                    .collect();
                let program = Path::new(program);
                let result = match mode {
                    ToolMode::Stop(payload) => run_stop(env, program, &argv, cwd, timeout, payload),
                    _ => proc::run_args_in(env, program, &argv, timeout, LIMIT, Some(cwd), None),
                };
                let (code, stdout, stderr) = match result {
                    Ok(result) => (
                        result.status.code(),
                        decode(&result.stdout),
                        decode(&result.stderr),
                    ),
                    Err(proc::ProcError::Spawn(error)) => {
                        return Err(ToolError::new(
                            "OAH_NODE_MISSING",
                            format!("cannot start {}: {error}; {NODE_HINT}", program.display()),
                        ));
                    }
                    Err(error) => (None, String::new(), error.to_string()),
                };
                let verdict = match mode {
                    ToolMode::Check => parse_verdict(code, &stdout, false),
                    ToolMode::Lint => parse_verdict(code, &stdout, true),
                    ToolMode::Stop(_) if code == Some(0) => ToolVerdict::Met,
                    ToolMode::Stop(_) => ToolVerdict::Error,
                };
                Ok(ToolResult {
                    code,
                    stdout,
                    stderr,
                    verdict,
                })
            },
        )
        .map_err(|error| snapshot_error(&error))?
    }
}

#[derive(Clone, Copy)]
enum ToolMode<'a> {
    Check,
    Lint,
    Stop(&'a [u8]),
}

fn run_stop(
    env: &Env,
    program: &Path,
    args: &[&OsStr],
    cwd: &Path,
    deadline: Duration,
    payload: &[u8],
) -> Result<proc::Output, proc::ProcError> {
    let vars: Vec<_> = env
        .vars()
        .map(|(name, value)| (name.to_os_string(), value.to_os_string()))
        .collect();
    run_tree_input(
        &TreeRun {
            program,
            args,
            env: &vars,
            cwd,
            deadline,
            stdout_limit: LIMIT,
            stderr_limit: LIMIT,
            grace: Duration::ZERO,
        },
        &CancelToken::new(),
        payload,
    )
    .map_err(|error| match error {
        TreeError::Spawn(error) => proc::ProcError::Spawn(error),
        TreeError::Wait(error) => proc::ProcError::Wait(error),
        TreeError::Timeout | TreeError::Cancelled => proc::ProcError::Timeout,
        TreeError::TooLarge => proc::ProcError::TooLarge,
        TreeError::NotAbsolute => proc::ProcError::NotAbsolute,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolVerdict {
    Met,
    Unmet,
    Handoff,
    Error,
}

#[derive(Debug)]
pub struct ToolResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub verdict: ToolVerdict,
}

impl ToolResult {
    pub fn exit_label(&self) -> String {
        self.code
            .map_or_else(|| "None".to_owned(), |code| code.to_string())
    }
}

fn parse_verdict(code: Option<i32>, stdout: &str, lint: bool) -> ToolVerdict {
    let has = |prefix: &str| stdout.lines().any(|line| line.starts_with(prefix));
    match (lint, code) {
        (true, Some(0)) if has("LINT OK") => ToolVerdict::Met,
        (true, Some(1)) if has("LINT FINDINGS") => ToolVerdict::Unmet,
        (false, Some(0)) if has("ALL MET (") && !has("UNMET: ") && !has("HANDOFF REQUIRED: ") => {
            ToolVerdict::Met
        }
        (false, Some(1)) if has("UNMET: ") => ToolVerdict::Unmet,
        (false, Some(1)) if has("HANDOFF REQUIRED: ") => ToolVerdict::Handoff,
        _ => ToolVerdict::Error,
    }
}

fn decode(bytes: &[u8]) -> String {
    crate::intent::normalize_newlines(&String::from_utf8_lossy(bytes)).into_owned()
}

fn install_hint(folder: &Path) -> String {
    format!(
        "git clone https://github.com/Leonxlnx/unlazy.git \"{0}\", then git -C \"{0}\" checkout --detach {PINNED_COMMIT}",
        folder.display()
    )
}

fn pinned_scripts(env: &Env, folder: &Path) -> Result<Vec<(&'static str, Vec<u8>)>, ToolError> {
    pinned_scripts_with(env, folder, |relative| read_script(&folder.join(relative)))
}

pub(crate) fn pinned_scripts_with(
    env: &Env,
    folder: &Path,
    mut read: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Result<Vec<(&'static str, Vec<u8>)>, ToolError> {
    let mut problems = Vec::new();
    let mut scripts = Vec::new();
    for (relative, digest) in PIN {
        match read(relative) {
            Some(bytes) if pin_digest(&bytes) == digest => scripts.push((relative, bytes)),
            Some(_) => problems.push(format!("{relative} differs from the pinned copy")),
            None => problems.push(format!("{relative} is missing")),
        }
    }
    match git_worktree_root(env, folder) {
        Ok(Some(root)) if root == folder => {
            let git = find_git(env).ok();
            let args = [
                OsStr::new("-C"),
                folder.as_os_str(),
                OsStr::new("rev-parse"),
                OsStr::new("--verify"),
                OsStr::new("--quiet"),
                OsStr::new("HEAD"),
            ];
            let head = git
                .and_then(|git| {
                    proc::run_args(env, &git, &args, Duration::from_secs(10), 4096).ok()
                })
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
            if head.as_deref() != Some(PINNED_COMMIT) {
                let head = head.as_deref().unwrap_or("none");
                problems.push(format!(
                    "it is at commit {}, not the pinned {}",
                    &head[..head.floor_char_boundary(head.len().min(12))],
                    &PINNED_COMMIT[..12]
                ));
            }
        }
        Ok(_) => problems.push(
            "it is not a git checkout of its own, so its commit cannot be confirmed".to_owned(),
        ),
        Err(_) => problems.push("git could not confirm its commit".to_owned()),
    }
    if problems.is_empty() {
        Ok(scripts)
    } else {
        Err(ToolError::new(
            "OAH_UNLAZY_UNPINNED",
            format!(
                "{} is not the unlazy oah is pinned to ({}). Move that folder aside, then install the pinned copy: {}",
                folder.display(),
                problems.join("; "),
                install_hint(folder)
            ),
        ))
    }
}

fn read_script(path: &Path) -> Option<Vec<u8>> {
    let (file, _) = open_regular(path).ok()?;
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= LIMIT).then_some(bytes)
}

fn pin_digest(bytes: &[u8]) -> String {
    let mut normalized = Vec::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        if let Some(content) = line.strip_suffix(b"\r\n") {
            normalized.extend_from_slice(content);
            normalized.push(b'\n');
        } else {
            normalized.extend_from_slice(line);
        }
    }
    Fingerprint::of(&normalized).to_hex()
}

fn node(env: &Env) -> Result<Option<Vec<OsString>>, ToolError> {
    let invalid = |detail| ToolError::new("OAH_NODE_INVALID", detail);
    let mut prefix = Vec::new();
    let name = if let Some(override_) = env.non_empty("OAH_NODE") {
        let mut argv: Vec<String> = serde_json::from_str(&override_.to_string_lossy())
            .ok().filter(|argv: &Vec<String>| !argv.is_empty() && argv.iter().all(|arg| !arg.is_empty() && !arg.contains('\0')))
            .ok_or_else(|| invalid(r#"OAH_NODE must be a JSON list such as ["C:\\Program Files\\nodejs\\node.exe"]"#))?;
        prefix.extend(argv.drain(1..).map(OsString::from));
        argv.remove(0)
    } else {
        "node".to_owned()
    };
    let rule = Rule::host();
    let path = Path::new(&name);
    let explicit = path.is_absolute() || name.contains('/') || cfg!(windows) && name.contains('\\');
    let resolution = if explicit {
        let path = env.cwd().join(path);
        let resolution = path
            .parent()
            .zip(path.file_name().and_then(OsStr::to_str))
            .map_or(Resolution::Missing, |(parent, file)| {
                resolve::resolve_in(env, parent, file, rule)
            });
        if resolution == Resolution::Missing && !cfg!(windows) {
            return Ok(Some(
                [path.into_os_string()].into_iter().chain(prefix).collect(),
            ));
        }
        resolution
    } else {
        resolve::resolve(env, &name, rule)
    };
    match resolution {
        Resolution::Found(resolved) => Ok(Some(resolved.argv.into_iter().chain(prefix).collect())),
        Resolution::UnsupportedShim { reason, .. } => {
            Err(ToolError::new("OAH_NODE_INVALID", reason))
        }
        Resolution::Missing if env.non_empty("OAH_NODE").is_some() => Err(ToolError::new(
            "OAH_NODE_MISSING",
            format!("cannot start {name}: executable was not found; {NODE_HINT}"),
        )),
        Resolution::Missing => Ok(None),
    }
}
