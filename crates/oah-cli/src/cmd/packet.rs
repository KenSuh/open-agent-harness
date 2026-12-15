use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use oah_core::Coded;
use oah_core::design_records::{DesignFreshness, DesignReadError, WorktreeReader, resolve_project};
use oah_core::intent::Status;
use oah_core::packet_check::{check_file, packet_path, task_of};
use oah_core::packet_design::PacketDesign;
use oah_core::paths::{Env, PathsErrorKind, canonical_folder, git_worktree_root};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

pub fn command() -> Command {
    Command::new("packet")
        .about("Check a task packet (.oah/tasks/<task>/PACKET.md)")
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("check")
                .about("Check a packet's intent, sections, scope and gate ledger")
                .infer_long_args(true)
                .args_override_self(true)
                .arg(
                    Arg::new("task")
                        .value_name("TASK")
                        .help("The task whose packet to check"),
                )
                .arg(
                    Arg::new("file")
                        .long("file")
                        .value_name("PATH")
                        .value_parser(value_parser!(PathBuf))
                        .help("Check this packet file instead"),
                )
                .arg(
                    Arg::new("allow-draft")
                        .long("allow-draft")
                        .action(ArgAction::SetTrue)
                        .help("Check the structure of a draft packet"),
                )
                .group(
                    ArgGroup::new("target")
                        .args(["task", "file"])
                        .required(true),
                ),
        )
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let Some(("check", args)) = matches.subcommand() else {
        return ExitCode::from(super::USAGE);
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            eprint!("{error}{EOL}");
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let mut task = args.get_one::<String>("task").map(String::as_str);
    let file = args.get_one::<PathBuf>("file");
    let path = file.map(|file| env.cwd().join(file).components().collect::<PathBuf>());
    let folder = path
        .as_deref()
        .and_then(Path::parent)
        .filter(|parent| parent.is_dir())
        .unwrap_or_else(|| env.cwd());
    let root = match git_worktree_root(&env, folder) {
        Ok(root) => root,
        Err(error) if error.kind() == PathsErrorKind::GitMissing && file.is_some() => None,
        Err(error) => {
            if error.message() == "git was not found on PATH; install Git or add it to PATH" {
                eprint!("OAH_GIT_MISSING: git was not found on PATH{EOL}");
            } else {
                eprint!("{error}{EOL}");
            }
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let path = match (path.as_deref(), root.as_deref()) {
        (Some(path), _) => {
            task = task_of(path);
            path.to_path_buf()
        }
        (None, Some(root)) => match packet_path(root, task.expect("task or file is required")) {
            Ok(path) => path,
            Err(problem) => {
                eprint!("{problem}{EOL}");
                return ExitCode::FAILURE;
            }
        },
        (None, None) => {
            eprint!(
                "OAH_NOT_A_REPO: {} is not inside a git repository{EOL}",
                folder.display()
            );
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let result = check_file(&path, task, !args.get_flag("allow-draft"));
    for problem in &result.problems {
        print!("{} {problem}{EOL}", problem.level);
    }
    if let (Some(binding), Some(root)) = (&result.design, root.as_deref()) {
        print_design(&env, root, binding);
    }
    let shown = display_path(&path, root.as_deref());
    let errors = result.problems.iter().filter(|p| p.level == "error");
    if let Some(task) = task
        && errors
            .clone()
            .any(|p| p.code == "OAH_INTENT_SOURCE_MISSING")
    {
        print!("Create it with: oah packet new {task}{EOL}");
    }
    let errors = errors.count();
    let warnings = result
        .problems
        .iter()
        .filter(|p| p.level == "warning")
        .count();
    if errors != 0 {
        print!("OAH_PACKET_INVALID {shown} errors={errors} warnings={warnings}{EOL}");
        return ExitCode::FAILURE;
    }
    let intent = result.intent.expect("the check requires a parsed intent");
    let status = match intent.status {
        Status::Accepted => "accepted",
        Status::Draft => "draft",
    };
    print!(
        "OAH_PACKET_OK {shown} intent={}@r{} status={status} acs={} scope={} warnings={warnings}{EOL}",
        intent.id,
        intent.revision,
        intent.conditions.len(),
        result.scope.len()
    );
    ExitCode::SUCCESS
}

fn display_path(path: &Path, root: Option<&Path>) -> String {
    if let Some(root) = root.and_then(|root| canonical_folder(root).ok()) {
        for prefix in path.ancestors() {
            if let Ok(mut resolved) = canonical_folder(prefix) {
                let suffix = path.strip_prefix(prefix).expect("ancestor of path");
                for component in suffix.components() {
                    match component {
                        Component::ParentDir => {
                            resolved.pop();
                        }
                        _ => resolved.push(component),
                    }
                }
                if let Ok(relative) = resolved.strip_prefix(&root) {
                    if relative.as_os_str().is_empty() {
                        return ".".into();
                    }
                    return relative
                        .to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/");
                }
                break;
            }
        }
    }
    path.display().to_string()
}

fn print_design(env: &Env, root: &Path, binding: &PacketDesign) {
    let named = format!(
        "design: DESIGN {}/{}@r{} {} (packet) —",
        binding.project, binding.design, binding.revision, binding.digest
    );
    match observe_design(env, root, binding, &named) {
        Ok(true) => {}
        Ok(false) => print!(
            "{named} unknown: {}/{} changed repeatedly while oah read its records; retry the read{EOL}",
            binding.project, binding.design
        ),
        Err(error) => {
            let state = match error.code() {
                "OAH_DESIGN_NOT_FOUND" => "missing",
                "OAH_DESIGN_CORRUPT" | "OAH_DESIGN_PATH_INVALID" => "invalid",
                _ => "unknown",
            };
            print!("{named} {state}: {}{EOL}", error.message());
        }
    }
}

fn observe_design(
    env: &Env,
    root: &Path,
    binding: &PacketDesign,
    named: &str,
) -> Result<bool, DesignReadError> {
    let reader = WorktreeReader::new(root, None)?;
    for _ in 0..3 {
        let project = resolve_project(env, &reader, &binding.project)?;
        let design = project.resolve_design(&binding.design)?;
        let parts = design.verify_context_parts();
        if !design.local_unchanged()? {
            continue;
        }
        parts?;
        if design.freshness == DesignFreshness::Unknown
            && let Some(diagnostic) = design
                .diagnostics
                .iter()
                .find(|diagnostic| diagnostic.code == "OAH_DESIGN_FRESHNESS_UNKNOWN")
        {
            print!("{named} unknown: {}{EOL}", diagnostic.message);
            return Ok(true);
        }
        print_verified_design(named, binding, &design.record);
        return Ok(true);
    }
    Ok(false)
}

fn print_verified_design(
    named: &str,
    binding: &PacketDesign,
    record: &oah_core::design_records::DesignRecord<'_>,
) {
    let revision = binding.revision.into();
    let known = record
        .revision(&revision)
        .is_some_and(|info| info.digest == binding.digest);
    let accepted = record.accepted();
    let state = if record.project.uid != binding.uid || !known {
        "invalid"
    } else {
        match accepted.map(|info| revision.cmp(&info.revision)) {
            Some(std::cmp::Ordering::Equal) => "accepted",
            Some(std::cmp::Ordering::Less) => "behind",
            _ => "not accepted",
        }
    };
    let accepted_label = accepted.map_or_else(
        || "nothing accepted".to_owned(),
        |info| format!("accepted r{}", info.revision),
    );
    print!(
        "{named} {accepted_label}, working r{}: {state}{EOL}",
        record.current().revision
    );
    match state {
        "behind" => {
            let accepted = accepted.expect("a newer accepted revision");
            print!(
                "warning OAH_DESIGN_PACKET_STALE: the packet was written from revision {}, and revision {} is \
                 accepted; if the requirements changed, rewrite the Design section with oah packet design <task>, \
                 raise the intent Revision and start again{EOL}",
                binding.revision, accepted.revision
            );
        }
        "not accepted" => print!(
            "warning OAH_DESIGN_NOT_ACCEPTED: revision {} is not accepted; oah start --packet binds only an accepted revision{EOL}",
            binding.revision
        ),
        "invalid" => print!(
            "warning OAH_DESIGN_BINDING_INVALID: this repository's design history does not hold that project uid, revision and digest{EOL}"
        ),
        _ => {}
    }
}
