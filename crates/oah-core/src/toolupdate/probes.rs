use super::verdict::{self, Evidence, EvidenceState};
use crate::intent::python_space;
use crate::paths::Env;
use crate::proc::{
    resolve::{self, Resolution, Resolved, Rule},
    tree::{TreeError, TreeRun, run_tree_with_timeout_output},
};
use crate::review::json::sha256_hex;
use crate::tasks::CancelToken;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;
use toml_edit::DocumentMut;

const OUTPUT_LIMIT: usize = 8 * 1024 * 1024;
const REPLACEMENT: char = '\u{fffd}';

static VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d+\.\d+\.\d+[0-9A-Za-z.+-]*").unwrap());
static HELP_NEWLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r\n?|\n").unwrap());
static CLAUDE_CURRENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^Claude(?: Code)? is up to date\b").unwrap());
static CODEX_NPM_CURRENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^up to date, audited\b").unwrap());
static MARKETPLACES_CURRENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^All marketplaces are (?:already )?up to date[.!]?$").unwrap()
});

#[derive(Clone, Copy, Debug)]
pub enum Tool {
    Claude,
    Codex,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    pub(super) fn said_current(self, text: &str) -> bool {
        match self {
            Self::Claude => CLAUDE_CURRENT.is_match(text),
            Self::Codex => {
                text.contains("the latest version is already installed")
                    || CODEX_NPM_CURRENT.is_match(text)
            }
        }
    }
}

pub struct Cli<'a> {
    tool: Tool,
    env: &'a Env,
    cwd: &'a Path,
    timeout: Duration,
    base: Option<Resolved>,
    resolution: Evidence,
    help: HashMap<Vec<String>, Ran>,
}

impl<'a> Cli<'a> {
    pub fn resolve(tool: Tool, env: &'a Env, cwd: &'a Path, timeout: Duration) -> Self {
        let name = tool.name();
        let label = tool.label();
        let path = env.var("PATH").unwrap_or_default();
        let rule = Rule::host();
        let found = if rule == Rule::Unix && !path.is_empty() {
            // Resolve relative PATH entries against the invocation folder before spawning elsewhere.
            std::env::split_paths(path)
                .map(|dir| resolve::resolve_in(env, &env.cwd().join(dir), name, rule))
                .find(|resolution| *resolution != Resolution::Missing)
                .unwrap_or(Resolution::Missing)
        } else {
            resolve::resolve(env, name, rule)
        };
        let (base, resolution) = match found {
            Resolution::Found(base) => (Some(base), Evidence::confirmed(name)),
            Resolution::UnsupportedShim { .. } => (
                None,
                Evidence::unknown(
                    format!(
                        "{label} is installed as a batch file oah does not run; install its native executable (oah doctor shows how), then run oah update"
                    ),
                    false,
                ),
            ),
            Resolution::Missing => {
                let evidence = match path_contains_unrunnable(env, cwd, name) {
                    Ok(true) => Evidence::unknown(format!("{name} found but cannot be run"), false),
                    Err(_) => Evidence::unknown("PATH folder could not be read", false),
                    Ok(false) => Evidence::absent(format!(
                        "{label} is not installed; install it (oah doctor prints the command), then run oah update"
                    )),
                };
                (None, evidence)
            }
        };
        Self {
            tool,
            env,
            cwd,
            timeout,
            base,
            resolution,
            help: HashMap::new(),
        }
    }

    pub fn resolution(&self) -> &Evidence {
        &self.resolution
    }

    pub fn version(&self) -> Evidence {
        if self.base.is_none() {
            return self.resolution.clone();
        }
        let ran = self.run(&["--version"]);
        read_problem(&ran, "version check").unwrap_or_else(|| {
            VERSION.find(&ran.stdout).map_or_else(
                || Evidence::unknown("version could not be read", false),
                |version| Evidence::confirmed(version.as_str()),
            )
        })
    }

    pub fn lists(&mut self, parent: &[&str], command: &str) -> Evidence {
        self.probe_help(parent, |text| listed_commands(text).contains(command))
    }

    pub fn has_flag(&mut self, path: &[&str], flag: &str) -> Evidence {
        self.probe_help(path, |text| lists_flag(text, flag))
    }

    fn probe_help(&mut self, path: &[&str], matches: impl FnOnce(&str) -> bool) -> Evidence {
        if self.base.is_none() {
            return self.resolution.clone();
        }
        let mut args = path.to_vec();
        args.push("--help");
        let key = path.iter().map(|word| (*word).into()).collect::<Vec<_>>();
        if !self.help.contains_key(&key) {
            let ran = self.run(&args);
            self.help.insert(key.clone(), ran);
        }
        let ran = &self.help[&key];
        if let Some(problem) = read_problem(ran, "help") {
            let command = [self.tool.name()]
                .into_iter()
                .chain(args)
                .collect::<Vec<_>>()
                .join(" ");
            return Evidence::unknown(
                format!(
                    "{}; run {command} yourself to check support, then run oah update",
                    problem.reason
                ),
                problem.timed_out,
            );
        }
        if matches(&ran.stdout) {
            Evidence::confirmed("true")
        } else {
            Evidence::absent("")
        }
    }

    pub(super) fn run(&self, args: &[&str]) -> Ran {
        let base = self.base.as_ref().expect("checked CLI resolution");
        let (program, fixed) = base.argv.split_first().expect("resolved argv");
        let program = Path::new(program);
        #[cfg(unix)]
        if let Err(error) = resolve::check_executable_format(program) {
            return Ran {
                problem: Some(io_name(error.kind())),
                ..Ran::default()
            };
        }
        let args = fixed
            .iter()
            .map(|arg| arg.as_os_str())
            .chain(args.iter().map(OsStr::new))
            .collect::<Vec<_>>();
        let env = self
            .env
            .vars()
            .map(|(key, value)| (key.into(), value.into()))
            .collect::<Vec<_>>();
        let run = TreeRun {
            program,
            args: &args,
            env: &env,
            cwd: self.cwd,
            deadline: self.timeout,
            stdout_limit: OUTPUT_LIMIT,
            stderr_limit: OUTPUT_LIMIT,
            grace: Duration::ZERO,
        };
        let mut partial = [Vec::new(), Vec::new()];
        match run_tree_with_timeout_output(&run, &CancelToken::new(), &mut partial) {
            Ok(output) => {
                #[cfg(unix)]
                use std::os::unix::process::ExitStatusExt;
                let status = output.status.code();
                #[cfg(unix)]
                let status = status.or_else(|| output.status.signal().map(|signal| -signal));
                Ran {
                    status,
                    stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                    ..Ran::default()
                }
            }
            Err(TreeError::Timeout) => Ran {
                timed_out: true,
                stdout: String::from_utf8_lossy(&partial[0]).into_owned(),
                stderr: String::from_utf8_lossy(&partial[1]).into_owned(),
                ..Ran::default()
            },
            Err(error) => Ran {
                problem: Some(match error {
                    TreeError::Spawn(error) | TreeError::Wait(error) => io_name(error.kind()),
                    TreeError::TooLarge => "output limit exceeded",
                    _ => "OSError",
                }),
                ..Ran::default()
            },
        }
    }
}

fn path_contains_unrunnable(env: &Env, cwd: &Path, name: &str) -> io::Result<bool> {
    let path = env.var("PATH").unwrap_or_default();
    let path_text = path.to_string_lossy();
    let extensions = env
        .var("PATHEXT")
        .unwrap_or(OsStr::new(".COM;.EXE;.BAT;.CMD"))
        .to_string_lossy();
    let windows_names = extensions
        .split(';')
        .filter(|ext| ext.starts_with('.') && !ext.contains(['/', '\\']))
        .map(|ext| format!("{name}{ext}").to_lowercase())
        .collect::<Vec<_>>();
    let directories: Vec<PathBuf> = if cfg!(windows) {
        path_text
            .split(';')
            .map(|dir| {
                PathBuf::from(
                    dir.strip_prefix('"')
                        .and_then(|dir| dir.strip_suffix('"'))
                        .unwrap_or(dir),
                )
            })
            .collect()
    } else {
        std::env::split_paths(path).collect()
    };
    for directory in directories {
        for entry in fs::read_dir(cwd.join(directory))? {
            let entry = entry?;
            let filename = entry.file_name();
            let matches = if cfg!(windows) {
                windows_names.contains(&filename.to_string_lossy().to_lowercase())
            } else {
                filename == name
            };
            if matches && fs::metadata(entry.path())?.is_file() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn io_name(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::NotADirectory => "NotADirectoryError",
        io::ErrorKind::IsADirectory => "IsADirectoryError",
        _ => "OSError",
    }
}

#[derive(Default)]
pub(super) struct Ran {
    status: Option<i32>,
    pub stdout: String,
    stderr: String,
    timed_out: bool,
    problem: Option<&'static str>,
}

impl Ran {
    pub fn clean(&self) -> bool {
        !self.stdout.contains(REPLACEMENT) && !self.stderr.contains(REPLACEMENT)
    }

    fn ok(&self) -> bool {
        self.status == Some(0) && !self.timed_out && self.clean()
    }

    pub fn text(&self) -> String {
        if self.clean() {
            format!("{}\n{}", self.stdout, self.stderr)
        } else {
            String::new()
        }
    }
}

pub fn listed_commands(text: &str) -> HashSet<&str> {
    let mut names = HashSet::new();
    let mut inside = false;
    let mut indent = None;
    for line in HELP_NEWLINE.split(text) {
        let trim = line.trim_matches(python_space);
        if !line.starts_with(' ') && !trim.is_empty() {
            inside = matches!(trim, "Commands:" | "Subcommands:");
            indent = None;
        } else if inside && !trim.is_empty() {
            let width = line.len() - line.trim_start_matches(' ').len();
            if width == *indent.get_or_insert(width) {
                let word = trim.split(python_space).next().unwrap_or_default();
                names.extend(word.split('|').filter(|name| !name.is_empty()));
            }
        } else if inside && !names.is_empty() {
            inside = false;
        }
    }
    names
}

pub fn lists_flag(text: &str, flag: &str) -> bool {
    let pattern = format!(r"(?m)^ {{2,6}}(?:-[A-Za-z], )?{}\b", regex::escape(flag));
    Regex::new(&pattern).is_ok_and(|regex| regex.is_match(text))
}

pub(super) fn read_problem(ran: &Ran, what: &str) -> Option<Evidence> {
    if ran.timed_out {
        Some(Evidence::unknown(format!("{what} timed out"), true))
    } else if !ran.clean() {
        Some(Evidence::unknown(
            format!("{what} was not clean UTF-8"),
            false,
        ))
    } else if let Some(problem) = ran.problem {
        Some(Evidence::unknown(
            format!("{what} could not be read ({problem})"),
            false,
        ))
    } else if !ran.ok() {
        let status = ran
            .status
            .map_or("None".into(), |status| status.to_string());
        Some(Evidence::unknown(
            format!("{what} could not be read (exit {status})"),
            false,
        ))
    } else {
        None
    }
}

pub(super) const CHANGED: &str = "changed";

pub(super) fn update_evidence(
    ran: &Ran,
    before: &Evidence,
    after: &Evidence,
    said_current: bool,
    confirmation: bool,
) -> Evidence {
    if ran.timed_out || !ran.clean() || ran.problem.is_some() {
        return read_problem(ran, "update").expect("failed capture");
    }
    if before.state == EvidenceState::Confirmed
        && after.state == EvidenceState::Confirmed
        && before.value != after.value
    {
        return Evidence::confirmed(CHANGED);
    }
    if confirmation {
        return Evidence::confirmed(verdict::CONFIRMATION);
    }
    if ran.ok() && said_current {
        return Evidence::confirmed(verdict::UP_TO_DATE);
    }
    read_problem(ran, "update")
        .unwrap_or_else(|| Evidence::unknown("the tool did not report an up-to-date result", false))
}

fn valid_part(part: &str, punctuation: &[u8]) -> bool {
    part.len() <= 100
        && part
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || punctuation.contains(&byte))
}

fn plugin_id(id: &str) -> Option<&str> {
    let (name, marketplace) = id.split_once('@')?;
    (valid_part(name, b"._-") && valid_part(marketplace, b"._-")).then_some(marketplace)
}

pub fn user_plugins(stdout: &str) -> Option<BTreeMap<String, Option<String>>> {
    let data: Value = serde_json::from_str(stdout).ok()?;
    let entries = data
        .as_array()
        .or_else(|| data.get("installed")?.as_array())?;
    let mut found = BTreeMap::new();
    for entry in entries {
        match entry.get("scope").and_then(Value::as_str)? {
            "project" | "local" | "managed" => continue,
            "user" => {}
            _ => return None,
        }
        let id = entry.get("id")?.as_str()?;
        let marketplace = plugin_id(id)?;
        if matches!(marketplace, "inline" | "skills-dir" | "synced" | "builtin") {
            continue;
        }
        let version = entry
            .get("version")
            .and_then(Value::as_str)
            .filter(|version| *version != "unknown" && valid_part(version, b"._+-"));
        if found
            .insert(id.into(), version.map(str::to_owned))
            .is_some()
        {
            return None;
        }
    }
    Some(found)
}

pub(super) fn plugin_result(stdout: &str) -> Option<Value> {
    stdout
        .rsplit([
            '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .map(|line| line.trim_matches(python_space))
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|data| data.get("command").and_then(Value::as_str) == Some("update"))
}

pub(super) fn plugin_said_current(result: &Value) -> bool {
    let refresh_failed = match &result["refreshFailed"] {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    };
    result["outcome"] == "ok" && result["updateOutcome"] == "up_to_date" && !refresh_failed
}

pub(super) fn plugin_needs_confirmation(result: &Value, text: &str) -> bool {
    (result["outcome"] == "failed"
        && (!result["shownCommand"].is_null()
            || matches!(
                result["failureCode"].as_str(),
                Some(
                    "command_source_refused"
                        | "command_source_declined"
                        | "entry_helper_unconfirmed"
                        | "entry_helper_declined"
                )
            )))
        || text.contains("marketplace-declared command")
}

pub(super) fn marketplaces_said_current(text: &str) -> bool {
    MARKETPLACES_CURRENT.is_match(text)
}

pub(super) fn digest(text: &str) -> String {
    format!("sha256:{}", sha256_hex(text.as_bytes()))
}

pub fn claude_marketplace_version(env: &Env, home: &Path) -> Option<String> {
    let default = home.join(".claude");
    let config = env
        .non_empty("CLAUDE_CONFIG_DIR")
        .map_or(default.as_path(), Path::new);
    let text = fs::read_to_string(
        env.cwd()
            .join(config)
            .join("plugins/known_marketplaces.json"),
    )
    .ok()?;
    let data: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()?;
    let mut entries = data.as_object()?.iter().collect::<Vec<_>>();
    entries.sort_unstable_by_key(|(name, _)| *name);
    let mut revisions = Vec::with_capacity(entries.len());
    for (name, entry) in entries {
        let git = env
            .cwd()
            .join(entry.get("installLocation")?.as_str()?)
            .join(".git");
        let revision = marketplace_revision(&git)?;
        revisions.push(format!("{name}={revision}"));
    }
    Some(digest(&revisions.join("\n")))
}

fn marketplace_revision(git: &Path) -> Option<String> {
    let head = fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim_matches(python_space);
    let revision = if let Some(reference) = head.strip_prefix("ref: ") {
        let parts: Vec<_> = reference
            .split('/')
            .filter(|part| !matches!(*part, "" | "."))
            .collect();
        if reference.starts_with('/')
            || parts.first() != Some(&"refs")
            || parts.contains(&"..")
            || (cfg!(windows) && reference.contains(['\\', ':']))
        {
            return None;
        }
        let reference = parts.join("/");
        match fs::read_to_string(git.join(&reference)) {
            Ok(revision) => revision.trim_matches(python_space).into(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let packed = fs::read_to_string(git.join("packed-refs")).ok()?;
                packed.split(['\n', '\r']).find_map(|line| {
                    let mut words = line.split(python_space).filter(|part| !part.is_empty());
                    let revision = words.next()?;
                    (words.next() == Some(reference.as_str()) && words.next().is_none())
                        .then(|| revision.to_owned())
                })?
            }
            Err(_) => return None,
        }
    } else {
        head.into()
    };
    (matches!(revision.len(), 40 | 64)
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then_some(revision)
}

pub fn codex_home(env: &Env, home: &Path) -> PathBuf {
    env.non_empty("CODEX_HOME")
        .map_or_else(|| home.join(".codex"), |path| env.cwd().join(path))
}

/// Read installed [plugins."name@marketplace"] entries. Unknown still warrants a notice.
pub fn codex_plugins_installed(home: &Path) -> Option<bool> {
    let text = fs::read_to_string(home.join("config.toml")).ok()?;
    let config = text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .parse::<DocumentMut>()
        .ok()?;
    let Some(plugins) = config.get("plugins") else {
        return Some(false);
    };
    let plugins = plugins.as_table_like()?;
    plugins
        .iter()
        .all(|(id, entry)| entry.as_table_like().is_some() && plugin_id(id).is_some())
        .then(|| !plugins.is_empty())
}
