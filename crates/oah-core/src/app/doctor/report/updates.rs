use super::{Project, read_record, valid_timestamp};
use crate::config::{SourceConfig, SourceTable, SourceValue, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const RECORD_LIMIT: u64 = 2 * 1024 * 1024;
const ORDER: [(&str, &str); 5] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("claude-marketplaces", "Claude Code marketplaces"),
    ("claude-plugins", "Claude Code plugins"),
    ("claude-plugin", "Claude Code plugin"),
];

#[derive(Serialize)]
pub(super) struct Notice {
    code: &'static str,
    pub(super) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    component: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
}

impl Notice {
    fn settings(code: &'static str, message: String) -> Self {
        Self {
            code,
            message,
            component: None,
            status: None,
        }
    }
}

pub(super) fn read(project: &Project, home: Option<&Path>) -> Vec<Notice> {
    if !project.root.join(".oah/config.toml").is_file() {
        return Vec::new();
    }
    let explicit = project
        .config
        .as_ref()
        .map_err(|error| error.code())
        .and_then(update_switch);
    let mut notices = match explicit {
        Err(code) => {
            return vec![Notice::settings(code, format!("[updates] cannot be read ({code}); fix .oah/config.toml"))];
        }
        Ok(true) => Vec::new(),
        Ok(false) => vec![Notice::settings(
            "OAH_UPDATE_OFF",
            "tool updates are off: .oah/config.toml has no after_finish under [updates]. Set it to true to keep Claude Code, Codex and Claude Code plugins up to date after your work finishes (oah update then runs a pass now), or to false to keep them off and stop this notice".into(),
        )],
    };
    let Some(path) = home.map(|home| home.join(".oah/updates/state.json")) else {
        return notices;
    };
    let state = match read_record(&path, RECORD_LIMIT) {
        Ok(None) => return notices,
        Ok(Some(raw)) => serde_json::from_slice::<State>(&raw).map_err(|error| {
            if error.is_data() {
                "is not a tool-update state record"
            } else {
                "is not valid UTF-8 JSON"
            }
        }),
        Err(_) => Err("cannot be read"),
    };
    match state.and_then(State::validated) {
        Ok(record) => {
            let mut components: Vec<_> = record.components.into_iter().collect();
            components.sort_by(|(a, _), (b, _)| (name(a).0, a).cmp(&(name(b).0, b)));
            notices.extend(components.into_iter().filter_map(|(id, entry)| entry.notice(id)));
        }
        Err(reason) => notices.push(Notice::settings(
            "OAH_UPDATE_STATE_UNAVAILABLE",
            format!("OAH_UPDATE_STATE_UNAVAILABLE: {} {reason}; oah trusts none of it and checks every tool again; delete it and run oah update to write a fresh record", path.display()),
        )),
    }
    notices
}

fn update_switch(config: &SourceConfig) -> Result<bool, &'static str> {
    let mut defaults = SourceTable::new();
    for (key, value) in [
        ("after_finish", Value::Boolean(false)),
        ("interval_hours", Value::Float(24.0)),
        ("timeout_seconds", Value::Float(600.0)),
    ] {
        defaults.insert(key, value.into());
    }
    let settings = config
        .section("updates", &defaults)
        .map_err(|error| error.code())?;
    for (key, max) in [("interval_hours", f64::MAX), ("timeout_seconds", 86_400.0)] {
        let value = match settings.get(key) {
            Some(SourceValue::Value(leaf)) => match leaf.value() {
                Value::Float(value) => *value,
                Value::Integer(value) => *value as f64,
                _ => return Err("OAH_CONFIG_INVALID"),
            },
            _ => return Err("OAH_CONFIG_INVALID"),
        };
        if !value.is_finite() || value <= 0.0 || value > max {
            return Err("OAH_CONFIG_INVALID");
        }
    }
    Ok(config
        .file()
        .values()
        .get("updates")
        .and_then(Value::as_table)
        .is_some_and(|table| table.contains_key("after_finish")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u64,
    last_started: String,
    trigger: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    last_finished: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    outcome: Option<String>,
    components: BTreeMap<String, Component>,
    models_refresh: Vec<String>,
}

impl State {
    fn validated(self) -> Result<Self, &'static str> {
        if self.version != 1 {
            return Err("is not a version-1 record");
        }
        if !valid_timestamp(&self.last_started)
            || !matches!(self.trigger.as_str(), "after-finish" | "manual")
        {
            return Err("holds no valid start time or trigger");
        }
        if self.last_finished.is_some() != self.outcome.is_some() {
            return Err("holds a finish time and an outcome that disagree");
        }
        if self
            .components
            .iter()
            .any(|(id, component)| !component.valid(id))
        {
            return Err("holds an invalid tool-update component");
        }
        if self
            .models_refresh
            .iter()
            .any(|engine| !matches!(engine.as_str(), "claude" | "codex"))
            || self
                .models_refresh
                .iter()
                .enumerate()
                .any(|(i, engine)| self.models_refresh[..i].contains(engine))
        {
            return Err("holds an invalid models_refresh list");
        }
        if let Some(finished) = &self.last_finished {
            if !valid_timestamp(finished)
                || !matches!(
                    self.outcome.as_deref(),
                    Some("complete" | "needs-attention")
                )
            {
                return Err("holds no valid finish time or outcome");
            }
            if !ORDER[..4]
                .iter()
                .all(|(id, _)| self.components.contains_key(*id))
            {
                return Err("does not cover every tool-update component");
            }
            let complete = self
                .components
                .values()
                .all(|item| item.settled() || item.status == "unsupported");
            if complete != (self.outcome.as_deref() == Some("complete")) {
                return Err("holds an outcome that contradicts its components");
            }
        }
        Ok(self)
    }
}

fn name(id: &str) -> (usize, String) {
    if let Some(i) = ORDER[..4].iter().position(|(key, _)| id == *key) {
        return (i, ORDER[i].1.into());
    }
    if let Some(plugin) = id.strip_prefix("claude-plugin:")
        && plugin.len() <= 200
        && plugin
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && plugin
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._@-".contains(&b))
    {
        return (4, format!("{} {plugin}", ORDER[4].1));
    }
    (ORDER.len(), String::new())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Component {
    status: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    before: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    after: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    settled_version: Option<String>,
    checked_at: String,
    next_step: String,
}

impl Component {
    fn settled(&self) -> bool {
        matches!(self.status.as_str(), "updated" | "current")
    }

    fn valid(&self, id: &str) -> bool {
        let versions = [
            self.before.as_deref(),
            self.after.as_deref(),
            self.settled_version.as_deref(),
        ];
        if name(id).0 == ORDER.len()
            || !matches!(
                self.status.as_str(),
                "updated"
                    | "current"
                    | "unverified"
                    | "needs-confirmation"
                    | "unsupported"
                    | "failed"
            )
            || !valid_timestamp(&self.checked_at)
            || versions
                .into_iter()
                .flatten()
                .chain([self.next_step.as_str()])
                .any(|text| text.chars().count() > 600)
        {
            return false;
        }
        if !self.settled() {
            return self.settled_version.is_none();
        }
        self.settled_version == self.after
            && versions[..2].iter().all(|version| {
                version.is_some_and(|text| !text.trim().is_empty() && !text.contains('�'))
            })
            && (self.before != self.after) == (self.status == "updated")
    }

    fn notice(self, id: String) -> Option<Notice> {
        if self.settled() {
            return None;
        }
        let mut label = name(&id).1;
        if let Some(version) = self
            .after
            .as_deref()
            .filter(|v| !v.is_empty())
            .or(self.before.as_deref().filter(|v| !v.is_empty()))
        {
            label.push(' ');
            if let Some(digest) = version.strip_prefix("sha256:") {
                label.extend(digest.chars().take(12));
            } else {
                label.push_str(version);
            }
        }
        let mut message = format!("{label} ({})", self.status);
        if !self.next_step.is_empty() {
            message.push_str("; ");
            message.push_str(&self.next_step);
        }
        Some(Notice {
            code: "OAH_UPDATE_UNSETTLED",
            message,
            component: Some(id),
            status: Some(self.status),
        })
    }
}
