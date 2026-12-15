use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::LazyLock;

use clap::Command;
use fancy_regex::Regex;
use oah_core::intent::python_repr;
use oah_core::worker_tier::{
    Axes, INTENSITY_SCORES, KIND_SCORES, REASONING_SCORES, RISK_SCORES, Recommendation, Tier,
    recommend,
};
use serde::{Serialize, Serializer};

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const USAGE: &str = "usage: oah recommend [-h]
                     [--kind {quick,docs,research,review,implementation,refactor,broad-audit,packet,adversarial-review,migration,security,high-risk-review,design}]
                     [--intensity {low,medium,high,max}]
                     [--reasoning {low,medium,high,xhigh,max}]
                     [--risk {low,normal,high,critical}] [--request-file PATH]
                     [--task TASK] [--scope PATH] [--engine {claude,codex}]
                     [--stage {initial,review,correction}] [--json]";

const OPTIONS: &[&str] = &[
    "--help",
    "--kind",
    "--intensity",
    "--reasoning",
    "--risk",
    "--request-file",
    "--task",
    "--scope",
    "--engine",
    "--stage",
    "--json",
];

const UNSUPPORTED: &str =
    "--request-file, --engine and --stage require native adapters that are not available yet";

fn help() -> String {
    format!("{USAGE}

options:
  -h, --help            show this help message and exit
  --kind {{quick,docs,research,review,implementation,refactor,broad-audit,packet,adversarial-review,migration,security,high-risk-review,design}}
                        what kind of work
  --intensity {{low,medium,high,max}}
                        how much work
  --reasoning {{low,medium,high,xhigh,max}}
                        how much thinking it needs
  --risk {{low,normal,high,critical}}
                        how bad a mistake would be
  --request-file PATH   with --kind design or packet: Jev judges the work from
                        the user's request in this UTF-8 file (at most 1 MB);
                        the other axes become optional
  --task TASK           the task the judgement is recorded under (with
                        --request-file)
  --scope PATH          a path the work may change, sent after the request;
                        repeat for more (with --request-file)
  --engine {{claude,codex}}
                        also show the model this engine would use (launches
                        nothing)
  --stage {{initial,review,correction}}
                        the stage to apply, with its floor; alone, it names
                        its engine
  --json                print machine-readable JSON

{UNSUPPORTED}.
")
}

pub fn command() -> Command {
    Command::new("recommend")
        .about("Pick a tier from four difficulty axes")
        .override_help(platform_text(&help()))
}

#[derive(Default)]
struct Options<'a> {
    kind: Option<&'a str>,
    intensity: Option<&'a str>,
    reasoning: Option<&'a str>,
    risk: Option<&'a str>,
    request_file: Option<&'a str>,
    task: Option<&'a str>,
    scope: Vec<&'a str>,
    engine: Option<&'a str>,
    stage: Option<&'a str>,
    json: bool,
}

impl<'a> Options<'a> {
    fn axes(&self) -> Option<Axes<'a>> {
        Some(Axes {
            kind: self.kind?,
            intensity: self.intensity?,
            reasoning: self.reasoning?,
            risk: self.risk?,
        })
    }

    fn usage_problem(&self) -> Option<String> {
        if self.request_file.is_none() {
            if self.task.is_some() || !self.scope.is_empty() {
                return Some("--task and --scope go with --request-file; add --request-file <file> with --kind design or packet, or drop them".into());
            }
            return self.axes().is_none().then(|| "give --kind, --intensity, --reasoning and --risk, or judge design or packet work with --kind design --task <task> --request-file <file>".into());
        }
        let Some(kind @ ("design" | "packet")) = self.kind else {
            return Some("--request-file judges design or packet work only; use it with --kind design or --kind packet, or give the four difficulty axes without --request-file".into());
        };
        let example = format!("oah recommend --kind {kind} --task <task> --request-file <file>");
        let Some(task) = self.task else {
            return Some(format!(
                "--request-file needs --task <task>, the task to record the judgement under: {example}"
            ));
        };
        if task.len() > 64
            || !task.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !task
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Some(format!(
                "--task {} is not a task name; use letters, digits, '.', '_' and '-' (at most 64), as in {example}",
                python_repr(task)
            ));
        }
        None
    }

    fn unsupported_options(&self) -> impl Iterator<Item = &'static str> {
        [
            (self.request_file.is_some(), "--request-file"),
            (self.engine.is_some(), "--engine"),
            (self.stage.is_some(), "--stage"),
        ]
        .into_iter()
        .filter_map(|(given, flag)| given.then_some(flag))
    }
}

fn check_choice<'a>(
    flag: &str,
    value: &str,
    choices: impl Iterator<Item = &'a str> + Clone,
) -> Result<(), String> {
    if choices.clone().any(|choice| choice == value) {
        Ok(())
    } else {
        Err(format!(
            "argument {flag}: invalid choice: {} (choose from {})",
            python_repr(value),
            choices.collect::<Vec<_>>().join(", ")
        ))
    }
}

fn takes_value(arg: &str) -> bool {
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-\.?\p{Nd}").expect("decimal prefix"));

    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    if arg == "--"
        || name.starts_with("-h")
        || name.starts_with("--") && OPTIONS.iter().any(|flag| flag.starts_with(name))
    {
        return false;
    }
    !arg.starts_with('-')
        || arg == "-"
        || arg.contains(' ')
        || NEGATIVE.is_match(arg).unwrap_or(false)
}

fn parse_source_args<'a>(args: &[&'a str]) -> Result<Option<Options<'a>>, String> {
    let error = |problem: &str| format!("{USAGE}\noah recommend: error: {problem}");
    let mut extra = Vec::new();
    let mut args = args.iter().copied().peekable();
    let mut options = Options::default();

    while let Some(arg) = args.next() {
        if arg == "--" {
            extra.push(arg);
            extra.extend(args);
            break;
        }
        let (name, mut attached) = arg
            .split_once('=')
            .map_or((arg, None), |(name, value)| (name, Some(value)));
        let flag = if name.starts_with("-h") {
            if name != "-h" {
                attached = None;
            }
            "--help"
        } else if let Some(&exact) = OPTIONS.iter().find(|&&flag| flag == name) {
            exact
        } else if name.starts_with("--") {
            let matches: Vec<_> = OPTIONS
                .iter()
                .copied()
                .filter(|flag| flag.starts_with(name))
                .collect();
            match matches.as_slice() {
                [only] => *only,
                [] => {
                    extra.push(arg);
                    continue;
                }
                _ => {
                    return Err(error(&format!(
                        "ambiguous option: {arg} could match {}",
                        matches.join(", ")
                    )));
                }
            }
        } else {
            extra.push(arg);
            continue;
        };
        if matches!(flag, "--help" | "--json") {
            if let Some(value) = attached {
                let label = if flag == "--help" { "-h/--help" } else { flag };
                return Err(error(&format!(
                    "argument {label}: ignored explicit argument {}",
                    python_repr(value)
                )));
            }
            if flag == "--help" {
                return Ok(None);
            }
            options.json = true;
            continue;
        }
        let value = attached
            .or_else(|| args.next_if(|arg| takes_value(arg)))
            .ok_or_else(|| error(&format!("argument {flag}: expected one argument")))?;
        let (slot, scores) = match flag {
            "--kind" => (&mut options.kind, KIND_SCORES),
            "--intensity" => (&mut options.intensity, INTENSITY_SCORES),
            "--reasoning" => (&mut options.reasoning, REASONING_SCORES),
            "--risk" => (&mut options.risk, RISK_SCORES),
            "--request-file" => (&mut options.request_file, &[][..]),
            "--task" => (&mut options.task, &[][..]),
            "--scope" => {
                options.scope.push(value);
                continue;
            }
            "--engine" => {
                check_choice(flag, value, ["claude", "codex"].into_iter())
                    .map_err(|e| error(&e))?;
                options.engine = Some(value);
                continue;
            }
            "--stage" => {
                check_choice(flag, value, ["initial", "review", "correction"].into_iter())
                    .map_err(|e| error(&e))?;
                options.stage = Some(value);
                continue;
            }
            _ => unreachable!("known option {flag}"),
        };
        if !scores.is_empty() {
            check_choice(flag, value, scores.iter().map(|&(name, _)| name))
                .map_err(|e| error(&e))?;
        }
        *slot = Some(value);
    }
    if !extra.is_empty() {
        return Err(format!(
            "{ROOT_USAGE}\noah: error: unrecognized arguments: {}",
            extra.join(" ")
        ));
    }
    Ok(Some(options))
}

#[derive(Serialize)]
struct Report<'a> {
    tier: Tier,
    score: u8,
    base: Tier,
    reasons: Vec<String>,
    axes: Axes<'a>,
    #[serde(flatten)]
    judgement: Option<Judgement<'a>>,
}

#[derive(Serialize)]
struct Judgement<'a> {
    rule_tier: Tier,
    tier_source: &'a str,
    jev: Jev<'a>,
    #[serde(rename = "reason", serialize_with = "serialize_reasons")]
    reasons: &'a [&'a str],
    task: Option<&'a str>,
}

#[derive(Serialize)]
struct Jev<'a> {
    status: &'a str,
    tier: Option<Tier>,
    confidence: Option<f64>,
    truncated: bool,
}

fn serialize_reasons<S: Serializer>(reasons: &[&str], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&reasons.join("; "))
}

impl<'a> Report<'a> {
    fn from_rules(axes: Axes<'a>, rule: Recommendation) -> Self {
        let mut report = Self {
            tier: rule.tier,
            score: rule.score,
            base: rule.base,
            reasons: rule.reasons,
            axes,
            judgement: None,
        };
        if axes.kind == "design" {
            report.tier = Tier::Max;
            report.judgement = Some(Judgement {
                rule_tier: rule.tier,
                tier_source: "rules",
                jev: Jev {
                    status: "unused(no-request)",
                    tier: None,
                    confidence: None,
                    truncated: false,
                },
                reasons: &["design unjudged: unused(no-request)"],
                task: None,
            });
        }
        report
    }
}

impl fmt::Display for Report<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OAH_RECOMMEND tier={}", self.tier.as_str())?;
        if let Some(judgement) = &self.judgement {
            write!(
                f,
                " rule_tier={} jev={}",
                judgement.rule_tier.as_str(),
                judgement.jev.status
            )?;
        }
        writeln!(f, " score={} base={}", self.score, self.base.as_str())?;
        for reason in &self.reasons {
            writeln!(f, "  {reason}")?;
        }
        if let Some(judgement) = &self.judgement {
            for reason in judgement.reasons {
                writeln!(f, "  {reason}")?;
            }
        }
        Ok(())
    }
}

pub fn run(args: &[OsString]) -> ExitCode {
    let args = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>();
    let Some(args) = args else {
        return diagnostic(
            &format!("{USAGE}\noah recommend: error: arguments must be valid UTF-8"),
            super::USAGE,
        );
    };
    let options = match parse_source_args(&args) {
        Ok(Some(options)) => options,
        Ok(None) => return stdout(&help()),
        Err(error) => return diagnostic(&error, super::USAGE),
    };
    if let Some(problem) = options.usage_problem() {
        return diagnostic(&format!("OAH_RECOMMEND_USAGE: {problem}"), super::USAGE);
    }
    let unsupported: Vec<_> = options.unsupported_options().collect();
    if !unsupported.is_empty() {
        return diagnostic(
            &format!(
                "OAH_RECOMMEND_UNSUPPORTED: native support for {} is unavailable; use the four axes without these options",
                unsupported.join(", ")
            ),
            super::REFUSED,
        );
    }
    let axes = options
        .axes()
        .expect("four axes were validated for a plain recommendation");
    let report = match recommend(axes) {
        Ok(rule) => Report::from_rules(axes, rule),
        Err(error) => return diagnostic(&error.to_string(), super::REFUSED),
    };
    if options.json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => stdout(&format!("{json}\n")),
            Err(error) => diagnostic(&format!("OAH_OUTPUT_IO: {error}"), super::ENVIRONMENT),
        }
    } else {
        stdout(&report.to_string())
    }
}

fn diagnostic(message: &str, code: u8) -> ExitCode {
    let _ = io::stderr().write_all(platform_text(&format!("{message}\n")).as_bytes());
    ExitCode::from(code)
}

fn stdout(message: &str) -> ExitCode {
    match io::stdout().write_all(platform_text(message).as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => diagnostic(&format!("OAH_OUTPUT_IO: {error}"), super::ENVIRONMENT),
    }
}

fn platform_text(message: &str) -> String {
    if cfg!(windows) {
        message.replace('\n', "\r\n")
    } else {
        message.to_owned()
    }
}
