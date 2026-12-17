use std::collections::HashSet;
use std::path::Path;
use std::process::ExitCode;

use clap::{Arg, ArgAction, ArgMatches, Command, builder::PossibleValuesParser};
use num_bigint::BigInt;
use oah_core::app::Session;
use oah_core::design_records::DesignReadError;
use oah_core::fsx::skill_publish::{Content, ProjectRoot, PublishError};
use oah_core::lease_document::{choose_packet_design, publish_packet_link};
use oah_core::packet_check::packet_path;
use oah_core::packet_render::{StagePlanOptions, render, stage_plans};
use oah_core::paths::{Env, PathsErrorKind, ProjectKind, locate_project, user_home};
use oah_core::recommend_request::judgement_path;
use oah_core::scope;
use oah_core::tasks::{CancelToken, NoProgress};
use oah_core::worker_tier::{INTENSITY_SCORES, KIND_SCORES, REASONING_SCORES, RISK_SCORES};

use super::{EOL, display_path};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use crate::cmd::impact;
use crate::cmd::{ENVIRONMENT, design::parse_revision};

pub(super) const HELP: &str = "usage: oah packet new [-h] [--scope PATH]
                      [--kind {quick,docs,research,review,implementation,refactor,broad-audit,packet,adversarial-review,migration,security,high-risk-review,design}]
                      [--intensity {low,medium,high,max}]
                      [--reasoning {low,medium,high,xhigh,max}]
                      [--risk {low,normal,high,critical}] [--no-rerank]
                      [--design PROJECT/DESIGN] [--design-revision N]
                      task

positional arguments:
  task

options:
  -h, --help            show this help message and exit
  --scope PATH          a path this task may write, or 'repo'; repeat for more
                        (fills ## Scope)
  --kind {quick,docs,research,review,implementation,refactor,broad-audit,packet,adversarial-review,migration,security,high-risk-review,design}
                        what kind of work
  --intensity {low,medium,high,max}
                        how much work
  --reasoning {low,medium,high,xhigh,max}
                        how much thinking it needs
  --risk {low,normal,high,critical}
                        how bad a mistake would be
  --no-rerank           keep the rule order of the skills; the re-ranker is
                        not asked (recorded as rerank=unused(disabled-by-
                        brief))
  --design PROJECT/DESIGN
                        link the packet to this design: a ## Design section
                        names the revision the requirements are written from
  --design-revision N   the design revision to name (default: the accepted
                        revision, else the newest)
";

pub(super) fn command() -> Command {
    let mut command = Command::new("new")
        .about("Scaffold a draft packet for a task, with its plan scored by rules")
        .override_help(HELP)
        .infer_long_args(true)
        .args_override_self(true)
        .arg(Arg::new("task").required(true))
        .arg(Arg::new("scope").long("scope").action(ArgAction::Append))
        .arg(
            Arg::new("no-rerank")
                .long("no-rerank")
                .action(ArgAction::SetTrue),
        )
        .arg(Arg::new("design").long("design"))
        .arg(
            Arg::new("design-revision")
                .long("design-revision")
                .allow_negative_numbers(true)
                .value_parser(clap::builder::ValueParser::new(parse_revision)),
        );
    for (name, scores) in [
        ("kind", KIND_SCORES),
        ("intensity", INTENSITY_SCORES),
        ("reasoning", REASONING_SCORES),
        ("risk", RISK_SCORES),
    ] {
        command = command.arg(
            Arg::new(name)
                .long(name)
                .value_parser(PossibleValuesParser::new(
                    scores.iter().map(|&(value, _)| value),
                )),
        );
    }
    command
}

pub(super) fn run(env: Env, args: &ArgMatches) -> ExitCode {
    match create(&env, args) {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, diagnostic)) => {
            eprint!("{diagnostic}{EOL}");
            ExitCode::from(code)
        }
    }
}

type Failure = (u8, String);

fn create(env: &Env, args: &ArgMatches) -> Result<(), Failure> {
    let value = |key| args.get_one::<String>(key).map(String::as_str);
    let task = value("task").expect("required task");
    let not_repo = || {
        (
            ENVIRONMENT,
            format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                env.cwd().display()
            ),
        )
    };
    let project = locate_project(env, env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => (
            ENVIRONMENT,
            "OAH_GIT_MISSING: git was not found on PATH".into(),
        ),
        PathsErrorKind::GitProbeFailed | PathsErrorKind::HomeUnavailable => not_repo(),
        _ => (ENVIRONMENT, error.to_string()),
    })?;
    if !matches!(project.kind, ProjectKind::Git { .. }) {
        return Err(not_repo());
    }
    let root = &project.root;
    let state = project
        .state_dir
        .parent()
        .expect("Git state has a v1 child");
    let path = packet_path(root, task).map_err(|error| (1, error.to_string()))?;
    let source = display_path(&path, Some(root));
    if path.symlink_metadata().is_ok() {
        return Err((
            1,
            format!(
                "OAH_PACKET_EXISTS: {source} already exists; edit it, and raise its Revision when the goal changes"
            ),
        ));
    }
    let spec = value("design").filter(|spec| !spec.is_empty());
    let revision = args.get_one::<BigInt>("design-revision");
    if spec.is_none() && revision.is_some() {
        return Err((
            1,
            "OAH_USAGE: --design-revision needs --design PROJECT/DESIGN".into(),
        ));
    }
    let choose = |spec| choose_packet_design(env, &project, spec, revision);
    let design_error = |error: DesignReadError| (error.exit_code(), error.to_string());
    let linked = spec.map(choose).transpose().map_err(design_error)?;
    let given_scope: Vec<_> = args
        .get_many::<String>("scope")
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let scope = scope::normalize(&given_scope, root).map_err(|error| (1, error))?;
    let scoped: Vec<_> = scope.iter().map(String::as_str).collect();
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    let map = impact::ensure_fresh().and_then(|result| {
        let info = impact::refresh_info(&result)?;
        let short: String = info.commit.chars().take(12).collect();
        Ok(format!("impact=map {} at {short}", info.action))
    });
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let map: Result<String, _> = {
        let (code, message) = oah_core::project_tools::NATIVE_IMPACT_UNAVAILABLE;
        Err((code, message.to_owned()))
    };
    let impact = match map {
        Ok(line) => line,
        Err(("OAH_IMPACT_NO_COMMIT", _)) => "impact=unavailable(no commits yet)".into(),
        Err((code, reason)) => {
            let reason = if code.starts_with("OAH_CONFIG_") || code == "OAH_STATE_LOCK_TIMEOUT" {
                format!("{code}: {reason}")
            } else {
                reason
            };
            return Err((
                ENVIRONMENT,
                format!(
                    "OAH_IMPACT_STALE: the impact map could not be refreshed ({code}: {reason}). Fix that, run oah impact refresh, then retry; oah never works from a stale map. Nothing was written."
                ),
            ));
        }
    };
    let session = Session::new(env.clone());
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let plans = stage_plans(
        &ctx,
        root,
        state,
        &scoped,
        StagePlanOptions {
            kind: value("kind"),
            intensity: value("intensity"),
            reasoning: value("reasoning"),
            risk: value("risk"),
            no_rerank: args.get_flag("no-rerank"),
        },
        |notice| eprint!("{notice}{EOL}"),
    )
    .map_err(|error| (ENVIRONMENT, error))?;
    let text = render(
        task,
        Some(&plans.plan_text()),
        &scope,
        linked.as_ref().map(|(design, _)| design),
    )
    .map_err(|error| (1, error.to_string()))?;
    let home = user_home(env).map_err(|error| (ENVIRONMENT, error.to_string()))?;
    let target = ProjectRoot::open(root, &home).map_err(|error| design_error(packet_io(error)))?;
    let write = || publish(&target, &path, task, text.as_bytes());
    if let Some((spec, (design, accepted))) = spec.zip(linked.as_ref()) {
        publish_packet_link(env, &project, task, design, || {
            if choose(spec)? != (design.clone(), *accepted) {
                return Err(DesignReadError::Resolution {
                    code: "OAH_DESIGN_FRESHNESS_UNKNOWN",
                    message: format!("the chosen revision of {spec} changed while the packet was planned; retry the command"),
                    exit_code: ENVIRONMENT,
                });
            }
            write()
        }).map_err(design_error)?;
    } else {
        write().map_err(design_error)?;
    }

    for warning in plans.warnings {
        eprint!("warning {warning}{EOL}");
    }
    let mut seen = HashSet::new();
    for warning in plans.stages.iter().flat_map(|plan| &plan.warnings) {
        if warning.contains("OAH_SCOPE_EMPTY") && seen.insert(warning) {
            eprint!("warning {warning}{EOL}");
        }
    }
    if !judgement_path(state, task, "design").is_ok_and(|path| path.is_file()) {
        eprint!(
            "OAH_DESIGN_UNJUDGED: no design judgement is recorded for task {task}; before writing the design, run oah recommend --kind design --task {task} --request-file <your request file>{EOL}"
        );
    }
    print!("{impact}{EOL}OAH_PACKET_CREATED {source}{EOL}");
    if let Some((design, accepted)) = linked {
        let note = if accepted {
            "accepted".into()
        } else {
            format!(
                "draft: oah start waits until revision {} is accepted",
                design.revision
            )
        };
        print!("OAH_DESIGN_LINKED {} ({note}){EOL}", design.line());
        print!(
            "Write the intent from the design: oah design show {} {} --revision {} prints it.{EOL}",
            design.project, design.design, design.revision
        );
    }
    let plan: Vec<_> = plans
        .stages
        .iter()
        .map(|stage| {
            format!(
                "{} → {} → {}",
                stage.stage,
                stage.owner.as_str(),
                stage.tier.as_str()
            )
        })
        .collect();
    print!(
        "plan: {}{EOL}",
        if plan.is_empty() {
            "none".into()
        } else {
            plan.join("; ")
        }
    );
    if let Some(first) = plans.stages.first() {
        let skills: Vec<_> = plans
            .stages
            .iter()
            .map(|stage| {
                let ids = stage
                    .skills
                    .iter()
                    .map(|skill| skill.id.as_str())
                    .collect::<Vec<_>>();
                let ids = if ids.is_empty() {
                    "none".into()
                } else {
                    ids.join(",")
                };
                format!("{}={ids}", stage.stage)
            })
            .collect();
        print!("skills: {} rerank={}{EOL}", skills.join(" "), first.rerank);
    }
    print!(
        "Next: describe the problem, the outcome and checkable success conditions, check the Scope paths and the plan, then change 'Status: draft' to 'Status: accepted' and run: oah packet check {task}{EOL}"
    );
    Ok(())
}

fn publish(
    target: &ProjectRoot,
    path: &Path,
    task: &str,
    bytes: &[u8],
) -> Result<(), DesignReadError> {
    let mut folder = target.folder().map_err(packet_io)?;
    for name in [".oah", "tasks", task] {
        folder = match folder.create_folder(name) {
            Ok(folder) => folder,
            Err(PublishError::Occupied) => folder.folder(name).map_err(packet_io)?,
            Err(error) => return Err(packet_io(error)),
        };
    }
    folder.publish_new("PACKET.md", bytes).map_err(|error| {
        if matches!(error, PublishError::Occupied) {
            DesignReadError::Resolution {
                code: "OAH_PACKET_EXISTS",
                message: format!("{} already exists; edit it instead", path.display()),
                exit_code: 1,
            }
        } else {
            packet_io(error)
        }
    })?;
    match folder
        .read("PACKET.md", bytes.len() as u64)
        .map_err(packet_io)?
    {
        Content::Bytes(saved) if saved == bytes => folder.check().map_err(packet_io),
        _ => Err(packet_io(PublishError::Changed)),
    }
}

fn packet_io(error: PublishError) -> DesignReadError {
    DesignReadError::Resolution {
        code: "OAH_PACKET_IO",
        message: format!(
            "{error}. Check the folder's permissions and free disk space, then retry."
        ),
        exit_code: ENVIRONMENT,
    }
}
