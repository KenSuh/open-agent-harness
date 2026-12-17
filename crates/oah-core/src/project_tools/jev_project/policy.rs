use crate::dto::{JevApprovalScope as Scope, JevBound, JevScope, JevScopeState};
use crate::review::json::sha256_hex;
use serde_json::{Value, json};
use std::fmt::Write;

pub(super) struct Policy {
    pub(super) scope: Scope,
    pub(super) name: &'static str,
    revision: u32,
    title: &'static str,
    sends: &'static [&'static str],
    labels: &'static [&'static str],
    never: &'static [&'static str],
    bounds: &'static [(&'static str, u32)],
}

pub(super) const POLICIES: [Policy; 4] = [
    Policy {
        scope: Scope::Impact,
        name: "impact",
        revision: 1,
        title: "Impact row order",
        sends: &["path", "line", "binding", "layer", "kind"],
        labels: &[
            "task kind: impact",
            "query: Which of these weakly bound rows should be read first when a change is reviewed?",
        ],
        never: &[
            "the row detail",
            "the queried target",
            "file contents",
            "absolute paths",
        ],
        bounds: &[
            ("rows in one request", 50),
            ("requests in one run", 1),
            ("seconds waited", 10),
            ("characters in one path", 200),
        ],
    },
    Policy {
        scope: Scope::Skills,
        name: "skills",
        revision: 1,
        title: "Skill ordering",
        sends: &[
            "task kind, stage and risk",
            "candidate skill IDs and selection reasons",
        ],
        labels: &[],
        never: &["skill file contents", "source code", "agent prompts"],
        bounds: &[
            ("candidates in one request", 50),
            ("seconds waited", 10),
            ("characters in one description", 200),
        ],
    },
    Policy {
        scope: Scope::Difficulty,
        name: "difficulty",
        revision: 1,
        title: "Difficulty advice",
        sends: &[
            "task kind, intensity, reasoning and risk",
            "task Intent or request text and relative scope paths",
        ],
        labels: &[],
        never: &[
            "source code or diffs read from the project",
            "stored credentials",
        ],
        bounds: &[
            ("characters of task text and paths", 16_000),
            ("seconds waited", 10),
        ],
    },
    Policy {
        scope: Scope::Model,
        name: "model",
        revision: 1,
        title: "Model choice",
        sends: &[
            "stage, difficulty tier, task kind, intensity, reasoning and risk",
            "candidate model names and reasoning effort levels",
        ],
        labels: &[],
        never: &["task text", "file contents", "stored credentials"],
        bounds: &[("candidates in one request", 50), ("seconds waited", 10)],
    },
];

impl Policy {
    pub(super) fn digest(&self) -> String {
        ascii_json_digest(&json!([
            self.name,
            self.revision,
            self.sends,
            self.labels,
            self.bounds
        ]))
    }

    pub(super) fn preview(&self) -> JevScope {
        let strings = |values: &[&str]| Some(values.iter().map(|value| (*value).into()).collect());
        JevScope {
            scope: self.name.into(),
            title: Some(self.title.into()),
            sends: strings(self.sends),
            labels: strings(self.labels),
            never: strings(self.never),
            bounds: Some(
                self.bounds
                    .iter()
                    .map(|&(name, n)| (name.into(), JevBound::Number(n)))
                    .collect(),
            ),
            state: None,
        }
    }

    pub(super) fn status(&self, granted: bool) -> JevScope {
        JevScope {
            scope: self.name.into(),
            title: None,
            sends: None,
            labels: None,
            never: None,
            bounds: None,
            state: Some(if granted {
                JevScopeState::Granted
            } else {
                JevScopeState::ConsentStale
            }),
        }
    }
}

pub(super) fn by_name(name: &str) -> Option<&'static Policy> {
    POLICIES.iter().find(|policy| policy.name == name)
}

pub(super) fn ascii_json_digest(value: &Value) -> String {
    let mut ascii = String::new();
    for unit in value.to_string().encode_utf16() {
        if unit < 0x7f {
            ascii.push(char::from(unit as u8));
        } else {
            write!(ascii, "\\u{unit:04x}").expect("writing to a string succeeds");
        }
    }
    sha256_hex(ascii.as_bytes())
}
