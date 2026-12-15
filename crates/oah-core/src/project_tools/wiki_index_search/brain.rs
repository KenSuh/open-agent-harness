use std::path::{Component, Path};

use serde_json::Value;

use crate::fsx::skill_publish::{Content, Folder};

use super::super::super::wiki_index_status::Problem;
use super::super::super::wiki_ollama_metadata::model_names;
use super::super::super::wiki_state_decode::decode_state_record;
use super::super::USAGE;

const NOT_LOCAL: Problem = ("OAH_WIKI_INDEX_NOT_LOCAL", USAGE.1);
const CONFIG_LIMIT: usize = 1 << 20;

pub(super) fn check(home: &Folder, home_path: &Path, model: &Value) -> Result<(), Problem> {
    let config_dir = home.working_folder(".gbrain").map_err(|_| NOT_LOCAL)?;
    let Content::Bytes(bytes) = config_dir
        .read_working_file("config.json", CONFIG_LIMIT as u64)
        .map_err(|_| NOT_LOCAL)?
    else {
        return Err(NOT_LOCAL);
    };
    let config = decode_state_record(&bytes, CONFIG_LIMIT).map_err(|_| NOT_LOCAL)?;
    let model_name = model["name"].as_str().ok_or(NOT_LOCAL)?;
    let (_, resolved) = model_names(model_name).map_err(|_| NOT_LOCAL)?;
    let dimensions = model["dimensions"]
        .as_u64()
        .filter(|size| (1..=65536).contains(size))
        .ok_or(NOT_LOCAL)?;
    let configured_dimensions = &config["embedding_dimensions"];
    if config["engine"].as_str() != Some("pglite")
        || present(&config["database_url"])
        || config["embedding_model"].as_str() != Some(format!("ollama:{model_name}").as_str())
        || model["resolved"].as_str() != Some(resolved.as_ref())
        || (configured_dimensions.as_u64() != Some(dimensions)
            && configured_dimensions.as_str() != Some(dimensions.to_string().as_str()))
        || has_credential(&config)
    {
        return Err(NOT_LOCAL);
    }
    let database = config["database_path"]
        .as_str()
        .map(Path::new)
        .ok_or(NOT_LOCAL)?;
    let relative = database.strip_prefix(home_path).ok();
    #[cfg(windows)]
    let relative = relative.or_else(|| {
        // The released runner can store the resolved spelling of an aliased OAH_HOME.
        let canonical = home_path.canonicalize().ok()?;
        let relative = database
            .strip_prefix(&canonical)
            .or_else(|_| database.strip_prefix(crate::paths::simplify_verbatim(canonical.clone())))
            .ok()?;
        Folder::open_bound(&canonical, home.handle().try_clone().ok()?).ok()?;
        Some(relative)
    });
    let relative = relative.ok_or(NOT_LOCAL)?;
    if relative.as_os_str().is_empty() {
        return Err(NOT_LOCAL);
    }
    relative
        .components()
        .try_fold(home.clone(), |directory, component| {
            let Component::Normal(name) = component else {
                return Err(NOT_LOCAL);
            };
            directory
                .working_folder(name.to_str().ok_or(NOT_LOCAL)?)
                .map_err(|_| NOT_LOCAL)
        })?;
    Ok(())
}

fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(values) => !values.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

fn has_credential(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            let key = key.to_ascii_lowercase();
            (present(value)
                && !value.is_object()
                && ["apikey", "api_key", "token", "secret", "password"]
                    .iter()
                    .any(|term| key.contains(term)))
                || has_credential(value)
        }),
        Value::Array(values) => values.iter().any(has_credential),
        _ => false,
    }
}
