use std::borrow::Cow;
use std::fmt::Write as _;
use std::io;
use std::process::ExitCode;

use oah_core::design_sources::{CheckResult, NativeCheck, NativeCheckReport, SourceReader};
use oah_core::intent::python_repr;
use serde::Serialize;

use super::{ROOT, dispatch_with_env, emit, json_text, usage};
use crate::cmd::argparse_option_like;

const COMMAND: &str = " sources check";
const USAGE: &str = "usage: oah sources check [-h] [--scheduled] [--json] [id ...]";
const HELP: &str = "
positional arguments:
  id

options:
  -h, --help   show this help message and exit
  --scheduled  the daily OS entry's bounded pass
  --json
";

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{USAGE}\n{HELP}"));
    ExitCode::SUCCESS
}

enum Ids {
    Before,
    Reading,
    After,
}

pub(super) fn dispatch<'a>(
    args: &'a [Cow<'_, str>],
    mut unknown: Vec<&'a str>,
) -> Option<ExitCode> {
    let (mut json, mut scheduled) = (false, false);
    let mut ids = Vec::new();
    let mut position = Ids::Before;
    let mut separated = false;
    for word in args.iter().map(|word| word.as_ref()) {
        if !separated && word == "--" {
            separated = true;
            if matches!(position, Ids::After) {
                unknown.push(word);
            } else {
                position = Ids::Reading;
            }
            continue;
        }
        let (flag, attached) = option(word);
        if !separated && (flag.is_some() || argparse_option_like(word)) {
            if matches!(position, Ids::Reading) {
                position = Ids::After;
            }
            match (flag, attached) {
                (Some(flag), Some(value)) => {
                    let label = if flag == "--help" { "-h/--help" } else { flag };
                    return Some(usage(
                        USAGE,
                        COMMAND,
                        &format!(
                            "argument {label}: ignored explicit argument {}",
                            python_repr(value)
                        ),
                    ));
                }
                (Some("--help"), None) => return Some(help()),
                (Some("--scheduled"), None) => scheduled = true,
                (Some("--json"), None) => json = true,
                _ => unknown.push(word),
            }
        } else if matches!(position, Ids::After) {
            unknown.push(word);
        } else {
            ids.push(word);
            position = Ids::Reading;
        }
    }
    if !unknown.is_empty() {
        return Some(usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        ));
    }
    let mode = if scheduled {
        NativeCheck::Scheduled(&ids)
    } else {
        NativeCheck::Manual(&ids)
    };
    dispatch_with_env(|env| {
        let sources = SourceReader::open(env)?;
        Ok(sources
            .check_native(mode, env)?
            .map(|report| render(report, json)))
    })
}

fn option(word: &str) -> (Option<&'static str>, Option<&str>) {
    if let Some(cluster) = word.strip_prefix("-h") {
        let rest = cluster.trim_start_matches('h');
        let attached = rest
            .strip_prefix('=')
            .or_else(|| rest.starts_with('-').then_some(rest));
        return (Some("--help"), attached);
    }
    let (name, attached) = word
        .split_once('=')
        .map_or((word, None), |(name, value)| (name, Some(value)));
    let flag = ["--help", "--scheduled", "--json"]
        .into_iter()
        .find(|flag| name.starts_with("--") && name.len() > 2 && flag.starts_with(name));
    (flag, attached)
}

#[derive(Serialize)]
struct ManualReport<'a> {
    results: &'a [CheckResult],
}

fn render(report: NativeCheckReport, json: bool) -> (String, ExitCode) {
    let (output, failed) = match report {
        NativeCheckReport::Scheduled(report) => {
            let output = if json {
                json_text(&report)
            } else {
                format!(
                    "OAH_SOURCES_SCAN {} checked={} outstanding={}\n",
                    report.outcome,
                    report.results.len(),
                    report.outstanding.len()
                )
            };
            (output, report.outcome.starts_with("partial"))
        }
        NativeCheckReport::Manual(results) => {
            let failed = results.iter().any(|item| {
                matches!(
                    item.result,
                    "failed"
                        | "blocked"
                        | "unverified"
                        | "state-corrupt"
                        | "superseded"
                        | "skipped-rate-limited"
                        | "over-budget"
                )
            });
            let output = if json {
                json_text(&ManualReport { results: &results })
            } else {
                let mut output = String::new();
                for item in results {
                    let _ = write!(
                        output,
                        "{:24} {:16} {}",
                        item.source, item.result, item.freshness
                    );
                    if !item.problems.is_empty() {
                        output.push(' ');
                        output.push_str(&item.problems.join(", "));
                    }
                    output.push('\n');
                }
                output
            };
            (output, failed)
        }
    };
    (output, ExitCode::from(u8::from(failed)))
}
