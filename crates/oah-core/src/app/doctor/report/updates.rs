use super::{Project, read_record};
use crate::toolupdate;
use serde::Serialize;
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
        .and_then(|config| {
            toolupdate::read_settings_config(config)
                .map(|settings| settings.explicit)
                .map_err(|error| error.code())
        });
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
    let Some(path) = home.map(|home| home.join(".oah").join("updates").join("state.json")) else {
        return notices;
    };
    let state = match read_record(&path, RECORD_LIMIT) {
        Ok(None) => return notices,
        Ok(Some(raw)) => toolupdate::decode_state(&raw),
        Err(_) => Err("cannot be read".into()),
    };
    match state {
        Ok(record) => {
            let mut components = record.pass.components;
            components.sort_by(|a, b| (name(&a.name).0, &a.name).cmp(&(name(&b.name).0, &b.name)));
            notices.extend(components.into_iter().filter_map(|entry| entry.notice()));
        }
        Err(reason) => notices.push(Notice::settings(
            "OAH_UPDATE_STATE_UNAVAILABLE",
            format!("OAH_UPDATE_STATE_UNAVAILABLE: {} {reason}; oah trusts none of it and checks every tool again; delete it and run oah update to write a fresh record", path.display()),
        )),
    }
    notices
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

impl toolupdate::Component {
    fn notice(self) -> Option<Notice> {
        if self.settled() {
            return None;
        }
        let id = self.name;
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
            status: Some(self.status.into()),
        })
    }
}
