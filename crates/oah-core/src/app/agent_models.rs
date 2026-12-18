use super::agent_checks::{
    config_home, gemini_home, opencode_config, read_config, read_config_snapshot,
};
use crate::agents::{Probe, Resolution, antigravity, copilot, detect, grok, installed};
use crate::config::{AgentId, ConfigFile, Value as TomlValue};
use crate::dto::{
    AgentMaintenanceAction as Action, AgentMaintenanceReason as Reason,
    AgentMaintenanceResult as ResultDto, AgentMaintenanceState as State, AgentModelDto,
    CapabilityCheckReason,
};
use crate::fsx::{check_preservable_access, publish_new, write_atomic_preserving_access};
use crate::paths::Env;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, value::RawValue};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

const MODEL_QUERY: Duration = Duration::from_secs(20);
const MAX_MODELS: usize = 500;

enum Settings {
    Toml(PathBuf),
    Json(PathBuf, Option<&'static str>),
}

impl Settings {
    fn path(&self) -> &PathBuf {
        match self {
            Self::Toml(path) | Self::Json(path, _) => path,
        }
    }
}

pub(super) fn model_action(
    action: Action,
    id: AgentId,
    model: Option<&str>,
    probe: &dyn Probe,
) -> ResultDto {
    if installed(&detect(id, probe, None)).is_none() {
        return ResultDto::stopped(State::Unavailable, Reason::NotInstalled);
    }
    let settings = match model_settings(probe.env(), id) {
        Ok(None) if action == Action::UseModel => {
            return ResultDto::stopped(State::Unavailable, Reason::ModelWriteUnavailable);
        }
        Err(_) if action == Action::UseModel => {
            return ResultDto::stopped(State::Failed, Reason::ModelSaveFailed);
        }
        result => result.ok().flatten(),
    };
    let models = match list_models(probe, id) {
        Ok(models) if !models.is_empty() => models,
        Ok(_) => return ResultDto::stopped(State::Unavailable, Reason::ModelsUnavailable),
        Err(()) => return ResultDto::stopped(State::Failed, Reason::ModelListFailed),
    };
    if let (Action::UseModel, Some(settings)) = (action, &settings) {
        let Some(model) = model.filter(|model| models.iter().any(|entry| entry.id == *model))
        else {
            return ResultDto::stopped(State::Failed, Reason::ModelSaveFailed);
        };
        return if save_model(settings, model).is_ok() {
            ResultDto {
                current_model: Some(model.to_owned()),
                ..ResultDto::new(State::Done)
            }
        } else {
            ResultDto::stopped(State::Failed, Reason::ModelSaveFailed)
        };
    }
    let current_model = settings
        .as_ref()
        .and_then(|settings| configured_model(settings).ok()?)
        .filter(|current| model_id(current));
    let model_configurable = settings
        .as_ref()
        .is_some_and(|settings| check_model_settings(settings).is_ok());
    ResultDto {
        models,
        current_model,
        model_configurable: Some(model_configurable),
        ..ResultDto::new(State::Ready)
    }
}

fn list_models(probe: &dyn Probe, id: AgentId) -> Result<Vec<AgentModelDto>, ()> {
    use AgentId::*;
    let mut candidates: Vec<(String, bool)> = match id {
        Codex => {
            let Some(output) = run(probe, "codex", &["debug", "models"])? else {
                return Ok(Vec::new());
            };
            let data: Value = serde_json::from_str(&output).map_err(|_| ())?;
            data.get("models")
                .and_then(Value::as_array)
                .ok_or(())?
                .iter()
                .filter(|entry| entry["visibility"].as_str() == Some("list"))
                .filter_map(|entry| {
                    entry["slug"]
                        .as_str()
                        .map(|id| (id.to_owned(), entry["is_default"].as_bool() == Some(true)))
                })
                .collect()
        }
        Claude => {
            let Some(output) = run(probe, "claude", &["--help"])? else {
                return Ok(Vec::new());
            };
            let description = output
                .lines()
                .skip_while(|line| !line.trim_start().starts_with("--model "))
                .take(5)
                .collect::<Vec<_>>()
                .join(" ");
            ["sonnet", "opus", "fable", "haiku"]
                .into_iter()
                .filter(|alias| description.contains(&format!("'{alias}'")))
                .map(|alias| (alias.to_owned(), false))
                .collect()
        }
        Gemini => {
            let Some(output) = run(probe, "gemini", &["--help"])? else {
                return Ok(Vec::new());
            };
            if output.lines().any(|line| line.contains("gemini models ")) {
                let Some(raw) = run(
                    probe,
                    "gemini",
                    &["models", "list", "--output-format", "json"],
                )?
                else {
                    return Ok(Vec::new());
                };
                let models: Vec<Value> = serde_json::from_str(&raw).map_err(|_| ())?;
                models
                    .into_iter()
                    .filter_map(|model| {
                        let id = model["modelId"].as_str()?;
                        Some((id.to_owned(), id == "auto"))
                    })
                    .collect()
            } else {
                return Ok(Vec::new());
            }
        }
        Copilot => {
            let Some(output) = run(probe, "copilot", &["--no-auto-update", "--help"])? else {
                return Ok(Vec::new());
            };
            let model_help = output
                .lines()
                .skip_while(|line| !line.trim_start().starts_with("--model "))
                .take(4)
                .collect::<Vec<_>>()
                .join(" ");
            let mut choices = Vec::new();
            if model_help.contains("use 'auto'") {
                choices.push(("auto".to_owned(), true));
            }
            if let Ok(models) = copilot::models(probe) {
                choices.extend(models.into_iter().map(|model| (model, false)));
            }
            choices
        }
        Opencode => {
            let Some(output) = run(
                probe,
                "opencode",
                &["models", "--standalone", "--log-level", "error"],
            )?
            else {
                return Ok(Vec::new());
            };
            output
                .lines()
                .filter_map(|line| {
                    let id = line.trim();
                    let (provider, model) = id.split_once('/')?;
                    (!provider.is_empty() && !model.is_empty()).then_some((id.to_owned(), false))
                })
                .collect()
        }
        Antigravity => {
            let Some(output) = run_resolved(probe, antigravity::resolve(probe), &["models"])?
            else {
                return Ok(Vec::new());
            };
            output
                .lines()
                .filter_map(|line| {
                    let (id, name) = line.split_once('\t')?;
                    (!name.trim().is_empty()).then_some((id.trim().to_owned(), false))
                })
                .collect()
        }
        Cursor => {
            let Some(output) = run(probe, "cursor-agent", &["--help"])? else {
                return Ok(Vec::new());
            };
            if !output.contains("Cursor Agent")
                || !output
                    .lines()
                    .any(|line| line.trim_start().starts_with("models "))
            {
                return Ok(Vec::new());
            }
            let Some(models) = run(probe, "cursor-agent", &["models"])? else {
                return Ok(Vec::new());
            };
            models
                .lines()
                .filter_map(|line| {
                    let (id, _) = line.trim().split_once(" - ")?;
                    Some((id.to_owned(), false))
                })
                .collect()
        }
        Grok => {
            let Some(output) = run_resolved(probe, grok::resolve(probe), &["models"])? else {
                return Ok(Vec::new());
            };
            output
                .lines()
                .filter_map(|line| {
                    let trimmed = line.trim();
                    let (recommended, rest) = if let Some(rest) = trimmed.strip_prefix("* ") {
                        (true, rest)
                    } else if let Some(rest) = trimmed.strip_prefix("- ") {
                        (false, rest)
                    } else {
                        return None;
                    };
                    let id = rest.split_whitespace().next()?;
                    (!id.is_empty()).then_some((id.to_owned(), recommended))
                })
                .collect()
        }
    };
    let mut seen = BTreeSet::new();
    candidates.retain(|(id, _)| model_id(id) && seen.insert(id.clone()));
    candidates.truncate(MAX_MODELS);
    Ok(candidates
        .into_iter()
        .map(|(id, recommended)| AgentModelDto { id, recommended })
        .collect())
}

fn run(probe: &dyn Probe, command: &str, args: &[&str]) -> Result<Option<String>, ()> {
    run_resolved(
        probe,
        crate::agents::resolve_agent_command(probe, command),
        args,
    )
}

fn run_resolved(
    probe: &dyn Probe,
    resolution: Resolution,
    args: &[&str],
) -> Result<Option<String>, ()> {
    let Resolution::Found(program) = resolution else {
        return Ok(None);
    };
    let out = probe.run(&program, args, MODEL_QUERY).map_err(|_| ())?;
    (out.exit == Some(0)).then_some(Some(out.stdout)).ok_or(())
}

fn model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-/+:@[]".contains(&byte))
        && !["sk-", "ghp_", "gho_", "github_pat_", "AIza"]
            .iter()
            .any(|prefix| id.contains(prefix))
}

fn model_settings(env: &Env, id: AgentId) -> Result<Option<Settings>, CapabilityCheckReason> {
    use AgentId::*;
    let (folder, table) = match id {
        Claude => (config_home(env, "CLAUDE_CONFIG_DIR", &[".claude"])?, None),
        Codex => {
            return Ok(Some(Settings::Toml(
                config_home(env, "CODEX_HOME", &[".codex"])?.join("config.toml"),
            )));
        }
        Gemini => (gemini_home(env)?.join(".gemini"), Some("model")),
        Copilot => (config_home(env, "COPILOT_HOME", &[".copilot"])?, None),
        Opencode => {
            return opencode_config(env).map(|path| path.map(|path| Settings::Json(path, None)));
        }
        Antigravity => (config_home(env, "", &[".gemini", "antigravity-cli"])?, None),
        Cursor | Grok => return Ok(None),
    };
    Ok(Some(Settings::Json(folder.join("settings.json"), table)))
}

pub(super) fn read_model_setting(
    env: &Env,
    id: AgentId,
) -> Result<Option<String>, CapabilityCheckReason> {
    let Some(settings) = model_settings(env, id)? else {
        return Ok(None);
    };
    configured_model(&settings)
}

fn configured_model(settings: &Settings) -> Result<Option<String>, CapabilityCheckReason> {
    let Some(original) = read_config(settings.path())? else {
        return Ok(None);
    };
    let invalid = CapabilityCheckReason::InvalidConfiguration;
    match settings {
        Settings::Toml(path) => {
            let doc =
                ConfigFile::from_bytes(path, Some(original.into_bytes())).map_err(|_| invalid)?;
            let model = match codex_profile_model(&doc).map_err(|_| invalid)? {
                Some((_, model)) => Some(model),
                None => doc
                    .values()
                    .get("model")
                    .map(|model| model.as_str().ok_or(invalid))
                    .transpose()?,
            };
            Ok(model.map(str::to_owned))
        }
        Settings::Json(_, group) => {
            let root = original.strip_prefix('\u{feff}').unwrap_or(&original);
            let model = json_model_fields(root).map_err(|_| invalid)?.model;
            let raw = match (group, model) {
                (Some(_), Some(model)) => json_model_fields(model.get()).map_err(|_| invalid)?.name,
                (_, model) => model,
            };
            Ok(raw.and_then(|raw| serde_json::from_str(raw.get()).ok()))
        }
    }
}

fn codex_profile_model(file: &ConfigFile) -> Result<Option<(&str, &str)>, ()> {
    let config = file.values();
    let Some(profile) = config.get("profile") else {
        return Ok(None);
    };
    let name = profile.as_str().ok_or(())?;
    let active = config
        .get("profiles")
        .and_then(TomlValue::as_table)
        .and_then(|profiles| profiles.get(name))
        .and_then(TomlValue::as_table)
        .ok_or(())?;
    match active.get("model") {
        Some(model) => Ok(Some((name, model.as_str().ok_or(())?))),
        None => Ok(None),
    }
}

pub(super) fn valid_model_settings(env: &Env, id: AgentId) -> Result<bool, CapabilityCheckReason> {
    let Some(settings) = model_settings(env, id)? else {
        return Ok(false);
    };
    check_model_settings(&settings).map(|()| true)
}

fn check_model_settings(settings: &Settings) -> Result<(), CapabilityCheckReason> {
    let original = read_config_snapshot(settings.path())?;
    if let Some((_, file)) = &original {
        check_preservable_access(file)
            .map_err(|_| CapabilityCheckReason::ModelSettingsAccessUnverified)?;
    }
    let contents = original.as_ref().map(|(contents, _)| contents.as_str());
    model_bytes(settings, contents, "auto")
        .map(|_| ())
        .map_err(|_| CapabilityCheckReason::InvalidConfiguration)
}

fn model_bytes(settings: &Settings, original: Option<&str>, model: &str) -> Result<Vec<u8>, ()> {
    let path = settings.path();
    let updated = match settings {
        Settings::Toml(_) => {
            let file = ConfigFile::from_bytes(path, original.map(|s| s.as_bytes().to_vec()))
                .map_err(|_| ())?;
            match codex_profile_model(&file)? {
                Some((name, _)) => file.with_string(&["profiles", name, "model"], model),
                None => file.with_string(&["model"], model),
            }
            .map_err(|_| ())?
        }
        Settings::Json(_, group) => {
            edit_json_model(original.unwrap_or("{}\n"), group.is_some(), model)?
        }
    };
    (updated.len() <= 1024 * 1024).then_some(updated).ok_or(())
}

#[derive(Deserialize)]
struct JsonModelFields<'a> {
    #[serde(borrow, default, deserialize_with = "present_raw_field")]
    model: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present_raw_field")]
    name: Option<&'a RawValue>,
}

fn present_raw_field<'de, D: Deserializer<'de>>(de: D) -> Result<Option<&'de RawValue>, D::Error> {
    <&RawValue>::deserialize(de).map(Some)
}

fn json_model_fields(object: &str) -> Result<JsonModelFields<'_>, ()> {
    if !object.trim_start().starts_with('{') {
        return Err(());
    }
    serde_json::from_str(object).map_err(|_| ())
}

fn edit_json_model(original: &str, nested: bool, model: &str) -> Result<Vec<u8>, ()> {
    let root = original.strip_prefix('\u{feff}').unwrap_or(original);
    let fields = json_model_fields(root)?;
    let encoded = serde_json::to_string(model).map_err(|_| ())?;
    let (object, existing, key, encoded) = match (nested, fields.model) {
        (false, existing) => (root, existing, "model", encoded),
        (true, Some(group)) => (
            group.get(),
            json_model_fields(group.get())?.name,
            "name",
            encoded,
        ),
        (true, None) => (root, None, "model", format!("{{\"name\": {encoded}}}")),
    };
    let offset = |slice: &str| -> Result<usize, ()> {
        let start = slice
            .as_ptr()
            .addr()
            .checked_sub(original.as_ptr().addr())
            .ok_or(())?;
        (original.get(start..start + slice.len()) == Some(slice))
            .then_some(start)
            .ok_or(())
    };
    let mut updated = original.to_owned();
    if let Some(existing) = existing {
        let text = existing.get();
        let at = offset(text)?;
        updated.replace_range(at..at + text.len(), &encoded);
    } else {
        let body = object.trim_start().strip_prefix('{').ok_or(())?;
        let member = body.trim_start();
        let prefix = &body[..body.len() - member.len()];
        let empty = member.starts_with('}');
        let at = offset(if empty { body } else { member })?;
        let separator = if empty { "" } else { "," };
        let space = if empty { "" } else { prefix };
        updated.insert_str(at, &format!("\"{key}\": {encoded}{separator}{space}"));
    }
    Ok(updated.into_bytes())
}

fn save_model(settings: &Settings, model: &str) -> Result<(), ()> {
    let path = settings.path();
    let original = read_config_snapshot(path).map_err(|_| ())?;
    let updated = model_bytes(
        settings,
        original.as_ref().map(|(contents, _)| contents.as_str()),
        model,
    )?;
    if let Some((contents, file)) = original {
        write_atomic_preserving_access(path, &updated, (contents.as_bytes(), file))
            .map_err(|_| ())?;
    } else {
        fs::create_dir_all(path.parent().ok_or(())?).map_err(|_| ())?;
        publish_new(path, &updated).map_err(|_| ())?;
    }
    (configured_model(settings).map_err(|_| ())?.as_deref() == Some(model))
        .then_some(())
        .ok_or(())
}
