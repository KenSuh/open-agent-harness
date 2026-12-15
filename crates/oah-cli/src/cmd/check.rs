pub(super) mod json;
mod python_regex;

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use fancy_regex::Regex;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

const OK: &str = "OAH_CHECK_OK";

pub fn normalize_args(args: &mut Vec<OsString>) {
    let [_, check, verb, ..] = args.as_slice() else {
        return;
    };
    if check != "check" {
        return;
    }
    let (long_flags, value_options): (&[&str], &[&str]) = match verb.to_str() {
        Some("exists") => (&["--help"], &[]),
        Some("contains" | "absent") => (&["--help", "--regex"], &[]),
        Some("json") => (&["--help"], &["--key", "--equals"]),
        _ => return,
    };
    let is_value = |arg: &OsStr| {
        static NEGATIVE_PREFIX: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^-\.?\p{Nd}").expect("decimal prefix"));
        let arg = arg.to_string_lossy();
        if arg == "-" || !arg.starts_with('-') {
            return true;
        }
        let name = arg.split('=').next().expect("option name");
        let matches_long_option = name.starts_with("--")
            && long_flags
                .iter()
                .chain(value_options)
                .any(|option| option.starts_with(name));
        !arg.starts_with("-h")
            && !arg.starts_with("-=")
            && !matches_long_option
            && (arg.contains(' ') || NEGATIVE_PREFIX.is_match(arg.as_ref()).unwrap_or(false))
    };

    let mut positionals = Vec::new();
    let mut input = args.split_off(3).into_iter().peekable();
    while let Some(mut arg) = input.next() {
        if arg == "--" {
            positionals.extend(input.by_ref());
            break;
        }
        if is_value(&arg) {
            positionals.push(arg);
        } else {
            if arg.to_str().is_some_and(|name| {
                name.starts_with("--")
                    && value_options.iter().any(|option| option.starts_with(name))
            }) && input.peek().is_some_and(|value| is_value(value))
            {
                arg.push("=");
                arg.push(input.next().expect("peeked value"));
            }
            args.push(arg);
        }
    }
    if !positionals.is_empty() {
        args.push("--".into());
        args.extend(positionals);
    }
}

pub fn command() -> Command {
    let path = || {
        Arg::new("path")
            .required(true)
            .value_parser(value_parser!(OsString))
    };
    let text_check = |kind| {
        Command::new(kind)
            .infer_long_args(true)
            .args_override_self(true)
            .arg(path())
            .arg(Arg::new("text").required(kind == "contains"))
            .arg(
                Arg::new("regex")
                    .long("regex")
                    .action(ArgAction::SetTrue)
                    .help("Treat TEXT as a Python regular expression"),
            )
    };
    Command::new("check")
        .about("Portable assertions for gate CHECK lines")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(
            Command::new("exists")
                .about("Every path exists")
                .infer_long_args(true)
                .arg(
                    Arg::new("paths")
                        .required(true)
                        .num_args(1..)
                        .value_parser(value_parser!(OsString)),
                ),
        )
        .subcommand(text_check("contains").about("A file contains text"))
        .subcommand(text_check("absent").about("A path is missing or a file lacks text"))
        .subcommand(
            Command::new("json")
                .about("A file is valid JSON, optionally with a value at a key path")
                .infer_long_args(true)
                .args_override_self(true)
                .arg(path())
                .arg(
                    Arg::new("key")
                        .long("key")
                        .help("Dot-separated path such as items.0.name"),
                )
                .arg(
                    Arg::new("equals")
                        .long("equals")
                        .help("The expected value, written as JSON"),
                ),
        )
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let Some((kind, args)) = matches.subcommand() else {
        return ExitCode::from(super::USAGE);
    };
    let result = if kind == "exists" {
        exists(args.get_many::<OsString>("paths").expect("required paths"))
    } else {
        let path = Path::new(args.get_one::<OsString>("path").expect("required path"));
        match kind {
            "json" => json::check(path, string_arg(args, "key"), string_arg(args, "equals")),
            "contains" | "absent" => {
                text_check(kind, path, string_arg(args, "text"), args.get_flag("regex"))
            }
            _ => unreachable!("check subcommand registered with clap"),
        }
    };
    match result {
        Ok(detail) => {
            if writeln!(io::stdout(), "{OK} {kind} {detail}").is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(super::REFUSED)
            }
        }
        Err(CheckError::Failed(message)) => {
            diagnostic(&format!("OAH_CHECK_FAILED: {message}\n"));
            ExitCode::from(super::REFUSED)
        }
        Err(CheckError::Usage(message)) => {
            diagnostic(&format!("OAH_CHECK_USAGE: {message}\n"));
            ExitCode::from(super::USAGE)
        }
    }
}

pub fn diagnostic(message: &str) {
    let _ = write!(io::stderr(), "{}", message.replace(OK, "OAH_CHECK_(ok)"));
}

enum CheckError {
    Failed(String),
    Usage(String),
}

fn string_arg<'a>(args: &'a ArgMatches, id: &str) -> Option<&'a str> {
    args.get_one::<String>(id).map(String::as_str)
}

fn normalized_path(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        path.components().collect()
    }
}

fn exists<'a>(paths: impl ExactSizeIterator<Item = &'a OsString>) -> Result<String, CheckError> {
    let count = paths.len();
    let missing: Vec<_> = paths
        .map(OsString::as_os_str)
        .filter(|path| fs::metadata(normalized_path(Path::new(path))).is_err())
        .map(OsStr::to_string_lossy)
        .collect();
    if !missing.is_empty() {
        return Err(CheckError::Failed(format!(
            "exists: missing {}; create it or fix the path in the CHECK line",
            missing.join(", ")
        )));
    }
    Ok(format!("{count} path(s)"))
}

fn read(path: &Path) -> Result<String, CheckError> {
    let file = normalized_path(path);
    if !file.is_file() {
        return Err(CheckError::Failed(format!(
            "{} does not exist or is not a file; fix the path in the CHECK line",
            path.display()
        )));
    }
    let bytes = fs::read(file)
        .map_err(|error| CheckError::Failed(format!("cannot read {}: {error}", path.display())))?;
    String::from_utf8(bytes).map_err(|error| {
        CheckError::Failed(format!(
            "{} is not UTF-8 text ({}); save it as UTF-8",
            path.display(),
            error.utf8_error()
        ))
    })
}

fn text_check(
    kind: &str,
    path: &Path,
    text: Option<&str>,
    regex: bool,
) -> Result<String, CheckError> {
    let display = path.display();
    let Some(pattern) = text else {
        return match fs::symlink_metadata(normalized_path(path)) {
            Ok(_) => Err(CheckError::Failed(format!(
                "absent: {display} exists; remove it or fix the CHECK line"
            ))),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(display.to_string())
            }
            Err(error) => Err(CheckError::Failed(format!(
                "cannot inspect {display}: {error}"
            ))),
        };
    };
    let contents = read(path)?;
    let found = if regex {
        python_regex::found(&contents.replace("\r\n", "\n"), pattern)?
    } else {
        contents.contains(pattern)
    };
    match (kind, found) {
        ("contains", true) => Ok(display.to_string()),
        ("contains", false) => Err(CheckError::Failed(format!(
            "contains: {display} does not contain {}",
            repr(pattern)
        ))),
        ("absent", false) => Ok(format!("{} in {display}", repr(pattern))),
        ("absent", true) => Err(CheckError::Failed(format!(
            "absent: {display} still contains {}",
            repr(pattern)
        ))),
        _ => unreachable!("text assertion kind"),
    }
}

fn repr(text: &str) -> String {
    static NON_PRINTING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\pC\pZ]").unwrap());
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut result = String::from(quote);
    for c in text.chars() {
        match c {
            '\n' => result.push_str(r"\n"),
            '\r' => result.push_str(r"\r"),
            '\t' => result.push_str(r"\t"),
            c if c == quote || c == '\\' => {
                result.push('\\');
                result.push(c);
            }
            ' ' => result.push(' '),
            c if NON_PRINTING
                .is_match(c.encode_utf8(&mut [0; 4]))
                .unwrap_or(true) =>
            {
                let code = c as u32;
                match code {
                    0..=0xff => write!(result, "\\x{code:02x}").unwrap(),
                    0x100..=0xffff => write!(result, "\\u{code:04x}").unwrap(),
                    _ => write!(result, "\\U{code:08x}").unwrap(),
                }
            }
            c => result.push(c),
        }
    }
    result.push(quote);
    result
}
