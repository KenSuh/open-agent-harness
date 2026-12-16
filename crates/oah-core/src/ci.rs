mod detect;
pub(crate) mod diff;
mod target;

pub(crate) use detect::detect_with;
pub use detect::{Detection, detect};
pub use diff::unified_diff;

use crate::{
    config::{SourceConfig, SourceTable, SourceValue, Value},
    intent::{python_repr, python_space},
    paths::{Env, PathsErrorKind, git_worktree_root},
};
use regex::Regex;
use std::sync::LazyLock;
use std::{
    fmt,
    path::{Path, PathBuf},
};

pub const WORKFLOW_PATH: &str = ".github/workflows/oah-ci.yml";
const TEMPLATE: &str = include_str!("../../../src/oah/templates/ci/oah-ci.yml");
const PLACEHOLDER: &str = include_str!("../../../src/oah/templates/ci/placeholder.yml");

#[derive(Debug)]
pub struct Error {
    pub exit: u8,
    message: String,
}

impl Error {
    pub fn new(exit: u8, message: impl Into<String>) -> Self {
        Self {
            exit,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.message)
    }
}

pub fn project_root(env: &Env) -> Result<PathBuf, Error> {
    let not_repo = || {
        Error::new(
            69,
            format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                env.cwd().display()
            ),
        )
    };
    match git_worktree_root(env, env.cwd()) {
        Ok(Some(root)) => Ok(root),
        Ok(None) => Err(not_repo()),
        Err(err) if err.kind() == PathsErrorKind::GitMissing => {
            Err(Error::new(69, "OAH_GIT_MISSING: git was not found on PATH"))
        }
        Err(_) => Err(not_repo()),
    }
}

const RUNNERS: [(&str, &str); 3] = [
    ("macos", "macos-latest"),
    ("windows", "windows-latest"),
    ("linux", "ubuntu-latest"),
];

pub fn parse_runners<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<&'static str>, Error> {
    let mut runners = Vec::new();
    for name in names {
        let value = name.trim_matches(python_space);
        let Some((_, runner)) = RUNNERS
            .iter()
            .find(|(os, _)| value.eq_ignore_ascii_case(os))
        else {
            return Err(Error::new(
                2,
                format!(
                    "OAH_CI_OS_INVALID: unknown OS {}; choose from macos, windows, linux, for example --os macos,windows",
                    python_repr(name)
                ),
            ));
        };
        if !runners.contains(runner) {
            runners.push(*runner);
        }
    }
    Ok(runners)
}

pub fn strip(text: &str) -> &str {
    text.trim_matches(python_space)
}

pub fn choice_index(answer: &str) -> Option<usize> {
    static DECIMAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A\p{Nd}\z").expect("Unicode decimal digit"));
    let number = answer.chars().try_fold(0usize, |number, ch| {
        let decimal = |ch: char| DECIMAL.is_match(ch.encode_utf8(&mut [0; 4]));
        if !decimal(ch) {
            return None;
        }
        let code = u32::from(ch);
        let run = (0..code)
            .rev()
            .take_while(|&point| char::from_u32(point).is_some_and(decimal))
            .count();
        number.checked_mul(10)?.checked_add(run % 10)
    })?;
    number.checked_sub(1)
}

pub fn check_command(value: &str) -> Result<&str, Error> {
    const HINT: &str = "give one command on one line, for example --test-command \"make test\"";
    static FORBIDDEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]").expect("Unicode categories"));
    let command = strip(value);
    let problem = if command.is_empty() {
        "the test command is empty"
    } else if FORBIDDEN.is_match(command) {
        "the test command contains a line break or control character"
    } else if command.contains("${{") {
        "the test command contains a GitHub expression (${{ ... }}), which could pull secrets into the workflow"
    } else {
        return Ok(command);
    };
    Err(Error::new(
        2,
        format!("OAH_CI_TEST_COMMAND_INVALID: {problem}; {HINT}"),
    ))
}

pub struct Settings {
    pub runners: Vec<&'static str>,
    pub command: Option<String>,
}

pub fn settings(root: &Path) -> Result<Settings, Error> {
    let config_error = |err: crate::config::ConfigError| Error::new(69, err.to_string());
    let config = SourceConfig::load(root).map_err(config_error)?;
    read_settings(&config)
}

pub(crate) fn section(config: &SourceConfig) -> Result<SourceTable, crate::config::ConfigError> {
    let mut defaults = SourceTable::new();
    defaults.insert("os", Value::Array(Vec::new()).into());
    defaults.insert("test_command", Value::String(String::new()).into());
    config.section("ci", &defaults)
}

fn read_settings(config: &SourceConfig) -> Result<Settings, Error> {
    let section = section(config).map_err(|err| Error::new(69, err.to_string()))?;
    let invalid = |key, message| {
        Error::new(
            69,
            format!(
                "OAH_CONFIG_INVALID: {}: ci.{key} is invalid ({message}); fix it or remove it to use the default",
                config.where_()
            ),
        )
    };
    let describe = |key, err: Error| {
        invalid(
            key,
            err.message
                .split_once(": ")
                .expect("CI validation has a code")
                .1
                .to_owned(),
        )
    };
    let names = match section.get("os") {
        Some(SourceValue::Value(value)) => value.value().as_array().expect("merged array"),
        _ => unreachable!("merged defaults provide os"),
    };
    let names = names
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| invalid("os", "every entry must be a string".to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let runners = parse_runners(names).map_err(|err| describe("os", err))?;
    let command = match section.get("test_command") {
        Some(SourceValue::Value(value)) => value.value().as_str().expect("merged string"),
        _ => unreachable!("merged defaults provide test_command"),
    };
    let command = if command.is_empty() {
        None
    } else {
        Some(
            check_command(command)
                .map_err(|err| describe("test_command", err))?
                .to_owned(),
        )
    };
    Ok(Settings { runners, command })
}

pub enum Choice<'a> {
    Detected(&'a Detection),
    Command(&'a str),
    Placeholder,
}

pub struct Plan {
    root: PathBuf,
    canonical: PathBuf,
    existing: Option<String>,
    text: String,
    placeholder: bool,
}

impl Plan {
    pub fn new(root: &Path, runners: &[&str], choice: Choice<'_>) -> Result<Self, Error> {
        let path = target::checked(root)?;
        let existing = target::read(&path)?;
        let canonical = target::canonical(root, &path)?;
        if let Choice::Command(command) = choice {
            check_command(command)?;
        }
        let detected = match choice {
            Choice::Detected(_) => Vec::new(),
            _ => detect(root),
        };
        let (text, placeholder) = render_workflow(runners, choice, &detected)?;
        Ok(Self {
            root: root.to_owned(),
            canonical,
            existing,
            text,
            placeholder,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn exists(&self) -> bool {
        self.existing.is_some()
    }
    pub fn placeholder(&self) -> bool {
        self.placeholder
    }
    pub fn up_to_date(&self) -> bool {
        self.existing
            .as_ref()
            .is_some_and(|before| lf(before) == self.text)
    }
    pub fn diff(&self) -> String {
        self.existing.as_ref().map_or_else(String::new, |before| {
            diff::unified_diff(
                &lf(before),
                &self.text,
                &format!("{WORKFLOW_PATH} (current)"),
                &format!("{WORKFLOW_PATH} (new)"),
            )
        })
    }
    pub fn write(self) -> Result<(), Error> {
        target::write(
            &self.root,
            &self.canonical,
            self.existing.as_deref(),
            &self.text,
        )
    }
}

pub(crate) fn render_workflow(
    runners: &[&str],
    choice: Choice<'_>,
    detected: &[Detection],
) -> Result<(String, bool), Error> {
    use fmt::Write;
    let runner_list = if runners.is_empty() {
        let os = match std::env::consts::OS {
            "macos" => 0,
            "windows" => 1,
            _ => 2,
        };
        RUNNERS[os].1.to_owned()
    } else {
        runners.join(", ")
    };
    let mut steps = String::new();
    let mut step = |name: &str, command: &str| {
        writeln!(
            &mut steps,
            "      - name: {name}\n        run: |\n          {command}\n"
        )
        .expect("write to String");
    };
    let setups = match choice {
        Choice::Detected(item) => {
            item.steps
                .iter()
                .for_each(|item| step(item.name, &item.run));
            std::slice::from_ref(item)
        }
        Choice::Command(_) | Choice::Placeholder => {
            if let Choice::Command(command) = choice {
                step("Run tests", check_command(command)?);
            }
            detected
        }
    };
    let setups: String = setups
        .iter()
        .filter_map(Detection::setup)
        .map(|block| format!("{}\n", lf(block)))
        .collect();
    let placeholder = steps.is_empty();
    if placeholder {
        steps = lf(PLACEHOLDER) + "\n";
    }
    let template = lf(TEMPLATE)
        .replace("@@RUNNERS@@", &runner_list)
        .replace("@@SETUP_STEPS@@\n", &setups);
    Ok((template.replace("@@TEST_STEPS@@\n", &steps), placeholder))
}

fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}
