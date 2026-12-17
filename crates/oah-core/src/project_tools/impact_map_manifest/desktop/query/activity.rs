use super::{
    Ctx, DEADLINE, Decision, Error, Instant, compare_with, file_rows, graph_attachment, map_path,
    rank, rows,
};
use crate::dto::{ActivityBinding, ActivityEdge, ActivityImpactState as State, ActivityReport};
use crate::intent::python_printable;
use crate::project_tools::impact_map_manifest::settings::Settings;
use crate::project_tools::runner::QueryBinding;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const FIRST_LIMIT: usize = 18;
const SECOND_LIMIT: usize = 24;
const PATH_LIMIT: usize = 400;

pub(crate) fn activity_report(
    ctx: &Ctx<'_>,
    project_id: &str,
    session_id: &str,
    changed: Vec<String>,
    secondary: bool,
    truncated: bool,
) -> Result<ActivityReport, Error> {
    let deadline = Instant::now() + DEADLINE;
    compare_with(
        ctx,
        project_id,
        super::super::GENERATOR,
        |compared, judgment, root, settings, _| {
            let (state, reason) = match compared.decision {
                Decision::Fresh => (State::Ready, None),
                Decision::Missing => (State::Unavailable, Some("missing")),
                Decision::Unreadable => (State::Unavailable, Some("unreadable")),
                Decision::OlderFormat => (State::Unavailable, Some("older-format")),
                Decision::ToolChanged => (State::Stale, Some("tool-changed")),
                Decision::DigestMismatch => (State::Stale, Some("digest-mismatch")),
                Decision::OtherWorktree => (State::Stale, Some("other-worktree")),
                Decision::Changed(_) => (State::Stale, Some("changed")),
            };
            let checkout = compared.current.manifest.head;
            let (mut first, mut second) = (Vec::new(), Vec::new());
            let mut truncated = truncated;
            if matches!(state, State::Ready) {
                let data = &judgment.output().ok_or(Error::Io)?["data"];
                let files = data["files"].as_object().ok_or(Error::Io)?;
                let (_, graph) = graph_attachment(root, &settings.graph_file, &checkout);
                let query = Edges {
                    data,
                    files,
                    settings,
                    graph: graph.as_ref(),
                    ctx,
                    deadline,
                };
                let mut excluded: BTreeSet<_> = changed.iter().map(String::as_str).collect();
                let more_first;
                (first, more_first) =
                    query.read(changed.iter().map(String::as_str), &excluded, FIRST_LIMIT)?;
                truncated |= more_first;
                if secondary {
                    let destinations = first.iter().map(|edge| edge.to.as_str());
                    excluded.extend(destinations.clone());
                    let more_second;
                    (second, more_second) = query.read(destinations, &excluded, SECOND_LIMIT)?;
                    truncated |= more_second;
                }
            }
            Ok(ActivityReport::Impact {
                session_id: session_id.to_owned(),
                state,
                reason: reason.map(str::to_owned),
                checkout: Some(checkout),
                changed,
                first,
                second,
                truncated,
            })
        },
    )?
}

struct Edges<'a, 'ctx> {
    data: &'a Value,
    files: &'a serde_json::Map<String, Value>,
    settings: &'a Settings,
    graph: Option<&'a Value>,
    ctx: &'a Ctx<'ctx>,
    deadline: Instant,
}

impl Edges<'_, '_> {
    fn read<'a>(
        &self,
        origins: impl Iterator<Item = &'a str>,
        excluded: &BTreeSet<&str>,
        limit: usize,
    ) -> Result<(Vec<ActivityEdge>, bool), Error> {
        let targets: BTreeMap<_, _> = origins
            .filter_map(|origin| Some((map_path(self.files, origin)?, origin)))
            .collect();
        let mut best_rows = Vec::new();
        for target in targets.keys().copied() {
            let mut rows = rows::Rows::new(target, self.ctx.cancel, self.deadline);
            let needles = rows::needles(target, self.settings.min_needle);
            file_rows(
                &mut rows,
                self.data,
                self.files,
                self.settings,
                &needles,
                self.graph,
            )?;
            let mut seen = BTreeSet::new();
            for row in rank(rows.as_slice()) {
                rows.check()?;
                let to = row.source.as_str();
                if to == target
                    || excluded.contains(to)
                    || !self.files.contains_key(to)
                    || to.chars().count() > PATH_LIMIT
                    || !to.chars().all(python_printable)
                    || !seen.insert(to)
                {
                    continue;
                }
                best_rows.push(row.clone());
                if seen.len() > limit {
                    break;
                }
            }
        }
        let edges = rank(&best_rows)
            .into_iter()
            .take(limit)
            .map(|row| ActivityEdge {
                from: targets[row.target.as_str()].to_owned(),
                to: row.source.clone(),
                binding: match row.binding {
                    QueryBinding::Pin => ActivityBinding::Pin,
                    QueryBinding::Exec => ActivityBinding::Exec,
                    QueryBinding::Link => ActivityBinding::Link,
                    QueryBinding::Mention => ActivityBinding::Mention,
                },
            })
            .collect();
        Ok((edges, best_rows.len() > limit))
    }
}

#[cfg(test)]
#[test]
fn activity_impact_edges_rank_globally_and_truncate_unique_destinations() {
    use crate::app::Session;
    use crate::paths::Env;
    use crate::tasks::{CancelToken, NoProgress};
    use serde_json::json;

    let origins = ["src/first.py", "src/second.py"];
    let destinations: Vec<_> = (0..25)
        .map(|index| format!("src/destination-{index:02}.py"))
        .collect();
    let files: serde_json::Map<_, _> = origins
        .into_iter()
        .map(str::to_owned)
        .chain(destinations.clone())
        .map(|name| (name, json!("code")))
        .collect();
    let mut hits: Vec<_> = destinations
        .iter()
        .map(|name| json!([name, 1, "mention"]))
        .collect();
    hits.extend([
        json!([destinations[0], 2, "mention"]),
        json!([origins[1], 1, "pin"]),
    ]);
    let data = json!({"files":files,"hits":{(origins[0]):hits,(origins[1]):[[destinations[24],1,"pin"]]},
        "db":null,"history":[]});
    let session = Session::new(Env::new(std::env::current_dir().unwrap()).unwrap());
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let settings = crate::project_tools::impact_map_manifest::settings::read(
        Vec::new(),
        super::super::GENERATOR,
        None,
    )
    .unwrap();
    let query = Edges {
        data: &data,
        files: &files,
        settings: &settings,
        graph: None,
        ctx: &ctx,
        deadline: Instant::now() + DEADLINE,
    };
    let excluded = BTreeSet::from(origins);
    let (first, overflow) = query
        .read(origins.into_iter(), &excluded, FIRST_LIMIT)
        .unwrap();
    assert!(overflow);
    assert_eq!(first.len(), FIRST_LIMIT);
    assert_eq!(first[0].from, origins[1]);
    assert_eq!(first[0].to, destinations[24]);
    assert_eq!(first[1].to, destinations[0]);
    assert_eq!(first[FIRST_LIMIT - 1].to, destinations[FIRST_LIMIT - 2]);
    let (second, overflow) = query
        .read(std::iter::once(origins[0]), &excluded, SECOND_LIMIT)
        .unwrap();
    assert!(overflow);
    assert_eq!(second.len(), SECOND_LIMIT);
    assert_eq!(second[SECOND_LIMIT - 1].to, destinations[SECOND_LIMIT - 1]);
    cancel.cancel();
    assert!(matches!(
        query.read(origins.into_iter(), &excluded, FIRST_LIMIT),
        Err(Error::Cancelled)
    ));
}
