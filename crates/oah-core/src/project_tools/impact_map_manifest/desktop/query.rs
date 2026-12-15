use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::time::Instant;

use num_traits::ToPrimitive;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use super::{graph_attachment, map_summary};
use crate::dto::ImpactQueryReq;
use crate::error::Coded;
use crate::impact_rows::rank;
use crate::intent::{python_repr, python_space};
use crate::project_tools::impact_map_manifest::{
    Ctx, DEADLINE, Decision, Error, compare_with, store,
};
use crate::project_tools::runner::{
    ImpactAction, ImpactQueryReply, ImpactReply, MapState, Performed, QUERY_TARGET_MAX,
    QueryBinding, QueryCounts, QueryCoverage, QueryGroup, QueryLayer, QueryLayerState,
    QueryMapReason, QueryResult, QueryRow, QueryTargetKind,
};

pub(in crate::project_tools::impact_map_manifest) mod gates;
pub(in crate::project_tools::impact_map_manifest) mod rows;

#[cfg(any(target_os = "macos", windows))]
mod activity;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use activity::activity_report;

const PAGE: u64 = 50;
const MAX_OFFSET: u64 = 1_000_000;

pub(crate) fn preflight_rows(
    ctx: &Ctx<'_>,
    project_id: &str,
    targets: &[String],
) -> Result<Vec<String>, String> {
    let error_text = |error: Error| format!("{}: {}", error.code(), error.message());
    let deadline = Instant::now() + DEADLINE;
    compare_with(ctx, project_id, super::GENERATOR, |compared, judgment, root, settings, _| {
        let reason = compared.decision.reason();
        if compared.decision != Decision::Fresh {
            let hint = if judgment.stored.is_none() { "build" } else { "refresh" };
            return Err(format!("OAH_IMPACT_STALE: the impact map is {reason}; run oah impact {hint} (or drop --no-refresh) and retry. oah never answers from a stale map."));
        }
        let data = &judgment.output().ok_or_else(|| error_text(Error::Io))?["data"];
        let files = data["files"].as_object().ok_or_else(|| error_text(Error::Io))?;
        let ledgers = &compared.current.manifest.ledgers;
        let mut rows = Vec::new();
        let mut count = 0;
        let mut remaining = store::MAP_LIMIT;
        for target in targets {
            let mut found = rows::Rows::new(target, ctx.cancel, deadline);
            let needles = if entity(target).is_some() { Vec::new() } else { rows::needles(target, settings.min_needle) };
            let (_, total, invalid) = gates::project_with_diagnostic(root, ledgers, &needles, &mut found).map_err(error_text)?;
            if let Some(invalid) = invalid {
                return Err(invalid);
            }
            count = total;
            found.lexical(data, files, settings, &needles).map_err(error_text)?;
            for row in found.as_slice().iter().filter(|row| row.binding <= QueryBinding::Exec) {
                let bytes = std::mem::size_of_val(row) + row.kind.len() + row.source.len() + row.target.len() + row.detail.len();
                remaining = remaining.checked_sub(bytes).ok_or_else(|| error_text(Error::Limit))?;
                rows.push(row.clone());
            }
        }
        let status = if ledgers.is_empty() {
            "unavailable (no gate ledgers found; create .oah/tasks/<task>/GATES.md or configure impact.ledger_globs)".to_owned()
        } else {
            format!("{count} gates from {} ledgers; re-run bound checks for touched paths", ledgers.len())
        };
        let mut lines = vec![format!("gates: {status}")];
        lines.extend(rank(&rows).into_iter().map(|row| {
            let where_ = row.line.as_ref().map_or_else(|| row.source.clone(), |line| format!("{}:{line}", row.source));
            format!("{} {where_} for {}", binding_word(row.binding), row.target)
        }));
        Ok(lines)
    }).map_err(error_text)?
}

pub(crate) fn query(
    ctx: &Ctx<'_>,
    project_id: &str,
    req: &ImpactQueryReq,
) -> Result<ImpactQueryReply, Error> {
    let empty = |state, refusal: Option<&str>| ImpactReply {
        action: ImpactAction::Query,
        state,
        performed: Performed::None,
        changed: 0,
        head: None,
        branch: None,
        map: None,
        graph: None,
        refusal: refusal.map(str::to_owned),
    };
    let unavailable = |code| ImpactQueryReply {
        reply: empty(MapState::Unavailable, Some(code)),
        query: None,
    };
    let offset = req.offset.unwrap_or(0);
    if offset > MAX_OFFSET {
        return Ok(unavailable("OAH_IMPACT_TARGET_INVALID"));
    }
    let deadline = Instant::now() + DEADLINE;
    let result = compare_with(
        ctx,
        project_id,
        super::GENERATOR,
        |compared, judgment, root, settings, _| {
            let (state, reason) = match compared.decision {
                Decision::Fresh => (MapState::Fresh, None),
                Decision::Changed(_) => (MapState::Stale, Some(QueryMapReason::Changed)),
                Decision::Missing => (MapState::Missing, Some(QueryMapReason::Missing)),
                Decision::Unreadable => (MapState::Missing, Some(QueryMapReason::Unreadable)),
                Decision::OlderFormat => (MapState::Missing, Some(QueryMapReason::OlderFormat)),
                Decision::ToolChanged => (MapState::Stale, Some(QueryMapReason::ToolChanged)),
                Decision::DigestMismatch => (MapState::Stale, Some(QueryMapReason::DigestMismatch)),
                Decision::OtherWorktree => (MapState::Stale, Some(QueryMapReason::OtherWorktree)),
            };
            let manifest = compared.current.manifest;
            let (graph, attachment) = graph_attachment(root, &settings.graph_file, &manifest.head);
            let stored = judgment.output();
            let data = stored.map(|stored| &stored["data"]);
            let map = if stored.is_some() {
                Some(map_summary(&judgment).ok_or(Error::Io)?)
            } else {
                None
            };
            let mut coverage = QueryCoverage {
                map: state,
                map_reason: reason,
                graph: graph.state,
                gates: QueryLayerState::None,
                gate_count: 0,
                db: if data.is_some_and(|data| super::truthy(&data["db"])) {
                    QueryLayerState::Available
                } else {
                    QueryLayerState::Unavailable
                },
                history: data
                    .and_then(|data| data["history"].as_array())
                    .map_or(0, |rows| rows.len() as u64),
                ambiguous: Vec::new(),
                ambiguous_total: 0,
                excluded_total: map.as_ref().map_or(0, |map| map.excluded_total),
                sql_unparsed: map.as_ref().map_or(0, |map| map.sql_unparsed),
                complete: false,
            };
            let normalized = entity(&req.target);
            let files = data.and_then(|data| data["files"].as_object());
            let (kind, target, file_kind) = if let Some((kind, target)) = normalized {
                (kind, target, None)
            } else {
                let path = files.and_then(|files| map_path(files, &req.target));
                let file_kind = path
                    .and_then(|path| files?[path].as_str())
                    .map(str::to_owned);
                (
                    QueryTargetKind::File,
                    path.unwrap_or(&req.target).to_owned(),
                    file_kind,
                )
            };
            let mut rows = rows::Rows::new(&target, ctx.cancel, deadline);
            let mut refusal = None;
            if let Some(data) = data {
                let gate_needles = file_kind
                    .as_ref()
                    .map_or_else(Vec::new, |_| rows::needles(&target, settings.min_needle));
                (coverage.gates, coverage.gate_count) =
                    gates::project(root, &manifest.ledgers, &gate_needles, &mut rows)?;
                if kind != QueryTargetKind::File {
                    refusal = rows.db_entity(data, settings.into())?;
                } else if file_kind.is_some() {
                    let files = files.ok_or(Error::Io)?;
                    coverage.ambiguous = file_rows(
                        &mut rows,
                        data,
                        files,
                        settings,
                        &gate_needles,
                        attachment.as_ref(),
                    )?;
                    coverage.ambiguous_total = coverage.ambiguous.len() as u64;
                    coverage.ambiguous.truncate(10);
                }
                coverage.complete = state == MapState::Fresh
                    && coverage.gates != QueryLayerState::Invalid
                    && coverage.excluded_total == 0
                    && coverage.sql_unparsed == 0
                    && coverage.ambiguous_total == 0;
            }
            let known = match kind {
                QueryTargetKind::File => file_kind.is_some(),
                _ => data.is_some() && refusal.is_none(),
            };
            let query = page(
                &rows,
                stored,
                QueryResult {
                    target: target.clone(),
                    kind,
                    known,
                    refusal: refusal.map(str::to_owned),
                    file_kind,
                    total: 0,
                    matched: 0,
                    offset,
                    page: PAGE,
                    group: req.group,
                    counts: QueryCounts::default(),
                    layers: BTreeMap::new(),
                    rows: Vec::new(),
                    coverage,
                    map_id: None,
                },
            )?;
            Ok(ImpactQueryReply {
                reply: ImpactReply {
                    head: Some(manifest.head),
                    map,
                    graph: Some(graph),
                    ..empty(state, None)
                },
                query: Some(query),
            })
        },
    )
    .and_then(|result| result);
    match result {
        Err(Error::NoCommit) => Ok(ImpactQueryReply {
            reply: empty(MapState::NoCommit, None),
            query: None,
        }),
        Err(
            error @ (Error::Cancelled
            | Error::Selection(store::Error::NoProject | store::Error::ProjectChanged)),
        ) => Err(error),
        Err(error) => Ok(unavailable(error.code())),
        answer => answer,
    }
}

fn file_rows(
    rows: &mut rows::Rows<'_>,
    data: &Value,
    files: &serde_json::Map<String, Value>,
    settings: &super::super::settings::Settings,
    needles: &[(&str, rows::Via)],
    graph: Option<&Value>,
) -> Result<Vec<crate::project_tools::runner::QueryAmbiguous>, Error> {
    let ambiguous = rows.lexical(data, files, settings, needles)?;
    rows.db_path(data, settings.into())?;
    if let Some(graph) = graph {
        rows.graph(graph, files)?;
    }
    rows.cochange(data, files, settings.into())?;
    Ok(ambiguous)
}

fn map_path<'a>(files: &'a serde_json::Map<String, Value>, target: &str) -> Option<&'a str> {
    if let Some((path, _)) = files.get_key_value(target) {
        return Some(path);
    }
    let normalized: String = target.nfc().collect();
    let mut matching = files
        .keys()
        .filter(|path| path.nfc().eq(normalized.chars()));
    let found = matching.next()?;
    matching.next().is_none().then_some(found)
}

pub(in crate::project_tools::impact_map_manifest) fn entity(
    text: &str,
) -> Option<(QueryTargetKind, String)> {
    let (prefix, name) = text.split_once(':')?;
    let kind = match prefix {
        "db_table" => QueryTargetKind::DbTable,
        "db_routine" => QueryTargetKind::DbRoutine,
        "db_grant" => QueryTargetKind::DbGrant,
        _ => return None,
    };
    if name.is_empty() {
        return None;
    }
    Some((
        kind,
        format!(
            "{prefix}:{}",
            name.trim_matches(python_space).to_lowercase()
        ),
    ))
}

fn named_entity(detail: &str, target: &str) -> Option<String> {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"db_(?:table|routine|grant):[^\s\x1c-\x1f,()]+").expect("valid entity regex")
    });
    ENTITY.find_iter(detail).find_map(|matched| {
        let (_, name) = entity(matched.as_str())?;
        (name != target && name.chars().count() <= QUERY_TARGET_MAX).then_some(name)
    })
}

fn clip(text: &str, max: usize) -> String {
    if let Some((end, _)) = text.char_indices().nth(max) {
        let end = text[..end]
            .char_indices()
            .next_back()
            .expect("nonzero limit")
            .0;
        format!("{}…", &text[..end])
    } else {
        text.to_owned()
    }
}

fn binding_word(binding: QueryBinding) -> &'static str {
    match binding {
        QueryBinding::Pin => "pin",
        QueryBinding::Exec => "exec",
        QueryBinding::Link => "link",
        QueryBinding::Mention => "mention",
    }
}

fn layer_word(layer: QueryLayer) -> &'static str {
    match layer {
        QueryLayer::Gates => "gates",
        QueryLayer::Lexical => "lexical",
        QueryLayer::Db => "db",
        QueryLayer::Wiki => "wiki",
        QueryLayer::Graph => "graph",
        QueryLayer::Cochange => "cochange",
    }
}

fn page(
    rows: &rows::Rows<'_>,
    stored: Option<&Value>,
    mut result: QueryResult,
) -> Result<QueryResult, Error> {
    let mut seen = BTreeSet::new();
    let mut digest = stored.map(|stored| {
        let mut digest = Sha256::new();
        digest.update(stored["result"].as_str().expect("verified result digest"));
        digest.update(b"\0");
        digest.update(
            stored["manifest_digest"]
                .as_str()
                .expect("verified manifest digest"),
        );
        digest
    });
    rows.check()?;
    for row in rank(rows.as_slice()) {
        rows.check()?;
        let binding = binding_word(row.binding);
        let layer = layer_word(row.layer);
        let line = row.line.as_ref().map(ToString::to_string);
        let id = format!(
            "{binding}|{layer}|{}|{}",
            row.source,
            line.as_deref().unwrap_or("")
        );
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(digest) = &mut digest {
            // The public identity hashes the exact Python dataclass repr, before clipping.
            digest.update(format!(
                "Row(binding='{binding}', layer='{layer}', kind={}, source={}, line={}, target={}, detail={}, score={})",
                python_repr(&row.kind), python_repr(&row.source), line.as_deref().unwrap_or("None"),
                python_repr(&row.target), python_repr(&row.detail), row.score
            ));
        }
        *result.layers.entry(row.layer).or_default() += 1;
        *match row.binding {
            QueryBinding::Pin => &mut result.counts.pin,
            QueryBinding::Exec => &mut result.counts.exec,
            QueryBinding::Link => &mut result.counts.link,
            QueryBinding::Mention => &mut result.counts.mention,
        } += 1;
        let row_group = match row.binding {
            QueryBinding::Pin | QueryBinding::Exec => QueryGroup::Confirmed,
            QueryBinding::Link => QueryGroup::Linked,
            QueryBinding::Mention => QueryGroup::Possible,
        };
        if result.group.is_none_or(|group| group == row_group) {
            if result.matched >= result.offset && (result.rows.len() as u64) < PAGE {
                result.rows.push(QueryRow {
                    id: clip(&id, QUERY_TARGET_MAX + 64),
                    binding: row.binding,
                    layer: row.layer,
                    kind: row.kind.clone(),
                    source: row.source.clone(),
                    line: row.line.as_ref().and_then(ToPrimitive::to_u64),
                    detail: clip(&row.detail, 300),
                    score: row.score.to_u64().expect("projected score fits in u64"),
                    entity: named_entity(&row.detail, &result.target),
                });
            }
            result.matched += 1;
        }
    }
    result.total = seen.len() as u64;
    result.map_id = digest.map(|digest| {
        let hex = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        format!("sha256:{hex}")
    });
    Ok(result)
}
