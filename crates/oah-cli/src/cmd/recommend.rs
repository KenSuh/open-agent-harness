use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::LazyLock;

use clap::Command;
use fancy_regex::Regex;
use oah_core::app::Session;
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::recommend_request::{self as request, Jev};
use oah_core::router::{
    RouterOutput, RouterRefusal, filter::AgentFamily, signals::Stage1Result,
};
use oah_core::stored_models::{ModelPreview, ProjectRouteRequest, route_model_for_project};
use oah_core::tasks::{CancelToken, NoProgress};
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
                     [--task TASK] [--scope PATH]
                     [--engine {claude,codex,antigravity,cursor,copilot,opencode,gemini,grok}]
                     [--stage {initial,review,correction}] [--json]";

const ENGINE_CHOICES: &[&str] = &[
    "claude",
    "codex",
    "antigravity",
    "agy",
    "cursor",
    "copilot",
    "opencode",
    "gemini",
    "grok",
];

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
  --request-file PATH   with --kind design or packet: local Pure Rust router judges the work from
                        the user's request in this UTF-8 file (at most 1 MB);
                        the other axes become optional
  --task TASK           the task the judgement is recorded under (with
                        --request-file)
  --scope PATH          a path the work may change, evaluated locally after the request;
                        repeat for more (with --request-file)
  --engine {{claude,codex,antigravity,cursor,copilot,opencode,gemini,grok}}
                        route through the local 3-stage router for this signed-in engine
                        (alias 'agy' maps to 'antigravity'; launches nothing)
  --stage {{initial,review,correction}}
                        the stage to apply, with its floor; alone, it names
                        its engine
  --json                print machine-readable JSON
")
}

pub fn command() -> Command {
    Command::new("recommend")
        .about("Pick a tier from four difficulty axes or a design or packet request")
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
        if !request::valid_task(task) {
            return Some(format!(
                "--task {} is not a task name; use letters, digits, '.', '_' and '-' (at most 64), as in {example}",
                python_repr(task)
            ));
        }
        None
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
                check_choice(flag, value, ENGINE_CHOICES.iter().copied())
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
#[serde(tag = "status", rename_all = "lowercase")]
enum RouterSummary {
    Selected {
        #[serde(flatten)]
        output: Box<RouterOutput>,
    },
    Refused {
        #[serde(flatten)]
        refusal: RouterRefusal,
    },
}

#[derive(Serialize)]
struct Report<'a> {
    tier: Tier,
    score: u8,
    base: Tier,
    reasons: Vec<String>,
    axes: Axes<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<ModelPreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    local_router: Option<Stage1Result>,
    #[serde(skip_serializing_if = "Option::is_none")]
    router: Option<RouterSummary>,
    #[serde(flatten)]
    judgement: Option<Judgement<'a>>,
}

#[derive(Serialize)]
struct Judgement<'a> {
    rule_tier: Tier,
    tier_source: &'a str,
    jev: Jev,
    #[serde(rename = "reason", serialize_with = "serialize_reasons")]
    reasons: Vec<String>,
    task: Option<&'a str>,
}

fn serialize_reasons<S: Serializer>(reasons: &[String], serializer: S) -> Result<S::Ok, S::Error> {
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
            model: None,
            local_router: None,
            router: None,
        };
        if axes.kind == "design" {
            report.tier = Tier::Max;
            report.judgement = Some(Judgement {
                rule_tier: rule.tier,
                tier_source: "rules",
                jev: Jev {
                    status: "unused(no-request)".into(),
                    tier: None,
                    confidence: None,
                    truncated: false,
                },
                reasons: vec!["design unjudged: unused(no-request)".into()],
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
                " rule_tier={} source={} jev={}",
                judgement.rule_tier.as_str(),
                judgement.tier_source,
                judgement.jev.status
            )?;
        }
        writeln!(f, " score={} base={}", self.score, self.base.as_str())?;
        for reason in &self.reasons {
            writeln!(f, "  {reason}")?;
        }
        if let Some(judgement) = &self.judgement {
            for reason in &judgement.reasons {
                writeln!(f, "  {reason}")?;
            }
        }
        if let Some(model) = &self.model {
            let scores = match (&model.score_source, &model.score_date) {
                (Some(source), date) => format!("{source} {}", date.as_deref().unwrap_or("None")),
                _ => "none".to_owned(),
            };
            writeln!(
                f,
                "OAH_RECOMMEND_MODEL engine={} stage={} tier={} model={} effort={} source={} floor={} profile={} scores={scores}",
                model.engine,
                model.stage.as_deref().unwrap_or("-"),
                model.tier.as_str(),
                model.model,
                model.effort,
                model.source,
                model.floor_tier.as_str(),
                model.profile
            )?;
            if let Some(credit) = &model.score_credit {
                writeln!(f, "  credit: {credit}")?;
            }
        } else if let Some(router) = &self.router {
            match router {
                RouterSummary::Selected { output } => {
                    writeln!(
                        f,
                        "OAH_ROUTER_SELECTED agent={} model={} effort={} tier={} shape={} score={:.3}",
                        output.selected.agent.as_str(),
                        output.selected.model_id,
                        output.selected.effort.as_str(),
                        output.stage1.tier.as_str(),
                        output.stage1.shape.as_str(),
                        output.selected.score,
                    )?;
                }
                RouterSummary::Refused { refusal } => {
                    writeln!(
                        f,
                        "OAH_ROUTER_REFUSED code={} rejected={} reason={}",
                        refusal.code, refusal.rejected_count, refusal.message
                    )?;
                }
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
    match report(&options) {
        Ok(report) if options.json => match serde_json::to_string_pretty(&report) {
            Ok(json) => stdout(&format!("{json}\n")),
            Err(error) => diagnostic(&format!("OAH_OUTPUT_IO: {error}"), super::ENVIRONMENT),
        },
        Ok(report) => stdout(&report.to_string()),
        Err(error) => diagnostic(&error, super::REFUSED),
    }
}

fn report<'a>(options: &Options<'a>) -> Result<Report<'a>, String> {
    let env =
        if options.request_file.is_some() || options.engine.is_some() || options.stage.is_some() {
            Some(Env::from_process().map_err(|error| error.to_string())?)
        } else {
            None
        };
    let has_model_constraint = options.engine.is_some() || options.stage.is_some();
    let (mut report, warning, request_prompt) = if let Some(file) = options.request_file {
        let session = Session::new(env.as_ref().expect("request needs environment").clone());
        let task = options.task.expect("validated request task");
        let req = request::Request {
            file: Path::new(file),
            kind: options.kind.expect("validated request kind"),
            task,
            scope: &options.scope,
            intensity: options.intensity,
            reasoning: options.reasoning,
            risk: options.risk,
        };
        let judged = if has_model_constraint {
            request::judge_tier_only(&session.ctx(&CancelToken::new(), &NoProgress), req, stderr)?
        } else {
            request::judge(&session.ctx(&CancelToken::new(), &NoProgress), req, stderr)?
        };
        let router_summary = judged.routing.map(|res| match res {
            Ok(output) => RouterSummary::Selected {
                output: Box::new(output),
            },
            Err(refusal) => RouterSummary::Refused { refusal },
        });
        (
            Report {
                tier: judged.tier,
                score: judged.rule.score,
                base: judged.rule.base,
                reasons: judged.rule.reasons,
                axes: judged.axes,
                model: None,
                local_router: judged.local_router,
                router: router_summary,
                judgement: Some(Judgement {
                    rule_tier: judged.rule.tier,
                    tier_source: judged.tier_source,
                    jev: judged.jev,
                    reasons: judged.reasons,
                    task: Some(task),
                }),
            },
            judged.warning,
            Some((judged.work_text, judged.full_bytes)),
        )
    } else {
        let axes = options.axes().expect("validated plain recommendation");
        let rule = recommend(axes).map_err(|error| error.to_string())?;
        (Report::from_rules(axes, rule), None, None)
    };
    if has_model_constraint {
        let engine = options
            .engine
            .map(|name| AgentFamily::parse(name).expect("engine is validated by the parser"));
        let (prompt, full_prompt_bytes) = match &request_prompt {
            Some((text, full_bytes)) => (text.as_str(), Some(*full_bytes)),
            None => ("", None),
        };
        let preview = route_model_for_project(
            env.as_ref().expect("routing needs environment"),
            ProjectRouteRequest {
                prompt,
                full_prompt_bytes,
                kind: report.axes.kind,
                tier: report.tier,
                engine,
                stage: options.stage,
                ..ProjectRouteRequest::default()
            },
        )?;
        let routed = preview
            .router
            .clone()
            .ok_or_else(|| {
                "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE: model preview lacked a validated router decision"
                    .to_owned()
            })?;
        report.router = Some(RouterSummary::Selected {
            output: Box::new(routed),
        });
        report.model = Some(preview);
    }
    if let Some(warning) = warning {
        stderr(&warning);
    }
    if let Some(model) = &report.model {
        for warning in &model.warnings {
            stderr(warning);
        }
    }
    Ok(report)
}

fn diagnostic(message: &str, code: u8) -> ExitCode {
    stderr(message);
    ExitCode::from(code)
}

fn stderr(message: &str) {
    let _ = io::stderr().write_all(platform_text(&format!("{message}\n")).as_bytes());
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
