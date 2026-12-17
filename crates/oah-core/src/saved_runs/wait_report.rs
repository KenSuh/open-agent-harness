use super::{RunRecord, WaitError, WaitErrorKind};
use crate::intent::push_python_repr;
use crate::lease_document::status_render::{StatusJson, push_decoded, push_text, write_float};
use crate::lease_document::{json_tokens, ordered_wtf8_members, source_string};
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalStatus {
    Finished,
    Failed,
    TimedOut,
    Refused,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitState {
    NativeOffer,
    Terminal(TerminalStatus),
    ActiveOrca,
    ActiveProcess,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct WaitReport {
    pub exit_code: u8,
    pub stdout: String,
    pub stderr: String,
}

impl WaitError {
    pub fn report(&self) -> WaitReport {
        let exit_code = match self.kind {
            WaitErrorKind::Deadline => 75,
            WaitErrorKind::Storage | WaitErrorKind::Environment(_) => 69,
            _ => 1,
        };
        WaitReport {
            exit_code,
            stderr: format!("{self}\n"),
            stdout: String::new(),
        }
    }
}

impl RunRecord {
    pub fn raw_json(&self) -> &str {
        self.raw.get()
    }

    pub fn state(&self) -> WaitState {
        let fields = fields(self.raw_json());
        state(&fields)
    }

    pub(super) fn field(&self, key: &str) -> &str {
        field(&fields(self.raw_json()), key)
    }

    pub fn report(&self, as_json: bool) -> WaitReport {
        use TerminalStatus::*;
        use WaitState::*;

        let fields = fields(self.raw_json());
        let state = state(&fields);
        if state == NativeOffer {
            return WaitReport {
                exit_code: 1,
                stderr: format!(
                    "OAH_RUN_NATIVE: run {} is a native offer; oah never starts it, so there is nothing to wait for. When the subagent returns, settle it with oah call settle\n",
                    self.requested_id
                ),
                stdout: String::new(),
            };
        }
        let (word, exit_code) = match state {
            Terminal(Finished) => ("FINISHED", 0),
            Terminal(Failed) => ("FAILED", 1),
            Terminal(TimedOut) => ("TIMED_OUT", 1),
            Terminal(Refused) => ("REFUSED", 1),
            Terminal(Lost) => ("LOST", 1),
            _ => ("RUNNING", 75),
        };
        if as_json {
            let mut stdout = Vec::new();
            StatusJson::from_value(&self.raw)
                .expect("validated result JSON")
                .write(&mut stdout, false)
                .expect("write to vector");
            return WaitReport {
                exit_code,
                stdout: String::from_utf8(stdout).expect("ASCII JSON"),
                stderr: String::new(),
            };
        }

        let mut stdout = format!("OAH_RUN_{word} run=");
        push_value(&mut stdout, field(&fields, "run_id"));
        for name in [
            "status",
            "engine",
            "stage",
            "tier",
            "tier_source",
            "resolved_model",
            "launch_effort",
            "model_judge",
            "header_check",
        ] {
            write!(stdout, " {name}=").expect("write to string");
            push_value(&mut stdout, field(&fields, name));
        }
        stdout.push('\n');

        let mut stderr = String::new();
        if exit_code == 75 {
            writeln!(
                stderr,
                "Still running; call `oah wait {}` again.",
                self.requested_id
            )
            .expect("write to string");
        } else {
            let error = field(&fields, "error");
            if truthy(error) {
                push_value(&mut stderr, error);
                stderr.push('\n');
            }
        }
        WaitReport {
            exit_code,
            stdout,
            stderr,
        }
    }
}

type Fields<'a> = Vec<(std::borrow::Cow<'a, [u8]>, &'a str)>;

fn fields(text: &str) -> Fields<'_> {
    ordered_wtf8_members(text).expect("validated result object")
}

fn field<'a>(fields: &Fields<'a>, key: &str) -> &'a str {
    fields
        .iter()
        .rev()
        .find(|(name, _)| name.as_ref() == key.as_bytes())
        .map_or("null", |(_, value)| value)
}

pub(super) fn object_field<'a>(object: &'a str, key: &str) -> &'a str {
    if object.starts_with('{') {
        field(&fields(object), key)
    } else {
        "null"
    }
}

pub(super) fn terminal_cursor(launcher: &str) -> String {
    let raw = object_field(launcher, "terminal_cursor");
    let mut cursor = String::new();
    if truthy(raw) {
        push_value(&mut cursor, raw);
    } else {
        cursor.push('0');
    }
    cursor
}

fn state(record: &Fields<'_>) -> WaitState {
    let launcher = field(record, "launcher");
    let name = launcher
        .starts_with('{')
        .then(|| source_string(field(&fields(launcher), "name")))
        .flatten();
    if name.as_deref() == Some(b"native") {
        return WaitState::NativeOffer;
    }
    let status = source_string(field(record, "status"));
    WaitState::Terminal(match status.as_deref() {
        Some(b"finished") => TerminalStatus::Finished,
        Some(b"failed") => TerminalStatus::Failed,
        Some(b"timed_out") => TerminalStatus::TimedOut,
        Some(b"refused") => TerminalStatus::Refused,
        Some(b"lost") => TerminalStatus::Lost,
        _ if name.as_deref() == Some(b"orca") => return WaitState::ActiveOrca,
        _ => return WaitState::ActiveProcess,
    })
}

fn truthy(value: &str) -> bool {
    match value.as_bytes()[0] {
        b'n' | b'f' => false,
        b'"' => value != "\"\"",
        b'[' | b'{' => !matches!(json_tokens(value).nth(1), Some("]" | "}")),
        b'-' | b'0'..=b'9' => value.parse::<f64>().is_ok_and(|number| number != 0.0),
        _ => true,
    }
}

fn push_value(out: &mut String, value: &str) {
    if let Some(text) = source_string(value) {
        push_text(out, &text);
        return;
    }
    for token in json_tokens(value) {
        match token {
            "null" => out.push_str("None"),
            "true" => out.push_str("True"),
            "false" => out.push_str("False"),
            "," => out.push_str(", "),
            ":" => out.push_str(": "),
            "-0" => out.push('0'),
            _ if token.starts_with('"') => {
                let text = source_string(token).expect("validated string");
                let quote = if text.contains(&b'\'') && !text.contains(&b'"') {
                    '"'
                } else {
                    '\''
                };
                out.push(quote);
                push_decoded(out, &text, |out, text| push_python_repr(out, text, quote));
                out.push(quote);
            }
            _ if token.starts_with(|ch: char| ch.is_ascii_digit() || ch == '-')
                && token.contains(['.', 'e', 'E']) =>
            {
                let mut text = Vec::new();
                write_float(&mut text, token.parse().expect("validated float"))
                    .expect("write to vector");
                out.push_str(std::str::from_utf8(&text).expect("ASCII number"));
            }
            _ => out.push_str(token),
        }
    }
}
