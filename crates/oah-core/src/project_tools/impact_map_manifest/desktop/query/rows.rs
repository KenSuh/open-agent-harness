use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use regex::RegexSet;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Error, clip};
use crate::impact_rows::Row;
use crate::intent::python_repr;
use crate::project_tools::impact_map_manifest::{settings::Settings, store::MAP_LIMIT};
use crate::project_tools::runner::{QueryAmbiguous, QueryBinding as Binding, QueryLayer as Layer};
use crate::tasks::CancelToken;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::project_tools::impact_map_manifest) enum Via {
    Path,
    Basename,
    Stem,
}

impl Via {
    fn word(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Basename => "basename",
            Self::Stem => "stem",
        }
    }
}

pub(in crate::project_tools::impact_map_manifest) fn needles(
    path: &str,
    min: usize,
) -> Vec<(&str, Via)> {
    if path.is_empty() || path.contains(['\n', '\r', '\0']) {
        return Vec::new();
    }
    let name = path
        .rsplit('/')
        .next()
        .expect("a path has a last component");
    let stem = name.split('.').next().expect("a name has a stem");
    let mut out = vec![(path, Via::Path)];
    if name != path && name.chars().count() >= min {
        out.push((name, Via::Basename));
    }
    if !stem.is_empty() && stem != name && stem.chars().count() >= min {
        out.push((stem, Via::Stem));
    }
    out
}

pub(super) struct Rows<'a> {
    target: &'a str,
    cancel: &'a CancelToken,
    deadline: Instant,
    rows: Vec<Row>,
    remaining: usize,
}

impl<'a> Rows<'a> {
    pub(super) fn new(target: &'a str, cancel: &'a CancelToken, deadline: Instant) -> Self {
        Self {
            target,
            cancel,
            deadline,
            rows: Vec::new(),
            remaining: MAP_LIMIT,
        }
    }

    pub(super) fn check(&self) -> Result<(), Error> {
        self.cancel.check().map_err(|_| Error::Cancelled)?;
        if Instant::now() >= self.deadline {
            return Err(Error::TimedOut);
        }
        Ok(())
    }

    pub(super) fn as_slice(&self) -> &[Row] {
        &self.rows
    }

    pub(super) fn clear_gates(&mut self) {
        self.rows.clear();
        self.remaining = MAP_LIMIT;
    }

    pub(super) fn push(
        &mut self,
        binding: Binding,
        layer: Layer,
        kind: &str,
        (source, line): (&str, Option<u64>),
        detail: &str,
        score: usize,
    ) -> Result<(), Error> {
        self.check()?;
        let bytes = std::mem::size_of::<Row>()
            + kind.len()
            + source.len()
            + self.target.len()
            + detail.len();
        self.remaining = self.remaining.checked_sub(bytes).ok_or(Error::Limit)?;
        self.rows.push(Row {
            binding,
            layer,
            kind: kind.into(),
            source: source.into(),
            line: line.map(Into::into),
            target: self.target.into(),
            detail: detail.into(),
            score: score.into(),
        });
        Ok(())
    }

    pub(super) fn lexical(
        &mut self,
        data: &Value,
        files: &Map<String, Value>,
        settings: &Settings,
        target_needles: &[(&str, Via)],
    ) -> Result<Vec<QueryAmbiguous>, Error> {
        let mut owners = vec![0; target_needles.len()];
        for path in files.keys() {
            self.check()?;
            for (needle, _) in needles(path, settings.min_needle) {
                if let Some(index) = target_needles
                    .iter()
                    .position(|(wanted, _)| *wanted == needle)
                {
                    owners[index] += 1;
                }
            }
        }
        let mut ambiguous = Vec::new();
        let mut strong = BTreeMap::new();
        let mut weak = BTreeMap::new();
        let wiki: BTreeSet<_> = settings
            .wiki_dirs
            .iter()
            .map(|path| path.trim_end_matches('/'))
            .collect();
        for (&(needle, via), owners) in target_needles.iter().zip(owners) {
            if via != Via::Path && owners > settings.max_ambiguity {
                ambiguous.push(QueryAmbiguous {
                    name: clip(needle, 200),
                    files: owners as u64,
                });
                continue;
            }
            for hit in array(&data["hits"][needle])? {
                self.check()?;
                let (source, line, flag) =
                    <(&str, u64, &str)>::deserialize(hit).map_err(|_| Error::Io)?;
                if source == self.target {
                    continue;
                }
                let binding = match flag {
                    "pin" if via != Via::Stem => Binding::Pin,
                    "exec" if via != Via::Stem => Binding::Exec,
                    _ if via == Via::Path || flag == "wikilink" => Binding::Link,
                    _ => Binding::Mention,
                };
                let layer = if wiki.contains(source)
                    || source
                        .match_indices('/')
                        .any(|(end, _)| wiki.contains(&source[..end]))
                {
                    Layer::Wiki
                } else {
                    Layer::Lexical
                };
                let key = (layer, source);
                if binding <= Binding::Exec {
                    let entry = strong
                        .entry(key)
                        .or_insert_with(BTreeMap::new)
                        .entry(line)
                        .or_insert((binding, via));
                    if binding < entry.0 {
                        *entry = (binding, via);
                    }
                } else {
                    let (best, lines) = weak
                        .entry(key)
                        .or_insert(((binding, line, via), BTreeSet::new()));
                    lines.insert(line);
                    if (binding, line) < (best.0, best.1) {
                        *best = (binding, line, via);
                    }
                }
            }
        }
        for (&(layer, source), commands) in &strong {
            for (&line, &(binding, via)) in commands {
                self.push(
                    binding,
                    layer,
                    kind(files, source, "code"),
                    (source, Some(line)),
                    via.word(),
                    1,
                )?;
            }
        }
        for ((layer, source), ((binding, line, via), lines)) in weak {
            if strong.contains_key(&(layer, source)) {
                continue;
            }
            let detail = if lines.len() == 1 {
                via.word().to_owned()
            } else {
                format!("{}, {} lines", via.word(), lines.len())
            };
            self.push(
                binding,
                layer,
                kind(files, source, "code"),
                (source, Some(line)),
                &detail,
                lines.len(),
            )?;
        }
        Ok(ambiguous)
    }

    pub(super) fn cochange(
        &mut self,
        data: &Value,
        files: &Map<String, Value>,
        settings: &Settings,
    ) -> Result<(), Error> {
        let mut counts = BTreeMap::new();
        let mut touched = 0;
        let mut considered = 0;
        for change in array(&data["history"])? {
            self.check()?;
            let names = change[1].as_array().ok_or(Error::Io)?;
            if !names.iter().any(|name| name.as_str() == Some(self.target)) {
                continue;
            }
            touched += 1;
            if names.len() <= settings.cochange_max_files {
                considered += 1;
                for name in names.iter().filter_map(Value::as_str) {
                    if name != self.target && files.contains_key(name) {
                        *counts.entry(name).or_default() += 1;
                    }
                }
            }
            if touched == settings.cochange_commits {
                break;
            }
        }
        for (name, count) in counts {
            let detail = format!("changed together in {count} of {considered} commits");
            self.push(
                Binding::Mention,
                Layer::Cochange,
                kind(files, name, "code"),
                (name, None),
                &detail,
                count,
            )?;
        }
        Ok(())
    }

    pub(super) fn graph(&mut self, graph: &Value, files: &Map<String, Value>) -> Result<(), Error> {
        let mut paths = BTreeMap::new();
        for node in array(&graph["nodes"])? {
            self.check()?;
            if let Some(path) = super::super::node_path(node) {
                paths.insert(node["id"].as_str().expect("validated graph node"), path);
            }
        }
        let mut neighbours = BTreeMap::<&str, BTreeSet<String>>::new();
        for edge in array(graph.get("links").unwrap_or(&graph["edges"]))? {
            self.check()?;
            let path = |key: &str| paths.get(edge[key].as_str().expect("validated graph endpoint"));
            let (Some(source), Some(target)) = (path("source"), path("target")) else {
                continue;
            };
            let neighbour = if source == self.target {
                target
            } else if target == self.target {
                source
            } else {
                continue;
            };
            if neighbour == self.target || !files.contains_key(neighbour) {
                continue;
            }
            let relation = [&edge["relation"], &edge["label"]]
                .into_iter()
                .find(|value| super::super::truthy(value))
                .map_or_else(String::new, |value| {
                    value
                        .as_str()
                        .map_or_else(|| graph_relation(value), str::to_owned)
                });
            neighbours.entry(neighbour).or_default().insert(relation);
        }
        for (name, relations) in neighbours {
            let named = relations
                .iter()
                .filter(|name| !name.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let detail = if named.is_empty() {
                "graph neighbour".into()
            } else {
                format!("graph neighbour ({named})")
            };
            self.push(
                Binding::Mention,
                Layer::Graph,
                kind(files, name, "code"),
                (name, None),
                &detail,
                relations.len(),
            )?;
        }
        Ok(())
    }

    pub(super) fn db_entity(
        &mut self,
        data: &Value,
        settings: &Settings,
    ) -> Result<Option<&'static str>, Error> {
        let db = &data["db"];
        if !super::super::truthy(db) {
            return Ok(Some("OAH_IMPACT_DB_UNAVAILABLE"));
        }
        let Some(info) = db["entities"].get(self.target) else {
            return Ok(Some("OAH_IMPACT_UNKNOWN_ENTITY"));
        };
        let db = Db::new(data, settings)?;
        let info = DbEntity::deserialize(info).map_err(|_| Error::Io)?;
        for &(file, line, op) in &info.events {
            self.db_row(&db, Binding::Link, file, Some(line), op)?;
        }
        for &(name, file, line) in &info.indexes {
            self.db_row(
                &db,
                Binding::Link,
                file,
                Some(line),
                &format!("index {name}"),
            )?;
        }
        for link in array(&data["db"]["links"])? {
            self.check()?;
            let (source, target, relation, file, line) =
                <(&str, &str, &str, &str, Option<u64>)>::deserialize(link)
                    .map_err(|_| Error::Io)?;
            if target == self.target {
                self.db_row(
                    &db,
                    Binding::Link,
                    file,
                    line,
                    &format!("{relation} by {source}"),
                )?;
            } else if source == self.target {
                self.db_row(
                    &db,
                    Binding::Mention,
                    file,
                    line,
                    &format!("{relation} from {source} to {target}"),
                )?;
            }
        }
        for (source, (line, count)) in db.refs(info.name, self)? {
            self.db_ref(&db, source, line, "code-ref", count)?;
        }
        Ok(None)
    }

    pub(super) fn db_path(&mut self, data: &Value, settings: &Settings) -> Result<(), Error> {
        if !super::super::truthy(&data["db"]) {
            return Ok(());
        }
        let db = Db::new(data, settings)?;
        let is_sql = db.files.contains_key(self.target) && db.sql.is_match(self.target);
        let mut referenced = BTreeSet::new();
        if !is_sql && let Some(hits) = data["db_hits"].as_object() {
            for (name, hits) in hits {
                self.check()?;
                if array(hits)?
                    .iter()
                    .any(|hit| hit[0].as_str() == Some(self.target))
                {
                    referenced.insert(name.as_str());
                }
            }
        }
        let entities = data["db"]["entities"].as_object().ok_or(Error::Io)?;
        let mut refs = BTreeMap::new();
        for (entity, info) in entities {
            self.check()?;
            if !is_sql
                && !info["name"]
                    .as_str()
                    .is_some_and(|name| referenced.contains(name))
            {
                continue;
            }
            let info = DbEntity::deserialize(info).map_err(|_| Error::Io)?;
            if is_sql {
                let first = info
                    .events
                    .iter()
                    .filter(|event| event.0 == self.target)
                    .map(|&(_, line, op)| (line, op.to_owned()))
                    .chain(
                        info.indexes
                            .iter()
                            .filter(|index| index.1 == self.target)
                            .map(|&(name, _, line)| (line, format!("index {name}"))),
                    )
                    .min();
                let Some((line, op)) = first else {
                    continue;
                };
                self.db_row(
                    &db,
                    Binding::Link,
                    self.target,
                    Some(line),
                    &format!("{op} {entity}"),
                )?;
                let code = match refs.entry(info.name) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(db.refs(info.name, self)?)
                    }
                };
                let detail = format!("uses {entity}");
                for (&source, &(line, count)) in code.iter() {
                    self.db_ref(&db, source, line, &detail, count)?;
                }
            } else if let Some(&(file, line, _)) = info.events.first() {
                self.db_row(
                    &db,
                    Binding::Mention,
                    file,
                    Some(line),
                    &format!("uses {entity}"),
                )?;
            }
        }
        Ok(())
    }

    fn db_row(
        &mut self,
        db: &Db<'_>,
        binding: Binding,
        source: &str,
        line: Option<u64>,
        detail: &str,
    ) -> Result<(), Error> {
        self.push(
            binding,
            Layer::Db,
            kind(db.files, source, "migration"),
            (source, line),
            detail,
            0,
        )
    }

    fn db_ref(
        &mut self,
        db: &Db<'_>,
        source: &str,
        line: u64,
        detail: &str,
        score: usize,
    ) -> Result<(), Error> {
        let kind = kind(db.files, source, "code");
        let binding = if matches!(kind, "code" | "test") {
            Binding::Link
        } else {
            Binding::Mention
        };
        self.push(
            binding,
            Layer::Db,
            kind,
            (source, Some(line)),
            detail,
            score,
        )
    }
}

fn kind<'a>(files: &'a Map<String, Value>, path: &str, fallback: &'a str) -> &'a str {
    files.get(path).and_then(Value::as_str).unwrap_or(fallback)
}

fn array(value: &Value) -> Result<&[Value], Error> {
    match value {
        Value::Null => Ok(&[]),
        Value::Array(items) => Ok(items),
        _ => Err(Error::Io),
    }
}

fn graph_relation(value: &Value) -> String {
    match value {
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        Value::String(text) => python_repr(text),
        Value::Number(number) => number.to_string(),
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(graph_relation)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(values) => format!(
            "{{{}}}",
            values
                .iter()
                .map(|(key, value)| format!("{}: {}", python_repr(key), graph_relation(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[derive(Deserialize)]
struct DbEntity<'a> {
    name: &'a str,
    #[serde(borrow)]
    events: Vec<(&'a str, u64, &'a str)>,
    #[serde(borrow, default)]
    indexes: Vec<(&'a str, &'a str, u64)>,
}

struct Db<'a> {
    files: &'a Map<String, Value>,
    hits: &'a Value,
    sql: RegexSet,
}

impl<'a> Db<'a> {
    fn new(data: &'a Value, settings: &Settings) -> Result<Self, Error> {
        Ok(Self {
            files: data["files"].as_object().ok_or(Error::Io)?,
            hits: &data["db_hits"],
            sql: RegexSet::new(settings.db_globs.iter().map(|glob| db_glob(glob)))
                .map_err(|_| Error::Limit)?,
        })
    }

    fn refs(&self, name: &str, rows: &Rows<'_>) -> Result<BTreeMap<&'a str, (u64, usize)>, Error> {
        let mut refs = BTreeMap::new();
        for hit in array(&self.hits[name])? {
            rows.check()?;
            let (source, line) = <(&str, u64)>::deserialize(hit).map_err(|_| Error::Io)?;
            if self.files.contains_key(source) && self.sql.is_match(source) {
                continue;
            }
            let entry = refs.entry(source).or_insert((line, 0));
            entry.0 = entry.0.min(line);
            entry.1 += 1;
        }
        Ok(refs)
    }
}

pub(in crate::project_tools::impact_map_manifest) fn db_glob(pattern: &str) -> String {
    let mut expression = String::from(r"\A");
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' if chars.next_if_eq(&'*').is_some() => {
                expression.push_str(if chars.next_if_eq(&'/').is_some() {
                    "(?:.*/)?"
                } else {
                    ".*"
                });
            }
            '*' => expression.push_str("[^/]*"),
            '?' => expression.push_str("[^/]"),
            _ => expression.push_str(&regex::escape(ch.encode_utf8(&mut [0; 4]))),
        }
    }
    expression.push_str(r"\z");
    expression
}
