use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::Error;
use crate::app::Ctx;
use crate::config::{ProjectTools, WikiIndexDevice};
use crate::dto::{WikiIndexModel, WikiIndexResult, WikiIndexState};
use crate::fsx::scratch;
use crate::paths::{self, Env, ProjectKind};
use crate::proc::tree::{TreeError, TreeRun, run_tree};
use crate::workflow::WorkflowError;

use super::runner::{RunnerError, path_outside};
use super::wiki_active_generation::select_records;
use super::wiki_index_status::{
    DEFAULT_MODEL, GIT, LEGACY_MODEL, NOT_A_REPO, Problem, STATE, gbrain_on_path, result,
    unavailable, valid_argument,
};
use super::wiki_ollama_http::{Ollama, Timeouts};
use super::wiki_source_snapshot::git_env;
use super::wiki_state;

const NOT_CONFIGURED: Problem = (
    "OAH_WIKI_INDEX_TOOL_NOT_CONFIGURED",
    "Choose a gbrain executable in Local Tools Setup or put it on your device's PATH.",
);
pub(super) const MISSING: Problem = (
    "OAH_WIKI_INDEX_TOOL_MISSING",
    "The gbrain executable was not found. Check your device's PATH.",
);
pub(super) const REJECTED: Problem = (
    "OAH_WIKI_INDEX_TOOL_REJECTED",
    "Use a gbrain executable installed outside this project.",
);
pub(super) const FAILED: Problem = (
    "OAH_WIKI_INDEX_TOOL_FAILED",
    "gbrain could not complete this action. Check your device's installation.",
);
const GENERIC: &str = "The local wiki index could not complete this action.";

pub(crate) fn run(
    ctx: &Ctx<'_>,
    project_id: &str,
    root: &Path,
    settings: &ProjectTools,
    device: &WikiIndexDevice,
    check: &impl Fn() -> Result<(), Error>,
) -> Result<WikiIndexResult, Error> {
    let open = ctx.session.project().ok_or(WorkflowError::ProjectChanged)?;
    check()?;
    let ProjectKind::Git { common_dir } = open.project.kind else {
        return Ok(unavailable(NOT_A_REPO));
    };
    let inside_repo = |path: &Path| inside(path, root) || inside(path, &common_dir);
    let env = external_path(ctx.env, root, &common_dir);
    let Some(git) = trusted_git(&env, &inside_repo) else {
        return Ok(unavailable(GIT));
    };
    if !verify_repo(ctx, &env, root, &common_dir, &git)? {
        return Ok(unavailable(GIT));
    }
    let program = match program(&env, device) {
        Ok(program) => program,
        Err(problem) => return Ok(unavailable(problem)),
    };
    let entry = (!device.bun_entry.is_empty()).then(|| Path::new(&device.bun_entry));
    let qualify = || qualify_command(&program, entry, &inside_repo);
    if let Err(problem) = qualify() {
        return Ok(unavailable(problem));
    }

    let model = &settings.managed.wiki_index.embedding_model.value;
    let model = if model.is_empty() {
        default_model(ctx, project_id)
    } else {
        model
    };
    check()?;
    let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, device.ollama_port));
    let checked = match Ollama::new(endpoint)
        .and_then(|ollama| ollama.checked_model(model, None, Timeouts::default()))
    {
        Ok(checked) => checked,
        Err(error) => return Ok(unavailable(ollama_problem(error.code()))),
    };
    check()?;
    if !verify_repo(ctx, &env, root, &common_dir, &git)? {
        return Ok(unavailable(GIT));
    }
    let (executable, entry) = match qualify() {
        Ok(command) => command,
        Err(problem) => return Ok(unavailable(problem)),
    };
    check()?;
    let state = paths::user_state_dir(ctx.env)?.join("wiki-index");
    let Some(scratch) =
        scratch::create_scoped(ctx.env, |base| !inside_repo(base) && !inside(base, &state))
    else {
        return Ok(unavailable(STATE));
    };
    let dir = scratch.environment_path();
    let base_url = format!("http://{endpoint}/v1");
    let home = dir.join("home");
    if fs::create_dir(&home).is_err() {
        return Ok(unavailable(STATE));
    }
    let Some(vars) = tool_env(
        ctx.env,
        dir,
        &home,
        [&program, &executable, &git],
        &base_url,
        &inside_repo,
    ) else {
        return Ok(unavailable(STATE));
    };
    let mut args = Vec::with_capacity(3);
    if let Some(entry) = &entry {
        args.extend([OsStr::new("run"), entry.as_os_str()]);
    }
    args.push(OsStr::new("--version"));
    check()?;
    let output = run_tree(
        &TreeRun {
            program: &executable,
            args: &args,
            env: &vars,
            cwd: &dir.join("work"),
            deadline: Duration::from_secs(30),
            stdout_limit: 64 << 10,
            stderr_limit: 64 << 10,
            grace: Duration::ZERO,
        },
        ctx.cancel,
    );
    match output {
        Ok(output) if output.status.success() => {}
        Err(TreeError::Cancelled) => return Err(cancelled()),
        Err(TreeError::Spawn(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(unavailable(MISSING));
        }
        _ => return Ok(unavailable(FAILED)),
    }
    let mut reply = result(true, WikiIndexState::Ready);
    reply.model = Some(WikiIndexModel {
        name: checked.model.name.to_owned(),
        dimensions: Some(u32::try_from(checked.dimensions).expect("bounded Ollama response")),
    });
    Ok(reply)
}

fn cancelled() -> Error {
    RunnerError::Cancelled {
        may_have_changed: false,
    }
    .into()
}

pub(super) fn external_path(env: &Env, root: &Path, common_dir: &Path) -> Env {
    let mut env = env.clone();
    match env
        .var("PATH")
        .and_then(|path| path_outside(path, root))
        .and_then(|path| path_outside(&path, common_dir))
    {
        Some(path) => env.set("PATH", path),
        None => env.remove("PATH"),
    }
    env
}

pub(super) fn trusted_git(env: &Env, forbidden: &impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let git = paths::find_git(env).ok()?;
    if !local_absolute(&git) || forbidden(&git) {
        return None;
    }
    let git = fs::canonicalize(git).ok()?;
    (local_absolute(&git) && executable_name(&git) && !forbidden(&git)).then_some(git)
}

pub(super) fn program(env: &Env, device: &WikiIndexDevice) -> Result<PathBuf, Problem> {
    if device.gbrain.is_empty() {
        gbrain_on_path(env).ok_or(NOT_CONFIGURED)
    } else {
        Ok(PathBuf::from(&device.gbrain))
    }
}

fn verify_repo(
    ctx: &Ctx<'_>,
    env: &Env,
    root: &Path,
    common: &Path,
    git: &Path,
) -> Result<bool, Error> {
    let args = [
        "--no-pager",
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
    ]
    .map(OsStr::new);
    let output = run_tree(
        &TreeRun {
            program: git,
            args: &args,
            env: &git_env(env),
            cwd: root,
            deadline: Duration::from_secs(10),
            stdout_limit: 16 << 10,
            stderr_limit: 16 << 10,
            grace: Duration::ZERO,
        },
        ctx.cancel,
    );
    let output = match output {
        Ok(output) if output.status.success() => output,
        Err(TreeError::Cancelled) => return Err(cancelled()),
        _ => return Ok(false),
    };
    let bytes = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    let mut lines = bytes.split(|&b| b == b'\n');
    let agrees = |line: Option<&[u8]>, selected: &Path| {
        line.and_then(|line| paths::native_git_path(line.strip_suffix(b"\r").unwrap_or(line)).ok())
            .filter(|path| path.is_absolute())
            .and_then(|path| paths::canonical_folder(&path).ok())
            .zip(paths::canonical_folder(selected).ok())
            .is_some_and(|(actual, selected)| actual == selected)
    };
    Ok(agrees(lines.next(), root) && agrees(lines.next(), common) && lines.next().is_none())
}

fn default_model(ctx: &Ctx<'_>, project_id: &str) -> &'static str {
    let legacy = wiki_state::read_for_status(ctx.session, project_id).is_ok_and(|saved| {
        saved.status_records().is_ok_and(|(current, _)| {
            select_records(current.as_ref(), None, |_| saved.generation.is_some())
                .active
                .is_some_and(|active| active["model"]["resolved"].as_str() == Some(LEGACY_MODEL))
        })
    });
    if legacy { LEGACY_MODEL } else { DEFAULT_MODEL }
}

pub(super) fn qualify_command(
    program: &Path,
    entry: Option<&Path>,
    inside_repo: &impl Fn(&Path) -> bool,
) -> Result<(PathBuf, Option<PathBuf>), Problem> {
    if ![Some(program), entry]
        .into_iter()
        .flatten()
        .all(|path| path.to_str().is_some_and(valid_argument))
    {
        return Err(("OAH_WIKI_INDEX_USAGE", GENERIC));
    }
    let resolve = |path: &Path| {
        if !local_absolute(path) || inside_repo(path) {
            return Err(REJECTED);
        }
        let real = fs::canonicalize(path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                MISSING
            } else {
                REJECTED
            }
        })?;
        if !local_absolute(&real) || inside_repo(&real) {
            return Err(REJECTED);
        }
        #[cfg(windows)]
        let real = paths::simplify_verbatim(real);
        Ok(real)
    };
    if !executable_name(program) {
        return Err(REJECTED);
    }
    let program = resolve(program)?;
    if !executable_name(&program) || !runnable(&program) {
        return Err(REJECTED);
    }
    let entry = entry
        .map(|entry| {
            let real = resolve(entry)?;
            if !real.is_file() {
                return Err(REJECTED);
            }
            Ok(real)
        })
        .transpose()?;
    Ok((program, entry))
}

fn local_absolute(path: &Path) -> bool {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && !path.components().any(|part| {
                matches!(part, Component::Normal(name)
                if name.as_encoded_bytes().contains(&b':'))
            })
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
}

pub(super) fn inside(path: &Path, folder: &Path) -> bool {
    if path.starts_with(folder) {
        return true;
    }
    let Ok(folder) = fs::canonicalize(folder) else {
        return false;
    };
    path.ancestors().any(|parent| {
        fs::canonicalize(parent).is_ok_and(|resolved| {
            if resolved.starts_with(&folder) {
                return true;
            }
            #[cfg(target_os = "macos")]
            {
                use std::os::unix::fs::MetadataExt;
                fs::metadata(resolved)
                    .ok()
                    .zip(fs::metadata(&folder).ok())
                    .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino())
            }
            #[cfg(windows)]
            {
                false
            }
        })
    })
}

fn executable_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    let name = name.to_lowercase();
    let extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
    let stem = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".com"))
        .unwrap_or(&name);
    if matches!(
        stem,
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "ksh"
            | "fish"
            | "csh"
            | "tcsh"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "env"
            | "wscript"
            | "cscript"
    ) {
        return false;
    }
    let extension = extension.to_ascii_lowercase();
    if cfg!(windows) {
        matches!(extension.as_str(), "exe" | "com")
    } else {
        !matches!(
            extension.as_str(),
            "cmd" | "bat" | "ps1" | "sh" | "bash" | "zsh" | "vbs" | "wsf"
        )
    }
}

fn runnable(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        path.is_file() && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    }
    #[cfg(windows)]
    {
        path.is_file()
    }
}

pub(super) fn tool_env(
    env: &Env,
    dir: &Path,
    home: &Path,
    tools: [&Path; 3],
    base_url: &str,
    inside_repo: &impl Fn(&Path) -> bool,
) -> Option<Vec<(OsString, OsString)>> {
    let tmp = dir.join("tmp");
    for child in [&tmp, &dir.join("work")] {
        fs::create_dir(child).ok()?;
    }
    child_env(
        env,
        ToolDirectories {
            work_parent: dir,
            home,
            tmp: &tmp,
            git_config: None,
        },
        tools,
        base_url,
        inside_repo,
    )
}

pub(super) struct ToolDirectories<'a> {
    pub(super) work_parent: &'a Path,
    pub(super) home: &'a Path,
    pub(super) tmp: &'a Path,
    pub(super) git_config: Option<&'a Path>,
}

pub(super) fn child_env(
    env: &Env,
    directories: ToolDirectories<'_>,
    tools: [&Path; 3],
    base_url: &str,
    inside_repo: &impl Fn(&Path) -> bool,
) -> Option<Vec<(OsString, OsString)>> {
    let ToolDirectories {
        work_parent,
        home,
        tmp,
        git_config,
    } = directories;
    let mut search: Vec<_> = tools
        .into_iter()
        .filter_map(Path::parent)
        .map(Path::to_owned)
        .collect();
    search.dedup();
    let mut vars = Vec::new();
    #[cfg(windows)]
    {
        for key in [
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "WINDIR",
            "PATHEXT",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "OS",
        ] {
            if let Some(value) = env.var(key) {
                vars.push((key.into(), value.to_owned()));
            }
        }
        if let Some(system) = env.var("SYSTEMROOT").or_else(|| env.var("WINDIR")) {
            let system = Path::new(system);
            search.extend([system.join("System32"), system.to_owned()]);
        }
        vars.extend([
            ("USERPROFILE".into(), home.as_os_str().to_owned()),
            (
                "APPDATA".into(),
                home.join("AppData/Roaming").into_os_string(),
            ),
            (
                "LOCALAPPDATA".into(),
                home.join("AppData/Local").into_os_string(),
            ),
        ]);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = env;
        search.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
    }
    search.retain(|path| local_absolute(path) && !inside_repo(path));
    let path = std::env::join_paths(search).ok()?;
    let separator = if cfg!(windows) { b';' } else { b':' };
    let home_parent = home.parent()?;
    if [work_parent, home_parent]
        .iter()
        .any(|path| path.as_os_str().as_encoded_bytes().contains(&separator))
    {
        return None;
    }
    let ceiling = std::env::join_paths(
        [work_parent]
            .into_iter()
            .chain((home_parent != work_parent).then_some(home_parent)),
    )
    .ok()?;
    let null = if cfg!(windows) { "nul" } else { "/dev/null" };
    vars.extend([
        ("PATH".into(), path),
        ("GIT_CEILING_DIRECTORIES".into(), ceiling),
        (
            "GIT_CONFIG_GLOBAL".into(),
            git_config
                .unwrap_or_else(|| Path::new(null))
                .as_os_str()
                .to_owned(),
        ),
        ("HOME".into(), home.as_os_str().to_owned()),
        ("GBRAIN_HOME".into(), home.as_os_str().to_owned()),
        (
            "XDG_CONFIG_HOME".into(),
            home.join(".config").into_os_string(),
        ),
        (
            "XDG_CACHE_HOME".into(),
            home.join(".cache").into_os_string(),
        ),
        (
            "XDG_DATA_HOME".into(),
            home.join(".local/share").into_os_string(),
        ),
        (
            "XDG_STATE_HOME".into(),
            home.join(".local/state").into_os_string(),
        ),
    ]);
    vars.extend(["TEMP", "TMP", "TMPDIR"].map(|key| (key.into(), tmp.as_os_str().to_owned())));
    vars.extend(
        [
            ("LC_ALL", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_SYSTEM", null),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GBRAIN_SELF_UPGRADE_MODE", "off"),
            ("GBRAIN_SKIP_STARTUP_HOOKS", "1"),
            ("GBRAIN_NO_AUTOPILOT_INSTALL", "1"),
            ("GBRAIN_TELEMETRY", "off"),
            ("DO_NOT_TRACK", "1"),
            ("NO_COLOR", "1"),
            ("OLLAMA_BASE_URL", base_url),
            ("NO_PROXY", "127.0.0.1,::1,localhost"),
        ]
        .map(|(key, value)| (key.into(), value.into())),
    );
    #[cfg(target_os = "macos")]
    vars.push(("no_proxy".into(), "127.0.0.1,::1,localhost".into()));
    Some(vars)
}

pub(super) fn ollama_problem(code: &'static str) -> Problem {
    let message = match code {
        "OAH_WIKI_INDEX_OLLAMA_DOWN" => {
            "Start Ollama on the port in Local Tools Setup and try again."
        }
        "OAH_WIKI_INDEX_MODEL_MISSING" => {
            "Choose an embedding model available in your local Ollama server."
        }
        "OAH_WIKI_INDEX_MODEL_UNUSABLE" => {
            "Choose a local embedding model that can produce vectors in Ollama."
        }
        _ => GENERIC,
    };
    (code, message)
}
