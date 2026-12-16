use std::borrow::Cow;
use std::ffi::OsString;

use oah_core::intent::python_repr;

use super::super::{option_like, parse_revision};

pub(in crate::cmd::design) enum Route {
    Help,
    Legacy,
    Usage(String),
    Unknown(Vec<String>),
    Read {
        name: String,
        json: bool,
        check: bool,
    },
    Run {
        name: String,
        run: String,
        json: bool,
    },
    #[cfg(any(target_os = "macos", windows))]
    Blob {
        name: String,
        run: String,
        manifest: Option<String>,
        blob: String,
        bounds: [Option<num_bigint::BigInt>; 2],
    },
    History {
        name: String,
        page: Option<String>,
        json: bool,
    },
    Restore {
        name: String,
        page: String,
        expect_current: Option<String>,
    },
}

#[derive(Clone, Copy)]
enum Action {
    Flag(Flag),
    Value(Value),
}

#[derive(Clone, Copy)]
enum Flag {
    Help,
    Json,
    Check,
    GateHistory,
    Cleanup,
    Retain,
}

#[derive(Clone, Copy)]
enum Value {
    Run,
    EvidencePlan,
    Blob,
    Page,
    RestorePage,
    ExpectCurrent,
    Integer(usize),
    Settlement,
    Companion,
}

const OPTIONS: &[(&str, Action)] = &[
    ("-h", Action::Flag(Flag::Help)),
    ("--help", Action::Flag(Flag::Help)),
    ("--json", Action::Flag(Flag::Json)),
    ("--check", Action::Flag(Flag::Check)),
    ("--run", Action::Value(Value::Run)),
    ("--evidence-plan", Action::Value(Value::EvidencePlan)),
    ("--blob", Action::Value(Value::Blob)),
    ("--offset", Action::Value(Value::Integer(0))),
    ("--length", Action::Value(Value::Integer(1))),
    ("--transport-cleanup", Action::Flag(Flag::Cleanup)),
    ("--expect-origin", Action::Value(Value::Companion)),
    ("--expect-record", Action::Value(Value::Companion)),
    ("--expect-task-basis", Action::Value(Value::Companion)),
    ("--settle", Action::Value(Value::Settlement)),
    ("--retain", Action::Flag(Flag::Retain)),
    ("--gate-history", Action::Flag(Flag::GateHistory)),
    ("--page", Action::Value(Value::Page)),
    ("--restore-gate-history", Action::Value(Value::RestorePage)),
    ("--expect-current", Action::Value(Value::ExpectCurrent)),
];

enum Token<'a> {
    Separator,
    Positional,
    Known {
        name: &'static str,
        action: Action,
        inline: Option<&'a str>,
    },
    Ambiguous(String),
    Unknown,
}

fn classify(arg: &str) -> Token<'_> {
    if arg == "--" {
        return Token::Separator;
    }
    let (spelling, inline) = arg
        .split_once('=')
        .map_or((arg, None), |(key, value)| (key, Some(value)));
    if let Some(&(name, action)) = OPTIONS.iter().find(|(name, _)| *name == spelling) {
        return Token::Known {
            name,
            action,
            inline,
        };
    }
    if let Some(tail) = arg.strip_prefix("-h") {
        let tail = tail.trim_start_matches('h');
        let inline = tail
            .strip_prefix('=')
            .or_else(|| tail.starts_with('-').then_some(tail));
        return Token::Known {
            name: "-h",
            action: Action::Flag(Flag::Help),
            inline,
        };
    }
    if arg.starts_with('-') && arg != "-" {
        let mut matches = OPTIONS
            .iter()
            .copied()
            .filter(|(name, _)| name.starts_with(spelling));
        if let Some((name, action)) = matches.next() {
            if matches.clone().next().is_some() {
                let choices = std::iter::once(name)
                    .chain(matches.map(|(name, _)| name))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Token::Ambiguous(format!("ambiguous option: {arg} could match {choices}"));
            }
            return Token::Known {
                name,
                action,
                inline,
            };
        }
    }
    if option_like(arg) {
        Token::Unknown
    } else {
        Token::Positional
    }
}

pub(in crate::cmd::design) fn parse(options: &[OsString], direct_help: bool) -> Route {
    if direct_help && options.is_empty() {
        return Route::Help;
    }
    let mut args = options.iter().map(|arg| arg.to_string_lossy()).peekable();
    let mut name = None;
    let mut json = false;
    let mut check = false;
    let mut run = None;
    let mut blob = None;
    let mut manifest = None;
    let mut bounds = [None, None];
    let mut transport_handoff = false;
    let mut history = false;
    let mut page = None;
    let mut restore_page = None;
    let mut expect_current = None;
    let mut terminated = false;
    let mut just_read_task = false;
    let mut unknown = Vec::new();
    while let Some(arg) = args.next() {
        let follows_task = std::mem::take(&mut just_read_task);
        let token = if terminated {
            Token::Positional
        } else {
            classify(&arg)
        };
        match token {
            Token::Separator => {
                if name.is_some() && !follows_task {
                    unknown.push(arg.into_owned());
                }
                terminated = true;
            }
            Token::Positional => {
                if name.is_none() {
                    name = Some(arg.into_owned());
                    just_read_task = true;
                } else {
                    unknown.push(arg.into_owned());
                }
            }
            Token::Unknown => unknown.push(arg.into_owned()),
            Token::Ambiguous(error) => return Route::Usage(error),
            Token::Known {
                name,
                action: Action::Flag(flag),
                inline,
            } => {
                if let Some(value) = inline {
                    let option = if matches!(flag, Flag::Help) {
                        "-h/--help"
                    } else {
                        name
                    };
                    return Route::Usage(format!(
                        "argument {option}: ignored explicit argument {}",
                        python_repr(value)
                    ));
                }
                match flag {
                    Flag::Help => return Route::Help,
                    Flag::Json => json = true,
                    Flag::Check => check = true,
                    Flag::GateHistory => history = true,
                    Flag::Cleanup => transport_handoff = true,
                    Flag::Retain => (),
                }
            }
            Token::Known {
                name,
                action: Action::Value(kind),
                inline,
            } => {
                let value = inline
                    .map(Cow::Borrowed)
                    .or_else(|| args.next_if(|next| matches!(classify(next), Token::Positional)));
                let Some(value) = value else {
                    return Route::Usage(format!("argument {name}: expected one argument"));
                };
                match kind {
                    Value::Run => run = Some(value.into_owned()),
                    Value::EvidencePlan => manifest = Some(value.into_owned()),
                    Value::Blob => blob = Some(value.into_owned()),
                    Value::Page => page = Some(value.into_owned()),
                    Value::RestorePage => restore_page = Some(value.into_owned()),
                    Value::ExpectCurrent => expect_current = Some(value.into_owned()),
                    Value::Integer(index) => match parse_revision(&value) {
                        Ok(number) => bounds[index] = Some(number),
                        Err(error) => return Route::Usage(format!("argument {name}: {error}")),
                    },
                    Value::Settlement => {
                        if !matches!(value.as_ref(), "failed" | "aborted") {
                            return Route::Usage(format!(
                                "argument {name}: invalid choice: {} (choose from failed, aborted)",
                                python_repr(&value)
                            ));
                        }
                    }
                    Value::Companion => (),
                }
            }
        }
    }
    let Some(name) = name else {
        return Route::Usage("the following arguments are required: task".into());
    };
    if !unknown.is_empty() {
        return Route::Unknown(unknown);
    }
    if let Some(run) = run {
        if let Some(blob) = blob {
            #[cfg(any(target_os = "macos", windows))]
            if options.iter().all(|arg| arg.to_str().is_some()) {
                return Route::Blob {
                    name,
                    run,
                    manifest,
                    blob,
                    bounds,
                };
            }
            let _ = (blob, manifest, bounds);
            return Route::Legacy;
        }
        if transport_handoff {
            Route::Legacy
        } else {
            Route::Run { name, run, json }
        }
    } else if let Some(page) = restore_page {
        Route::Restore {
            name,
            page,
            expect_current,
        }
    } else if history {
        Route::History { name, page, json }
    } else {
        Route::Read { name, json, check }
    }
}
