use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::config::{ConfigError, SourceConfig, SourceTable, SourceValue, Value as ConfigValue};
use crate::impact_order::CANDIDATE_LIMIT;

use super::super::canonical_json::{canonical, sha256_hex};
use super::super::jev_project::rerank_settings;
use super::{Error, Generator};

const RELEASE: &str = "1.7.14";
// The sorted *.py names and CRLF-normalized bytes at a02ace8a61a86562eced2d32a093739584f47150.
const RELEASE_SOURCE: &str = "f3fe17d14dafb6b984e9cbc80d526e20de9e71274de3fd1e00ebf89e600af0a4";
const MAP_KEYS: &[&str] = &[
    "history_limit",
    "min_needle",
    "kinds",
    "db_globs",
    "sql_dialect",
    "ledger_globs",
];

#[derive(PartialEq, Eq)]
pub(super) struct Settings {
    pub(super) ledger_globs: Vec<String>,
    pub(super) graph_file: String,
    pub(super) timeout: Duration,
    pub(super) lock_timeout: Duration,
    pub(super) refresh_default_branch: bool,
    pub(super) tool: String,
    pub(super) history_limit: usize,
    pub(super) kinds: Vec<(String, Vec<String>)>,
    pub(super) sql_dialect: String,
    pub(super) min_needle: usize,
    pub(super) max_ambiguity: usize,
    pub(super) cochange_commits: usize,
    pub(super) cochange_max_files: usize,
    pub(super) wiki_dirs: Vec<String>,
    pub(super) db_globs: Vec<String>,
    pub(super) limit: usize,
    pub(super) rerank: bool,
    pub(super) score_limit: Option<usize>,
    pub(super) fallback_checks: Vec<String>,
}

fn defaults() -> SourceTable {
    let raw = json!({
        "history_limit": 500, "cochange_commits": 20, "cochange_max_files": 50,
        "min_needle": 3, "max_ambiguity": 3, "limit": 50,
        "wiki_dirs": ["docs/wiki"], "graph_file": "graphify-out/graph.json",
        "db_globs": ["**/*.sql"], "sql_dialect": "standard",
        "ledger_globs": [".oah/tasks/*/GATES.md"], "rerank": false,
        "fallback_checks": [], "refresh_default_branch": true,
        "git_timeout": 300.0, "lock_timeout": 120.0,
        "kinds": [
            ["workflow", [".github/workflows/**", ".gitlab-ci.yml", ".circleci/**",
                "azure-pipelines.yml", "Jenkinsfile", "Makefile", "justfile", "noxfile.py", "tox.ini"]],
            ["migration", ["**/migrations/**", "**/migrate/**", "**/*.sql"]],
            ["test", ["tests/**", "test/**", "**/tests/**", "**/test_*.py", "**/*_test.*",
                "**/*.test.*", "**/*.spec.*"]],
            ["manifest", ["pyproject.toml", "setup.py", "setup.cfg", "uv.lock",
                "**/package.json", "**/package-lock.json", "**/Cargo.toml", "**/go.mod",
                "**/requirements*.txt", "**/Gemfile", "**/pom.xml", "**/build.gradle*", "**/*.lock"]],
            ["config", ["**/*.toml", "**/*.ini", "**/*.cfg", "**/*.yaml", "**/*.yml",
                "**/*.json", "**/.*rc", "**/*.conf"]],
            ["doc", ["**/*.md", "**/*.rst", "**/*.txt", "**/*.adoc", "docs/**"]]
        ]
    });
    let mut table = SourceTable::new();
    for (key, item) in raw.as_object().expect("Impact defaults are a table") {
        table.insert(key, config_value(item).into());
    }
    table
}

fn config_value(value: &Value) -> ConfigValue {
    match value {
        Value::Number(n) => n.as_i64().map_or_else(
            || ConfigValue::Float(n.as_f64().expect("Impact timeout default is finite")),
            ConfigValue::Integer,
        ),
        Value::String(s) => ConfigValue::String(s.clone()),
        Value::Bool(b) => ConfigValue::Boolean(*b),
        Value::Array(items) => ConfigValue::Array(items.iter().map(config_value).collect()),
        _ => unreachable!("Impact defaults contain only scalars and arrays"),
    }
}

fn json_value(value: &ConfigValue) -> Result<Value, Error> {
    match value {
        ConfigValue::Integer(n) => Ok(json!(n)),
        ConfigValue::String(s) => Ok(json!(s)),
        ConfigValue::Array(items) => items.iter().map(json_value).collect(),
        _ => Err(Error::Config),
    }
}

fn invalid(key: &str, expected: &str) -> Error {
    Error::ConfigValue(ConfigError::invalid(format!(
        "[impact] {key} must be {expected}; fix .oah/config.toml or remove the key to use the default"
    )))
}

fn strings(value: &ConfigValue, key: &str) -> Result<Vec<String>, Error> {
    value
        .as_array()
        .ok_or_else(|| invalid(key, "an array of strings"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid(key, "an array of strings"))
        })
        .collect()
}

pub(super) fn read(
    bytes: Vec<u8>,
    generator: Generator,
    path: Option<&Path>,
) -> Result<Settings, Error> {
    let source = SourceConfig::parse(bytes, path, None).map_err(Error::ConfigValue)?;
    let score_limit = rerank_settings(&source).ok().and_then(|table| {
        let get = |key| match table.get(key) {
            Some(SourceValue::Value(leaf)) => Some(leaf.value()),
            _ => None,
        };
        if get("enabled")?.as_bool() != Some(true) || get("provider")?.as_str()?.trim().is_empty() {
            return None;
        }
        Some(
            get("max_candidates")?
                .as_integer()
                .and_then(|value| usize::try_from(value).ok())
                .filter(|limit| (1..=CANDIDATE_LIMIT).contains(limit))
                .unwrap_or(CANDIDATE_LIMIT),
        )
    });
    let data = source
        .impact_section(&defaults())
        .map_err(Error::ConfigValue)?;
    let get = |key| match data.get(key) {
        Some(SourceValue::Value(leaf)) => Ok(leaf.value()),
        _ => Err(Error::Config),
    };
    let integer = |key| -> Result<usize, Error> {
        let minimum = i64::from(key != "limit");
        let value = get(key)?.as_integer().filter(|n| *n >= minimum);
        let n = value.ok_or_else(|| {
            invalid(
                key,
                if key == "limit" {
                    "zero or a positive integer"
                } else {
                    "a positive integer"
                },
            )
        })?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    };
    for key in [
        "history_limit",
        "cochange_commits",
        "cochange_max_files",
        "min_needle",
        "max_ambiguity",
        "limit",
    ] {
        integer(key)?;
    }
    let seconds = |key| {
        let invalid = || invalid(key, "a positive number of seconds");
        let value = get(key)?;
        let n = match value {
            ConfigValue::Integer(n) => *n as f64,
            ConfigValue::Float(n) => *n,
            _ => return Err(invalid()),
        };
        if n.is_nan() || n <= 0.0 {
            return Err(invalid());
        }
        Ok(n)
    };
    let timeout = Duration::from_secs_f64(seconds("git_timeout")?.min(900.0));
    let lock_timeout = Duration::from_secs_f64(seconds("lock_timeout")?.min(300.0));
    let wiki_dirs = strings(get("wiki_dirs")?, "wiki_dirs")?;
    let db_globs = strings(get("db_globs")?, "db_globs")?;
    let ledger_globs = strings(get("ledger_globs")?, "ledger_globs")?;
    let sql_dialect = get("sql_dialect")?
        .as_str()
        .filter(|dialect| matches!(*dialect, "standard" | "postgres" | "mysql" | "sqlite"))
        .ok_or_else(|| {
            invalid(
                "sql_dialect",
                r#"one of "standard", "postgres", "mysql", "sqlite""#,
            )
        })?
        .to_owned();
    let invalid_kinds = || invalid("kinds", r#"an array of ["kind", ["glob", ...]] pairs"#);
    let kinds = get("kinds")?
        .as_array()
        .ok_or_else(invalid_kinds)?
        .iter()
        .map(|pair| {
            let Some([kind, patterns]) = pair.as_array() else {
                return Err(invalid_kinds());
            };
            Ok((
                kind.as_str().ok_or_else(invalid_kinds)?.to_owned(),
                strings(patterns, "kinds").map_err(|_| invalid_kinds())?,
            ))
        })
        .collect::<Result<_, _>>()?;
    let settings = MAP_KEYS
        .iter()
        .map(|&key| Ok((key.to_owned(), json_value(get(key)?)?)))
        .collect::<Result<Map<_, _>, Error>>()?;
    let identity = match generator {
        Generator::Oah1_7_14 => json!({
            "version": RELEASE, "schema": 2, "source": RELEASE_SOURCE, "settings": settings,
        }),
        Generator::Rust { revision } if !revision.is_empty() && revision.len() <= 256 => json!({
            "generator": "rust", "revision": revision, "schema": 2, "settings": settings,
        }),
        Generator::Rust { .. } => return Err(Error::Config),
    };
    Ok(Settings {
        ledger_globs,
        graph_file: get("graph_file")?.as_str().ok_or(Error::Config)?.to_owned(),
        timeout,
        lock_timeout,
        refresh_default_branch: get("refresh_default_branch")?
            .as_bool()
            .ok_or(Error::Config)?,
        tool: sha256_hex(canonical(&identity).as_bytes()),
        history_limit: integer("history_limit")?,
        kinds,
        sql_dialect,
        min_needle: integer("min_needle")?,
        max_ambiguity: integer("max_ambiguity")?,
        cochange_commits: integer("cochange_commits")?,
        cochange_max_files: integer("cochange_max_files")?,
        wiki_dirs,
        db_globs,
        limit: integer("limit")?,
        rerank: get("rerank")?.as_bool().ok_or(Error::Config)?,
        score_limit,
        fallback_checks: strings(get("fallback_checks")?, "fallback_checks")?,
    })
}
