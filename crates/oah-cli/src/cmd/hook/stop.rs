use std::io::{self, IsTerminal, Read};
use std::process::ExitCode;

use oah_core::gates::stop::{self, Decision};
use oah_core::paths::{Env, user_home};

use super::{cwd_path, emit};
use crate::cmd::check::json::{self, Node};
use crate::cmd::hooks::has_unlazy_stop;

pub(super) fn run() -> ExitCode {
    let mut input = String::new();
    let stdin = io::stdin();
    if !stdin.is_terminal() && stdin.lock().read_to_string(&mut input).is_err() {
        input.clear();
    }
    let payload = json::parse(&input)
        .ok()
        .filter(|doc| doc.root().members().is_some());
    let decision = match Env::from_process() {
        Ok(env) => decide(&env, payload.as_ref()),
        Err(error) => Some(stop::error_message(format!("OSError: {error}"))),
    };
    let quoted = |value: &str| serde_json::to_string(value).expect("UTF-8 string serializes");
    let output = match decision {
        Some(Decision::Message(note)) => format!(r#"{{"systemMessage": {}}}"#, quoted(&note)),
        Some(Decision::Block(reason)) => {
            format!(r#"{{"decision": "block", "reason": {}}}"#, quoted(&reason))
        }
        Some(Decision::Handoff(json)) => json,
        None => return ExitCode::SUCCESS,
    };
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    emit(io::stdout(), format_args!("{output}{newline}"));
    ExitCode::SUCCESS
}

fn decide(env: &Env, payload: Option<&json::Document>) -> Option<Decision> {
    let field = |name| {
        payload
            .and_then(|doc| doc.root().get(name))
            .filter(|node| node.truthy())
    };
    let cwd = if let Some(value) = field("cwd") {
        let Some(units) = value.string_units() else {
            return Some(stop::error_message(format!(
                "TypeError: argument should be a str or an os.PathLike object where __fspath__ returns a str, not '{}'",
                value.type_name(),
            )));
        };
        if units.contains(&0) {
            return Some(stop::error_message("ValueError: embedded null byte"));
        }
        Some(cwd_path(units).ok()?)
    } else {
        None
    };
    let session = field("session_id")
        .or_else(|| field("sessionId"))
        .map(Node::python_text)
        .unwrap_or_else(|| Some("anonymous".into()));
    let payload = payload.and_then(|doc| doc.compact(true).ok());
    stop::decide(
        env,
        cwd.as_deref().unwrap_or(env.cwd()),
        session.as_deref(),
        payload.as_deref().unwrap_or("{}").as_bytes(),
        |root| has_unlazy_stop(root, user_home(env).ok().as_deref()),
        handoff_json,
    )
}

fn handoff_json(stdout: &str) -> Option<String> {
    const KEYS: [&str; 6] = [
        "decision",
        "reason",
        "systemMessage",
        "continue",
        "stopReason",
        "suppressOutput",
    ];
    let doc = json::parse(stdout).ok()?;
    let root = doc.root();
    let allowed = KEYS.iter().filter(|key| root.get(key).is_some()).count();
    (allowed != 0 && root.members()?.count() == allowed).then(|| doc.compact(false).ok())?
}
