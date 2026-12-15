//! Deterministic queries over already acquired Impact Map data.

use std::collections::BTreeMap;
use std::time::Instant;

use num_bigint::BigInt;
use num_traits::ToPrimitive;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::Coded;
pub use crate::impact_rows::{
    FoundIn, MergedRows, RerunEntry, Row, cap, merge_maps, rank, rerun_plan,
};
use crate::project_tools::impact_map_validate::canonical_digest;
use crate::project_tools::runner::QueryLayer;
use crate::tasks::CancelToken;

use super::Error;
use super::desktop::query::{
    entity, gates,
    rows::{Rows, Via, needles},
};
use super::settings::Settings;

#[derive(Clone, Copy)]
pub struct QuerySettings<'a> {
    pub min_needle: usize,
    pub max_ambiguity: usize,
    pub cochange_commits: usize,
    pub cochange_max_files: usize,
    pub wiki_dirs: &'a [String],
    pub db_globs: &'a [String],
}

impl<'a> From<&'a Settings> for QuerySettings<'a> {
    fn from(settings: &'a Settings) -> Self {
        Self {
            min_needle: settings.min_needle,
            max_ambiguity: settings.max_ambiguity,
            cochange_commits: settings.cochange_commits,
            cochange_max_files: settings.cochange_max_files,
            wiki_dirs: &settings.wiki_dirs,
            db_globs: &settings.db_globs,
        }
    }
}

#[derive(Deserialize)]
pub struct GateRef {
    pub ledger: String,
    pub gate_id: String,
    pub check: String,
    pub expect: String,
}

/// Normalized graph attachment, with repository-relative paths and string relations.
#[derive(Deserialize)]
pub struct Graph {
    pub files: BTreeMap<String, String>,
    pub edges: Vec<(String, String, String)>,
}

pub struct QueryOptions<'a> {
    pub settings: QuerySettings<'a>,
    pub gates: &'a [GateRef],
    pub graph: Option<&'a Graph>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum QueryError {
    Core(Error),
    Database { code: &'static str, entity: String },
}

impl From<Error> for QueryError {
    fn from(value: Error) -> Self {
        Self::Core(value)
    }
}

impl Coded for QueryError {
    fn code(&self) -> &'static str {
        match self {
            Self::Core(error) => error.code(),
            Self::Database { code, .. } => code,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Core(error) => error.message(),
            Self::Database {
                code: "OAH_IMPACT_DB_UNAVAILABLE",
                ..
            } => {
                format!("db-impact: {NO_SQL}; add SQL migration files, or query file paths instead")
            }
            Self::Database { entity, .. } => format!(
                "{entity} is not in the DB graph at this commit; run oah impact <migration file> to see the entities it defines"
            ),
        }
    }
}

pub fn normalize_entity(target: &str) -> Option<String> {
    entity(target).map(|(_, normalized)| normalized)
}

/// Generate ranked, uncapped rows from a map's `data` object.
pub fn query(
    data: &Value,
    targets: &[impl AsRef<str>],
    options: QueryOptions<'_>,
    cancel: &CancelToken,
    deadline: Instant,
) -> Result<Vec<Row>, QueryError> {
    query_with_hits(data, targets, options, cancel, deadline, &Map::new())
}

pub(super) fn query_with_hits(
    data: &Value,
    targets: &[impl AsRef<str>],
    options: QueryOptions<'_>,
    cancel: &CancelToken,
    deadline: Instant,
    hits: &Map<String, Value>,
) -> Result<Vec<Row>, QueryError> {
    let QueryOptions {
        settings,
        gates,
        graph,
    } = options;
    let mut rows = Rows::new("", cancel, deadline);
    rows.check()?;
    let files = data["files"].as_object().ok_or(Error::Io)?;
    let targets: Vec<_> = targets
        .iter()
        .map(|target| {
            let path = target.as_ref();
            match normalize_entity(path) {
                Some(entity) => (path, Some(entity), Vec::new()),
                None => (path, None, needles(path, settings.min_needle)),
            }
        })
        .collect();
    let owners = rows.needle_owners(
        files,
        settings.min_needle,
        targets
            .iter()
            .flat_map(|(_, _, needles)| needles.iter().map(|&(needle, _)| needle)),
    )?;
    for (path, entity, needles) in &targets {
        rows.check()?;
        if let Some(entity) = entity {
            rows.set_target(entity);
            if let Some(code) = rows.db_entity(data, settings)? {
                return Err(QueryError::Database {
                    code,
                    entity: entity.clone(),
                });
            }
            continue;
        }
        rows.set_target(path);
        for gate in gates {
            rows.check()?;
            gates::push_row(
                &mut rows,
                needles,
                &gate.ledger,
                &gate.gate_id,
                &gate.check,
                &gate.expect,
            )?;
        }
        rows.lexical_with_owners(
            |needle| hits.get(needle).unwrap_or_else(|| &data["hits"][needle]),
            files,
            settings,
            needles,
            &owners,
        )?;
        rows.db_path(data, settings)?;
        if let Some(graph) = graph {
            rows.normalized_graph(graph, files)?;
        }
        rows.cochange(data, files, settings)?;
    }
    Ok(rows.into_ranked())
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Ambiguity<'a> {
    pub target: &'a str,
    pub name: &'a str,
    pub via: &'static str,
    pub files: usize,
    pub limit: usize,
}

pub fn ambiguous<'a>(
    data: &Value,
    targets: &'a [impl AsRef<str>],
    settings: QuerySettings<'_>,
    cancel: &CancelToken,
    deadline: Instant,
) -> Result<Vec<Ambiguity<'a>>, Error> {
    let rows = Rows::new("", cancel, deadline);
    rows.check()?;
    let files = data["files"].as_object().ok_or(Error::Io)?;
    let targets: Vec<_> = targets
        .iter()
        .map(AsRef::as_ref)
        .filter(|target| normalize_entity(target).is_none())
        .map(|target| (target, needles(target, settings.min_needle)))
        .collect();
    let owners = rows.needle_owners(
        files,
        settings.min_needle,
        targets
            .iter()
            .flat_map(|(_, needles)| needles.iter().map(|&(needle, _)| needle)),
    )?;
    let mut skipped = Vec::new();
    for (target, needles) in targets {
        rows.check()?;
        for (needle, via) in needles {
            let files = owners[needle];
            if via != Via::Path && files > settings.max_ambiguity {
                skipped.push(Ambiguity {
                    target,
                    name: needle,
                    via: via.word(),
                    files,
                    limit: settings.max_ambiguity,
                });
            }
        }
    }
    Ok(skipped)
}

pub fn select_scope<'a>(
    scope: &[&str],
    files: &'a Map<String, Value>,
    kinds: &[&str],
) -> (Vec<&'a str>, Vec<String>) {
    use crate::scope::key;

    let whole_repo = scope.is_empty() || scope.contains(&"repo");
    let keys: Vec<_> = scope
        .iter()
        .map(|entry| key(entry.trim_end_matches('/')))
        .collect();
    let mut paths: Vec<_> = files
        .iter()
        .filter(|(path, kind)| {
            let selected = whole_repo || {
                let path = key(path);
                keys.iter().any(|key| {
                    path.strip_prefix(key)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
            };
            selected
                && (kinds.is_empty() || kind.as_str().is_some_and(|kind| kinds.contains(&kind)))
        })
        .map(|(path, _)| path.as_str())
        .collect();
    paths.sort_unstable();
    let mut warnings = Vec::new();
    if scope.is_empty() {
        warnings.push("OAH_SCOPE_EMPTY: the task's Scope lists no paths, so impact selects the whole repository instead. Add paths with oah renew --scope <path>.".into());
    }
    if paths.is_empty() {
        let what = if kinds.is_empty() {
            String::new()
        } else {
            format!("{} ", kinds.join("/"))
        };
        let scope = if scope.is_empty() {
            "(empty)".into()
        } else {
            scope.join(", ")
        };
        warnings.push(format!("OAH_SCOPE_NO_MATCH: no tracked {what}files match Scope {scope}, so nothing was selected. Widen the Scope with oah renew --scope, or drop --kind."));
    }
    (paths, warnings)
}

fn integer(number: &BigInt) -> Result<Value, Error> {
    number
        .to_i64()
        .map(Value::from)
        .or_else(|| number.to_u64().map(Value::from))
        .ok_or(Error::Limit)
}

/// Serialize a row with optional merge provenance. For merged rows missing provenance,
/// pass `Some(FoundIn::Worktree)`.
pub fn row_json(row: &Row, found_in: Option<FoundIn>) -> Result<Value, Error> {
    let mut value = json!({
        "binding": row.binding, "layer": row.layer, "kind": row.kind,
        "source": row.source, "line": row.line.as_ref().map(integer).transpose()?,
        "target": row.target, "detail": row.detail, "score": integer(&row.score)?,
    });
    if let Some(found_in) = found_in {
        value["found_in"] = json!(found_in);
    }
    Ok(value)
}

const NO_SQL: &str = "unavailable (no SQL migrations found)";

/// Identities for the input DB graphs and the DB rows shown after capping.
/// `found` is the provenance supplied by `merge_maps` when combining maps.
pub fn db_identity(
    data: &Value,
    commit: &str,
    shown: &[&Row],
    found: Option<&[(&Row, FoundIn)]>,
    default_branch: Option<(&Value, &str)>,
) -> Result<Value, Error> {
    let graph = &data["db"];
    let default_branch = default_branch.filter(|(data, _)| !data["db"].is_null());
    if graph.is_null() && default_branch.is_none() {
        return Ok(json!({"status": "unavailable", "reason": "no SQL migrations found"}));
    }
    let digest = |value: &Value| canonical_digest(value).ok_or(Error::Io);
    let found = found.map(|entries| entries.iter().copied().collect::<BTreeMap<_, _>>());
    let output = shown
        .iter()
        .copied()
        .filter(|row| row.layer == QueryLayer::Db)
        .map(|row| {
            row_json(
                row,
                found
                    .as_ref()
                    .map(|found| found.get(row).copied().unwrap_or(FoundIn::Worktree)),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let output = digest(&Value::Array(output))?;
    if let Some((theirs, their_commit)) = default_branch {
        let mut maps =
            json!({"default_branch": {"commit": their_commit, "graph": digest(&theirs["db"])?}});
        if !graph.is_null() {
            maps["worktree"] = json!({"commit": commit, "graph": digest(graph)?});
        }
        Ok(json!({"status": "available", "maps": maps, "merged_output": output}))
    } else {
        Ok(
            json!({"status": "available", "commit": commit, "graph": digest(graph)?, "output": output}),
        )
    }
}
