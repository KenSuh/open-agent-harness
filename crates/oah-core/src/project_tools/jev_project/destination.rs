use super::super::jev_device_keys::KEY_NAME;
use crate::config::{SourceConfig, SourceTable, SourceValue, Table, Value};
use crate::dto::{JevDestination, JevDestinationKind};
use crate::net::jev_probe::URL;
use serde::{Deserialize, Serialize};
use std::net::Ipv6Addr;
use std::path::Path;
use unicode_general_category::{GeneralCategory as Category, get_general_category};
use unicode_normalization::UnicodeNormalization;

#[derive(Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub(super) url: String,
    pub(super) key_name: String,
    pub(super) model: String,
}

pub(super) struct Settings {
    pub(super) binding: Binding,
    pub(super) official: bool,
    pub(super) allows_auto: bool,
    pub(super) allows_auto_impact: bool,
}

impl Settings {
    pub(super) fn read(root: &Path) -> Result<Self, &'static str> {
        let invalid = |_| "config-invalid";
        let config = SourceConfig::load(root).map_err(invalid)?;
        let merged = super::rerank_settings(&config).map_err(invalid)?;
        Self::from_config(&config, &merged)
    }

    pub(super) fn from_config(
        config: &SourceConfig,
        merged: &SourceTable,
    ) -> Result<Self, &'static str> {
        let settings = &config.file().values();
        let (binding, official) = destination(merged)?;
        let provider = text(merged, "provider", "");
        let impact_is_table = settings
            .get("impact")
            .is_none_or(|value| matches!(value, Value::Table(_)));
        Ok(Self {
            binding,
            official,
            allows_auto: impact_is_table
                && permits(config, "rerank", "enabled")
                && matches!(provider.as_str(), "" | "typesafe"),
            allows_auto_impact: permits(config, "impact", "rerank"),
        })
    }

    pub(super) fn reply(&self) -> JevDestination {
        JevDestination {
            kind: if self.official {
                JevDestinationKind::Official
            } else {
                JevDestinationKind::Custom
            },
            url: self.binding.url.clone(),
            model: self.binding.model.clone(),
        }
    }
}

pub(super) fn permits(config: &SourceConfig, section: &str, key: &str) -> bool {
    match config.file().values().get(section) {
        None => true,
        Some(Value::Table(table)) => table
            .get(key)
            .is_none_or(|value| matches!(value, Value::Boolean(true))),
        Some(_) => false,
    }
}

pub(super) fn destination(merged: &SourceTable) -> Result<(Binding, bool), &'static str> {
    let Some(SourceValue::Table(target)) = merged.get("typesafe") else {
        unreachable!()
    };
    let binding = Binding {
        url: text(target, "url", URL),
        key_name: text(target, "key_name", KEY_NAME),
        model: text(target, "model", "jev-latest"),
    };
    let official = check_destination(&binding).ok_or("destination")?;
    Ok((binding, official))
}

pub(super) fn text(table: &SourceTable, key: &str, default: &str) -> String {
    match table.get(key) {
        Some(SourceValue::Value(value)) => match value.value() {
            Value::String(text) if !text.is_empty() => text.clone(),
            _ => default.into(),
        },
        _ => default.into(),
    }
}

pub(super) fn defaults() -> Table {
    fn table(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Table {
        let mut result = Table::new();
        for (key, value) in entries {
            result.insert(key, value);
        }
        result
    }

    let typesafe = table([
        ("url", Value::from(URL)),
        ("model", Value::from("jev-latest")),
        ("key_name", Value::from(KEY_NAME)),
    ]);
    let judgement = table([
        ("enabled", Value::Boolean(false)),
        ("send_design_text", Value::Boolean(false)),
        ("send_task_text", Value::Boolean(false)),
        ("yes", Value::Float(0.7)),
        ("no", Value::Float(0.3)),
        ("choice_min", Value::Float(0.6)),
        ("level_min", Value::Float(0.5)),
        ("cache_hours", Value::Float(24.0)),
        ("max_questions", Value::Integer(32)),
        ("max_state_chars", Value::Integer(16_000)),
    ]);
    table([
        ("enabled", Value::Boolean(false)),
        ("provider", Value::from("")),
        ("timeout_seconds", Value::Float(10.0)),
        ("max_candidates", Value::Integer(50)),
        ("difficulty_min_confidence", Value::Float(0.6)),
        ("circuit_failures", Value::Integer(5)),
        ("circuit_open_seconds", Value::Integer(600)),
        ("max_requests_per_day", Value::Integer(0)),
        ("typesafe", Value::Table(typesafe)),
        ("judgement", Value::Table(judgement)),
    ])
}

fn check_destination(binding: &Binding) -> Option<bool> {
    let Binding {
        url,
        key_name,
        model,
    } = binding;
    let mut name = key_name.bytes();
    let first = name.next()?;
    if key_name.len() > 64
        || !(first.is_ascii_alphabetic() || first == b'_')
        || !name.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        || !printable(url, 512)
        || !printable(model, 128)
    {
        return None;
    }
    if url == URL && key_name == KEY_NAME {
        return Some(true);
    }
    let (scheme, rest) = url.trim_start_matches(' ').split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = host(authority)?;
    let loopback = ["127.0.0.1", "localhost", "::1"]
        .iter()
        .any(|name| host.eq_ignore_ascii_case(name));
    if loopback && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return Some(false);
    }
    (scheme.eq_ignore_ascii_case("https")
        && !authority.contains('@')
        && !url.contains(['?', '#'])
        && !key_name.eq_ignore_ascii_case(KEY_NAME))
    .then_some(false)
}

fn host(authority: &str) -> Option<&str> {
    if authority
        .chars()
        .filter(|c| !":@?#".contains(*c))
        .nfkc()
        .any(|c| "/:@?#".contains(c))
    {
        return None;
    }
    let address = authority.rsplit('@').next()?;
    let host = if let Some(bracketed) = address.strip_prefix('[') {
        let (host, remainder) = bracketed.split_once(']')?;
        if !remainder.is_empty() && !remainder.starts_with(':') {
            return None;
        }
        let ipv6 = host.split_once('%').map_or(host, |(ip, _)| ip);
        let ipv_future = host
            .strip_prefix('v')
            .and_then(|text| text.split_once('.'))
            .is_some_and(|(version, name)| {
                !name.is_empty()
                    && !version.is_empty()
                    && version.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
        if !ipv_future && ipv6.parse::<Ipv6Addr>().is_err() {
            return None;
        }
        host
    } else {
        if authority.contains(['[', ']']) {
            return None;
        }
        address.split(':').next()?
    };
    (!host.is_empty()).then_some(host)
}

fn printable(text: &str, limit: usize) -> bool {
    !text.is_empty()
        && text.chars().count() <= limit
        && text.chars().all(|c| {
            c == ' '
                || !matches!(
                    get_general_category(c),
                    Category::Control
                        | Category::Format
                        | Category::Surrogate
                        | Category::PrivateUse
                        | Category::Unassigned
                        | Category::SpaceSeparator
                        | Category::LineSeparator
                        | Category::ParagraphSeparator
                )
        })
}
