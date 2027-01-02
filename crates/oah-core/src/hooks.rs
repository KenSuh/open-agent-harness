use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::python_json::{Document, Node};

pub const CLAUDE_SETTINGS: &str = ".claude/settings.local.json";
pub const BACKUP_SUFFIX: &str = ".oah.bak";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookKind {
    Stop,
    SessionStart,
    ImpactHint,
    PreCommit,
    PostCommit,
    PostMerge,
    PrePush,
    UsageTrack,
}

impl HookKind {
    pub const ALL: [Self; 8] = [
        Self::Stop,
        Self::SessionStart,
        Self::ImpactHint,
        Self::PreCommit,
        Self::PostCommit,
        Self::PostMerge,
        Self::PrePush,
        Self::UsageTrack,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::SessionStart => "session-start",
            Self::ImpactHint => "impact-hint",
            Self::PreCommit => "pre-commit",
            Self::PostCommit => "post-commit",
            Self::PostMerge => "post-merge",
            Self::PrePush => "pre-push",
            Self::UsageTrack => "usage-track",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    pub const fn claude(self) -> Option<(&'static str, Option<&'static str>)> {
        match self {
            Self::Stop => Some(("Stop", None)),
            Self::SessionStart => Some(("SessionStart", None)),
            Self::ImpactHint => Some(("PreToolUse", Some("Edit|MultiEdit|Write|NotebookEdit"))),
            Self::UsageTrack => Some(("PostToolUse", Some("Read|Skill|mcp__.*"))),
            _ => None,
        }
    }

    pub const fn available(self) -> bool {
        !matches!(self, Self::ImpactHint)
            && (cfg!(any(target_os = "macos", windows))
                || !matches!(self, Self::PostCommit | Self::PostMerge))
    }
}

pub fn git_hook(kind: &str) -> String {
    format!(
        "#!/bin/sh\n# oah-managed hook: runs `oah hook {kind}`. Remove it with `oah hooks uninstall {kind}`.\nexec oah hook {kind} \"$@\"\n"
    )
}

pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .expect("hook file has a name")
        .to_os_string();
    name.push(BACKUP_SUFFIX);
    path.with_file_name(name)
}

pub fn valid_settings(data: &Document) -> bool {
    let root = data.root();
    root.members().is_some()
        && root.get("hooks").is_none_or(|hooks| {
            hooks.members().is_some_and(|mut events| {
                events.all(|event| {
                    event
                        .items()
                        .is_some_and(|mut groups| groups.all(|group| group.members().is_some()))
                })
            })
        })
}

pub fn claude_installed(data: &Document, kind: &str, event: &str) -> bool {
    let command = format!("oah hook {kind}");
    data.root()
        .get("hooks")
        .and_then(|hooks| hooks.get(event))
        .and_then(Node::items)
        .into_iter()
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(Node::items))
        .flatten()
        .any(|hook| is_ours(hook, &command))
}

pub fn is_ours(hook: Node<'_>, command: &str) -> bool {
    hook.get("type")
        .is_some_and(|value| value.is_string("command"))
        && hook
            .get("command")
            .is_some_and(|value| value.is_string(command))
}

pub fn claude_group(kind: &str, matcher: Option<&str>) -> String {
    let mut group = String::from("{");
    if let Some(matcher) = matcher {
        let matcher = serde_json::to_string(matcher).expect("hook matcher string");
        group.push_str(&format!("\"matcher\":{matcher},"));
    }
    let command = serde_json::to_string(&format!("oah hook {kind}")).expect("hook command string");
    group.push_str(&format!(
        r#""hooks":[{{"type":"command","command":{command}}}]}}"#
    ));
    group
}

pub fn render_settings(
    data: &Document,
    omitted: &HashSet<usize>,
    before: Option<&str>,
) -> Result<String, String> {
    let rendered = data.pretty_omitting(omitted)?;
    Ok(if before.is_some_and(|text| text.contains("\r\n")) {
        rendered.replace('\n', "\r\n")
    } else {
        rendered
    })
}
