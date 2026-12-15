use clap::builder::ValueParser;
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use num_bigint::BigInt;
use oah_core::Coded;
use oah_core::design_records::{DesignReadError, WorktreeReader, resolve_project};
use oah_core::intent::Status;
use oah_core::lease_document::{PacketDesignUpdate, rewrite_packet_design};
use oah_core::packet_check::{check_file, packet_path, task_of};
use oah_core::packet_design::PacketDesign;
use oah_core::paths::{Env, PathsErrorKind, canonical_folder, git_worktree_root};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

mod new;

const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

const GROUP_HELP: &str = "usage: oah packet [-h] <action> ...

positional arguments:
  <action>
    new       scaffold a draft packet for a task, with its plan scored by
              rules
    check     check a packet's intent, sections, scope and gate ledger
    design    rewrite a packet's ## Design section to a newer revision of its
              design (the accepted one by default)

options:
  -h, --help  show this help message and exit
";

pub fn group_help(args: &[OsString]) -> Option<ExitCode> {
    match args {
        [help, packet, action] if help == "help" && packet == "packet" && action == "new" => {
            print!("{}", new::HELP.replace('\n', EOL));
            return Some(ExitCode::SUCCESS);
        }
        [packet, flag] if packet == "packet" && (flag == "--help" || flag == "-h") => (),
        [help, packet] if help == "help" && packet == "packet" => (),
        _ => return None,
    }
    print!("{}", GROUP_HELP.replace('\n', EOL));
    Some(ExitCode::SUCCESS)
}

pub fn command() -> Command {
    Command::new("packet")
        .about("Create or check a task packet (.oah/tasks/<task>/PACKET.md)")
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(new::command())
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
                        .value_parser(value_parser!(OsString))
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
        .subcommand(
            Command::new("design")
                .about("Rewrite a packet's Design section to a newer revision of its design")
                .infer_long_args(true)
                .args_override_self(true)
                .arg(Arg::new("task").value_name("task").required(true))
                .arg(
                    Arg::new("design")
                        .long("design")
                        .value_name("PROJECT/DESIGN")
                        .help("Link a packet that has no ## Design section yet"),
                )
                .arg(
                    Arg::new("revision")
                        .long("revision")
                        .value_name("N")
                        .allow_negative_numbers(true)
                        .value_parser(ValueParser::new(super::design::parse_revision))
                        .help("The revision to name (default: the accepted one)"),
                ),
        )
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let Some((action, args)) = matches.subcommand() else {
        return ExitCode::from(super::USAGE);
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            eprint!("{error}{EOL}");
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    match action {
        "design" => design(&env, args),
        "new" => new::run(env, args),
        _ => check(&env, args),
    }
}

fn design(env: &Env, args: &ArgMatches) -> ExitCode {
    let task = args.get_one::<String>("task").expect("required task");
    let result = rewrite_packet_design(
        env,
        task,
        args.get_one::<String>("design").map(String::as_str),
        args.get_one::<BigInt>("revision"),
    );
    match result {
        Ok(PacketDesignUpdate::Unchanged(found)) => {
            print!(
                "OAH_DESIGN_UNCHANGED {}: the packet already names it{EOL}",
                found.line()
            );
        }
        Ok(PacketDesignUpdate::Rewritten {
            source,
            previous,
            found,
            accepted,
        }) => {
            let before = previous.map_or_else(|| "no design".to_owned(), |design| design.line());
            let line = found.line();
            let note = if accepted {
                "accepted".to_owned()
            } else {
                format!(
                    "draft: oah start waits until revision {} is accepted",
                    found.revision
                )
            };
            print!("OAH_DESIGN_PACKET_REWRITTEN {source}: {before} -> {line}{EOL}");
            print!("OAH_DESIGN_LINKED {line} ({note}){EOL}");
            print!(
                "Next: if the requirements changed, update the intent, raise its Revision and accept it; commit; then run \
                 oah start --task {task} --agent <you> --packet {source} (a rebind: earlier reviews and gate \
                 evidence stop counting). If nothing in the task changes, a carry keeps that evidence instead: restore \
                 the packet with git checkout -- {source} and run oah design carry {task}.{EOL}"
            );
        }
        Err(error) => {
            eprint!("{error}{EOL}");
            return ExitCode::from(error.exit_code());
        }
    }
    ExitCode::SUCCESS
}

fn check(env: &Env, args: &ArgMatches) -> ExitCode {
    let mut task = args.get_one::<String>("task").map(String::as_str);
    let file = args
        .get_one::<OsString>("file")
        .filter(|file| !file.is_empty());
    let path = file.map(|file| env.cwd().join(file).components().collect::<PathBuf>());
    let folder = path
        .as_deref()
        .and_then(Path::parent)
        .filter(|parent| parent.is_dir())
        .unwrap_or_else(|| env.cwd());
    let root = match git_worktree_root(env, folder) {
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
        (None, Some(root)) => {
            let Some(task) = task else {
                eprint!(
                    "OAH_TASK_INVALID: None: use letters, digits, '.', '_' or '-' (max 64), starting with a letter or digit{EOL}"
                );
                return ExitCode::FAILURE;
            };
            match packet_path(root, task) {
                Ok(path) => path,
                Err(problem) => {
                    eprint!("{problem}{EOL}");
                    return ExitCode::FAILURE;
                }
            }
        }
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
        print_design(env, root, binding);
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
            "{named} unknown: {}/{} changed repeatedly while oah read its records and page; retry the read{EOL}",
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
