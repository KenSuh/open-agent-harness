use super::body::{SkillsForBlock, is_workflow_heading, render_sections};
use super::plan::plan_using;
use super::sync::{SOURCE_EN, SOURCE_KO, sync_plan};
use super::{
    AGENTS_MD, BlockBodies, CLAUDE_MD, LOCAL_RULES, Lang, RulesErrorKind, RulesFiles, SyncPlan,
    render_block,
};
use crate::config::{
    AgentId, BUILTIN_SECTIONS, ConfigError, Difficulty, Section, SectionKind, SourceConfig, Table,
    Value, default_agent, is_section_id,
};
use crate::error::{Error, python_utf8_error};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub fn plan_public_sync(root: &Path, lang: Option<&str>) -> Result<SyncPlan, Error> {
    let files = RulesFiles::read(root)?;
    let mut config = None;
    let rules = plan_using(
        &files,
        lang,
        |lang, local, eol, heading| -> Result<_, Error> {
            let bodies = if heading.is_some_and(is_workflow_heading) {
                let source = config.insert(SourceConfig::load(root)?);
                workflow_bodies(source.file().values())?
            } else {
                BlockBodies {
                    en: SOURCE_EN.replace("\r\n", "\n"),
                    ko: SOURCE_KO.replace("\r\n", "\n"),
                }
            };
            Ok(render_block(lang, &bodies, local, eol)?)
        },
    )
    .map_err(|error| public_encoding(error, &files))?;
    Ok(sync_plan(
        root,
        &files,
        rules,
        Vec::new(),
        config.as_ref().map(SourceConfig::file),
    )?)
}

fn public_encoding(mut error: Error, files: &RulesFiles) -> Error {
    if let Error::Rules(rules) = &mut error
        && rules.kind == RulesErrorKind::Encoding
        && let Some((name, _)) = rules.message.split_once(" is not valid UTF-8")
        && let Some(bytes) = match name {
            AGENTS_MD => files.agents.bytes(),
            CLAUDE_MD => files.claude.bytes(),
            LOCAL_RULES => files.local_rules.as_deref(),
            _ => None,
        }
        && let Err(decode) = std::str::from_utf8(bytes)
    {
        rules.message = format!(
            "{name} is not valid UTF-8 ({}); save it as UTF-8 and retry",
            python_utf8_error(bytes, decode)
        );
    }
    error
}

fn invalid(key: &str) -> ConfigError {
    ConfigError::invalid(format!(
        "check {key} in .oah/config.toml, then retry the rules command"
    ))
}

fn strings(
    value: Option<&Value>,
    key: &str,
    defaults: &[&str],
) -> Result<Vec<String>, ConfigError> {
    match value {
        None => Ok(defaults.iter().map(ToString::to_string).collect()),
        Some(value) => value
            .as_array()
            .ok_or_else(|| invalid(key))?
            .iter()
            .map(|item| item.as_str().map(str::to_owned).ok_or_else(|| invalid(key)))
            .collect(),
    }
}

fn workflow_bodies(values: &Table) -> Result<BlockBodies, ConfigError> {
    let empty = Table::new();
    let table = |key: &str| match values.get(key) {
        None => Ok(&empty),
        Some(value) => value.as_table().ok_or_else(|| invalid(key)),
    };
    let sections = table("sections")?;
    let stages = table("stages")?;
    let order = strings(sections.get("order"), "sections.order", &BUILTIN_SECTIONS)?;
    let mut seen = BTreeSet::new();
    if order
        .iter()
        .any(|id| !is_section_id(id) || !seen.insert(id.as_str()))
    {
        return Err(invalid("sections.order"));
    }
    let legacy = ["initial", "correction"]
        .iter()
        .any(|key| stages.contains_key(key))
        && !["plan", "build", "fix"]
            .iter()
            .any(|key| stages.contains_key(key));
    let mut assigned = BTreeMap::new();
    for (key, value) in stages.iter() {
        let keys: &[&str] = match (legacy, key) {
            (true, "initial") => &["plan", "build"],
            (true, "correction") => &["fix"],
            _ if seen.contains(key) => &[key],
            _ => continue,
        };
        let agent = value
            .as_str()
            .and_then(AgentId::parse)
            .filter(|id| id.can_own_section())
            .ok_or_else(|| invalid(&format!("stages.{key}")))?;
        assigned.extend(keys.iter().map(|&section| (section, agent)));
    }
    let mut ordered = Vec::new();
    for id in order {
        let (default_label, peers): (&str, &[&str]) = match id.as_str() {
            "plan" => ("Plan & Clarify", &[]),
            "build" => ("Write Code", &[]),
            "review" => ("Code Review", &["build"]),
            "fix" => ("Fix Issues", &[]),
            _ => (&id, &[]),
        };
        let fields = sections
            .get(&id)
            .and_then(Value::as_table)
            .unwrap_or(&empty);
        let key = |name| format!("sections.{id}.{name}");
        let label = match fields.get("label") {
            Some(value) => value.as_str().ok_or_else(|| invalid(&key("label")))?,
            None => default_label,
        };
        let independent_of = strings(fields.get("independent_of"), &key("independent_of"), peers)?;
        if independent_of.iter().any(|peer| !is_section_id(peer)) {
            return Err(invalid(&key("independent_of")));
        }
        let skills = strings(fields.get("skills"), &key("skills"), &[])?;
        ordered.push(Section {
            label: label.to_owned(),
            id,
            kind: SectionKind::Implementation,
            difficulty: Difficulty::FromKind,
            skills,
            independent_of,
        });
    }
    let skills = SkillsForBlock::from_sections(&ordered, Vec::new());
    let render = |lang| {
        render_sections(
            &ordered,
            |id| assigned.get(id).copied().or_else(|| default_agent(id)),
            &skills,
            lang,
        )
    };
    Ok(BlockBodies {
        en: render(Lang::En),
        ko: render(Lang::Ko),
    })
}
