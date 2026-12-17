use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Read};
use std::process::ExitCode;
use std::time::SystemTime;

use num_bigint::BigInt;
use oah_core::Coded;
use oah_core::design_materials::{
    self, BuildError, BuildOptions, CheckContext, CheckOptions, CheckReport, CheckStatus,
    MaterialSources, MaterialsDesignRef, MaterialsDesignView, MaterialsSnapshot,
};
use oah_core::design_records::{AuthorityError, DesignReadError, RevisionInfo};
use oah_core::design_sources::{SourceReader, material_facts, write_materials_output};
use oah_core::lease_document::{DesignContext, read_design_context};
use oah_core::paths::{Env, locate_project};
use serde_json::json;

use super::super::{ENVIRONMENT, REFUSED, design::parse_revision};
use super::{
    Flag, ROOT, emit, flag, json_text, looks_like_option, python_repr, redact_error, text, usage,
};

const GROUP: &str = "usage: oah sources materials [-h] <materials command> ...";
const RENDER: &str =
    "usage: oah sources materials render [-h] --design PROJECT/DESIGN --input INPUT
                                    [--out OUT] [--allow-unverified] [--json]";
const CHECK: &str = "usage: oah sources materials check [-h] --design PROJECT/DESIGN
                                   [--revision REVISION] [--json]";
const NUMBER_RANGE: &str = "OAH_MATERIALS_DESIGN_NUMBER_RANGE";
const GROUP_HELP: &str = "
positional arguments:
  <materials command>
    render             build the materials part from a selection JSON file
    check              whether a design's material decisions still match their
                       inputs

options:
  -h, --help           show this help message and exit
";
const RENDER_HELP: &str = "
options:
  -h, --help            show this help message and exit
  --design PROJECT/DESIGN
  --input INPUT         the selection JSON file, or - for standard input
  --out OUT             a new file inside this repository (default: standard
                        output)
  --allow-unverified
  --json                print the projection manifest as JSON
";
const CHECK_HELP: &str = "
options:
  -h, --help            show this help message and exit
  --design PROJECT/DESIGN
  --revision REVISION   check the materials part of this revision
  --json
";

pub(super) fn command() -> clap::Command {
    clap::Command::new("materials")
        .about("render or check a design's materials part")
        .subcommand_required(true)
        .subcommand(clap::Command::new("render"))
        .subcommand(clap::Command::new("check"))
}

pub(super) fn help(render: Option<bool>) -> ExitCode {
    let (line, body) = match render {
        None => (GROUP, GROUP_HELP),
        Some(true) => (RENDER, RENDER_HELP),
        Some(false) => (CHECK, CHECK_HELP),
    };
    emit(io::stdout(), &format!("{line}\n{body}"));
    ExitCode::SUCCESS
}

pub(super) fn help_action(action: &str) -> Option<ExitCode> {
    match action {
        "render" => Some(help(Some(true))),
        "check" => Some(help(Some(false))),
        _ => None,
    }
}

pub(super) fn dispatch<'a>(args: &'a [Cow<'_, str>], mut unknown: Vec<&'a str>) -> ExitCode {
    let mut args = args.iter().map(AsRef::as_ref).peekable();
    let render = loop {
        match args.next() {
            Some("render") => break true,
            Some("check") => break false,
            Some(word) => match flag(word, false) {
                Some(Ok(_)) => return help(None),
                Some(Err(error)) => return usage(GROUP, " sources materials", &error),
                None if looks_like_option(word) => unknown.push(word),
                None => {
                    return usage(
                        GROUP,
                        " sources materials",
                        &format!(
                            "argument <materials command>: invalid choice: {} (choose from render, check)",
                            python_repr(word)
                        ),
                    );
                }
            },
            None => {
                return usage(
                    GROUP,
                    " sources materials",
                    "the following arguments are required: <materials command>",
                );
            }
        }
    };
    let action_usage = |error: &str| {
        let (line, command) = if render {
            (RENDER, " sources materials render")
        } else {
            (CHECK, " sources materials check")
        };
        usage(line, command, error)
    };
    let options: &[&str] = if render {
        &["--design", "--input", "--out", "--allow-unverified"]
    } else {
        &["--design", "--revision"]
    };
    let (mut design, mut input, mut out, mut revision) = (None, None, None, None);
    let (mut allow_unverified, mut json) = (false, false);
    while let Some(word) = args.next() {
        if word == "--" {
            unknown.push(word);
            unknown.extend(args);
            break;
        }
        match flag(word, true) {
            Some(Ok(Flag::Help)) => return help(Some(render)),
            Some(Ok(Flag::Json)) => {
                json = true;
                continue;
            }
            Some(Err(error)) => return action_usage(&error),
            None => {}
        }
        let (name, inline) = word
            .split_once('=')
            .map_or((word, None), |(k, v)| (k, Some(v)));
        let option = options
            .iter()
            .copied()
            .find(|option| name.starts_with("--") && name.len() > 2 && option.starts_with(name));
        let value = match option {
            Some("--allow-unverified") => {
                if let Some(value) = inline {
                    return action_usage(&format!(
                        "argument --allow-unverified: ignored explicit argument {}",
                        python_repr(value)
                    ));
                }
                allow_unverified = true;
                continue;
            }
            Some(option) => {
                let Some(value) = inline.or_else(|| args.next_if(|word| !looks_like_option(word)))
                else {
                    return action_usage(&format!("argument {option}: expected one argument"));
                };
                value
            }
            None => {
                unknown.push(word);
                continue;
            }
        };
        match option {
            Some("--design") => design = Some(value),
            Some("--input") => input = Some(value),
            Some("--out") => out = Some(value),
            Some("--revision") => match parse_revision(value) {
                Ok(number) => revision = Some(number),
                Err(error) => return action_usage(&format!("argument --revision: {error}")),
            },
            _ => unreachable!("handled materials option"),
        }
    }
    let missing: Vec<_> = [
        (design.is_none(), "--design"),
        (render && input.is_none(), "--input"),
    ]
    .into_iter()
    .filter_map(|(required, name)| required.then_some(name))
    .collect();
    if !missing.is_empty() {
        return action_usage(&format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    }
    if !unknown.is_empty() {
        return usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    let action = if render {
        Action::Render {
            input: input.expect("required input"),
            out,
            allow_unverified,
        }
    } else {
        Action::Check(revision)
    };
    run(design.expect("required design"), action, json)
}

enum Action<'a> {
    Render {
        input: &'a str,
        out: Option<&'a str>,
        allow_unverified: bool,
    },
    Check(Option<BigInt>),
}

type Failure = (u8, String);
type Outcome = Result<(String, ExitCode), Failure>;

fn run(design: &str, action: Action<'_>, json: bool) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            emit(io::stderr(), &format!("{error}\n"));
            return ExitCode::from(ENVIRONMENT);
        }
    };
    match execute(&env, design, action, json) {
        Ok((output, status)) => {
            emit(io::stdout(), &output);
            status
        }
        Err((status, error)) => {
            emit(io::stderr(), &format!("{}\n", redact_error(&env, error)));
            ExitCode::from(status)
        }
    }
}

fn execute(env: &Env, design: &str, action: Action<'_>, json: bool) -> Outcome {
    let (project, name) = design
        .split_once('/')
        .filter(|(project, name)| !project.is_empty() && !name.is_empty())
        .ok_or_else(|| {
            (
                REFUSED,
                "OAH_SOURCES_USAGE: --design is PROJECT/DESIGN".into(),
            )
        })?;
    let reader = SourceReader::open(env).map_err(|error| (ENVIRONMENT, error.to_string()))?;
    let repository =
        locate_project(env, env.cwd()).map_err(|error| (ENVIRONMENT, error.to_string()))?;
    let state = repository
        .state_dir
        .parent()
        .expect("versioned state directory");
    let now = SystemTime::now().into();
    let sources = reader.materials_at(now);
    let read =
        read_design_context(env, &repository.root, state, project, name, |context| {
            let Some(view) = design_view(&context) else {
                return design_unavailable(design, &action, json, &sources, NUMBER_RANGE);
            };
            match &action {
                Action::Render {
                    input,
                    out,
                    allow_unverified,
                } => {
                    let mut options = BuildOptions::new(now);
                    options.allow_unverified = *allow_unverified;
                    let mut raw = String::new();
                    if *input == "-" {
                        io::stdin().read_to_string(&mut raw).map_err(input_error)?;
                    } else {
                        raw =
                            std::fs::read_to_string(env.cwd().join(input)).map_err(input_error)?;
                    }
                    let selection = serde_json::from_str(&raw).map_err(|error| {
                        (
                            REFUSED,
                            format!("OAH_MATERIALS_INVALID: the selection is not JSON ({error})"),
                        )
                    })?;
                    let built = design_materials::build(&selection, &sources, &view, options)
                        .map_err(|error| build_failure(error, json))?;
                    for warning in built.warnings {
                        let location = warning
                            .material
                            .map_or(String::new(), |name| format!(" {name}"));
                        emit(
                            io::stderr(),
                            &format!("{}{location}: {}\n", warning.code, warning.detail),
                        );
                    }
                    let output = if let Some(out) = out {
                        let path =
                            write_materials_output(&repository.root, out, built.text.as_bytes())
                                .map_err(|error| build_failure(error, json))?;
                        if json {
                            json_text(&json!({"projection": built.projection, "out": path}))
                        } else {
                            format!(
                                "OAH_MATERIALS_WRITTEN {} ({} bytes)\n",
                                path.display(),
                                built.text.len()
                            )
                        }
                    } else if json {
                        json_text(&json!({"projection": built.projection, "text": built.text}))
                    } else {
                        built.text
                    };
                    Ok((output, ExitCode::SUCCESS))
                }
                Action::Check(revision) => {
                    let historical;
                    let part = if let Some(revision) = revision {
                        historical = match context.revision_snapshot(revision) {
                            Ok((_, texts)) => texts,
                            Err(error) => {
                                return unavailable(design, json, &sources, design_code(&error));
                            }
                        };
                        historical.get("materials")
                    } else {
                        view.current.materials_text.as_ref()
                    };
                    let part = part.ok_or_else(|| (REFUSED, format!(
                    "OAH_MATERIALS_MISSING: {design} has no materials part at that revision"
                )))?;
                    let record = &context.resolved.record;
                    let acceptance = match (record.accepted(), &view.accepted) {
                        (Some(item), Some(accepted)) => {
                            let Ok(sequence) = u64::try_from(&item.sequence) else {
                                return unavailable(design, json, &sources, NUMBER_RANGE);
                            };
                            Some(json!({
                                "sequence": sequence, "record": item.record,
                                "revision": accepted.reference.revision, "digest": item.digest,
                            }))
                        }
                        _ => None,
                    };
                    let options = CheckOptions {
                        sources: Some(&sources),
                        context: Some(CheckContext {
                            view: &view,
                            project: &record.project.id,
                            uid: &record.project.uid,
                            design: name,
                            authority: &record.project.authority,
                            source: context.resolved.source.as_str(),
                            freshness: context.resolved.freshness.as_str(),
                            page_state: context.page_state,
                            recovery_pending: context.recovery_pending(),
                            acceptance: acceptance.as_ref(),
                        }),
                        ..CheckOptions::default()
                    };
                    check(design, json, Some(part), options)
                }
            }
        });
    match read {
        Ok(outcome) => outcome,
        Err(error) => design_unavailable(design, &action, json, &sources, design_code(&error)),
    }
}

fn design_view(context: &DesignContext<'_, '_>) -> Option<MaterialsDesignView> {
    let snapshot = |(info, texts): (&RevisionInfo, &BTreeMap<String, String>)| {
        Some(MaterialsSnapshot {
            reference: design_ref(info)?,
            title: info.title.clone(),
            parts: info.parts.clone(),
            materials_text: texts.get("materials").cloned(),
        })
    };
    let accepted = match context.accepted_snapshot() {
        Ok(accepted) => Some(snapshot(accepted)?),
        Err(_) => None,
    };
    Some(MaterialsDesignView {
        current: snapshot(context.current_snapshot())?,
        accepted,
        history: context
            .resolved
            .record
            .chain()
            .iter()
            .map(design_ref)
            .collect::<Option<_>>()?,
    })
}

fn design_ref(info: &RevisionInfo) -> Option<MaterialsDesignRef> {
    Some(MaterialsDesignRef {
        project: info.project.clone(),
        uid: info.uid.clone(),
        design: info.design.clone(),
        revision: u64::try_from(&info.revision).ok()?,
        digest: info.digest.clone(),
    })
}

fn design_code(error: &DesignReadError) -> &'static str {
    match error {
        DesignReadError::Authority(AuthorityError::RefUnavailable { .. }) => "ref-unavailable",
        error => error.code(),
    }
}

fn design_unavailable(
    design: &str,
    action: &Action<'_>,
    json: bool,
    sources: &dyn MaterialSources,
    code: &str,
) -> Outcome {
    match action {
        Action::Check(_) => unavailable(design, json, sources, code),
        Action::Render { .. } => Err((
            ENVIRONMENT,
            format!(
                "OAH_SOURCES_DESIGN_UNAVAILABLE: {code}; design authority is unknown. Retry the read before using design-dependent results."
            ),
        )),
    }
}

fn unavailable(design: &str, json: bool, sources: &dyn MaterialSources, code: &str) -> Outcome {
    check(
        design,
        json,
        None,
        CheckOptions {
            sources: Some(sources),
            unavailable: Some(code),
            ..CheckOptions::default()
        },
    )
}

fn check(design: &str, json: bool, part: Option<&str>, options: CheckOptions<'_>) -> Outcome {
    let report = design_materials::check(part, options, material_facts)
        .map_err(|error| build_failure(error, false))?;
    let status = if report.overall == CheckStatus::Current {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(REFUSED)
    };
    let output = if json {
        json_text(&report)
    } else {
        human_check(design, &report)
    };
    Ok((output, status))
}

fn human_check(design: &str, report: &CheckReport) -> String {
    let mut output = format!("{design}: {}\n", status_text(report.overall));
    for decision in &report.decisions {
        let id = serde_json::from_str::<String>(decision.id.get())
            .unwrap_or_else(|_| decision.id.get().to_owned());
        let problems = if decision.problems.is_empty() {
            String::new()
        } else {
            format!(" ({})", decision.problems.join(", "))
        };
        let _ = writeln!(
            output,
            "  decision {id}: {}{problems}",
            status_text(decision.input_status)
        );
    }
    for read in &report.source_reads {
        let _ = writeln!(
            output,
            "  material {}: evidence {}, eligibility {}, upstream {}, confirmed {}",
            text(&read["material"]),
            text(&read["historical_evidence"]),
            text(&read["eligibility"]),
            text(&read["upstream_freshness"]),
            text(&read["historical_times"]["confirmed_at"])
        );
    }
    for problem in &report.problems {
        let _ = writeln!(output, "  problem: {problem}");
    }
    output
}

fn status_text(status: CheckStatus) -> &'static str {
    match status {
        CheckStatus::Current => "current",
        CheckStatus::Invalid => "invalid",
        CheckStatus::Unknown => "unknown",
        CheckStatus::Stale => "stale",
        CheckStatus::NeedsReview => "needs-review",
    }
}

fn input_error(error: io::Error) -> Failure {
    (
        ENVIRONMENT,
        format!("OAH_SOURCES_IO: {error}. Check permissions and free disk space, then retry."),
    )
}

fn build_failure(error: BuildError, json: bool) -> Failure {
    if json
        && error
            .details
            .as_object()
            .is_some_and(|details| !details.is_empty())
    {
        emit(
            io::stdout(),
            &json_text(&json!({"code": error.code(), "details": error.details})),
        );
    }
    let status = match error.code() {
        "OAH_SOURCES_STATE_CORRUPT" | "OAH_SOURCES_IO" | "OAH_STATE_IO" => ENVIRONMENT,
        _ => REFUSED,
    };
    (status, error.to_string())
}
