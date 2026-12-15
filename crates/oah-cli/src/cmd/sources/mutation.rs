use std::borrow::Cow;
use std::io;
use std::process::ExitCode;
use std::sync::LazyLock;

use fancy_regex::Regex;
use oah_core::design_sources::{RegistrationInput, register as register_source};
use oah_core::intent::python_repr;

use super::{ROOT, emit, flag, json_text, run_read, run_with_env, usage};

const REGISTER: &str = "usage: oah sources register [-h] [--id SOURCE_ID]
                            [--track {release,commit,doc}]
                            [--tag-prefix TAG_PREFIX] [--prerelease]
                            [--release-order {auto,semver,published}]
                            [--ref REF] [--paths [PATHS ...]]
                            [--manifest MANIFEST_PATH]
                            [--for-design PROJECT/DESIGN] [--json]
                            url";
const REMOVE: &str = "usage: oah sources remove [-h] source_id";
const REMOVE_HELP: &str = "
options:
  -h, --help  show this help message and exit
";
const DISMISS: &str = "usage: oah sources dismiss [-h] --reason REASON key";
const DISMISS_FLAGS: &[&str] = &["--help", "--reason"];
const DISMISS_HELP: &str = "
positional arguments:
  key

options:
  -h, --help       show this help message and exit
  --reason REASON
";
const REGISTER_HELP: &str = "
options:
  -h, --help            show this help message and exit
  --id SOURCE_ID
  --track {release,commit,doc}
  --tag-prefix TAG_PREFIX
  --prerelease          prereleases count as candidates too
  --release-order {auto,semver,published}
  --ref REF             the branch a commit-tracked source follows
  --paths [PATHS ...]   the folders or files that matter
  --manifest MANIFEST_PATH
  --for-design PROJECT/DESIGN
  --json
";
const REGISTER_FLAGS: &[&str] = &[
    "--help",
    "--id",
    "--track",
    "--tag-prefix",
    "--prerelease",
    "--release-order",
    "--ref",
    "--paths",
    "--manifest",
    "--for-design",
    "--json",
];

pub(super) fn help(register: bool) -> ExitCode {
    let (line, positional, options) = if register {
        (REGISTER, "url", REGISTER_HELP)
    } else {
        (REMOVE, "source_id", REMOVE_HELP)
    };
    emit(
        io::stdout(),
        &format!("{line}\n\npositional arguments:\n  {positional}\n{options}"),
    );
    ExitCode::SUCCESS
}

pub(super) fn run<'a>(
    register: bool,
    args: &'a [Cow<'_, str>],
    mut unknown: Vec<&'a str>,
) -> ExitCode {
    let (line, command, positional, flags) = if register {
        (REGISTER, " sources register", "url", REGISTER_FLAGS)
    } else {
        (REMOVE, " sources remove", "source_id", &["--help"][..])
    };
    let bad = |message: &str| usage(line, command, message);
    let mut input = RegistrationInput::default();
    let mut json = false;
    let mut position = None;
    let mut separated = false;
    let mut args = args.iter().map(|arg| arg.as_ref()).peekable();
    while let Some(word) = args.next() {
        if !separated {
            if word == "--" {
                separated = true;
                if position.is_some() {
                    unknown.push(word);
                }
                continue;
            }
            let (name, inline) = word
                .split_once('=')
                .map_or((word, None), |(name, value)| (name, Some(value)));
            let mut candidates = flags
                .iter()
                .copied()
                .filter(|option| name.starts_with("--") && option.starts_with(name));
            let first = candidates.next();
            if candidates.next().is_some() {
                let options: Vec<_> = flags
                    .iter()
                    .copied()
                    .filter(|option| option.starts_with(name))
                    .collect();
                return bad(&format!(
                    "ambiguous option: {word} could match {}",
                    options.join(", ")
                ));
            }
            if first == Some("--help") || name.starts_with("-h") {
                return match flag(word, false) {
                    Some(Err(error)) => bad(&error),
                    _ => help(register),
                };
            }
            if let Some(option) = first {
                if matches!(option, "--json" | "--prerelease") {
                    if let Some(value) = inline {
                        return bad(&format!(
                            "argument {option}: ignored explicit argument {}",
                            python_repr(value)
                        ));
                    }
                    if option == "--json" {
                        json = true;
                    } else {
                        input.prerelease = true;
                    }
                    continue;
                }
                if option == "--paths" {
                    input.paths.clear();
                    if let Some(path) = inline {
                        input.paths.push(path.into());
                    } else {
                        while let Some(path) =
                            args.next_if(|word| *word != "--" && !token_is_option(word, flags))
                        {
                            input.paths.push(path.into());
                        }
                    }
                    continue;
                }
                let value = inline.or_else(|| {
                    args.next_if(|word| *word != "--" && !token_is_option(word, flags))
                });
                let Some(value) = value else {
                    return bad(&format!("argument {option}: expected one argument"));
                };
                if let Some(choices) = match option {
                    "--track" => Some(&["release", "commit", "doc"][..]),
                    "--release-order" => Some(&["auto", "semver", "published"][..]),
                    _ => None,
                } && !choices.contains(&value)
                {
                    return bad(&format!(
                        "argument {option}: invalid choice: {} (choose from {})",
                        python_repr(value),
                        choices.join(", ")
                    ));
                }
                match option {
                    "--id" => input.id = Some(value),
                    "--track" => input.track = Some(value),
                    "--tag-prefix" => input.tag_prefix = value,
                    "--release-order" => input.release_order = Some(value),
                    "--ref" => input.reference = Some(value),
                    "--manifest" => input.manifest_path = Some(value),
                    "--for-design" => input.designs.push(value.into()),
                    _ => unreachable!("matched scalar register option"),
                }
                continue;
            }
        }
        if position.is_none() && (separated || !token_is_option(word, flags)) {
            position = Some(word);
        } else {
            unknown.push(word);
        }
    }
    let Some(position) = position else {
        return bad(&format!(
            "the following arguments are required: {positional}"
        ));
    };
    if !unknown.is_empty() {
        return usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    if register {
        input.url = position;
        run_with_env(|env| {
            let result = register_source(env, input)?;
            let output = if json {
                json_text(&result)
            } else {
                format!(
                    "OAH_SOURCES_{} {} {} ({})\n",
                    result.outcome.to_ascii_uppercase(),
                    result.source.id,
                    result.source.locator(),
                    result.source.track()
                )
            };
            Ok((output, ExitCode::SUCCESS))
        })
    } else {
        run_read(|reader| {
            let outcome = if reader.remove(position)? {
                "REMOVED"
            } else {
                "ABSENT"
            };
            Ok((
                format!("OAH_SOURCES_{outcome} {position}\n"),
                ExitCode::SUCCESS,
            ))
        })
    }
}

fn token_is_option(word: &str, flags: &[&str]) -> bool {
    static NEGATIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-\.?\d").unwrap());
    if word.len() <= 1 || !word.starts_with('-') {
        return false;
    }
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    name.starts_with("-h")
        || (name.starts_with("--") && flags.iter().any(|option| option.starts_with(name)))
        || (!word.contains(' ') && !NEGATIVE.is_match(word).unwrap_or(false))
}

pub(super) fn help_dismiss() -> ExitCode {
    emit(io::stdout(), &format!("{DISMISS}\n{DISMISS_HELP}"));
    ExitCode::SUCCESS
}

pub(super) fn dismiss<'a>(args: &'a [Cow<'_, str>], mut unknown: Vec<&'a str>) -> ExitCode {
    let bad = |message: &str| usage(DISMISS, " sources dismiss", message);
    if let Some(word) = args
        .iter()
        .map(AsRef::<str>::as_ref)
        .take_while(|word| *word != "--")
        .find(|word| word.starts_with("--="))
    {
        return bad(&format!(
            "ambiguous option: {word} could match --help, --reason"
        ));
    }
    let mut key = None;
    let mut reason = None;
    let mut separated = false;
    let mut args = args.iter().map(|word| word.as_ref()).peekable();
    while let Some(word) = args.next() {
        if !separated {
            if let Some(help) = flag(word, false) {
                return help.map_or_else(|error| bad(&error), |_| help_dismiss());
            }
            let (name, inline) = word
                .split_once('=')
                .map_or((word, None), |(name, value)| (name, Some(value)));
            if name.starts_with("--r") && "--reason".starts_with(name) {
                reason = inline.or_else(|| {
                    args.next_if(|word| *word != "--" && !token_is_option(word, DISMISS_FLAGS))
                });
                if reason.is_none() {
                    return bad("argument --reason: expected one argument");
                }
                continue;
            }
            if word == "--" {
                separated = true;
                if key.is_some() {
                    unknown.push(word);
                }
                continue;
            }
        }
        if key.is_none() && (separated || !token_is_option(word, DISMISS_FLAGS)) {
            key = Some(word);
            separated |= !separated && args.next_if_eq(&"--").is_some();
        } else {
            unknown.push(word);
        }
    }
    let (Some(key), Some(reason)) = (key, reason) else {
        let missing = match (key, reason) {
            (None, None) => "key, --reason",
            (None, _) => "key",
            _ => "--reason",
        };
        return bad(&format!("the following arguments are required: {missing}"));
    };
    if !unknown.is_empty() {
        return usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    run_read(|reader| {
        reader.dismiss(key, reason)?;
        Ok((format!("OAH_SOURCES_DISMISSED {key}\n"), ExitCode::SUCCESS))
    })
}
