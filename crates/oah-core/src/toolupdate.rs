mod readiness;
mod records;
pub mod verdict;

pub use readiness::readiness;

pub(crate) use records::read_settings_config;
pub use records::{
    Component, Finished, Pass, Run, RunHistory, Settings, State, StateUnavailable, decode_run,
    decode_state, due, read_runs, read_settings, read_state,
};

use crate::lease_document::aware_timestamp;
use records::{COMPONENTS, STATUSES, component_key, history_problem};
use std::borrow::Cow;
use std::fs;
use std::path::Path;
use toml_edit::DocumentMut;

const CODEX_PLUGINS_NOTE: &str = "Codex plugins are not updated automatically: update them with codex plugin marketplace upgrade, then approve their hooks again in /hooks";
const SKILLS_NOTE: &str = "oah's skills keep their own daily check (oah skills update)";
const MODELS_NOTE: &str = "model lists refresh at the next oah call";
const RESTART_NOTE: &str = "sessions already running keep the version and plugins they started with; restart them to use the new ones";
const NO_STATE: &str = "oah: no readable pass state; run oah update";

/// Render machine-wide status from the records and Codex config, with no writes or subprocesses.
pub fn status_lines(home: &Path, codex_home: Option<&Path>) -> Vec<String> {
    let dir = home.join(".oah").join("updates");
    let default_codex = home.join(".codex");
    let mut lines = vec![format!("oah: {SKILLS_NOTE}")];
    if codex_plugins_installed(codex_home.unwrap_or(&default_codex)) != Some(false) {
        lines.push(format!("oah: {CODEX_PLUGINS_NOTE}"));
    }
    let has_runs = match read_runs(&dir) {
        Ok(history) => {
            if history.skipped != 0 {
                lines.push(
                    history_problem(
                        &dir,
                        format!("skipped {} invalid run records", history.skipped),
                    )
                    .to_string(),
                );
            }
            lines.extend(
                history
                    .runs
                    .iter()
                    .rev()
                    .take(5)
                    .map(|run| pass_line("recent", &run.pass, &run.finished)),
            );
            !history.runs.is_empty()
        }
        Err(error) => {
            lines.push(error.to_string());
            false
        }
    };
    let state = match read_state(&dir) {
        Ok(Some(state)) => state,
        Ok(None) => {
            let message = if has_runs {
                NO_STATE
            } else {
                "oah: no pass has run yet; run oah update, or set after_finish = true under [updates]"
            };
            lines.push(message.into());
            return lines;
        }
        Err(error) => {
            lines.extend([error.to_string(), NO_STATE.into()]);
            return lines;
        }
    };
    if state
        .finished
        .as_ref()
        .is_none_or(|finish| aware_timestamp(&finish.at) < aware_timestamp(&state.pass.started))
    {
        lines.push(format!("oah: a pass started at {} has not finished; it is running, or it stopped early (oah update runs a new one)", state.pass.started));
    }
    let Some(finished) = state.finished else {
        return lines;
    };
    lines.push(pass_line("last", &state.pass, &finished));
    let mut components: Vec<_> = state.pass.components.iter().collect();
    components.sort_by_key(|entry| (component_key(&entry.name), entry.name.as_str()));
    lines.extend(components.into_iter().map(component_line));
    if !state.pass.models_refresh.is_empty() {
        let changed: Vec<_> = state
            .pass
            .models_refresh
            .iter()
            .map(|engine| label(engine))
            .collect();
        lines.push(format!(
            "oah: {MODELS_NOTE} ({} changed)",
            changed.join(", ")
        ));
    }
    if state
        .pass
        .components
        .iter()
        .any(|entry| entry.status == "updated")
    {
        lines.push(format!("oah: {RESTART_NOTE}"));
    }
    lines
}

fn codex_plugins_installed(home: &Path) -> Option<bool> {
    let text = fs::read_to_string(home.join("config.toml")).ok()?;
    let config = text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .parse::<DocumentMut>()
        .ok()?;
    let Some(plugins) = config.get("plugins") else {
        return Some(false);
    };
    let plugins = plugins.as_table_like()?;
    let valid_part = |part: &str| {
        part.len() <= 100
            && part
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    plugins
        .iter()
        .all(|(id, entry)| {
            entry.as_table_like().is_some()
                && id
                    .split_once('@')
                    .is_some_and(|(name, marketplace)| valid_part(name) && valid_part(marketplace))
        })
        .then(|| !plugins.is_empty())
}

fn pass_line(when: &str, pass: &Pass, finished: &Finished) -> String {
    let mut counts = [0; STATUSES.len()];
    for entry in &pass.components {
        let index = STATUSES
            .iter()
            .position(|status| *status == entry.status)
            .expect("validated component status");
        counts[index] += 1;
    }
    let tally = STATUSES
        .iter()
        .zip(counts)
        .filter(|(_, count)| *count != 0)
        .map(|(status, count)| format!("{count} {status}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "oah: {when} pass finished {} ({}), outcome {} ({tally})",
        finished.at, pass.trigger, finished.outcome
    )
}

fn label(name: &str) -> Cow<'_, str> {
    if let Some(plugin) = name.strip_prefix("claude-plugin:") {
        return format!("Claude Code plugin {plugin}").into();
    }
    COMPONENTS
        .iter()
        .find(|(key, _)| *key == name)
        .expect("validated component name")
        .1
        .into()
}

fn version(text: Option<&str>) -> Cow<'_, str> {
    let text = text.unwrap_or_default();
    text.strip_prefix("sha256:").map_or_else(
        || text.into(),
        |hash| hash.chars().take(12).collect::<String>().into(),
    )
}

fn component_line(entry: &Component) -> String {
    let before = version(entry.before.as_deref());
    let after = version(entry.after.as_deref());
    let versions = if entry.status == "updated" {
        format!(" {before} -> {after}")
    } else if !after.is_empty() {
        format!(" {after}")
    } else if !before.is_empty() {
        format!(" {before}")
    } else {
        String::new()
    };
    let mut line = format!("oah: {}{versions} ({})", label(&entry.name), entry.status);
    if !entry.next_step.is_empty() {
        line.push_str("; ");
        line.push_str(&entry.next_step);
    }
    line
}
