use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;

use super::super::graph::{EDGE_LIMIT, GraphData, GraphEdge, GraphNode, GraphState, NODE_LIMIT};
use super::super::impact_map_validate::StatusSummary;
use super::super::runner::{
    GraphState as AttachmentState, GraphSummary, ImpactAction, ImpactReply, MapState, MapSummary,
    Performed,
};
use super::{Ctx, Decision, Error, Generator, Located, compare_with, locate, store};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use super::{acquire, build_data, selected};
use crate::fsx::skill_publish::{Content, Folder};
use crate::intent::python_printable;

pub(super) mod query;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use query::activity_report;
pub(crate) use query::{preflight_rows, query};

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn activity_git_env(
    env: &crate::paths::Env,
    root: &std::path::Path,
    common: &std::path::Path,
) -> Result<crate::paths::Env, Error> {
    let git = super::git::Executable::find(env, root, common)?;
    let mut clean = env.clone().with("PATH", git.path);
    for (key, _) in env.vars() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("GIT_")
            && !matches!(
                name.as_str(),
                "GIT_CONFIG_NOSYSTEM" | "GIT_CONFIG_GLOBAL" | "GIT_ATTR_NOSYSTEM"
            )
        {
            clean.remove(key);
        }
    }
    Ok(clean
        .with("GIT_CONFIG_COUNT", "2")
        .with("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .with("GIT_CONFIG_VALUE_0", "false")
        .with("GIT_CONFIG_KEY_1", "submodule.recurse")
        .with("GIT_CONFIG_VALUE_1", "false"))
}

const GENERATOR: Generator = Generator::Oah1_7_14;
const DATA_LIMIT: usize = 4 << 20;
const TEXT_LIMIT: usize = 512;

pub(crate) fn status(ctx: &Ctx<'_>, project_id: &str) -> Result<ImpactReply, Error> {
    let empty = |state| ImpactReply {
        action: ImpactAction::Status,
        state,
        performed: Performed::None,
        changed: 0,
        head: None,
        branch: None,
        map: None,
        graph: None,
        refusal: None,
    };
    match compare_with(
        ctx,
        project_id,
        GENERATOR,
        |compared, judgment, root, name, _| {
            let state = match compared.decision {
                Decision::Fresh => MapState::Fresh,
                _ if judgment.has_stored() => MapState::Stale,
                _ => MapState::Missing,
            };
            let head = compared.current.manifest.head;
            let (graph, _) = graph_attachment(root, &name.graph_file, &head);
            let map = map_summary(&judgment);
            ImpactReply {
                head: Some(head),
                map,
                graph: Some(graph),
                ..empty(state)
            }
        },
    ) {
        Err(Error::NoCommit) => Ok(empty(MapState::NoCommit)),
        result => result,
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(crate) fn refresh(
    ctx: &Ctx<'_>,
    project_id: &str,
    selection: u64,
) -> Result<ImpactReply, store::RefreshError<Error>> {
    use super::super::impact_map_validate::summarize;
    use store::{RefreshAction, RefreshError};

    let worktree = selected(ctx, project_id).map_err(RefreshError::Capture)?;
    if !ctx.session.holds_selection(selection, project_id) {
        return Err(store::Error::ProjectChanged.into());
    }
    // An unborn HEAD is refused before the writer creates the state directories.
    match acquire(ctx, &worktree, GENERATOR, |_| Ok(())) {
        Ok(_) | Err(Error::ChangedDuringCapture) => {}
        Err(error) => return Err(RefreshError::Capture(error)),
    }
    let result = store::refresh_worktree(
        ctx,
        project_id,
        &worktree,
        GENERATOR,
        false,
        |_, current, prior| {
            build_data(
                ctx,
                project_id,
                current,
                GENERATOR,
                prior.map(|prior| (prior.data, prior.inputs)),
            )
            .map_err(|error| match error {
                Error::ChangedDuringCapture => RefreshError::InputsMoved,
                other => RefreshError::Build(other),
            })
        },
    )?;
    let head = result.stored["commit"]
        .as_str()
        .ok_or(RefreshError::InvalidData)?;
    let (graph, _) = graph_attachment(&worktree.folder, &result.graph_file, head);
    worktree.check()?;
    Ok(ImpactReply {
        action: ImpactAction::Refresh,
        state: MapState::Fresh,
        performed: match result.action {
            RefreshAction::Fresh => Performed::None,
            RefreshAction::Built => Performed::Built,
            RefreshAction::Refreshed => Performed::Refreshed,
        },
        changed: result.changed as u64,
        head: Some(head.to_owned()),
        branch: None,
        map: summarize(&result.stored).map(project_map_summary),
        graph: Some(graph),
        refusal: None,
    })
}

fn map_summary(judgment: &super::Judgment) -> Option<MapSummary> {
    judgment.status_summary().map(project_map_summary)
}

fn project_map_summary(summary: StatusSummary<'_>) -> MapSummary {
    MapSummary {
        commit: summary.commit.to_owned(),
        updated_at: summary.updated_at.map(str::to_owned),
        files: summary.files.map(|count| count as u64),
        dirty: summary.dirty as u64,
        untracked: summary.untracked as u64,
        includes_uncommitted: summary.includes_uncommitted,
        excluded_total: summary.excluded_total as u64,
        sql_unparsed: summary.sql_unparsed as u64,
    }
}

fn graph_attachment(root: &Folder, name: &str, head: &str) -> (GraphSummary, Option<Value>) {
    let empty = |state| {
        (
            GraphSummary {
                state,
                nodes: 0,
                edges: 0,
            },
            None,
        )
    };
    let graph = match graph_file(root, name) {
        Ok(Some(graph)) => graph,
        Ok(None) => return empty(AttachmentState::Absent),
        Err(()) => return empty(AttachmentState::Unproven),
    };
    let Some(summary) = graph_summary(&graph, head) else {
        return empty(AttachmentState::Unproven);
    };
    let available = summary.state == AttachmentState::Available;
    (summary, available.then_some(graph))
}

pub(super) fn graph_file(root: &Folder, name: &str) -> Result<Option<Value>, ()> {
    if !relative(name) {
        return Err(());
    }
    let normalized = name
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>();
    let path = normalized.join("/");
    match locate(root, &path) {
        Ok(Located::Absent | Located::Blocked) => Ok(None),
        Ok(Located::File(dir, file)) => {
            let Ok(Content::Bytes(bytes)) = dir.read_working_file(file, store::MAP_LIMIT as u64)
            else {
                return Err(());
            };
            serde_json::from_slice(&bytes).map(Some).map_err(|_| ())
        }
        _ => Err(()),
    }
}

fn graph_summary(graph: &Value, head: &str) -> Option<GraphSummary> {
    let (nodes, edges) = graph_collections(graph).ok()?;
    let recorded = graph_commit(graph);
    let state = match recorded.as_str() {
        Some(commit)
            if matches!(commit.len(), 40 | 64)
                && commit.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            if commit.eq_ignore_ascii_case(head) {
                AttachmentState::Available
            } else {
                AttachmentState::Stale
            }
        }
        _ => AttachmentState::Unproven,
    };
    Some(GraphSummary {
        state,
        nodes: nodes
            .iter()
            .filter(|node| node_path(node).is_some())
            .count() as u64,
        edges: edges.len() as u64,
    })
}

pub(super) enum GraphError {
    Invalid,
    Duplicate,
}

pub(super) fn graph_collections(graph: &Value) -> Result<(&[Value], &[Value]), GraphError> {
    let nodes = graph["nodes"].as_array().ok_or(GraphError::Invalid)?;
    let edges = graph
        .get("links")
        .unwrap_or(&graph["edges"])
        .as_array()
        .ok_or(GraphError::Invalid)?;
    let mut declared = BTreeSet::new();
    for node in nodes {
        if ["source_file", "file", "path"]
            .iter()
            .any(|key| node.get(*key).is_some_and(|value| !value.is_string()))
        {
            return Err(GraphError::Invalid);
        }
        if !declared.insert(node["id"].as_str().ok_or(GraphError::Invalid)?) {
            return Err(GraphError::Duplicate);
        }
    }
    if edges.iter().any(|edge| {
        ["source", "target"]
            .iter()
            .any(|key| !edge[*key].as_str().is_some_and(|id| declared.contains(id)))
    }) {
        return Err(GraphError::Invalid);
    }
    Ok((nodes, edges))
}

pub(super) fn graph_commit(graph: &Value) -> &Value {
    [&graph["commit"], &graph["graph"]["commit"]]
        .into_iter()
        .find(|value| truthy(value))
        .unwrap_or(&graph["built_at_commit"])
}

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
    }
}

pub(super) fn node_path(node: &Value) -> Option<String> {
    let path = ["source_file", "file", "path"]
        .iter()
        .filter_map(|key| node[*key].as_str())
        .find(|file| !file.is_empty())?
        .replace('\\', "/");
    relative(&path).then_some(path)
}

fn relative(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\0', '\\'])
        && !path.starts_with('/')
        && !matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
        && !path.split('/').any(|part| part == "..")
}

pub(crate) fn database_graph(ctx: &Ctx<'_>, project_id: &str) -> Result<GraphData, Error> {
    let missing = || GraphData::unavailable(GraphState::Missing);
    match compare_with(
        ctx,
        project_id,
        GENERATOR,
        |compared, judgment, _, _, oversized| {
            if oversized {
                return GraphData {
                    truncated: true,
                    ..GraphData::unavailable(GraphState::Stale)
                };
            }
            judgment
                .output()
                .and_then(|stored| {
                    let db = &stored["data"]["db"];
                    let db = if db.is_null() {
                        None
                    } else {
                        Some(Database::deserialize(db).ok()?)
                    };
                    Some(database_data(db, compared.decision != Decision::Fresh))
                })
                .unwrap_or_else(missing)
        },
    ) {
        Err(Error::NoCommit) => Ok(missing()),
        result => result,
    }
}

#[derive(Deserialize, Default)]
struct Database<'a> {
    #[serde(borrow)]
    entities: BTreeMap<&'a str, Entity<'a>>,
    #[serde(borrow)]
    links: Vec<DatabaseLink<'a>>,
    #[serde(borrow)]
    unparsed: Vec<Region<'a>>,
}

#[derive(Deserialize)]
struct Entity<'a> {
    name: &'a str,
    kind: &'a str,
    #[serde(borrow)]
    events: Vec<(&'a str, IgnoredAny, &'a str)>,
}

#[derive(Deserialize)]
struct DatabaseLink<'a>(&'a str, &'a str, &'a str, &'a str, Value);

#[derive(Deserialize)]
struct Region<'a> {
    file: &'a str,
}

fn database_data(db: Option<Database<'_>>, stale: bool) -> GraphData {
    let Database {
        entities,
        links,
        unparsed,
    } = db.unwrap_or_default();
    let ids: BTreeSet<_> = entities
        .keys()
        .copied()
        .chain(links.iter().flat_map(|link| [link.0, link.1]))
        .collect();
    let sorted = |tables| {
        ids.iter()
            .copied()
            .filter(move |id| id.starts_with("db_table:") == tables)
    };
    let mut budget = DATA_LIMIT;
    let mut nodes = Vec::new();
    for id in sorted(true).chain(sorted(false)) {
        if nodes.len() == NODE_LIMIT {
            break;
        }
        if !printable(id) {
            continue;
        }
        let Some((_, suffix)) = id.split_once(':') else {
            continue;
        };
        let entity = entities.get(id);
        let (kind, name) = entity.map_or(("reference", suffix), |row| (row.kind, row.name));
        if !printable(kind) || !printable(name) {
            continue;
        }
        let mut group = kind;
        let mut path = None;
        if let Some(entity) = entity
            && let Some(last) = entity.events.last()
        {
            let removed = last.2 == "drop" || last.2.starts_with("rename-to:");
            let source = if removed {
                group = "removed";
                last
            } else {
                entity
                    .events
                    .iter()
                    .find(|event| event.2 == "create")
                    .unwrap_or(&entity.events[0])
            };
            path = evidence_path(source.0);
        }
        let row = GraphNode {
            id: id.into(),
            label: name.into(),
            kind: kind.into(),
            group: group.into(),
            path,
        };
        if !append(&mut nodes, row, &mut budget) {
            break;
        }
    }
    let visible: BTreeSet<_> = nodes.iter().map(|node| node.id.as_str()).collect();
    let mut edges = Vec::new();
    for &DatabaseLink(source, target, relation, path, ref line) in &links {
        if edges.len() == EDGE_LIMIT {
            break;
        }
        if !visible.contains(source) || !visible.contains(target) || !printable(relation) {
            continue;
        }
        let path = evidence_path(path);
        let line = path
            .as_ref()
            .and_then(|_| line.as_u64())
            .filter(|line| *line != 0 && *line <= u64::from(u32::MAX))
            .map(|line| line as usize);
        let row = GraphEdge {
            source: source.into(),
            target: target.into(),
            relation: relation.into(),
            path,
            line,
        };
        if !append(&mut edges, row, &mut budget) {
            break;
        }
    }
    let state = if stale {
        GraphState::Stale
    } else if nodes.is_empty() {
        GraphState::Empty
    } else {
        GraphState::Ready
    };
    GraphData {
        state,
        truncated: nodes.len() < ids.len() || edges.len() < links.len(),
        nodes,
        edges,
        total_nodes: Some(ids.len()),
        total_edges: Some(links.len()),
        unparsed_files: Some(
            unparsed
                .iter()
                .map(|region| region.file)
                .collect::<BTreeSet<_>>()
                .len(),
        ),
        unresolved_links: None,
    }
}

fn printable(text: &str) -> bool {
    !text.is_empty()
        && text.chars().take(TEXT_LIMIT + 1).count() <= TEXT_LIMIT
        && text.chars().all(python_printable)
}

fn evidence_path(path: &str) -> Option<String> {
    (printable(path) && relative(path) && !path.contains(':')).then(|| path.to_owned())
}

fn append<T: serde::Serialize>(rows: &mut Vec<T>, row: T, budget: &mut usize) -> bool {
    let json =
        serde_json::to_string(&row).expect("graph rows are JSON objects of strings and integers");
    let ascii_json_length = json
        .encode_utf16()
        .map(|unit| if unit < 0x7f { 1 } else { 6 })
        .sum::<usize>();
    let Some(remaining) = budget.checked_sub(ascii_json_length + 1) else {
        return false;
    };
    *budget = remaining;
    rows.push(row);
    true
}
