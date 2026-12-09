use std::ffi::OsString;

pub(super) fn allows(agent: &str, args: &[OsString]) -> bool {
    let Some(args) = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let mut flags = args.into_iter().peekable();
    let mut positionals = Vec::new();
    while let Some(arg) = flags.next() {
        if arg == "--" {
            positionals.extend(flags);
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            positionals.push(arg);
            continue;
        }
        let (option, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(key, value)| (key, Some(value)));
        match option_kind(agent, option) {
            Some(OptionKind::Switch) if inline.is_none() => (),
            Some(kind @ (OptionKind::Value | OptionKind::CodexConfig)) => {
                let Some(value) = inline.or_else(|| flags.next()) else {
                    return false;
                };
                if value.is_empty() || value.starts_with('-') {
                    return false;
                }
                if matches!(kind, OptionKind::CodexConfig) && !local_codex_config(value) {
                    return false;
                }
            }
            Some(OptionKind::Resume) => {
                if let Some(value) = inline {
                    if !session_id(value) {
                        return false;
                    }
                } else if flags.peek().is_some_and(|next| session_id(next)) {
                    flags.next();
                }
            }
            _ => return false,
        }
    }
    match (agent, positionals.as_slice()) {
        (_, [] | ["-"]) => true,
        (_, [prompt]) if prompt_text(prompt) => true,
        ("codex", ["exec" | "e" | "resume"] | ["exec" | "e", "resume"]) => true,
        ("codex", ["exec" | "e", prompt]) => prompt_text(prompt) || *prompt == "-",
        ("codex", ["resume", id] | ["exec" | "e", "resume", id]) => {
            session_id(id) || prompt_text(id)
        }
        ("codex", ["resume", id, prompt] | ["exec" | "e", "resume", id, prompt]) => {
            session_id(id) && prompt_text(prompt)
        }
        _ => false,
    }
}

fn prompt_text(word: &str) -> bool {
    let word = word.trim();
    !word.starts_with('-') && word.split_whitespace().take(2).count() == 2
}

fn session_id(word: &str) -> bool {
    let segments: Vec<_> = word.split('-').collect();
    segments.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12])
        && segments
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn local_codex_config(value: &str) -> bool {
    value.split_once('=').is_some_and(|(key, value)| {
        matches!(key, "model" | "model_reasoning_effort" | "service_tier")
            && value
                .trim_matches(['"', '\''])
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    })
}

#[derive(Clone, Copy)]
enum OptionKind {
    Switch,
    Value,
    Resume,
    CodexConfig,
}

fn option_kind(agent: &str, option: &str) -> Option<OptionKind> {
    use OptionKind::{CodexConfig, Resume, Switch, Value};
    match agent {
        "codex" => match option {
            "-c" | "--config" => Some(CodexConfig),
            "-m"
            | "--model"
            | "-s"
            | "--sandbox"
            | "-a"
            | "--ask-for-approval"
            | "-o"
            | "--output-last-message"
            | "--color" => Some(Value),
            "--no-alt-screen"
            | "--json"
            | "--skip-git-repo-check"
            | "--full-auto"
            | "--ephemeral"
            | "--dangerously-bypass-approvals-and-sandbox"
            | "--dangerously-bypass-hook-trust"
            | "--last"
            | "--search" => Some(Switch),
            _ => None,
        },
        "claude" => match option {
            "-r" | "--resume" => Some(Resume),
            "-m"
            | "--model"
            | "--effort"
            | "--permission-mode"
            | "--session-id"
            | "--name"
            | "--append-system-prompt"
            | "--system-prompt"
            | "--plugin-dir"
            | "--agent"
            | "--input-format"
            | "--output-format"
            | "--max-turns" => Some(Value),
            "-p"
            | "--print"
            | "-c"
            | "--continue"
            | "--strict-mcp-config"
            | "--verbose"
            | "--dangerously-skip-permissions"
            | "--allow-dangerously-skip-permissions"
            | "--no-session-persistence"
            | "--disable-slash-commands" => Some(Switch),
            _ => None,
        },
        "agy" => match option.trim_start_matches('-') {
            "m" | "model" | "effort" | "mode" | "agent" | "p" | "print" | "prompt" | "i"
            | "prompt-interactive" | "r" | "resume" | "conversation" | "input-format"
            | "output-format" | "print-timeout" => Some(Value),
            "c"
            | "continue"
            | "sandbox"
            | "dangerously-skip-permissions"
            | "disable-slash-commands" => Some(Switch),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::allows;

    #[test]
    fn worker_receipts_cover_supported_local_invocations() {
        let accepted: &[(&str, &[&str])] = &[
            ("codex", &[]),
            (
                "codex",
                &["-c", "model_reasoning_effort=\"high\"", "--no-alt-screen"],
            ),
            ("codex", &["exec", "--json", "Review the public interface"]),
            (
                "codex",
                &["exec", "resume", "--last", "Continue that discussion"],
            ),
            ("claude", &["--print", "Review the public interface"]),
            (
                "claude",
                &[
                    "--plugin-dir",
                    "/tmp/fixture",
                    "--model",
                    "sonnet",
                    "--effort",
                    "high",
                ],
            ),
            (
                "agy",
                &["-p=Review the public interface", "-model", "example"],
            ),
        ];
        let refused: &[(&str, &[&str])] = &[
            ("codex", &["app-server"]),
            ("codex", &["exec-server", "--listen=ws://127.0.0.1:12345"]),
            ("codex", &["-c", "model_reasoning_effort=low", "app-server"]),
            ("codex", &["exec", "--remote=fixture"]),
            ("codex", &["--config=features.remote_enabled=true"]),
            ("codex", &["exec", "-C", "elsewhere"]),
            ("codex", &["--", "app-server"]),
            ("claude", &["-p", "rc"]),
            ("claude", &["--rc"]),
            ("claude", &["--plugin-dir", "--", "remote-control"]),
            ("claude", &["--future-flag", "A public prompt"]),
            ("agy", &["-remote-control"]),
            ("agy", &["-remote-agent=true"]),
            ("agy", &["acp"]),
            ("agy", &["-project", "another project"]),
        ];
        for (expected, cases) in [(true, accepted), (false, refused)] {
            for &(agent, args) in cases {
                let args: Vec<_> = args.iter().map(|arg| (*arg).into()).collect();
                assert_eq!(allows(agent, &args), expected, "{agent} {args:?}");
            }
        }
    }
}
