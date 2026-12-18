use std::{collections::BTreeMap, ffi::OsString, io, process::ExitCode};

use oah_core::{
    init::{PreviewError, QUESTIONS, preview_with_mcp},
    intent::python_repr,
    paths::Env,
};

use super::ROOT_COMMANDS;

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const USAGE: &str = "usage: oah init [-h] [--lang {en,ko}] [--with-agents | --without-agents]
                [--with-hooks | --without-hooks] [--with-unlazy |
                --without-unlazy] [--with-graph | --without-graph]
                [--with-ci | --without-ci] [--with-orca | --without-orca]
                [--with-aside | --without-aside] [--with-jev | --without-jev]
                [--with-skill-updates | --without-skill-updates]
                [--with-tool-updates | --without-tool-updates] [--no-mcp] [--yes]
                [--dry-run] [--force]";

fn help() {
    let mut stdout = io::stdout().lock();
    line(
        &mut stdout,
        &format!(
            "{USAGE}\n
Check tools and sign-ins, then create the project environment (config, rules
block, wiki, gate templates, the hooks and options you choose) and build the
first impact map. The whole plan is printed before anything is written. Each
--with-<x>/--without-<x> answers one question without asking; without a
terminal, every question needs its flag.

options:
  -h, --help            show this help message and exit
  --lang {{en,ko}}        language of the rules block (default: the block's
                        current language, else en)"
        ),
    );
    for question in QUESTIONS {
        for (flag, answer) in [(question.flag_yes(), "yes"), (question.flag_no(), "no")] {
            let text = format!("{}: {answer}, without asking", question.title);
            let prefix = if flag.len() >= 22 {
                format!("  {flag}\n                        ")
            } else {
                format!("  {flag:<22}")
            };
            if text.len() > 54 {
                line(
                    &mut stdout,
                    &format!(
                        "{prefix}{}\n                        asking",
                        text.trim_end_matches(" asking")
                    ),
                );
            } else {
                line(&mut stdout, &format!("{prefix}{text}"));
            }
        }
    }
    line(
        &mut stdout,
        "  --no-mcp              skip registering `oah mcp serve` in detected agent MCP configs
  --yes                 install missing tools without asking (it answers no
                        other question)
  --dry-run             print the plan; write, install and run nothing
  --force               replace init's own files that differ (never the wiki's
                        index or log)",
    );
}

fn line(out: &mut impl io::Write, text: &str) {
    if cfg!(windows) {
        let _ = write!(out, "{}\r\n", text.replace('\n', "\r\n"));
    } else {
        let _ = writeln!(out, "{text}");
    }
}

#[derive(Default)]
struct Options<'a> {
    given: BTreeMap<String, bool>,
    lang: Option<&'a str>,
    no_mcp: bool,
    dry_run: bool,
    force: bool,
}

fn problem(detail: &str) -> String {
    format!("{USAGE}\noah init: error: {detail}")
}

fn parse<'a>(args: &[&'a str]) -> Result<Option<Options<'a>>, String> {
    let flags: Vec<_> = QUESTIONS
        .into_iter()
        .flat_map(|question| {
            [
                (question.flag_yes(), question.key, true),
                (question.flag_no(), question.key, false),
            ]
        })
        .collect();
    let names = ["--help", "--lang"]
        .into_iter()
        .chain(flags.iter().map(|(name, _, _)| name.as_str()))
        .chain(["--no-mcp", "--yes", "--dry-run", "--force"]);
    let mut options = Options::default();
    let mut args = args.iter().copied().peekable();
    let mut extra = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--" {
            extra.push(arg);
            extra.extend(args);
            break;
        }
        let (name, value) = if let Some(rest) = arg.strip_prefix("-h") {
            (
                "--help",
                (!rest.chars().all(|c| c == 'h')).then(|| rest.strip_prefix('=').unwrap_or(rest)),
            )
        } else {
            arg.split_once('=')
                .map_or((arg, None), |(name, value)| (name, Some(value)))
        };
        let option = names.clone().find(|&option| option == name);
        let option = match option {
            Some(option) => option,
            None => {
                let matches: Vec<_> = names
                    .clone()
                    .filter(|option| name.starts_with("--") && option.starts_with(name))
                    .collect();
                match matches.as_slice() {
                    [option] => *option,
                    [] => {
                        extra.push(arg);
                        continue;
                    }
                    _ => {
                        return Err(problem(&format!(
                            "ambiguous option: {arg} could match {}",
                            matches.join(", ")
                        )));
                    }
                }
            }
        };
        if option == "--lang" {
            let value = value
                .or_else(|| args.next_if(|arg| !looks_like_option(arg)))
                .ok_or_else(|| problem("argument --lang: expected one argument"))?;
            if !matches!(value, "en" | "ko") {
                return Err(problem(&format!(
                    "argument --lang: invalid choice: {} (choose from en, ko)",
                    python_repr(value)
                )));
            }
            options.lang = Some(value);
            continue;
        }
        if let Some(value) = value {
            let display = if option == "--help" {
                "-h/--help"
            } else {
                option
            };
            return Err(problem(&format!(
                "argument {display}: ignored explicit argument {}",
                python_repr(value)
            )));
        }
        match option {
            "--help" => return Ok(None),
            "--no-mcp" => options.no_mcp = true,
            "--dry-run" => options.dry_run = true,
            "--force" => options.force = true,
            "--yes" => {}
            _ => {
                let (_, key, value) = flags
                    .iter()
                    .find(|(name, _, _)| name == option)
                    .expect("known init flag");
                if options
                    .given
                    .insert((*key).into(), *value)
                    .is_some_and(|old| old != *value)
                {
                    let other = flags
                        .iter()
                        .find(|(_, other, side)| other == key && side != value)
                        .expect("paired init flag");
                    return Err(problem(&format!(
                        "argument {option}: not allowed with argument {}",
                        other.0
                    )));
                }
            }
        }
    }
    if !extra.is_empty() {
        return Err(format!(
            "{ROOT_USAGE}\noah: error: unrecognized arguments: {}",
            extra.join(" ")
        ));
    }
    Ok(Some(options))
}

fn looks_like_option(arg: &str) -> bool {
    if !arg.starts_with('-') || arg == "-" || arg.contains(' ') {
        return false;
    }
    let number = &arg[1..];
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    !(digits(whole)
        && digits(fraction)
        && (!fraction.is_empty() || !whole.is_empty() && !number.ends_with('.')))
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if args.iter().eq(["help", "init"]) {
        line(
            &mut io::stderr().lock(),
            &format!(
                "{ROOT_USAGE}\noah: error: argument <command>: invalid choice: 'help' (choose from {ROOT_COMMANDS})"
            ),
        );
        return Some(ExitCode::from(super::USAGE));
    }
    let args = if args.first().is_some_and(|arg| arg == "--") {
        &args[1..]
    } else {
        args
    };
    let (command, args) = args.split_first()?;
    if command != "init" {
        return None;
    }
    let decoded: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let args: Vec<_> = decoded.iter().map(|arg| arg.as_ref()).collect();
    match parse(&args) {
        Ok(None) => {
            help();
            Some(ExitCode::SUCCESS)
        }
        Ok(Some(options)) if options.dry_run => {
            let mut stdout = io::stdout().lock();
            let result = Env::from_process()
                .map_err(|_| PreviewError::storage())
                .and_then(|env| {
                    preview_with_mcp(
                        &env,
                        &options.given,
                        options.lang,
                        options.force,
                        !options.no_mcp,
                        |text| {
                            line(&mut stdout, text);
                        },
                    )
                });
            Some(match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    line(&mut io::stderr().lock(), &error.to_string());
                    ExitCode::from(error.exit)
                }
            })
        }
        Ok(Some(options)) => Some(apply(&options)),
        Err(error) => {
            line(&mut io::stderr().lock(), &error);
            Some(ExitCode::from(super::USAGE))
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
fn apply(options: &Options<'_>) -> ExitCode {
    use std::io::IsTerminal;
    let Ok(env) = Env::from_process() else {
        line(
            &mut io::stderr().lock(),
            &PreviewError::storage().to_string(),
        );
        return ExitCode::from(PreviewError::storage().exit);
    };
    let stdout = io::stdout();
    let Some(status) = oah_core::init::apply_local_with_mcp(
        &env,
        &options.given,
        options.lang,
        options.force,
        !options.no_mcp,
        |text| {
            let mut out = stdout.lock();
            line(&mut out, text);
            let _ = io::Write::flush(&mut out);
        },
        io::stdin().is_terminal().then_some(terminal_reply),
    ) else {
        return unsupported_apply(options);
    };
    match status {
        Ok(exit) => ExitCode::from(exit),
        Err(error) => {
            line(&mut io::stderr().lock(), &error.to_string());
            ExitCode::from(error.exit)
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
fn unsupported_apply(options: &Options<'_>) -> ExitCode {
    if let Err(err) = oah_core::init::resolve_answers(
        &options.given,
        None,
        false,
        false,
        |_| None,
        |_| {},
    ) {
        line(&mut io::stderr().lock(), &err.to_string());
        return ExitCode::from(err.exit_code);
    }
    line(
        &mut io::stderr().lock(),
        "OAH_INIT_UNSUPPORTED: native `oah init` cannot apply this plan because it requires interactive setup, tool or hook installation, companion setup, or tool sign-in. Run `oah init --dry-run` to inspect the plan.",
    );
    ExitCode::from(69)
}

#[cfg(any(target_os = "macos", windows))]
fn terminal_reply(prompt: &str) -> io::Result<Option<String>> {
    use std::io::IsTerminal;

    let stdout = io::stdout();
    let write_prompt = |output: &mut dyn io::Write| {
        output.write_all(prompt.as_bytes())?;
        output.flush()
    };
    if stdout.is_terminal() {
        write_prompt(&mut io::stderr().lock())?;
    } else {
        write_prompt(&mut stdout.lock())?;
    }
    let mut reply = String::new();
    let read = io::stdin().read_line(&mut reply)?;
    Ok((read != 0).then_some(reply))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn apply(_: &Options<'_>) -> ExitCode {
    line(
        &mut io::stderr().lock(),
        "OAH_INIT_UNSUPPORTED: native `oah init` apply is not supported on this platform yet. Run `oah init --dry-run` to preview the plan.",
    );
    ExitCode::from(69)
}
