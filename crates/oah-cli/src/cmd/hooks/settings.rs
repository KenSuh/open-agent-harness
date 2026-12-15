use super::StatusError;
use super::manage::{Backup, Change, backup_path};
use crate::cmd::check::json::{self, Document, Node};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub(super) fn path(root: &Path, shared: bool) -> PathBuf {
    root.join(".claude").join(if shared {
        "settings.json"
    } else {
        "settings.local.json"
    })
}

pub(in crate::cmd) fn has_unlazy_stop(root: &Path, home: Option<&Path>) -> bool {
    [
        Some(path(root, false)),
        Some(path(root, true)),
        home.map(|home| path(home, true)),
    ]
    .into_iter()
    .flatten()
    .any(|file| unlazy_stop_in(&file) == Some(true))
}

fn unlazy_stop_in(path: &Path) -> Option<bool> {
    let text = read_text(path).ok()??;
    let doc = json::parse(&text).ok()?;
    let groups = doc.root().get("hooks")?.get("Stop")?.items()?;
    let mut found = false;
    for group in groups {
        let _ = group.members()?;
        let Some(hooks) = group.get("hooks") else {
            continue;
        };
        if !hooks.truthy() && (hooks.members().is_some() || hooks.string_units().is_some()) {
            continue;
        }
        for hook in hooks.items()? {
            let _ = hook.members()?;
            found |= hook
                .get("command")
                .and_then(Node::python_text)
                .is_some_and(|command| command.contains("stop-hook.mjs"));
        }
    }
    Some(found)
}

pub(super) fn load(path: &Path) -> Result<Option<(String, Document)>, StatusError> {
    let Some(text) = read_text(path)? else {
        return Ok(None);
    };
    let doc = json::parse(&text).map_err(|error| StatusError::refused(format!(
        "OAH_HOOKS_SETTINGS_INVALID: {} is not valid JSON ({error}); fix it, then retry. oah left it untouched",
        path.display()
    )))?;
    let root = doc.root();
    let valid = root.members().is_some()
        && root.get("hooks").is_none_or(|hooks| {
            hooks.members().is_some_and(|mut events| {
                events.all(|event| {
                    event
                        .items()
                        .is_some_and(|mut groups| groups.all(|group| group.members().is_some()))
                })
            })
        });
    if !valid {
        return Err(StatusError::refused(format!(
            "OAH_HOOKS_SETTINGS_INVALID: {} does not have the settings shape Claude Code uses \
             (an object whose hooks map events to lists); oah left it untouched",
            path.display()
        )));
    }
    Ok(Some((text, doc)))
}

pub(super) fn installed(data: &Document, kind: &str, event: &str) -> bool {
    let command = format!("oah hook {kind}");
    data.root()
        .get("hooks")
        .and_then(|hooks| hooks.get(event))
        .and_then(|event| event.items())
        .into_iter()
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(|hooks| hooks.items()))
        .flatten()
        .any(|hook| is_ours(hook, &command))
}

fn is_ours(hook: Node<'_>, command: &str) -> bool {
    hook.get("type")
        .is_some_and(|value| value.is_string("command"))
        && hook
            .get("command")
            .is_some_and(|value| value.is_string(command))
}

pub(super) fn install(path: &Path, kind: &str, event: &str) -> Result<Change, StatusError> {
    let (before, mut data) = match load(path)? {
        Some((before, data)) => (Some(before), data),
        None => (None, json::parse("{}").expect("empty settings object")),
    };
    if installed(&data, kind, event) {
        return Ok(Change::unchanged());
    }
    let command = serde_json::to_string(&format!("oah hook {kind}")).expect("hook command string");
    let group = format!(r#"{{"hooks":[{{"type":"command","command":{command}}}]}}"#);
    data.append_entry(&["hooks", event], &group)
        .expect("validated settings accept a command group");
    let after = render(path, &data, &HashSet::new(), before.as_deref())?;
    let backup = before.is_some().then(|| Backup::Save(backup_path(path)));
    Ok(Change {
        before,
        after: Some(after),
        action: "install",
        backup,
    })
}

pub(super) fn uninstall(
    path: &Path,
    kind: &str,
    event: &str,
    inspect_backup: bool,
) -> Result<Change, StatusError> {
    let Some((before, data)) = load(path)? else {
        return Ok(Change::unchanged());
    };
    if !installed(&data, kind, event) {
        return Ok(Change::unchanged());
    }
    let root = data.root();
    let hooks = root.get("hooks").expect("installed hook has an event map");
    let groups = hooks.get(event).expect("installed hook has an event");
    let command = format!("oah hook {kind}");
    let mut omitted = HashSet::new();
    let mut keeps_event = false;
    for group in groups.items().expect("validated event list") {
        let Some(handlers) = group.get("hooks").and_then(Node::items) else {
            keeps_event = true;
            continue;
        };
        let mut removed = 0;
        let mut kept = 0;
        for handler in handlers {
            if is_ours(handler, &command) {
                omitted.insert(handler.index());
                removed += 1;
            } else {
                kept += 1;
            }
        }
        if removed > 0 && kept == 0 {
            omitted.insert(group.index());
        } else {
            keeps_event = true;
        }
    }
    if !keeps_event {
        omitted.insert(groups.index());
        if hooks.members().expect("validated event map").count() == 1 {
            omitted.insert(hooks.index());
        }
    }
    let after = if root
        .members()
        .expect("validated settings object")
        .all(|member| omitted.contains(&member.index()))
    {
        None
    } else {
        Some(render(path, &data, &omitted, Some(&before))?)
    };
    let backup = backup_path(path);
    let previous = if inspect_backup {
        read_text(&backup)?
    } else {
        None
    };
    let restored = previous
        .as_deref()
        .and_then(|text| json::parse(text).ok())
        .is_some_and(|previous| {
            let replacement =
                json::parse(after.as_deref().unwrap_or("null")).expect("rendered settings parse");
            previous.same_value(&replacement)
        });
    Ok(Change {
        before: Some(before),
        after,
        action: "uninstall",
        backup: restored.then_some(Backup::Remove(backup)),
    })
}

fn render(
    path: &Path,
    data: &Document,
    omitted: &HashSet<usize>,
    before: Option<&str>,
) -> Result<String, StatusError> {
    let rendered = data.pretty_omitting(omitted).map_err(|error| {
        StatusError::refused(format!(
            "OAH_HOOKS_SETTINGS_INVALID: {}: {error}; oah left it untouched",
            path.display()
        ))
    })?;
    Ok(if before.is_some_and(|text| text.contains("\r\n")) {
        rendered.replace('\n', "\r\n")
    } else {
        rendered
    })
}

pub(super) fn read_text(path: &Path) -> Result<Option<String>, StatusError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(StatusError::environment(format!(
                "OAH_HOOK_READ_FAILED: {}: {error}",
                path.display()
            )));
        }
    };
    String::from_utf8(bytes).map(Some).map_err(|error| {
        let position = error.utf8_error();
        let reason = if position.error_len().is_none() {
            "unexpected end of data"
        } else if matches!(
            error.as_bytes().get(position.valid_up_to()),
            Some(0xc2..=0xf4)
        ) {
            "invalid continuation byte"
        } else {
            "invalid start byte"
        };
        StatusError::refused(format!(
            "OAH_HOOKS_SETTINGS_INVALID: {} is not UTF-8 ({reason}); fix it by hand",
            path.display()
        ))
    })
}
