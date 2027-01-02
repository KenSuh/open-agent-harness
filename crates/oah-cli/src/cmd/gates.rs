use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use oah_core::config::{SourceTable, SourceValue};
use oah_core::fsx::{self, FsxErrorKind};
use oah_core::gates::{
    self, STRUCTURAL_LABEL,
    binding::{Freshness, freshness},
    check::{Action, Check, Summary},
    ledger::{Ledger, parse_ledger},
    status::{Verdict, structural_status, with_unlazy},
    tools::{GateTools, ToolError, ToolVerdict},
};
use oah_core::intent::python_repr;
use oah_core::paths::{Env, PathsErrorKind, Project, ProjectKind, locate_project};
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

pub fn run(matches: &ArgMatches, no_supervisor: bool) -> ExitCode {
    match execute(matches, no_supervisor) {
        Ok(code) => code,
        Err((code, diagnostic)) => {
            eprintln!("{diagnostic}");
            ExitCode::from(code)
        }
    }
}

fn execute(matches: &ArgMatches, no_supervisor: bool) -> Result<ExitCode, Failure> {
    let (action, args) = matches.subcommand().expect("gate action is required");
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
    let settings = gates::settings(&project.root).map_err(environment)?;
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
    if action == "check" {
        let unlazy = match tools {
            GateTools::Available(unlazy) => unlazy,
            GateTools::Unavailable(reason) => {
                return Err(environment(format!(
                    "OAH_UNLAZY_MISSING: {reason}. oah gates status still gives a structural report"
                )));
            }
        };
        validate_task(task)?;
        let env_names = gate_input_env(&settings)?;
        let timeout = args
            .get_one::<i64>("timeout")
            .copied()
            .filter(|value| *value != 0)
            .or_else(|| configured(&settings, "check_timeout").and_then(|value| value.as_integer()))
            .ok_or_else(|| {
                environment("OAH_CONFIG_INVALID: [gates] check_timeout must be an integer")
            })?;
        let commit_ledgers = configured(&settings, "commit_ledgers")
            .and_then(|value| value.as_bool())
            .ok_or_else(|| {
                environment("OAH_CONFIG_INVALID: [gates] commit_ledgers must be a boolean")
            })?;
        return check(
            &Check {
                env: &env,
                project: &project,
                task,
                unlazy: &unlazy,
                env_names: &env_names,
            },
            &path,
            args.get_flag("approve"),
            timeout,
            commit_ledgers,
            no_supervisor,
        );
    }
    status(&env, &project, &path, task, tools, &settings)
}

fn configured<'a>(settings: &'a SourceTable, key: &str) -> Option<&'a oah_core::config::Value> {
    match settings.get(key)? {
        SourceValue::Value(value) => Some(value.value()),
        _ => None,
    }
}

fn gate_input_env(settings: &SourceTable) -> Result<Vec<&str>, Failure> {
    gates::input_env(settings).ok_or_else(|| {
        environment(
            "OAH_CONFIG_INVALID: [gates] input_env must contain only environment variable names",
        )
    })
}

fn check(
    command: &Check<'_>,
    path: &Path,
    approve: bool,
    timeout: i64,
    commit_ledgers: bool,
    no_supervisor: bool,
) -> Result<ExitCode, Failure> {
    let task = command.task;
    let report = command.run(path, approve, timeout).map_err(|error| {
        if gate_refusal(&error) {
            refused(error.to_string())
        } else {
            environment(error)
        }
    })?;
    if let Some(result) = &report.unlazy {
        echo(&result.stdout, false);
        echo(&result.stderr, true);
    }
    for (id, action) in &report.actions {
        println!("OAH_GATE {id} {}", action.as_str());
    }
    let ids = |action| {
        report
            .actions
            .iter()
            .filter(|(_, item)| *item == action)
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
    };
    if report.ok() {
        if commit_ledgers {
            println!(
                "OAH_GATES_SUMMARY_SKIPPED: [gates] commit_ledgers = true, so commit the full ledger instead"
            );
        } else {
            match command.write_summary() {
                Ok(Summary::Written(path)) => println!(
                    "OAH_GATES_SUMMARY_WRITTEN {}: commit it with your work",
                    path.to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/")
                ),
                Ok(Summary::NoLedger) => println!(
                    "OAH_GATES_SUMMARY_NOT_WRITTEN: no ledger governs this task (declare it with oah start --gates)"
                ),
                Err(error) if gate_refusal(&error) => {
                    println!("OAH_GATES_SUMMARY_NOT_WRITTEN: {error}")
                }
                Err(error) if error.code == "OAH_SUMMARY_FIELD_REJECTED" => {
                    return Err(refused(error.to_string()));
                }
                Err(error) => return Err(environment(error)),
            }
        }
        let handoff = ids(Action::Abandoned);
        if handoff.is_empty() {
            let run_count = ids(Action::Run).len();
            let attest_count = ids(Action::Attest).len();
            let carry_count = ids(Action::Carry).len();
            notify_supervisor_gates_check(
                command.env,
                command.project,
                task,
                true,
                format!(
                    "Gates check passed for task '{task}' (run={run_count}, attest={attest_count}, carry={carry_count})."
                ),
                None,
                no_supervisor,
            );
            println!(
                "OAH_GATES_CHECKED task={task} run={run_count} attest={attest_count} carry={carry_count}"
            );
            return Ok(ExitCode::SUCCESS);
        }
        let abandoned = handoff.join(",");
        notify_supervisor_gates_check(
            command.env,
            command.project,
            task,
            false,
            format!("Gates check requires handoff for task '{task}': abandoned={abandoned}."),
            Some(abandoned.clone()),
            no_supervisor,
        );
        println!(
            "OAH_GATES_HANDOFF_REQUIRED task={task} abandoned={abandoned}: these gates were abandoned; name them in your report and hand them to the owner"
        );
        return Ok(ExitCode::from(super::REFUSED));
    }
    let open = report
        .actions
        .iter()
        .filter(|(_, action)| !action.resolved())
        .map(|(id, action)| format!("{id}({})", action.as_str()))
        .collect::<Vec<_>>()
        .join(",");
    notify_supervisor_gates_check(
        command.env,
        command.project,
        task,
        false,
        format!("Gates check unmet for task '{task}': {open}."),
        Some(open.clone()),
        no_supervisor,
    );
    println!("OAH_GATES_UNMET task={task} gates={open}");
    if report.approval_required() {
        println!(
            "Next: inspect the CHECK commands printed above, then run oah gates check {task} --approve."
        );
    }
    if !ids(Action::Invalidated).is_empty() {
        println!(
            "Files changed while the gates ran, so those results were discarded; run oah gates check again."
        );
    }
    if !ids(Action::Stale).is_empty() {
        println!(
            "A manual gate's inputs changed: re-check it by hand and update its EVIDENCE line."
        );
    }
    Ok(ExitCode::from(super::REFUSED))
}

fn gate_refusal(error: &ToolError) -> bool {
    error.code.starts_with("OAH_GATES_") || error.code.starts_with("OAH_DESIGN_")
}

/// Best-effort notifies a running Supervisor daemon about a `oah gates check` outcome:
/// heartbeats any active worker bound to `(project_id, task)` and records an
/// `EvidencePassed` / `EvidenceFailed` event without ever auto-starting a stopped daemon.
fn notify_supervisor_gates_check(
    env: &Env,
    project: &Project,
    task: &str,
    passed: bool,
    summary: String,
    unmet: Option<String>,
    no_supervisor: bool,
) {
    if no_supervisor {
        return;
    }
    let opts = oah_core::supervisor::ClientOptions {
        project_root: Some(project.root.clone()),
        no_supervisor: false,
        ..Default::default()
    };
    let Ok(cfg) = oah_core::supervisor::config::EffectiveSupervisorConfig::resolve(
        env,
        Some(&project.root),
        false,
        false,
    ) else {
        return;
    };
    if !cfg.project.enabled
        || matches!(
            cfg.opt_out_reason(env, oah_core::supervisor::StartReason::AutoCli),
            Some(
                oah_core::supervisor::config::OptOutSource::CliFlag
                    | oah_core::supervisor::config::OptOutSource::EnvVar
                    | oah_core::supervisor::config::OptOutSource::ProjectConfig
            )
        )
    {
        return;
    }
    let project_id = oah_core::supervisor::checkin::resolve_project_id(env, &project.root);
    let Ok(Some(snapshot)) =
        oah_core::supervisor::status_if_running(env, project_id.clone(), Some(0), &opts)
    else {
        return;
    };
    let worker_id = snapshot
        .workers
        .iter()
        .find(|w| w.state.is_active() && w.task == task)
        .map(|w| w.worker_id.clone());
    if let Some(ref wid) = worker_id {
        let _ = oah_core::supervisor::heartbeat_worker(
            env,
            oah_core::supervisor::protocol::HeartbeatParams {
                worker_id: wid.clone(),
                note: Some(summary.clone()),
                lease_id: None,
                lease_expires_at: None,
            },
            &opts,
        );
    }
    let (severity, kind, code, action) = if passed {
        (
            oah_core::supervisor::protocol::EventSeverity::Info,
            oah_core::supervisor::protocol::EventKind::EvidencePassed,
            None,
            None,
        )
    } else {
        (
            oah_core::supervisor::protocol::EventSeverity::Warn,
            oah_core::supervisor::protocol::EventKind::EvidenceFailed,
            Some(oah_core::error::codes::SUP_EVIDENCE_INCOMPLETE.to_string()),
            Some(format!(
                "Inspect unmet gates and re-run `oah gates check {task} --approve`."
            )),
        )
    };
    let _ = oah_core::supervisor::record_event_if_running(
        env,
        oah_core::supervisor::protocol::RecordEventParams {
            project_id,
            worker_id,
            task: Some(task.to_string()),
            severity,
            kind,
            code,
            summary,
            recommended_action: action,
            details: serde_json::json!({
                "passed": passed,
                "unmet": unmet,
            }),
        },
        &opts,
    );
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
    settings: &SourceTable,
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
        validate_task(task)?;
        let input_env = gate_input_env(settings)?;
        if parse_ledger(path) != ledger {
            return Err(refused("OAH_GATES_INPUTS_UNCOVERED: the gate ledger changed while status read it. Retry status.".into()));
        }
        let bindings =
            freshness(env, project, task, path, &ledger, &unlazy, &input_env).map_err(|error| {
                if error.code == "OAH_GATES_INPUTS_UNCOVERED" {
                    refused(error.to_string())
                } else {
                    environment(error)
                }
            })?;
        for (id, binding) in bindings {
            if matches!(binding, Freshness::Stale | Freshness::Missing) {
                stale.push(id);
            }
            println!("OAH_GATE {id} binding={}", binding.as_str());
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
