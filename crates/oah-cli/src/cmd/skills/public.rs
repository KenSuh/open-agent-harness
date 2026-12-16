use crate::cmd::{ENVIRONMENT, REFUSED, USAGE, capabilities::redact};
use oah_core::intent::python_repr;
use oah_core::lease_document::read_skill_design_coverage;
use oah_core::paths::{Env, PathsErrorKind, ProjectKind, locate_project, user_home};
use oah_core::skills::{candidates, toolkit};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const GROUP_HELP: &str = "usage: oah skills [-h] <subcommand> ...

positional arguments:
  <subcommand>
    list        show bundled, cached, linked and installed skills (reads only)
    install     copy a bundled skill into skill folders, or run a linked
                installer
    update      refresh the kit cache, or update installed copies, after every
                check
    schedule    add or remove a daily OS entry for the automatic check
    find        look for specialist skills for design stages, checks and
                technologies (public words only leave the machine)
    select      choose reviewed skills for a need of a task without a design
                (lead only)
    review      pin one GitHub skill folder and record its license, front
                matter, compatibility and screening (installs nothing)
    candidates  stored reviews and search hits against the current decisions
                (reads only)
    read        print a reviewed or installed skill's text as data (grants no
                permission)
    plan        show which skill texts a task's next dispatch would carry, or
                why it would refuse (writes nothing, sends nothing)

options:
  -h, --help    show this help message and exit
";
const LIST_USAGE: &str = "usage: oah skills list [-h] [--json]";
const LIST_OPTIONS: &str = "
options:
  -h, --help  show this help message and exit
  --json      print machine-readable JSON
";
const CANDIDATES_USAGE: &str =
    "usage: oah skills candidates [-h] [--design P/D] [--design-stage S] [--json]";
const CANDIDATES_OPTIONS: &str = "
options:
  -h, --help        show this help message and exit
  --design P/D      judge against this design's decisions
  --design-stage S  only this design stage
  --json            print machine-readable JSON
";

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if let Some(status) = super::public_plan::dispatch(args) {
        return Some(status);
    }
    match args {
        [help, skills] if help == "help" && skills == "skills" => Some(group_help()),
        [help, skills, list] if help == "help" && skills == "skills" && list == "list" => {
            Some(list_help())
        }
        [help, skills, find] if help == "help" && skills == "skills" && find == "find" => {
            Some(super::public_find::help())
        }
        [help, skills, install] if help == "help" && skills == "skills" && install == "install" => {
            Some(super::public_install::help())
        }
        [help, skills, review] if help == "help" && skills == "skills" && review == "review" => {
            Some(super::public_review::help())
        }
        [help, skills, schedule]
            if help == "help" && skills == "skills" && schedule == "schedule" =>
        {
            Some(super::public_schedule::help())
        }
        #[cfg(any(target_os = "macos", windows))]
        [help, skills, update] if help == "help" && skills == "skills" && update == "update" => {
            Some(super::public_update::help())
        }
        [help, skills, select] if help == "help" && skills == "skills" && select == "select" => {
            Some(super::public_select::help())
        }
        [help, skills, candidates]
            if help == "help" && skills == "skills" && candidates == "candidates" =>
        {
            Some(candidates_help())
        }
        [skills, help, ..] if skills == "skills" && is_help(&help.to_string_lossy()) => {
            Some(group_help())
        }
        [skills, list, rest @ ..] if skills == "skills" && list == "list" => Some(
            if rest.iter().take_while(|arg| *arg != "--").any(|arg| {
                let arg = arg.to_string_lossy();
                let name = arg.split_once('=').map_or(&*arg, |(name, _)| name);
                matches!(name, "--installed" | "--global" | "--user")
            }) {
                desktop_command(args)
            } else {
                list_command(rest)
            },
        ),
        [skills, install, rest @ ..] if skills == "skills" && install == "install" => {
            Some(super::public_install::run(rest))
        }
        [skills, find, rest @ ..] if skills == "skills" && find == "find" => {
            super::public_find::dispatch(rest)
        }
        [skills, review, rest @ ..] if skills == "skills" && review == "review" => {
            Some(super::public_review::run(rest))
        }
        [skills, schedule, rest @ ..] if skills == "skills" && schedule == "schedule" => {
            Some(super::public_schedule::run(rest))
        }
        #[cfg(any(target_os = "macos", windows))]
        [skills, update, rest @ ..] if skills == "skills" && update == "update" => {
            Some(super::public_update::run(rest))
        }
        [skills, select, rest @ ..] if skills == "skills" && select == "select" => {
            Some(super::public_select::run(rest))
        }
        [skills, candidates, rest @ ..] if skills == "skills" && candidates == "candidates" => {
            Some(candidates_command(rest))
        }
        _ => None,
    }
}

fn abbreviation(word: &str, option: &str) -> bool {
    word.starts_with("--") && word.len() > 2 && option.starts_with(word)
}

fn is_help(word: &str) -> bool {
    word == "-h" || abbreviation(word, "--help")
}

fn group_help() -> ExitCode {
    emit(io::stdout(), GROUP_HELP);
    ExitCode::SUCCESS
}

fn list_help() -> ExitCode {
    emit(io::stdout(), &format!("{LIST_USAGE}\n{LIST_OPTIONS}"));
    ExitCode::SUCCESS
}

fn candidates_help() -> ExitCode {
    emit(
        io::stdout(),
        &format!("{CANDIDATES_USAGE}\n{CANDIDATES_OPTIONS}"),
    );
    ExitCode::SUCCESS
}

fn candidates_command(args: &[OsString]) -> ExitCode {
    let mut json = false;
    let mut design = None;
    let mut stage = None;
    let mut unknown = Vec::new();
    let mut words = args.iter().map(|word| word.to_string_lossy()).peekable();
    let arg_error = |message: &str| {
        emit(
            io::stderr(),
            &format!("{CANDIDATES_USAGE}\noah skills candidates: error: {message}\n"),
        );
        ExitCode::from(USAGE)
    };
    while let Some(word) = words.next() {
        if word == "--" {
            unknown.push(word);
            unknown.extend(words);
            break;
        }
        if let Some(suffix) = word.strip_prefix("-h") {
            if suffix.bytes().all(|byte| byte == b'h') {
                return candidates_help();
            }
            return arg_error(&format!(
                "argument -h/--help: ignored explicit argument {}",
                python_repr(suffix.strip_prefix('=').unwrap_or(suffix))
            ));
        }
        let (name, attached) = word
            .split_once('=')
            .map_or((&*word, None), |(name, value)| (name, Some(value)));
        let options = ["--help", "--design", "--design-stage", "--json"];
        let option = if let Some(exact) = options.iter().find(|&&option| name == option) {
            *exact
        } else {
            let matches: Vec<_> = options
                .into_iter()
                .filter(|option| abbreviation(name, option))
                .collect();
            match matches.as_slice() {
                [option] => *option,
                [] => {
                    unknown.push(word);
                    continue;
                }
                _ => {
                    return arg_error(&format!(
                        "ambiguous option: {word} could match {}",
                        matches.join(", ")
                    ));
                }
            }
        };
        if matches!(option, "--help" | "--json") {
            if let Some(value) = attached {
                let label = if option == "--help" {
                    "-h/--help"
                } else {
                    option
                };
                return arg_error(&format!(
                    "argument {label}: ignored explicit argument {}",
                    python_repr(value)
                ));
            }
            if option == "--help" {
                return candidates_help();
            }
            json = true;
            continue;
        }
        let value = attached.map(str::to_owned).or_else(|| {
            let next = words.peek()?;
            let value = next.strip_prefix('-').is_none_or(|rest| {
                rest.is_empty() || {
                    let (integer, fraction) = rest.split_once('.').unwrap_or((rest, ""));
                    if rest.contains('.') {
                        !fraction.is_empty()
                            && integer
                                .bytes()
                                .chain(fraction.bytes())
                                .all(|byte| byte.is_ascii_digit())
                    } else {
                        integer.bytes().all(|byte| byte.is_ascii_digit())
                    }
                }
            });
            value.then(|| words.next().expect("peeked argument").into_owned())
        });
        let Some(value) = value else {
            return arg_error(&format!("argument {option}: expected one argument"));
        };
        if option == "--design" {
            design = Some(value);
        } else {
            stage = Some(value);
        }
    }
    if !unknown.is_empty() {
        emit(
            io::stderr(),
            &format!(
                "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}\n",
                unknown.join(" ")
            ),
        );
        return ExitCode::from(USAGE);
    }
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            emit(io::stderr(), &format!("{error}\n"));
            return ExitCode::from(ENVIRONMENT);
        }
    };
    match stored_candidates(&env, design.as_deref(), stage.as_deref(), json) {
        Ok(text) => {
            emit(io::stdout(), &text);
            ExitCode::SUCCESS
        }
        Err((code, message)) => {
            emit(io::stderr(), &format!("{}\n", redact(&env, message)));
            ExitCode::from(code)
        }
    }
}

fn stored_candidates(
    env: &Env,
    design: Option<&str>,
    stage: Option<&str>,
    json: bool,
) -> Result<String, (u8, String)> {
    if env.var("OAH_WORKER").is_some_and(|value| value == "1") {
        return Err((REFUSED, "OAH_SKILLS_WORKER_REFUSED: dispatched workers do not run oah skills candidates; nothing was searched, fetched or read. Skills reach a worker only through its run's managed bundle (oah skills read --run RUN --item N)".into()));
    }
    let (repo, state, _) = toolkit_context(env).map_err(|message| (ENVIRONMENT, message))?;
    let coverage = if let Some(design) = design.filter(|design| !design.is_empty()) {
        let (project, design) = design.split_once('/').ok_or_else(|| {
            (
                REFUSED,
                "OAH_SKILLS_USAGE: --design is PROJECT/DESIGN, such as acme/booking".into(),
            )
        })?;
        Some(
            read_skill_design_coverage(env, &repo.root, &state, project, design)
                .map_err(|error| (error.exit_code(), error.to_string()))?
                .map_err(|error| (REFUSED, error.to_string()))?,
        )
    } else {
        None
    };
    candidates::render(&state, coverage.as_ref(), stage, json)
        .map_err(|message| (ENVIRONMENT, message))
}

pub(super) fn desktop_command(args: &[OsString]) -> ExitCode {
    match super::command()
        .bin_name("oah skills")
        .try_get_matches_from(args)
    {
        Ok(matches) => super::run(&matches),
        Err(error) => {
            let code = if error.use_stderr() { USAGE } else { 0 };
            let _ = error.print();
            ExitCode::from(code)
        }
    }
}

fn list_command(args: &[OsString]) -> ExitCode {
    let mut json = false;
    let mut separator = false;
    let mut unknown = Vec::new();
    for arg in args {
        let word = arg.to_string_lossy();
        if !separator {
            if word == "--" {
                separator = true;
            } else if is_help(&word) {
                return list_help();
            } else if abbreviation(&word, "--json") {
                json = true;
                continue;
            } else if let Some((name, value)) = word.split_once('=') {
                let flag = if is_help(name) { "--help" } else { "--json" };
                if is_help(name) || abbreviation(name, "--json") {
                    let label = if flag == "--help" {
                        "-h/--help"
                    } else {
                        "--json"
                    };
                    return option_error(&format!(
                        "argument {label}: ignored explicit argument {}",
                        python_repr(value)
                    ));
                }
            }
            if let Some(value) = word.strip_prefix("-h") {
                if value.bytes().all(|byte| byte == b'h') {
                    return list_help();
                }
                return option_error(&format!(
                    "argument -h/--help: ignored explicit argument {}",
                    python_repr(value)
                ));
            }
        }
        unknown.push(word);
    }
    if !unknown.is_empty() {
        emit(
            io::stderr(),
            &format!(
                "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}\n",
                unknown.join(" "),
            ),
        );
        return ExitCode::from(USAGE);
    }

    match inventory(json) {
        Ok(text) => {
            emit(io::stdout(), &text);
            ExitCode::SUCCESS
        }
        Err(message) => {
            emit(io::stderr(), &format!("{message}\n"));
            ExitCode::from(ENVIRONMENT)
        }
    }
}

fn option_error(message: &str) -> ExitCode {
    emit(
        io::stderr(),
        &format!("{LIST_USAGE}\noah skills list: error: {message}\n"),
    );
    ExitCode::from(USAGE)
}

fn inventory(json: bool) -> Result<String, String> {
    let env = Env::from_process().map_err(|error| error.to_string())?;
    let (project, state, home) = toolkit_context(&env)?;
    let bundle = bundled_skills(&env);
    let rows =
        toolkit::list_rows(bundle.as_deref(), &state, &project.root, &home).map_err(|error| {
            format!("OAH_SKILLS_IO: {error}. Check permissions and free disk space, then retry.")
        })?;
    if json {
        #[derive(serde::Serialize)]
        struct Inventory {
            skills: Vec<toolkit::Row>,
        }
        return Ok(format!(
            "{}\n",
            serde_json::to_string_pretty(&Inventory { skills: rows })
                .expect("toolkit rows only contain strings")
        ));
    }
    let mut text = String::new();
    for row in rows {
        use std::fmt::Write as _;
        let _ = writeln!(
            text,
            "{:28} {:28} {:14} {:20} {}\n{:28} {}",
            row.name, row.status, row.version, row.license, row.source, "", row.location
        );
    }
    Ok(text)
}

pub(super) fn toolkit_context(
    env: &Env,
) -> Result<(oah_core::paths::Project, PathBuf, PathBuf), String> {
    let (project, state) = toolkit_project_state(env)?;
    let home = user_home(env).map_err(|error| error.to_string())?;
    Ok((project, state, home))
}

pub(super) fn toolkit_project_state(
    env: &Env,
) -> Result<(oah_core::paths::Project, PathBuf), String> {
    let not_in_repo = || {
        format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        )
    };
    let project = locate_project(env, env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => "OAH_GIT_MISSING: git was not found on PATH".into(),
        PathsErrorKind::GitProbeFailed => not_in_repo(),
        _ => error.to_string(),
    })?;
    let ProjectKind::Git { ref common_dir } = project.kind else {
        return Err(not_in_repo());
    };
    let state = env
        .var("OAH_STATE_DIR")
        .filter(|path| !path.is_empty())
        .map_or_else(|| common_dir.join("oah"), PathBuf::from);
    Ok((project, state))
}

pub(super) fn bundled_skills(env: &Env) -> Option<PathBuf> {
    if let Some(root) = env.var("OAH_KIT_DIR").filter(|path| !path.is_empty()) {
        let skills = Path::new(root).join("skills");
        return skills.is_dir().then_some(skills);
    }
    let executable = std::env::current_exe().ok()?;
    let directory = executable.parent()?;
    let path = directory.join("skills");
    if path.is_dir() {
        return Some(path);
    }
    let parent = directory.parent()?.join("skills");
    (directory
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
        && parent.is_dir())
    .then_some(parent)
}

pub(super) fn emit(mut stream: impl Write, text: &str) {
    if cfg!(windows) {
        let _ = stream.write_all(text.replace('\n', "\r\n").as_bytes());
    } else {
        let _ = stream.write_all(text.as_bytes());
    }
}
