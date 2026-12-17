use std::borrow::Cow;
use std::fmt::Write as _;
use std::io;
use std::process::ExitCode;

use oah_core::design_sources::{ProposalReport, SourceReader};
use oah_core::intent::python_repr;

use super::{Flag, ROOT, emit, flag, json_text, run_with_env, token_is_option, usage};

const USAGE: &str = "usage: oah sources proposals [-h] [--design PROJECT/DESIGN] [--json]
                             [{list,assess}]";
const HELP: &str = "
positional arguments:
  {list,assess}

options:
  -h, --help            show this help message and exit
  --design PROJECT/DESIGN
  --json
";
const FLAGS: [&str; 3] = ["--help", "--design", "--json"];

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{USAGE}\n{HELP}"));
    ExitCode::SUCCESS
}

pub(super) fn dispatch<'a>(
    args: &'a [Cow<'_, str>],
    mut unknown: Vec<&'a str>,
) -> Option<ExitCode> {
    let bad = |message: &str| Some(usage(USAGE, " sources proposals", message));
    let mut action = None;
    let mut design = None;
    let mut json = false;
    let mut separated = false;
    let mut args = args.iter().map(AsRef::<str>::as_ref).peekable();
    while let Some(word) = args.next() {
        if !separated {
            match flag(word, true) {
                Some(Ok(Flag::Help)) => return Some(help()),
                Some(Ok(Flag::Json)) => {
                    json = true;
                    continue;
                }
                Some(Err(message)) => return bad(&message),
                None => {}
            }
            let (name, inline) = word
                .split_once('=')
                .map_or((word, None), |(name, value)| (name, Some(value)));
            if name == "--" && inline.is_some() {
                return bad(&format!(
                    "ambiguous option: {word} could match {}",
                    FLAGS.join(", ")
                ));
            }
            if name.starts_with("--d") && "--design".starts_with(name) {
                design = inline.or_else(|| {
                    args.next_if(|word| *word != "--" && !token_is_option(word, &FLAGS))
                });
                if design.is_none() {
                    return bad("argument --design: expected one argument");
                }
                continue;
            }
            if word == "--" {
                separated = true;
                if action.is_some() {
                    unknown.push(word);
                }
                continue;
            }
        }
        if action.is_none() && (separated || !token_is_option(word, &FLAGS)) {
            if !matches!(word, "list" | "assess") {
                return bad(&format!(
                    "argument action: invalid choice: {} (choose from list, assess)",
                    python_repr(word)
                ));
            }
            action = Some(word);
            if !separated && args.next_if(|word| *word == "--").is_some() {
                separated = true;
            }
        } else {
            unknown.push(word);
        }
    }
    if !unknown.is_empty() {
        return Some(usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        ));
    }
    if action == Some("assess") {
        return None;
    }
    Some(run_with_env(|env| {
        let report = SourceReader::open(env)?.list_recorded_proposals(env, design)?;
        let output = if json {
            json_text(&report)
        } else {
            human_report(report)
        };
        Ok((output, ExitCode::SUCCESS))
    }))
}

fn human_report(report: ProposalReport) -> String {
    let mut output = String::new();
    for item in report.proposals {
        let jev = &item.assessment["jev"];
        writeln!(
            output,
            "{:9} {}  {}/{} {}: {} {} jev={} applied={}",
            item.status,
            item.key,
            item.project,
            item.design,
            item.source,
            item.kind,
            item.labels.join(", "),
            jev.as_str().unwrap_or(&jev.to_string()),
            item.assessment["applied"].as_str().unwrap(),
        )
        .unwrap();
        for label in super::array(&item.assessment["labels"]) {
            writeln!(
                output,
                "  jev: {} ({:.2})",
                label["label"].as_str().unwrap(),
                label["probability"].as_f64().unwrap(),
            )
            .unwrap();
        }
    }
    for item in report.findings {
        writeln!(
            output,
            "finding   {} {}/{} {}: {}",
            item.kind, item.project, item.design, item.source, item.detail
        )
        .unwrap();
    }
    output
}
