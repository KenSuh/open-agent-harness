use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use oah_core::fsx::{self, FsxErrorKind};
use oah_core::gates::{
    self, STRUCTURAL_LABEL,
    ledger::{GateState, Ledger, parse_ledger},
    status::{Verdict, structural_status, with_unlazy},
    tools::{GateTools, ToolVerdict},
};
use oah_core::intent::python_repr;
use oah_core::paths::{Env, PathsErrorKind, Project, ProjectKind, locate_project};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub fn command() -> Command {
    let action = |name, help| {
        Command::new(name)
            .about(help)
            .infer_long_args(true)
            .args_override_self(true)
            .arg(Arg::new("task").required(true).value_name("task"))
    };
    let read_action = |name, help| {
        action(name, help).arg(
            Arg::new("ledger")
                .long("ledger")
                .value_name("LEDGER")
                .value_parser(value_parser!(PathBuf))
                .help("A ledger path other than .oah/tasks/<task>/GATES.md"),
        )
    };
    Command::new("gates")
        .about("Write and check a task's gate ledger (unlazy format)")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(action(
            "new",
            "Write .oah/tasks/<task>/GATES.md from the template",
        ))
        .subcommand(read_action(
            "status",
            "Show which gates are met (never runs a CHECK)",
        ))
        .subcommand(
            read_action(
                "lint",
                "Judge whether the gates can fail (never runs a CHECK)",
            )
            .arg(
                Arg::new("strict")
                    .long("strict")
                    .action(ArgAction::SetTrue)
                    .help("Treat lint warnings as failures"),
            ),
        )
        .subcommand(
            read_action(
                "check",
                "Re-verify changed gates through unlazy and bind them to their inputs",
            )
            .arg(
                Arg::new("approve")
                    .long("approve")
                    .action(ArgAction::SetTrue)
                    .help("Approve the CHECK commands unlazy prints (inspect them first)"),
            )
            .arg(
                Arg::new("timeout")
                    .long("timeout")
                    .value_name("TIMEOUT")
                    .value_parser(value_parser!(i64))
                    .allow_negative_numbers(true)
                    .help("Seconds per CHECK (default: [gates] check_timeout, else 120)"),
            ),
        )
}

type Failure = (u8, String);

pub fn run(matches: &ArgMatches) -> ExitCode {
    match execute(matches) {
        Ok(code) => code,
        Err((code, diagnostic)) => {
            eprintln!("{diagnostic}");
            ExitCode::from(code)
        }
    }
}

fn execute(matches: &ArgMatches) -> Result<ExitCode, Failure> {
    let (action, args) = matches.subcommand().expect("gate action is required");
    if action == "check" {
        return Err(environment(
            "OAH_GATES_CHECK_UNAVAILABLE: set OPEN_AGENT_HARNESS_PYTHON to the absolute Python executable of the matching oah installation",
        ));
    }
    let env = Env::from_process().map_err(environment)?;
    let not_a_repo = || {
        environment(format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        ))
    };
    let project = locate_project(&env, env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => environment("OAH_GIT_MISSING: git was not found on PATH"),
        PathsErrorKind::GitProbeFailed => not_a_repo(),
        _ => environment(error),
    })?;
    if !matches!(project.kind, ProjectKind::Git { .. }) {
        return Err(not_a_repo());
    }
    gates::settings(&project.root).map_err(environment)?;
    let task = args.get_one::<String>("task").expect("task is required");
    if action == "new" {
        validate_task(task)?;
        return create(&gates::default_ledger(&project.root, task), task);
    }
    let path = if let Some(path) = args
        .get_one::<PathBuf>("ledger")
        .filter(|path| !path.as_os_str().is_empty())
    {
        env.cwd().join(path)
    } else {
        validate_task(task)?;
        gates::default_ledger(&project.root, task)
    };
    if !path.is_file() {
        return Err(refused(format!(
            "OAH_GATES_MISSING: {} does not exist; create it with oah gates new {task}",
            path.display()
        )));
    }
    let tools = GateTools::find(&project.root, &env).map_err(environment)?;
    if action == "lint" {
        return lint(&env, &path, tools, args.get_flag("strict"));
    }
    status(&env, &project, &path, task, tools)
}

fn create(path: &Path, task: &str) -> Result<ExitCode, Failure> {
    let exists = || {
        refused(format!(
            "OAH_GATES_EXISTS: {} already exists; edit it, or delete it first to start over",
            path.display()
        ))
    };
    std::fs::create_dir_all(path.parent().expect("ledger has a task folder"))
        .map_err(environment)?;
    fsx::publish_new(path, gates::template_text(task).as_bytes()).map_err(|error| {
        if error.kind() == FsxErrorKind::Exists {
            exists()
        } else {
            environment(error)
        }
    })?;
    println!("OAH_GATES_CREATED {}", path.display());
    println!("Next: replace the example gates with your outcomes, then run oah gates lint {task}.");
    Ok(ExitCode::SUCCESS)
}

fn status(
    env: &Env,
    project: &Project,
    path: &Path,
    task: &str,
    tools: GateTools,
) -> Result<ExitCode, Failure> {
    let ledger = parse_ledger(path);
    let structural = structural_status(&ledger);
    let unlazy = match tools {
        GateTools::Available(unlazy) => unlazy,
        GateTools::Unavailable(reason) => {
            println!("STRUCTURAL ONLY: {reason}. Without unlazy oah can only read the boxes.");
            for (id, state) in &structural.states {
                println!("  {id} {}", state.as_str());
            }
            for error in &structural.errors {
                println!("  INVALID {error}");
            }
            deferred(&ledger);
            println!(
                "OAH_GATES_STATUS verdict={} source=structural ({STRUCTURAL_LABEL})",
                structural.verdict.as_str()
            );
            return Ok(exit(structural.verdict == Verdict::Met));
        }
    };
    let bindings_path = project
        .state_dir
        .parent()
        .expect("project state includes v1")
        .join("gates")
        .join(task)
        .join("bindings.json");
    if structural.verdict != Verdict::Invalid {
        validate_task(task)?;
        if bindings_path.is_file()
            && let Some(code) = crate::source_compat::dispatch_requested()
        {
            return Ok(code);
        }
    }
    let status = if structural.verdict == Verdict::Invalid {
        structural
    } else {
        let result = unlazy
            .status(env, &project.root, path)
            .map_err(environment)?;
        with_unlazy(structural, &result)
    };
    echo(&status.output, false);
    echo(&status.detail, false);
    let mut stale = Vec::new();
    if status.verdict != Verdict::Invalid {
        let entries = binding_entries(&bindings_path, &project.root, path)?;
        for (id, state) in &status.states {
            let binding = if *state == GateState::Abandoned {
                "abandoned"
            } else {
                stale.push(id.as_str());
                // The v1 input digest includes the Python runtime. Source compatibility is
                // required to attest existing bindings until the native binding lane lands.
                if entries.contains_key(id) {
                    "stale"
                } else {
                    "missing"
                }
            };
            println!("OAH_GATE {id} binding={binding}");
        }
        deferred(&ledger);
    }
    let bindings = if stale.is_empty() { "fresh" } else { "stale" };
    println!(
        "OAH_GATES_STATUS verdict={} source=unlazy bindings={bindings}",
        status.verdict.as_str()
    );
    if !stale.is_empty() {
        println!(
            "Next: run oah gates check {task} to re-verify {}.",
            stale.join(", ")
        );
    }
    Ok(exit(status.verdict == Verdict::Met && stale.is_empty()))
}

fn binding_entries(
    path: &Path,
    root: &Path,
    ledger: &Path,
) -> Result<serde_json::Map<String, Value>, Failure> {
    let Some(data) = fsx::read_optional(path).map_err(environment)? else {
        return Ok(serde_json::Map::new());
    };
    let corrupt = || {
        environment(format!(
            "OAH_STATE_CORRUPT: {} is not a version-1 binding file; remove it and run oah gates check again",
            path.display()
        ))
    };
    let mut value: Value = serde_json::from_slice(&data).map_err(|_| corrupt())?;
    if value["version"] != 1 {
        return Err(corrupt());
    }
    let ledgers = value
        .get_mut("ledgers")
        .and_then(Value::as_object_mut)
        .filter(|ledgers| ledgers.values().all(Value::is_object))
        .ok_or_else(corrupt)?;
    let path = ledger.canonicalize().map_err(environment)?;
    let root = root.canonicalize().map_err(environment)?;
    let mut key = path
        .strip_prefix(&root)
        .unwrap_or(&path)
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) {
        key = if let Some(unc) = key.strip_prefix(r"\\?\UNC\") {
            format!("//{}", unc.replace('\\', "/"))
        } else {
            key.strip_prefix(r"\\?\").unwrap_or(&key).replace('\\', "/")
        };
    }
    Ok(ledgers
        .remove(&key)
        .and_then(|entry| match entry {
            Value::Object(entries) => Some(entries),
            _ => None,
        })
        .unwrap_or_default())
}

fn deferred(ledger: &Ledger) {
    if !ledger.errors.is_empty() {
        return;
    }
    for gate in &ledger.gates {
        if let Some(names) = ledger.deferred.get(&gate.id) {
            let count = names.len();
            let runs = if count == 1 {
                "its named check run".to_owned()
            } else {
                format!("all {count} named check runs")
            };
            println!(
                "OAH_GATE_DEFERRED {} checks={count}: deferred to CI; oah land closes it only when {runs} succeeded at the exact HEAD",
                gate.id
            );
        }
    }
}

fn lint(env: &Env, path: &Path, tools: GateTools, strict: bool) -> Result<ExitCode, Failure> {
    match tools {
        GateTools::Unavailable(reason) => {
            let ledger = parse_ledger(path);
            for error in &ledger.errors {
                println!("  ERROR {error}");
            }
            let valid = ledger.errors.is_empty();
            println!(
                "{} ({STRUCTURAL_LABEL}: {reason})",
                if valid { "LINT OK" } else { "LINT FINDINGS" }
            );
            Ok(exit(valid))
        }
        GateTools::Available(unlazy) => {
            let result = unlazy.lint(env, path, strict).map_err(environment)?;
            echo(&result.stdout, false);
            echo(&result.stderr, true);
            match result.verdict {
                ToolVerdict::Met => Ok(ExitCode::SUCCESS),
                ToolVerdict::Unmet => Ok(ExitCode::from(super::REFUSED)),
                _ => Err(environment(format!(
                    "OAH_UNLAZY_FAILED: unlazy gate-lint exited {}",
                    result.exit_label()
                ))),
            }
        }
    }
}

fn echo(text: &str, stderr: bool) {
    if !text.trim().is_empty() {
        let text = text.trim_end_matches('\n');
        if stderr {
            eprintln!("{text}");
        } else {
            println!("{text}");
        }
    }
}

fn validate_task(task: &str) -> Result<(), Failure> {
    if gates::valid_task(task) {
        return Ok(());
    }
    Err(refused(format!(
        "OAH_TASK_INVALID: {}: use letters, digits, '.', '_' or '-' (max 64)",
        python_repr(task)
    )))
}

fn refused(message: String) -> Failure {
    (super::REFUSED, message)
}

fn environment(error: impl std::fmt::Display) -> Failure {
    (super::ENVIRONMENT, error.to_string())
}

fn exit(ok: bool) -> ExitCode {
    ExitCode::from(u8::from(!ok))
}
