use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::app::Ctx;
use crate::config::{ProjectTools, WikiIndexDevice};
use crate::dto::{WikiIndexModel, WikiIndexResult, WikiIndexSource, WikiIndexState};
use crate::paths::{self, Env, ProjectKind};

use super::runner::{ReplyProblem, RunnerError, path_outside};
use super::wiki_active_generation::{select_records, stored_exclude};
use super::wiki_ollama_metadata::model_names;
use super::wiki_source_rules::{RULE, unsafe_name};
use super::wiki_source_snapshot as source;
use super::wiki_state::{self, Error as StateError};

pub(super) const DEFAULT_MODEL: &str = "bge-m3:latest";
pub(super) const LEGACY_MODEL: &str = "qwen3-embedding:0.6b";

pub(super) const GIT: Problem = (
    "OAH_WIKI_INDEX_GIT",
    "Install Git or add it to your device's PATH, then try again.",
);
pub(super) const STATE: Problem = (
    "OAH_WIKI_INDEX_STATE",
    "Check that your OAH state folder is accessible.",
);

pub(super) const NOT_A_REPO: Problem = (
    "OAH_WIKI_INDEX_NOT_A_REPO",
    "Open a Git project to build an index. You can still search the wiki files directly.",
);
pub(super) type Problem = (&'static str, &'static str);
type Record = Map<String, Value>;

pub(crate) fn read(
    ctx: &Ctx<'_>,
    project_id: &str,
    root: &Path,
    settings: &ProjectTools,
    device: &WikiIndexDevice,
) -> Result<WikiIndexResult, RunnerError> {
    read_with_state(ctx, project_id, root, settings, device, || {
        wiki_state::read_for_status(ctx.session, project_id)
    })
}

pub(super) fn read_with_state(
    ctx: &Ctx<'_>,
    project_id: &str,
    root: &Path,
    settings: &ProjectTools,
    device: &WikiIndexDevice,
    read_state: impl FnOnce() -> Result<wiki_state::State, StateError>,
) -> Result<WikiIndexResult, RunnerError> {
    let mut env = ctx.env.clone();
    match env.var("PATH").and_then(|path| path_outside(path, root)) {
        Some(path) => env.set("PATH", path),
        None => env.remove("PATH"),
    }
    let ctx = Ctx { env: &env, ..*ctx };
    if paths::find_git(&env).is_err() {
        return Ok(unavailable(GIT));
    }
    if !ctx
        .session
        .project()
        .is_some_and(|open| matches!(open.project.kind, ProjectKind::Git { .. }))
    {
        return Ok(unavailable(NOT_A_REPO));
    }

    let managed = &settings.managed.wiki_index;
    let selection = match source::Selection::new(&settings.wiki.dir.value, &managed.exclude.value) {
        Ok(selection) => selection,
        Err(err) => return Ok(unavailable(source_problem(err))),
    };
    let snapshot = match source::read(&ctx, project_id, &selection, None, source::RELEASED_LIMITS) {
        Err(source::Error::Cancelled) => {
            return Err(RunnerError::Cancelled {
                may_have_changed: false,
            });
        }
        Err(source::Error::Worktree) => return Ok(unavailable(GIT)),
        other => other,
    };

    let tools = if device.gbrain.is_empty() {
        gbrain_on_path(&env)
    } else {
        Some(PathBuf::from(&device.gbrain))
    };
    if tools
        .as_ref()
        .is_some_and(|program| !valid_argument(&program.to_string_lossy()))
        || (!device.bun_entry.is_empty() && !valid_argument(&device.bun_entry))
    {
        return Ok(unavailable((
            "OAH_WIKI_INDEX_USAGE",
            "The local wiki index could not complete this action.",
        )));
    }
    let saved = match read_state() {
        Ok(saved) => Some(saved),
        Err(StateError::Missing) => None,
        Err(_) => return Ok(unavailable(STATE)),
    };
    let (current, pending) = match saved
        .as_ref()
        .map(wiki_state::State::status_records)
        .transpose()
    {
        Ok(records) => records.unwrap_or_default(),
        Err(_) => return Ok(unavailable(STATE)),
    };
    let records = select_records(current.as_ref(), pending.as_ref(), |_| {
        saved
            .as_ref()
            .is_some_and(|saved| saved.generation.is_some())
    });
    let model = records.active.and_then(|active| active.get("model"));
    let requested = tools
        .as_ref()
        .map(|_| model_name(&managed.embedding_model.value, model));
    let state = index_state(
        records.active,
        records.pending.is_some(),
        snapshot.as_ref().ok(),
        requested,
    );
    let mut reply = result(true, state);
    match snapshot {
        Ok(snapshot) => {
            reply.source = Some(WikiIndexSource {
                commit: snapshot.commit,
                notes: Some(
                    u32::try_from(snapshot.entries.len())
                        .expect("snapshot is bounded to 2000 notes"),
                ),
            })
        }
        Err(err) => apply_problem(&mut reply, source_problem(err)),
    }
    reply.model = model.map(model_view).transpose()?;
    Ok(reply)
}

pub(super) fn model_name<'a>(configured: &'a str, saved: Option<&Value>) -> &'a str {
    match configured {
        "" if saved.and_then(|model| model["resolved"].as_str()) == Some(LEGACY_MODEL) => {
            LEGACY_MODEL
        }
        "" => DEFAULT_MODEL,
        name => name,
    }
}

pub(super) fn index_state(
    active: Option<&Record>,
    pending: bool,
    snapshot: Option<&source::Snapshot>,
    model: Option<&str>,
) -> WikiIndexState {
    freshness(
        active,
        pending,
        snapshot.map(|snapshot| SourceSelection {
            wiki_dir: &snapshot.wiki_dir,
            digest: &snapshot.digest,
            exclude: &snapshot.exclude,
        }),
        model.map(|name| ModelSelection {
            name,
            dimensions: None,
        }),
    )
    .state()
}

pub(super) fn gbrain_on_path(env: &Env) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::split_paths(env.var("PATH")?)
            .map(|dir| dir.join("gbrain.exe"))
            .find(|candidate| candidate.is_file())
    }
    #[cfg(target_os = "macos")]
    {
        use crate::proc::resolve::{Resolution, Rule, resolve};
        match resolve(env, "gbrain", Rule::Unix) {
            Resolution::Found(program) => Some(program.source),
            _ => None,
        }
    }
}

pub(super) fn valid_argument(value: &str) -> bool {
    value.chars().count() <= 1024 && !unsafe_name(&value.replace('\\', "/"))
}

struct ModelSelection<'a> {
    name: &'a str,
    dimensions: Option<u32>,
}

struct SourceSelection<'a> {
    wiki_dir: &'a str,
    digest: &'a str,
    exclude: &'a [String],
}

#[derive(Debug, PartialEq, Eq)]
enum Reason {
    SourceUnavailable,
    SelectionChanged,
    ContentChanged,
    ModelChanged,
    DimensionsChanged,
}

enum Freshness {
    NotBuilt,
    Incomplete,
    Indexed(Vec<Reason>),
}

impl Freshness {
    fn state(&self) -> WikiIndexState {
        match self {
            Self::NotBuilt => WikiIndexState::NotBuilt,
            Self::Incomplete => WikiIndexState::Incomplete,
            Self::Indexed(reasons) if reasons.is_empty() => WikiIndexState::Ready,
            Self::Indexed(_) => WikiIndexState::Stale,
        }
    }
}

fn freshness(
    active: Option<&Record>,
    has_pending: bool,
    source: Option<SourceSelection<'_>>,
    requested: Option<ModelSelection<'_>>,
) -> Freshness {
    let Some(active) = active else {
        return if has_pending {
            Freshness::Incomplete
        } else {
            Freshness::NotBuilt
        };
    };
    let mut reasons = Vec::new();
    match source {
        None => reasons.push(Reason::SourceUnavailable),
        Some(source) if active.get("wiki_dir").and_then(Value::as_str) != Some(source.wiki_dir) => {
            reasons.push(Reason::SelectionChanged)
        }
        Some(source)
            if active.get("manifest_digest").and_then(Value::as_str) != Some(source.digest)
                || !number_equals(active.get("rule"), RULE as u32) =>
        {
            reasons.push(
                if stored_exclude(active).ne(source.exclude.iter().map(String::as_str)) {
                    Reason::SelectionChanged
                } else {
                    Reason::ContentChanged
                },
            );
        }
        Some(_) => {}
    }
    if let Some(requested) = requested {
        let model = &active["model"];
        if !model_names(requested.name)
            .is_ok_and(|(_, resolved)| model["resolved"].as_str() == Some(resolved.as_ref()))
        {
            reasons.push(Reason::ModelChanged);
        }
        if requested
            .dimensions
            .is_some_and(|dimensions| !number_equals(model.get("dimensions"), dimensions))
        {
            reasons.push(Reason::DimensionsChanged);
        }
    }
    Freshness::Indexed(reasons)
}

fn number_equals(value: Option<&Value>, expected: u32) -> bool {
    match value {
        Some(Value::Bool(value)) => u32::from(*value) == expected,
        _ => value.and_then(Value::as_f64) == Some(f64::from(expected)),
    }
}

fn model_view(model: &Value) -> Result<WikiIndexModel, RunnerError> {
    let name = match &model["name"] {
        Value::Null | Value::Bool(false) => &model["resolved"],
        Value::String(text) if text.is_empty() => &model["resolved"],
        Value::Number(number) if number.as_f64() == Some(0.0) => &model["resolved"],
        Value::Array(values) if values.is_empty() => &model["resolved"],
        Value::Object(values) if values.is_empty() => &model["resolved"],
        value => value,
    };
    let name = printable(name.as_str().unwrap_or_default(), 128);
    let dimensions = &model["dimensions"];
    let dimensions = match dimensions {
        Value::Bool(_) => return Err(ReplyProblem::Malformed.into()),
        Value::Number(number) if !number.is_f64() => Some(
            dimensions
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(ReplyProblem::Malformed)?,
        ),
        _ => None,
    };
    Ok(WikiIndexModel { name, dimensions })
}

pub(super) fn printable(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .filter(|&ch| {
            use GeneralCategory::*;
            ch == ' '
                || !matches!(
                    get_general_category(ch),
                    Control
                        | Format
                        | Unassigned
                        | PrivateUse
                        | SpaceSeparator
                        | LineSeparator
                        | ParagraphSeparator
                )
        })
        .collect()
}

pub(super) fn source_problem(err: source::Error) -> Problem {
    use source::Error::*;
    match err {
        Selection => (
            "OAH_WIKI_INDEX_SELECTION",
            "Choose a project-relative wiki folder and review the index exclusions.",
        ),
        NoSnapshot => (
            "OAH_WIKI_INDEX_NO_SNAPSHOT",
            "Commit the wiki notes before building a local index.",
        ),
        NoNotes => (
            "OAH_WIKI_INDEX_NO_NOTES",
            "Commit at least one Markdown note in the selected wiki folder.",
        ),
        TooLarge => (
            "OAH_WIKI_INDEX_TOO_LARGE",
            "The selected wiki exceeds the local index limits. Choose a smaller folder.",
        ),
        _ => GIT,
    }
}

pub(super) fn apply_problem(reply: &mut WikiIndexResult, (code, message): Problem) {
    reply.code = Some(code.to_owned());
    reply.message = Some(message.to_owned());
}

pub(super) fn unavailable(problem: Problem) -> WikiIndexResult {
    let mut reply = result(false, WikiIndexState::Unavailable);
    apply_problem(&mut reply, problem);
    reply
}

pub(super) fn result(ok: bool, state: WikiIndexState) -> WikiIndexResult {
    WikiIndexResult {
        ok,
        state,
        code: None,
        message: None,
        source: None,
        model: None,
        mode: None,
        results: None,
        truncated: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn released_freshness_orders_source_model_and_dimensions() {
        let mut active = json!({
            "rule": 1, "wiki_dir": "docs/wiki", "manifest_digest": "saved",
            "model": { "resolved": "bge-m3:latest", "dimensions": 1024 }
        });
        let source = |exclude| SourceSelection {
            wiki_dir: "docs/wiki",
            digest: "saved",
            exclude,
        };
        let changed = |active: &Value, source: Option<SourceSelection<'_>>| {
            let Freshness::Indexed(reasons) = freshness(
                active.as_object(),
                false,
                source,
                Some(ModelSelection {
                    name: "nomic-embed-text",
                    dimensions: Some(768),
                }),
            ) else {
                panic!("expected active state")
            };
            reasons
        };
        use Reason::*;
        assert_eq!(
            changed(&active, None),
            [SourceUnavailable, ModelChanged, DimensionsChanged]
        );
        assert_eq!(
            changed(&active, Some(source(&[]))),
            [ModelChanged, DimensionsChanged]
        );
        active["rule"] = Value::Null;
        assert_eq!(
            changed(&active, Some(source(&[]))),
            [ContentChanged, ModelChanged, DimensionsChanged]
        );
        let exclude = ["private/**".into()];
        assert_eq!(
            changed(&active, Some(source(&exclude))),
            [SelectionChanged, ModelChanged, DimensionsChanged]
        );
        active["rule"] = Value::Bool(true);
        assert_eq!(
            changed(&active, Some(source(&exclude))),
            [ModelChanged, DimensionsChanged]
        );
    }
}
