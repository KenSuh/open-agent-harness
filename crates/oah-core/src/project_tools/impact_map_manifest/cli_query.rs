use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::fsx::skill_publish::Folder;
use crate::gates::ledger::parse_text;
use crate::impact_scope::Layer;
use crate::intent::python_repr;
use crate::project_tools::jev_project::impact::{self, Options};

use super::desktop::{self, GraphError, query::rows::graph_relation};
use super::query_rows::{GateRef, Graph, QuerySettings, Row};
use super::{
    Budget, CONTENT_LIMIT, Ctx, DEADLINE, EXCLUDED, Error, Gate, Generator, Located, MAX_RECORDS,
    file_key, git, ledger, locate, read_settings, revision, selected, settings::Settings,
};

pub struct Config(Settings);

impl Config {
    pub fn read(ctx: &Ctx<'_>, project_id: &str, generator: Generator) -> Result<Self, Error> {
        let worktree = selected(ctx, project_id)?;
        let gate = Gate {
            worktree: &worktree,
            cancel: ctx.cancel,
            deadline: Instant::now() + DEADLINE,
        };
        let (settings, _) = read_settings(&gate, generator, &mut budget(&gate))?;
        gate.check()?;
        Ok(Self(settings))
    }

    pub fn settings(&self) -> QuerySettings<'_> {
        (&self.0).into()
    }

    pub fn timeout(&self) -> Duration {
        self.0.timeout
    }

    pub fn limit(&self) -> usize {
        self.0.limit
    }

    pub fn order_impact(
        &self,
        ctx: &Ctx<'_>,
        root: &Path,
        rows: &mut Vec<&Row>,
        is_known_file: impl Fn(&str) -> bool,
        offline: bool,
        strong_only: bool,
    ) -> String {
        impact::order(
            ctx,
            root,
            rows,
            is_known_file,
            Options {
                enabled: self.0.rerank,
                offline,
                strong_only,
            },
        )
    }

    pub fn fallback_checks(&self) -> &[String] {
        &self.0.fallback_checks
    }

    pub fn gates(
        &self,
        ctx: &Ctx<'_>,
        project_id: &str,
        manifest_ledgers: &Value,
        commit: Option<&str>,
    ) -> Result<(Vec<GateRef>, String), ReadError> {
        let worktree = selected(ctx, project_id)?;
        let gate = Gate {
            worktree: &worktree,
            cancel: ctx.cancel,
            deadline: Instant::now() + DEADLINE,
        };
        let mut budget = budget(&gate);
        let mut gates = Vec::new();
        let count;
        if let Some(commit) = commit {
            let git = git::Git::open(&gate, ctx.env)?;
            let reader = git::Committed::open(&git, commit)?;
            let raw = reader.tree(commit, self.timeout())?;
            let (mut files, excluded) = revision::tree_files(&raw, commit.len(), &gate)?;
            let selectors = ledger::selectors(&self.0.ledger_globs)?;
            let matches = |path| selectors.iter().any(|parts| ledger::matches(parts, path));
            if excluded.iter().any(|path| matches(path.as_str())) {
                return Err(ReadError::Ledger("the requested revision contains a linked gate ledger; replace it with a regular ledger and query the corrected revision".into()));
            }
            files.retain(|path, _| matches(path));
            count = files.len();
            let mut invalid = None;
            revision::visit_blobs(
                &reader,
                commit,
                &files,
                self.timeout(),
                &mut budget,
                |path, bytes| {
                    if invalid.is_none() {
                        invalid = append_gates(&mut gates, path, bytes).err();
                    }
                    Ok(())
                },
            )?;
            if let Some(error) = invalid {
                return Err(error);
            }
        } else {
            let ledgers = manifest_ledgers.as_object().ok_or(Error::Io)?;
            count = ledgers.len();
            let sorted: BTreeMap<_, _> = ledgers.iter().collect();
            for (path, key) in sorted {
                gate.remaining()?;
                if key == EXCLUDED {
                    return Err(ReadError::Ledger(format!(
                        "{path} is linked or outside the repository; replace it with a regular ledger inside the repository and retry"
                    )));
                }
                let Located::File(dir, name) = locate(&worktree.folder, path)? else {
                    return Err(Error::ChangedDuringCapture.into());
                };
                let bytes = budget.read(&dir, name, CONTENT_LIMIT)?;
                if key.as_str() != Some(file_key(&bytes).as_str()) {
                    return Err(Error::ChangedDuringCapture.into());
                }
                append_gates(&mut gates, path, &bytes)?;
            }
        }
        gate.check()?;
        let status = if count == 0 {
            "unavailable (no gate ledgers found; create .oah/tasks/<task>/GATES.md or configure impact.ledger_globs)".to_owned()
        } else {
            format!(
                "{} gates from {count} ledgers; re-run bound checks for touched paths",
                gates.len()
            )
        };
        Ok((gates, status))
    }

    pub fn graph(
        &self,
        ctx: &Ctx<'_>,
        project_id: &str,
        commit: &str,
    ) -> Result<(Option<Graph>, Layer), Error> {
        let worktree = selected(ctx, project_id)?;
        let result = graph(&worktree.folder, &self.0.graph_file, commit);
        worktree.check()?;
        Ok(result)
    }
}

#[derive(Debug)]
pub enum ReadError {
    Core(Error),
    Ledger(String),
}

impl From<Error> for ReadError {
    fn from(error: Error) -> Self {
        Self::Core(error)
    }
}

fn budget<'a>(gate: &'a Gate<'a>) -> Budget<'a> {
    Budget {
        gate,
        remaining_bytes: CONTENT_LIMIT,
        remaining_entries: MAX_RECORDS,
    }
}

fn append_gates(gates: &mut Vec<GateRef>, path: &str, bytes: &[u8]) -> Result<(), ReadError> {
    let ledger = parse_text(&String::from_utf8_lossy(bytes));
    if !ledger.errors.is_empty() {
        return Err(ReadError::Ledger(format!(
            "{path} cannot be parsed ({} problems); fix it with oah gates lint before querying impact",
            ledger.errors.len()
        )));
    }
    gates.extend(ledger.gates.into_iter().map(|gate| GateRef {
        ledger: path.to_owned(),
        gate_id: gate.id,
        check: gate.check.unwrap_or_default(),
        expect: gate.expect.unwrap_or_default(),
    }));
    Ok(())
}

fn graph(root: &Folder, name: &str, commit: &str) -> (Option<Graph>, Layer) {
    let invalid = || {
        (
            None,
            Layer::new(
                "unavailable",
                &format!(
                    "OAH_IMPACT_GRAPH_UNAVAILABLE: {name} cannot be read as a graph; run oah graph update to rebuild it"
                ),
            ),
        )
    };
    let raw = match desktop::graph_file(root, name) {
        Ok(Some(raw)) => raw,
        Ok(None) => {
            return (
                None,
                Layer::new(
                    "unavailable",
                    &format!("{name} is missing; run oah graph update to build it"),
                ),
            );
        }
        Err(()) => return invalid(),
    };
    let (nodes, edges) = match desktop::graph_collections(&raw) {
        Ok(graph) => graph,
        Err(GraphError::Invalid) => return invalid(),
        Err(GraphError::Duplicate) => {
            return (
                None,
                Layer::new(
                    "unavailable",
                    &format!(
                        "OAH_IMPACT_GRAPH_UNAVAILABLE: {name} has duplicate node IDs; run oah graph update to rebuild it"
                    ),
                ),
            );
        }
    };
    let recorded = desktop::graph_commit(&raw);
    let layer = match recorded.as_str() {
        Some(recorded)
            if matches!(recorded.len(), 40 | 64)
                && recorded.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            let recorded = recorded.to_ascii_lowercase();
            if recorded.eq_ignore_ascii_case(commit) {
                Layer::new(
                    "analysed",
                    &format!("{name} built at commit {}", &recorded[..12]),
                )
            } else {
                Layer::new(
                    "stale",
                    &format!(
                        "{name} was built at commit {}, not {}; run oah graph update to rebuild it",
                        &recorded[..12],
                        &commit[..12]
                    ),
                )
            }
        }
        _ if recorded.is_null() => Layer::new(
            "stale-unknown",
            &format!(
                "{name} records no commit, so its freshness cannot be checked; re-check graph neighbours by hand"
            ),
        ),
        _ => {
            let shown: String = graph_text(recorded).chars().take(40).collect();
            Layer::new(
                "stale-unknown",
                &format!(
                    "{name} records {}, which is not a full commit id, so its freshness cannot be checked; re-check graph neighbours by hand",
                    python_repr(&shown)
                ),
            )
        }
    };
    let files = nodes
        .iter()
        .filter_map(|node| {
            desktop::node_path(node).map(|path| {
                (
                    node["id"].as_str().expect("validated node").to_owned(),
                    path,
                )
            })
        })
        .collect();
    let edges = edges
        .iter()
        .map(|edge| {
            let endpoint = |key| edge[key].as_str().expect("validated endpoint").to_owned();
            let relation = [&edge["relation"], &edge["label"]]
                .into_iter()
                .find(|value| desktop::truthy(value))
                .map_or_else(String::new, graph_text);
            (endpoint("source"), endpoint("target"), relation)
        })
        .collect();
    (Some(Graph { files, edges }), layer)
}

fn graph_text(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| graph_relation(value), str::to_owned)
}
