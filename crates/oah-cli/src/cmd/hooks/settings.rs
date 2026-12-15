use super::StatusError;
use crate::cmd::check::json::{self, Document};
use std::fs;
use std::io;
use std::path::Path;

pub(super) fn load(path: &Path) -> Result<Option<Document>, StatusError> {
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
    Ok(Some(doc))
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
        .any(|hook| {
            hook.get("type")
                .is_some_and(|value| value.is_string("command"))
                && hook
                    .get("command")
                    .is_some_and(|value| value.is_string(&command))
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
