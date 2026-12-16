use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use chrono::{SecondsFormat, Utc};
use serde_json::{Value, value::RawValue};

use super::{
    ParentInventoryError, Settings,
    assess::{self, Assessment, CapabilityId, Need, Origin, Refusal},
    child, read_parent, relay,
};
use crate::config::ConfigError;
use crate::paths::{self, PathsError, PathsErrorKind, ProjectKind};
use crate::skills::{
    admission::{AdmittedSkill, DispatchRequest, admit_dispatch},
    task_selection::SelectionError,
};

pub enum Error {
    Environment(String),
    Admission(SelectionError),
    Capability(Refusal),
    Relay(relay::Error),
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Environment(_) => 69,
            Self::Admission(error) if error.is_environment() => 69,
            Self::Admission(_) => 1,
            Self::Capability(error) => error.exit_code(),
            Self::Relay(error) => error.exit_code(),
        }
    }

    pub fn repository(error: Option<PathsError>, cwd: &Path) -> Self {
        let detail = match error {
            Some(error) if error.kind() == PathsErrorKind::GitMissing => {
                "OAH_GIT_MISSING: git was not found on PATH".into()
            }
            Some(error) if error.kind() != PathsErrorKind::GitProbeFailed => error.to_string(),
            _ => format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                cwd.display()
            ),
        };
        Self::Environment(detail)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Environment(detail) => f.write_str(detail),
            Self::Admission(error) => error.fmt(f),
            Self::Capability(error) => error.fmt(f),
            Self::Relay(error) => error.fmt(f),
        }
    }
}

impl From<ConfigError> for Error {
    fn from(error: ConfigError) -> Self {
        Self::Environment(error.to_string())
    }
}

fn json_error(error: serde_json::Error) -> Error {
    Error::Environment(format!("OAH_STATE_UNSUPPORTED: {error}"))
}

fn skill_needs(items: &[AdmittedSkill]) -> Vec<Need> {
    let mut positions = BTreeMap::new();
    let mut needs: Vec<Need> = Vec::new();
    for item in items {
        for name in item.review.frontmatter.allowed_tools.iter().flatten() {
            let name = name.split('(').next().unwrap_or_default();
            let Some((server, tool)) = name
                .strip_prefix("mcp__")
                .and_then(|tail| tail.split_once("__"))
            else {
                continue;
            };
            let Ok(id) = CapabilityId::try_from(format!("mcp:{server}/{tool}")) else {
                continue;
            };
            let position = *positions.entry(id.clone()).or_insert_with(|| {
                let position = needs.len();
                needs.push(Need {
                    capability_id: id,
                    required: false,
                    origin: Origin::Skill,
                    by: Vec::new(),
                });
                position
            });
            let need = &mut needs[position];
            need.required |= item.required;
            need.by.push(format!("skill:{}", item.skill));
        }
    }
    needs
}

pub struct Request<'a> {
    pub env: &'a paths::Env,
    pub task: &'a str,
    pub engine: super::Engine,
    pub stage: assess::Stage,
    pub needs_file: Option<&'a Path>,
    pub parent_inventory: Option<&'a Path>,
    pub relay_refs: &'a [String],
    pub now: chrono::DateTime<Utc>,
}

pub fn for_task(request: &Request<'_>) -> Result<Option<Box<RawValue>>, Error> {
    let env = request.env;
    let project = paths::locate_project(env, env.cwd())
        .map_err(|error| Error::repository(Some(error), env.cwd()))?;
    let ProjectKind::Git { common_dir } = &project.kind else {
        return Err(Error::repository(None, env.cwd()));
    };
    let state = env
        .var("OAH_STATE_DIR")
        .filter(|path| !path.is_empty())
        .map_or_else(|| common_dir.join("oah"), |path| env.cwd().join(path));
    let admitted = admit_dispatch(&DispatchRequest {
        env,
        project: &project,
        state: &state,
        task: request.task,
        engine: request.engine,
        stage: request.stage,
        needs_file: request.needs_file,
        now: &request.now.to_rfc3339_opts(SecondsFormat::Micros, false),
    })
    .map_err(Error::Admission)?;
    let settings = Settings::load(&project.root)?;
    let needs = skill_needs(&admitted.items);
    if needs.is_empty() && request.relay_refs.is_empty() {
        return Ok(None);
    }
    let home = paths::user_home(env).map_err(|error| Error::Environment(error.to_string()))?;
    let child = child(
        request.engine,
        &project.root,
        env,
        &home,
        request.now.into(),
        &settings,
    );
    let parent = request
        .parent_inventory
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| {
            read_parent(&env.cwd().join(path), request.now).map_err(|error| {
                Refusal::new(
                    ParentInventoryError::CODE,
                    "",
                    format!(
                        "the parent inventory {}: {}",
                        path.display(),
                        error.detail()
                    ),
                )
            })
        })
        .transpose()
        .map_err(Error::Capability)?;
    let refs: BTreeSet<_> = request.relay_refs.iter().collect();
    let results =
        refs.into_iter()
            .map(|id| {
                relay::load(&state, id, request.now)
                    .map_err(|error| match error {
                        relay::Error::Refused { reason, detail } => Error::Capability(
                            Refusal::new("OAH_CAPABILITY_RELAY_REQUIRED", reason, detail),
                        ),
                        error @ (relay::Error::Recorded(_)
                        | relay::Error::Input(_)
                        | relay::Error::Io(_)) => Error::Relay(error),
                    })?
                    .assessment()
                    .map_err(json_error)
            })
            .collect::<Result<Vec<_>, _>>()?;
    let task = serde_json::from_value(admitted.task).map_err(json_error)?;
    let design = admitted
        .design
        .map(serde_json::from_value)
        .transpose()
        .map_err(json_error)?;
    let requires = settings
        .requires
        .into_iter()
        .map(|(id, deps)| {
            Ok((
                CapabilityId::try_from(id)?,
                deps.into_iter()
                    .map(CapabilityId::try_from)
                    .collect::<Result<Vec<_>, _>>()?,
            ))
        })
        .collect::<Result<_, String>>()
        .map_err(Error::Environment)?;
    let assessed = assess::assess(
        &Assessment {
            task: &task,
            design: design.as_ref(),
            engine: request.engine,
            stage: request.stage,
            needs: &needs,
            child: &child,
            parent: parent.as_ref(),
            results: &results,
            requires: &requires,
            now: request.now,
            class_needs: &[],
            class_status: Some("unused(plan-pure)"),
            frozen_prep: None,
        },
        |_| None,
        None,
    )
    .map_err(Error::Capability)?;
    let parsed: Value = serde_json::from_str(assessed.get()).map_err(json_error)?;
    Ok(parsed["selected"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty())
        .then_some(assessed))
}
