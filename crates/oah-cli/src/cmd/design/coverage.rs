use super::{Arg, ArgAction, ArgMatches, BigInt, Command, Env, emit};
use oah_core::app::Session;
use oah_core::design_coverage::{
    self, CoverageEditRef, CoverageEditV1, CoverageError, CoverageReport, Evidence, StageChoice,
};
use oah_core::design_records::RevisionInfo;
use oah_core::fsx::{FsxErrorKind, publish_new};
use oah_core::lease_document::read_design_context;
use oah_core::paths::Project;
use oah_core::tasks::{CancelToken, NoProgress};
use serde::Serialize;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

pub(super) const USAGE: &str =
    "usage: oah design coverage P D [--revision N | --accepted] [--json] [--check] [--next]
       oah design coverage edit P D --from EDITS.json [--lang en|ko] [--out FILE]";
pub(super) const HELP: &str = "
Reads only. `edit` writes nothing to the design: it prints the new coverage
part and the exact `oah design save` command that stores it.

positional arguments:
  [edit] P D           the project and design, after `edit` to build a new
                       part

options:
  -h, --help           show this help message and exit
  --revision REVISION  read this revision instead of the current one
  --accepted           read the accepted revision
  --json
  --check              exit 1 (OAH_COVERAGE_INCOMPLETE) unless complete
  --next               the stage to work on next: the first frontier stage, or
                       the one Jev chose among two or more (current revision
                       only)
  --from EDITS.json    edit: a CoverageEditV1 file
  --lang {en,ko}       edit: the language of the human section
  --out OUT            edit: write the new part to this new file instead of
                       standard output\n";

type Failure = (u8, String);

pub(super) fn command(revision: Arg) -> Command {
    let mut command = Command::new("coverage")
        .infer_long_args(true)
        .args_override_self(true)
        .arg(
            Arg::new("words")
                .value_name("[edit] P D")
                .required(true)
                .num_args(1..)
                .allow_negative_numbers(true),
        )
        .arg(revision);
    for flag in ["accepted", "json", "check", "next"] {
        command = command.arg(Arg::new(flag).long(flag).action(ArgAction::SetTrue));
    }
    for (key, name) in [("from", "EDITS.json"), ("lang", "{en,ko}"), ("out", "OUT")] {
        command = command.arg(
            Arg::new(key)
                .long(key)
                .value_name(name)
                .allow_negative_numbers(true),
        );
    }
    command
}

fn input(message: &str) -> Failure {
    (1, format!("OAH_DESIGN_INPUT_INVALID: {message}"))
}

fn invalid(message: impl std::fmt::Display) -> Failure {
    (1, format!("{}: {message}", design_coverage::INVALID_CODE))
}

fn refused(error: CoverageError) -> Failure {
    (1, error.to_string())
}

pub(super) fn execute(
    env: &Env,
    project: &Project,
    args: &ArgMatches,
) -> Result<(ExitCode, String), Failure> {
    let words: Vec<_> = args
        .get_many::<String>("words")
        .expect("required argument")
        .map(String::as_str)
        .collect();
    let (project_id, design, editing) = match words.as_slice() {
        [project, design] => (*project, *design, false),
        ["edit", project, design] => (*project, *design, true),
        _ => {
            return Err(input(
                "use `oah design coverage P D` or `oah design coverage edit P D --from EDITS.json`",
            ));
        }
    };
    design_coverage::validate_design_ids(project_id, design)
        .map_err(|error| (error.exit_code(), error.to_string()))?;
    let option = |key| {
        args.get_one::<String>(key)
            .filter(|value| !value.is_empty())
            .map(String::as_str)
    };
    let from = option("from");
    let lang = option("lang");
    let out = option("out");
    let revision = args.get_one::<BigInt>("revision");
    let accepted = args.get_flag("accepted");
    let json = args.get_flag("json");
    let check = args.get_flag("check");
    let next = args.get_flag("next");
    let envelope = if editing {
        if revision.is_some() || accepted || json || check || next {
            return Err(input("coverage edit takes --from, --lang and --out only"));
        }
        let from = from.ok_or_else(|| {
            input("coverage edit needs --from EDITS.json (a CoverageEditV1 file)")
        })?;
        Some(read_edit(from)?)
    } else {
        if from.is_some() || lang.is_some() || out.is_some() {
            return Err(input(
                "--from, --lang and --out belong to `oah design coverage edit`",
            ));
        }
        if revision.is_some() && accepted {
            return Err(input("give --revision or --accepted, not both"));
        }
        if next && (revision.is_some() || accepted) {
            return Err(input("--next reads the current revision only"));
        }
        None
    };
    let state = project.state_dir.parent().expect("versioned state path");
    let design_error =
        |error: oah_core::design_records::DesignReadError| (error.exit_code(), error.to_string());
    read_design_context(env, &project.root, state, project_id, design, |context| {
        let (info, texts, source) = if accepted {
            let (info, texts) = context.accepted_snapshot().map_err(design_error)?;
            (info, Cow::Borrowed(texts), "accepted")
        } else if let Some(revision) = revision {
            let (info, texts) = context.revision_snapshot(revision).map_err(design_error)?;
            (info, texts, "revision")
        } else {
            let (info, texts) = context.current_snapshot();
            (info, Cow::Borrowed(texts), "current")
        };
        let mut record = design_coverage::read(&texts, lang.unwrap_or("en")).map_err(refused)?;
        let evidence = Evidence::read(env.cwd(), state, &record, envelope.as_ref());
        if let Some(envelope) = envelope {
            if let Some(lang) = lang {
                record.set_language(lang).map_err(refused)?;
            }
            let reference = CoverageEditRef {
                project: project_id,
                design,
                revision: &info.revision,
                digest: &info.digest,
            };
            let (part, event) = envelope
                .render_part(&record, &texts, &reference, &evidence)
                .map_err(refused)?;
            return finish_edit(&reference, &envelope, &part, &event, out)
                .map(|output| (ExitCode::SUCCESS, output));
        }
        let report = design_coverage::evaluate(&record, &texts, &evidence);
        let step = next
            .then(|| {
                let advise = |options: &BTreeMap<String, &'static str>| {
                    let session = Session::new(env.clone());
                    let cancel = CancelToken::new();
                    let ctx = session.ctx(&cancel, &NoProgress);
                    design_coverage::advise_stage(
                        &ctx,
                        &project.root,
                        state,
                        info,
                        texts.get("design").map_or("", String::as_str),
                        options,
                        |notice| {
                            emit(io::stderr(), &format!("{notice}\n"));
                        },
                    )
                };
                design_coverage::try_choose_stage(&report, Some(advise))
            })
            .transpose()
            .map_err(|error| (super::super::ENVIRONMENT, error))?;
        let output = if json {
            let revision =
                RawValue::from_string(info.revision.to_string()).expect("numeric revision");
            serde_json::to_string_pretty(&Json {
                project: project_id,
                design,
                revision: &revision,
                digest: &info.digest,
                source,
                report: &report,
                next: step.as_ref(),
            })
            .map_err(|error| (super::super::ENVIRONMENT, error.to_string()))?
                + "\n"
        } else {
            text_report(info, source, &report, step.as_ref())
        };
        if check && !report.complete {
            emit(io::stdout(), &output);
            emit(
                io::stderr(),
                &format!(
                    "{}: {project_id}/{design} r{} is not complete:\n  {}\n",
                    design_coverage::INCOMPLETE_CODE,
                    info.revision,
                    report.blocking.join("\n  ")
                ),
            );
            return Ok((ExitCode::from(1), String::new()));
        }
        Ok((ExitCode::SUCCESS, output))
    })
    .map_err(design_error)?
}

#[derive(Serialize)]
struct Json<'a> {
    project: &'a str,
    design: &'a str,
    revision: &'a RawValue,
    digest: &'a str,
    source: &'static str,
    #[serde(flatten)]
    report: &'a CoverageReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<&'a StageChoice>,
}

fn text_report(
    info: &RevisionInfo,
    source: &str,
    report: &CoverageReport,
    next: Option<&StageChoice>,
) -> String {
    let yes_no = |set| if set { "yes" } else { "no" };
    let mut output = format!(
        "OAH_COVERAGE {}/{} r{} {} ({source}) complete={}\n",
        info.project,
        info.design,
        info.revision,
        info.digest,
        yes_no(report.complete)
    );
    for stage in &report.stages {
        let mut extra = Vec::new();
        if stage.recheck {
            extra.push(format!("re-check: {}", stage.recheck_reasons.join(", ")));
        }
        if !stage.open.is_empty() {
            extra.push(format!("open: {}", stage.open.join(", ")));
        }
        let line = format!(
            "  {:<10} {:<15} {}",
            stage.id,
            stage.status,
            extra.join("; ")
        );
        writeln!(output, "{}", line.trim_end()).unwrap();
    }
    let frontier = if report.frontier.is_empty() {
        "-".into()
    } else {
        report.frontier.join(", ")
    };
    writeln!(output, "frontier: {frontier}").unwrap();
    if let Some(step) = next {
        write!(
            output,
            "next: {} (jev={}, applied={}",
            step.stage.unwrap_or("-"),
            step.jev,
            yes_no(step.applied)
        )
        .unwrap();
        if let Some(reason) = &step.reason {
            write!(output, ", {reason}").unwrap();
        }
        output.push_str(")\n");
    }
    if !report.blocking.is_empty() {
        writeln!(output, "blocking:\n  {}", report.blocking.join("\n  ")).unwrap();
    }
    output
}

fn read_edit(from: &str) -> Result<CoverageEditV1, Failure> {
    if from != "-" {
        return CoverageEditV1::from_file(Path::new(from)).map_err(refused);
    }
    let mut bytes = Vec::new();
    io::stdin()
        .take(design_coverage::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(invalid)?;
    if bytes.len() > design_coverage::MAX_BYTES {
        return Err(invalid(format!(
            "the edit is over {} bytes",
            design_coverage::MAX_BYTES
        )));
    }
    let raw = std::str::from_utf8(&bytes)
        .map_err(|_| invalid("the edit on standard input is not UTF-8"))?;
    CoverageEditV1::parse_input(raw).map_err(refused)
}

fn finish_edit(
    reference: &CoverageEditRef<'_>,
    envelope: &CoverageEditV1,
    part: &str,
    event: &str,
    out: Option<&str>,
) -> Result<String, Failure> {
    let target = out.map(absolute_output).transpose().map_err(invalid)?;
    let filename = target
        .as_deref()
        .map_or(Cow::Borrowed("FILE"), Path::to_string_lossy);
    let revision = reference.revision.to_string();
    let reason = envelope.summary();
    let mut command = [
        "oah",
        "design",
        "save",
        reference.project,
        reference.design,
        "--expect-revision",
        &revision,
        "--expect-digest",
        reference.digest,
        "--part",
        &format!("coverage={filename}"),
        "--reason",
        &reason,
        "--event",
        event,
    ]
    .into_iter()
    .map(quote)
    .collect::<Vec<_>>()
    .join(" ");
    command.push('\n');
    let heading = format!(
        "OAH_COVERAGE_EDIT {}/{} from r{} {}",
        reference.project, reference.design, revision, reference.digest
    );
    if let Some(target) = target {
        publish_new(&target, part.as_bytes()).map_err(|error| {
            if error.kind() == FsxErrorKind::Exists {
                invalid(format!(
                    "{} exists; --out takes a new file name",
                    target.display()
                ))
            } else {
                (super::super::ENVIRONMENT, error.to_string())
            }
        })?;
        Ok(format!(
            "{heading}: wrote {} ({} op(s))\n{command}",
            target.display(),
            envelope.operation_count()
        ))
    } else {
        emit(io::stdout(), part);
        emit(
            io::stderr(),
            &format!("{heading}: save the part above to a file, then run\n{command}"),
        );
        Ok(String::new())
    }
}

fn absolute_output(out: &str) -> io::Result<PathBuf> {
    let path = std::path::absolute(out)?;
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            component => normalized.push(component),
        }
    }
    Ok(normalized)
}

#[cfg(not(windows))]
fn quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&byte))
    {
        arg.into()
    } else {
        format!("'{}'", arg.replace('\'', "'\"'\"'"))
    }
}

#[cfg(windows)]
fn quote(arg: &str) -> String {
    let quoted = arg.is_empty() || arg.contains([' ', '\t']);
    let mut result = String::new();
    if quoted {
        result.push('"');
    }
    let mut slashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => slashes += 1,
            _ => {
                let count = if ch == '"' { 2 * slashes + 1 } else { slashes };
                result.extend(std::iter::repeat_n('\\', count));
                result.push(ch);
                slashes = 0;
            }
        }
    }
    result.extend(std::iter::repeat_n(
        '\\',
        if quoted { 2 * slashes } else { slashes },
    ));
    if quoted {
        result.push('"');
    }
    result
}
