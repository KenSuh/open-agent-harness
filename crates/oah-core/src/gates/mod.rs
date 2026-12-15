mod activity;
pub mod binding;
pub mod check;
pub mod guard;
mod inputs;
pub mod ledger;
pub mod status;
pub mod stop;
mod summary;
pub mod tools;

use crate::config::{ConfigError, SourceConfig, SourceTable, SourceValue, Value};
use std::path::{Path, PathBuf};

pub const STRUCTURAL_LABEL: &str = "structural only";

pub fn default_ledger(root: &Path, task: &str) -> PathBuf {
    root.join(".oah").join("tasks").join(task).join("GATES.md")
}

pub fn template_text(task: &str) -> String {
    include_str!("../../../../src/oah/templates/gates/GATES.md")
        .replace("\r\n", "\n")
        .replace("{task}", task)
}

pub fn valid_task(task: &str) -> bool {
    crate::intent::valid_id(task)
}

pub fn settings(root: &Path) -> Result<SourceTable, ConfigError> {
    let mut defaults = SourceTable::new();
    for (key, value) in [
        ("commit_ledgers", Value::Boolean(false)),
        ("stop_max_blocks", Value::Integer(6)),
        ("input_env", Value::Array(vec![])),
        ("check_timeout", Value::Integer(120)),
        ("stop_agents", Value::Array(vec![])),
    ] {
        defaults.insert(key, value.into());
    }
    SourceConfig::load(root)?.section("gates", &defaults)
}

pub fn input_env(settings: &SourceTable) -> Option<Vec<&str>> {
    let SourceValue::Value(value) = settings.get("input_env")? else {
        return None;
    };
    value
        .value()
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect()
}
