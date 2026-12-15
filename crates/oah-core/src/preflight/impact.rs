use std::path::Path;

use crate::app::{self, Ctx, Session};
use crate::error::Coded;
use crate::project_tools::impact_map_manifest::{Error, Generator, desktop::preflight_rows};
use crate::project_tools::impact_map_store::{RefreshAction, RefreshError, refresh_map};

use super::{Check, CheckLevel, project::general_seconds};

pub(super) enum Impact {
    Lines(Vec<String>),
    NoCommit,
    Stale(String),
}

pub(super) fn run(ctx: &Ctx<'_>, root: &Path, state: &Path, touch: &[String]) -> Impact {
    let refresh_failed = |reason| {
        Impact::Stale(format!(
            "OAH_IMPACT_STALE: the impact map could not be refreshed ({reason}). Fix that, run oah impact refresh, then retry; oah never works from a stale map"
        ))
    };
    let mut env = ctx.env.clone();
    if ctx
        .env
        .non_empty("OAH_STATE_DIR")
        .is_some_and(|path| Path::new(path).is_relative())
    {
        env.set("OAH_STATE_DIR", state);
    }
    let session = Session::new(env);
    let impact_ctx = session.ctx(ctx.cancel, ctx.progress);
    let project = match app::project_open(&impact_ctx, root) {
        Ok(project) => project,
        Err(error) => return refresh_failed(format!("{}: {}", error.code(), error.message())),
    };
    let map = match refresh_map(&impact_ctx, &project.id, Generator::Oah1_7_14, false) {
        Ok(map) => map,
        Err(error) if error.code() == "OAH_IMPACT_NO_COMMIT" => return Impact::NoCommit,
        Err(error) => {
            let reason = match &error {
                RefreshError::Capture(Error::ConfigValue(error)) | RefreshError::Build(Error::ConfigValue(error)) => {
                    format!("{}: {error}", error.code())
                }
                RefreshError::LockTimeout { wait, .. } => {
                    let displayed = ctx.env.non_empty("OAH_STATE_DIR").map_or(state, Path::new);
                    format!("{}: {}: another oah command holds {}; waited {}s", error.code(), error.code(), displayed.join("impact").join(".lock").display(), general_seconds(wait.as_secs_f64()))
                }
                RefreshError::InputsMoved => "OAH_IMPACT_STALE: files kept changing while the impact map was built (3 attempts), so it was not stored; let your edits settle, then run oah impact refresh.".into(),
                _ => format!("{}: {}", error.code(), error.message()),
            };
            return refresh_failed(reason);
        }
    };
    let Some(commit) = map.stored["manifest"]["head"].as_str() else {
        return refresh_failed("OAH_IMPACT_INVALID_DATA: the map has no commit".to_owned());
    };
    let action = match map.action {
        RefreshAction::Fresh => "fresh",
        RefreshAction::Built => "built",
        RefreshAction::Refreshed => "refreshed",
    };
    let short = commit.chars().take(12).collect::<String>();
    let mut lines = vec![format!("map {action} at {short}")];
    if !touch.is_empty() {
        match preflight_rows(&impact_ctx, &project.id, touch) {
            Ok(rows) => lines.extend(rows),
            Err(reason) => {
                return Impact::Stale(format!(
                    "OAH_IMPACT_STALE: the impact map changed while it was read ({reason}); run oah preflight again"
                ));
            }
        }
    }
    Impact::Lines(lines)
}

impl Impact {
    pub(super) fn check(
        self,
        touch: &[String],
        not_proven: &mut Vec<String>,
    ) -> (Check, &'static str) {
        match self {
            Self::NoCommit => {
                not_proven.push(
                    "what else the touched paths affect (impact=unavailable: no commits yet)"
                        .into(),
                );
                (
                    Check::new(
                        "impact",
                        CheckLevel::Info,
                        "impact=unavailable(no commits yet): there is nothing to map yet; make a first commit",
                    ),
                    "unavailable(no commits yet)",
                )
            }
            Self::Stale(reason) => {
                not_proven
                    .push("what else the touched paths affect (the impact map is stale)".into());
                (Check::new("impact", CheckLevel::Abort, reason), "stale")
            }
            Self::Lines(lines) if touch.is_empty() => {
                not_proven.push("what else your paths affect: no --touch paths were given".into());
                (
                    Check::new(
                        "impact",
                        CheckLevel::Info,
                        format!(
                            "the impact map is current ({}); pass --touch PATH… to see bound gates",
                            lines[0]
                        ),
                    ),
                    "skipped(no --touch paths)",
                )
            }
            Self::Lines(details) => (
                Check {
                    name: "impact",
                    level: CheckLevel::Info,
                    message: format!("{} item(s) for {}", details.len(), touch.join(", ")),
                    details,
                },
                "used",
            ),
        }
    }
}
