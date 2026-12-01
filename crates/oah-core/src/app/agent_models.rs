use super::agent_checks::{
    config_home, gemini_home, opencode_config, read_config, read_config_snapshot,
};
use crate::agents::{Probe, Resolution, antigravity, copilot, detect, installed};
use crate::config::{AgentId, ConfigFile};
use crate::dto::{
    AgentMaintenanceAction as Action, AgentMaintenanceReason as Reason,
    AgentMaintenanceResult as ResultDto, AgentMaintenanceState as State, AgentModelDto,
    CapabilityCheckReason,
};
use crate::fsx::{publish_new, write_atomic_with_permissions};
use crate::paths::Env;
use serde_json::Value;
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
        .filter(|current| models.iter().any(|model| &model.id == current));
    ResultDto {
        models,
        current_model,
        model_configurable: Some(valid_model_settings(probe.env(), id) == Ok(true)),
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
            } else if output
                .lines()
                .any(|line| line.contains("--model ") && line.contains("[string]"))
            {
                ["auto", "pro", "flash", "flash-lite"]
                    .into_iter()
                    .map(|alias| (alias.to_owned(), alias == "auto"))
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
        Cursor => return Ok(None),
    };
    Ok(Some(Settings::Json(folder.join("settings.json"), table)))
}

fn configured_model(settings: &Settings) -> Result<Option<String>, ()> {
    let Some(original) = read_config(settings.path()).map_err(|_| ())? else {
        return Ok(None);
    };
    match settings {
        Settings::Toml(path) => {
            let doc = ConfigFile::from_bytes(path, Some(original.into_bytes())).map_err(|_| ())?;
            let toml = toml_edit::ImDocument::parse(doc.text()).map_err(|_| ())?;
            Ok(toml
                .get("model")
                .and_then(toml_edit::Item::as_str)
                .map(str::to_owned))
        }
        Settings::Json(_, group) => {
            let json: Value =
                serde_json::from_str(original.trim_start_matches('\u{feff}')).map_err(|_| ())?;
            let model = match group {
                Some(name) => json.get(*name).and_then(|group| group.get("name")),
                None => json.get("model"),
            };
            Ok(model.and_then(Value::as_str).map(str::to_owned))
        }
    }
}

pub(super) fn valid_model_settings(env: &Env, id: AgentId) -> Result<bool, CapabilityCheckReason> {
    let Some(settings) = model_settings(env, id)? else {
        return Ok(false);
    };
    let original = read_config(settings.path())?;
    model_bytes(&settings, original.as_deref(), "auto")
        .map(|_| true)
        .map_err(|_| CapabilityCheckReason::InvalidConfiguration)
}

fn model_bytes(settings: &Settings, original: Option<&str>, model: &str) -> Result<Vec<u8>, ()> {
    let path = settings.path();
    let updated = match settings {
        Settings::Toml(_) => {
            let file = ConfigFile::from_bytes(path, original.map(|s| s.as_bytes().to_vec()))
                .map_err(|_| ())?;
            file.with_root_string("model", model).map_err(|_| ())?
        }
        Settings::Json(_, group) => {
            let mut value = match original {
                Some(text) => serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
                    .map_err(|_| ())?,
                None => serde_json::json!({}),
            };
            let root = value.as_object_mut().ok_or(())?;
            match group {
                Some(group) => {
                    let model_group = root.entry(*group).or_insert_with(|| serde_json::json!({}));
                    model_group
                        .as_object_mut()
                        .ok_or(())?
                        .insert("name".to_owned(), Value::String(model.to_owned()));
                }
                None => {
                    root.insert("model".to_owned(), Value::String(model.to_owned()));
                }
            }
            let mut bytes = serde_json::to_vec_pretty(&value).map_err(|_| ())?;
            bytes.push(b'\n');
            if original.is_some_and(|s| s.starts_with('\u{feff}')) {
                bytes.splice(..0, [0xef, 0xbb, 0xbf]);
            }
            bytes
        }
    };
    (updated.len() <= 1024 * 1024).then_some(updated).ok_or(())
}

fn save_model(settings: &Settings, model: &str) -> Result<(), ()> {
    let path = settings.path();
    let original = read_config_snapshot(path).map_err(|_| ())?;
    let updated = model_bytes(
        settings,
        original.as_ref().map(|(contents, _)| contents.as_str()),
        model,
    )?;
    if let Some((_, permissions)) = &original {
        if read_config_snapshot(path).map_err(|_| ())? != original {
            return Err(());
        }
        write_atomic_with_permissions(path, &updated, permissions).map_err(|_| ())?;
    } else {
        fs::create_dir_all(path.parent().ok_or(())?).map_err(|_| ())?;
        publish_new(path, &updated).map_err(|_| ())?;
    }
    (configured_model(settings)?.as_deref() == Some(model))
        .then_some(())
        .ok_or(())
}
