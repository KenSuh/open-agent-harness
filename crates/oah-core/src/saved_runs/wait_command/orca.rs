use super::super::publication::TERMINAL_LOG;
use super::super::wait_report::{object_field, terminal_cursor};
use super::{
    Env, RunRecord, SavedRun, WaitError, WaitErrorKind, WaitState, alive, environment, execute,
    pid, remaining,
};
use crate::config::{SourceConfig, SourceTable, SourceValue, Value as ConfigValue};
use crate::fsx::{RegularOpenError, open_regular_file};
use crate::proc::resolve::{Resolution, Rule, resolve};
use crate::proc::tree::TreeError;
use serde_json::Value;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

const CLI_LIMIT: Duration = Duration::from_secs(60);
const WAIT_SLICE: Duration = Duration::from_secs(30);
const WITHOUT: &str = "Nothing was launched. To run without Orca, drop --launcher orca or set [call] launcher = \"process\" in .oah/config.toml";
const EXPORTED: [&str; 13] = [
    "PATH",
    "HOME",
    "USERPROFILE",
    "SYSTEMROOT",
    "WINDIR",
    "LOCALAPPDATA",
    "APPDATA",
    "TEMP",
    "TMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
];

pub(super) struct Client {
    args: Vec<OsString>,
    env: Env,
}

struct ReplyError {
    code: String,
    message: String,
}

impl ReplyError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    fn unreadable(message: impl Into<String>) -> Self {
        Self::new("unreadable", message)
    }

    fn missing(&self) -> bool {
        matches!(
            self.code.as_str(),
            "terminal_handle_stale" | "selector_not_found"
        )
    }

    fn timeout(&self) -> bool {
        matches!(self.code.as_str(), "cli-timeout" | "timeout")
    }

    fn failure(self) -> WaitError {
        environment(
            "OAH_LAUNCHER_FAILED",
            format!(
                "Orca could not follow the terminal ({}: {}); check Orca's command-line tool and retry oah wait, or run without --launcher orca",
                self.code, self.message
            ),
        )
    }
}

impl Client {
    pub(super) fn connect(env: &Env, root: &Path) -> Result<Self, WaitError> {
        let configured = configured_command(root)?;
        let (first, rest) = configured.split_first().expect("non-empty configuration");
        let mut args = if first.contains(['/', '\\']) {
            let path = env.cwd().join(first);
            if path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")
            }) {
                return Err(environment(
                    "OAH_LAUNCHER_UNAVAILABLE",
                    format!(
                        "Orca's configured command is a batch shim. Install a native executable or configure an explicit [interpreter.exe, script] command in [call] orca_command, then retry. {WITHOUT}"
                    ),
                ));
            }
            vec![path.into_os_string()]
        } else {
            match resolve(env, first, Rule::host()) {
                Resolution::Found(found) => found.argv,
                Resolution::Missing => {
                    return Err(environment(
                        "OAH_LAUNCHER_UNAVAILABLE",
                        format!(
                            "Orca's command-line tool `{first}` was not found on PATH. Install Orca from https://www.onorca.dev/docs/install and turn on its command-line tool, or set [call] orca_command in .oah/config.toml. {WITHOUT}"
                        ),
                    ));
                }
                Resolution::UnsupportedShim { reason, .. } => {
                    return Err(environment(
                        "OAH_LAUNCHER_UNAVAILABLE",
                        format!("{reason} {WITHOUT}"),
                    ));
                }
            }
        };
        args.extend(rest.iter().map(OsString::from));
        let mut filtered = Env::new(env.cwd()).expect("absolute invocation path");
        for (key, value) in env.vars() {
            if EXPORTED
                .iter()
                .any(|allowed| key.eq_ignore_ascii_case(allowed))
            {
                filtered.set(key, value);
            }
        }
        Ok(Self {
            args,
            env: filtered,
        })
    }

    pub(super) fn step(
        &self,
        saved: &SavedRun,
        current: &RunRecord,
        deadline: Instant,
    ) -> Result<RunRecord, WaitError> {
        let handle = handle(current);
        let Some(handle) = handle.as_deref().filter(|handle| !handle.is_empty()) else {
            let error = format!(
                "OAH_RUN_LOST: run {} has no Orca terminal, so it never started; call the engine again",
                saved.id()
            );
            return saved.publish_lost(deadline, &error, |latest| {
                latest.state() == WaitState::ActiveOrca
                    && self::handle(latest).is_none_or(|handle| handle.is_empty())
            });
        };
        let slice = remaining(saved.id(), deadline)?.min(WAIT_SLICE);
        let timeout_ms = slice.as_millis().max(1).to_string();
        let result = self.json(
            &[
                "terminal",
                "wait",
                "--terminal",
                handle,
                "--for",
                "exit",
                "--timeout-ms",
                &timeout_ms,
            ],
            deadline,
            slice + Duration::from_secs(1),
        );
        let missing = match result {
            Ok(reply) => {
                let report = &reply["wait"];
                if report["status"] != "exited"
                    || report["condition"] != "exit"
                    || report["satisfied"] != true
                {
                    return Err(ReplyError::unreadable(
                        "the reply has no satisfied exit wait object",
                    )
                    .failure());
                }
                None
            }
            Err(error) if error.missing() => Some(error),
            Err(error) if error.timeout() => {
                self.capture(saved, handle, deadline)?;
                return saved.read(Some(deadline));
            }
            Err(error) => return Err(error.failure()),
        };
        self.capture(saved, handle, deadline)?;
        let latest = saved.read(Some(deadline))?;
        if matches!(latest.state(), WaitState::Terminal(_)) {
            if missing.is_none() {
                match self.preview(saved, handle, deadline) {
                    Err(error) if error.kind == WaitErrorKind::Deadline => {}
                    outcome => outcome?,
                }
            }
            return Ok(latest);
        }
        if missing.is_some() && pid(&latest).is_some_and(alive) {
            if let Ok(left) = remaining(saved.id(), deadline) {
                std::thread::sleep(left.min(Duration::from_secs(1)));
            }
            return match saved.read(Some(deadline)) {
                Err(error) if error.kind == WaitErrorKind::Deadline => Ok(latest),
                outcome => outcome,
            };
        }
        match self.preview(saved, handle, deadline) {
            Err(error) if error.kind == WaitErrorKind::Deadline => return Ok(latest),
            outcome => outcome?,
        }
        let reason = missing.as_ref().map_or_else(
            || "exited".into(),
            |error| format!("is unknown to Orca ({})", error.code),
        );
        let log = saved.path().join(TERMINAL_LOG);
        let error = format!(
            "OAH_RUN_LOST: the Orca terminal {handle} {reason} before the runner recorded a result; read {} and call the engine again",
            log.display()
        );
        match saved.publish_lost(deadline, &error, |record| {
            record.state() == WaitState::ActiveOrca
                && self::handle(record).as_deref() == Some(handle)
                && (missing.is_none() || !pid(record).is_some_and(alive))
        }) {
            Err(error) if error.kind == WaitErrorKind::Deadline => Ok(latest),
            outcome => outcome,
        }
    }

    fn capture(&self, saved: &SavedRun, handle: &str, deadline: Instant) -> Result<(), WaitError> {
        let current = saved.read(Some(deadline))?;
        if self::handle(&current).as_deref() != Some(handle) {
            return Ok(());
        }
        let start = terminal_cursor(current.field("launcher"));
        let before = saved.terminal_log()?;
        let mut cursor = start.clone();
        let mut lines = Vec::new();
        for _ in 0..5 {
            let reply = match self.json(
                &[
                    "terminal",
                    "read",
                    "--terminal",
                    handle,
                    "--cursor",
                    &cursor,
                    "--limit",
                    "200",
                ],
                deadline,
                CLI_LIMIT,
            ) {
                Ok(reply) => reply,
                Err(error) if error.missing() || error.timeout() => break,
                Err(error) => return Err(error.failure()),
            };
            let terminal = &reply["terminal"];
            let Some((tail, next, latest)) = terminal["tail"]
                .as_array()
                .zip(
                    terminal["nextCursor"]
                        .as_str()
                        .filter(|cursor| !cursor.is_empty()),
                )
                .zip(
                    terminal["latestCursor"]
                        .as_str()
                        .filter(|cursor| !cursor.is_empty()),
                )
                .map(|((tail, next), latest)| (tail, next, latest))
            else {
                return Err(
                    ReplyError::unreadable("the reply has no terminal tail and cursors").failure(),
                );
            };
            let Some(page) = tail.iter().map(Value::as_str).collect::<Option<Vec<_>>>() else {
                return Err(
                    ReplyError::unreadable("the reply has no terminal tail and cursors").failure(),
                );
            };
            lines.extend(page.into_iter().map(str::to_owned));
            if next == cursor {
                break;
            }
            cursor = next.into();
            if next == latest {
                break;
            }
        }
        if lines.is_empty() && cursor == start {
            return Ok(());
        }
        saved.record_terminal_output(&lines, Some((&start, &cursor, &before)), deadline)
    }

    fn preview(&self, saved: &SavedRun, handle: &str, deadline: Instant) -> Result<(), WaitError> {
        let reply = match self.json(
            &["terminal", "show", "--terminal", handle],
            deadline,
            CLI_LIMIT,
        ) {
            Ok(reply) => reply,
            Err(error) if error.missing() || error.timeout() => return Ok(()),
            Err(error) => return Err(error.failure()),
        };
        let Some(preview) = reply["terminal"]["preview"].as_str() else {
            return Err(
                ReplyError::unreadable("the reply has no terminal preview string").failure(),
            );
        };
        if preview.is_empty() {
            return Ok(());
        }
        let mut lines = vec!["--- terminal preview ---".into()];
        lines.extend(preview.lines().map(str::to_owned));
        saved.record_terminal_output(&lines, None, deadline)
    }

    fn json(&self, args: &[&str], deadline: Instant, cap: Duration) -> Result<Value, ReplyError> {
        let mut command = self.args.clone();
        command.extend(args.iter().map(OsString::from));
        command.push("--json".into());
        let timeout = cap.min(deadline.saturating_duration_since(Instant::now()));
        if timeout.is_zero() {
            return Err(ReplyError::new(
                "cli-timeout",
                "the wait budget expired; retry oah wait",
            ));
        }
        let reply = match execute(&self.env, &command, deadline, cap) {
            Ok(reply) => reply,
            Err(TreeError::Timeout) => {
                return Err(ReplyError::new(
                    "cli-timeout",
                    format!(
                        "`orca {} {}` gave no answer within {} s",
                        args[0],
                        args[1],
                        timeout.as_secs_f64()
                    ),
                ));
            }
            Err(TreeError::Spawn(error) | TreeError::Wait(error)) => {
                return Err(ReplyError::new("cli-failed", error.to_string()));
            }
            Err(other) => return Err(ReplyError::new("cli-failed", format!("{other:?}"))),
        };
        let exit = reply.status.code().unwrap_or(1);
        let json: Value = serde_json::from_slice(&reply.stdout).map_err(|_| {
            let detail = if !reply.stderr.is_empty() {
                &reply.stderr
            } else {
                &reply.stdout
            };
            let detail = String::from_utf8_lossy(detail);
            ReplyError::unreadable(detail.trim().lines().last().map_or_else(
                || format!("exit code {exit}"),
                |line| line.chars().take(300).collect(),
            ))
        })?;
        match json["ok"].as_bool() {
            None => Err(ReplyError::unreadable("the reply has no boolean ok field")),
            Some(false) if exit == 0 => Err(ReplyError::new(
                "cli-failed",
                "the error reply disagrees with exit code zero",
            )),
            Some(false) => {
                let error = &json["error"];
                match (error["code"].as_str(), error["message"].as_str()) {
                    (Some(code), Some(message)) if !code.is_empty() && !message.is_empty() => {
                        Err(ReplyError::new(code, message))
                    }
                    _ => Err(ReplyError::unreadable(
                        "the reply has no error code and message",
                    )),
                }
            }
            Some(true) if exit != 0 => Err(ReplyError::new(
                "cli-failed",
                format!("the success reply disagrees with exit code {exit}"),
            )),
            Some(true) if !json["result"].is_object() => {
                Err(ReplyError::unreadable("the reply has no result object"))
            }
            Some(true) => Ok(json["result"].clone()),
        }
    }
}

fn handle(record: &RunRecord) -> Option<String> {
    serde_json::from_str(object_field(record.field("launcher"), "terminal")).ok()
}

fn configured_command(root: &Path) -> Result<Vec<String>, WaitError> {
    let path = root.join(".oah/config.toml");
    let data = fs::canonicalize(&path)
        .and_then(|resolved| {
            open_regular_file(&resolved).map_err(|error| match error {
                RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
            })
        })
        .and_then(|mut file| {
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            Ok(data)
        });
    let data = match data {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec!["orca".into()]),
        Err(error) => {
            return Err(environment(
                "OAH_CONFIG_INVALID",
                format!(
                    "{} cannot be read ({}); make it a readable file or remove it to use the defaults",
                    path.display(),
                    crate::intent::io_description(&error, Some(&path))
                ),
            ));
        }
    };
    let config = SourceConfig::parse(data, Some(&path), None)
        .map_err(|error| environment(error.code(), error.message()))?;
    let mut defaults = SourceTable::new();
    defaults.insert("launcher", ConfigValue::String("process".into()).into());
    defaults.insert(
        "orca_command",
        ConfigValue::Array(vec![ConfigValue::String("orca".into())]).into(),
    );
    let section = config
        .section("call", &defaults)
        .map_err(|error| environment(error.code(), error.message()))?;
    let invalid = || {
        environment(
            "OAH_CONFIG_INVALID",
            ".oah/config.toml: call.orca_command must be a non-empty list of strings, such as [\"orca\"]",
        )
    };
    let Some(SourceValue::Value(command)) = section.get("orca_command") else {
        return Err(invalid());
    };
    let ConfigValue::Array(parts) = command.value() else {
        return Err(invalid());
    };
    parts
        .iter()
        .map(|part| match part {
            ConfigValue::String(text) if !text.is_empty() => Ok(text.clone()),
            _ => Err(invalid()),
        })
        .collect::<Result<Vec<_>, _>>()
        .and_then(|parts| {
            if parts.is_empty() {
                Err(invalid())
            } else {
                Ok(parts)
            }
        })
}
