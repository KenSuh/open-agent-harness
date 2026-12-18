// 확인 단계: 버전 줄 읽기와 로그인 판정(v0.4.0 그대로), 명령 찾기·버전 실행·상태 명령 실행을 doctor 와 어댑터가 함께 쓴다.
//! The probe steps `doctor` and the adapters share, with v0.4.0's `first_line` and `signed_in` as given.

use super::Os;
use super::probe::{Probe, Resolution, Resolved, RunError};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// The first non-blank line of `text` without ANSI escape sequences, trimmed and cut to 120 characters
/// (v0.4:src/oah/doctor.py:39-44).
pub fn first_line(text: &str) -> Option<String> {
    let plain = strip_ansi(text);
    plain
        .split(is_line_break)
        .map(|line| line.trim_matches(is_py_space))
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(120).collect())
}

/// Whether a sign-in status run means signed in: exit code 0, and a JSON object's `loggedIn` is `true` when it
/// has one; any other output counts as signed in (v0.4:src/oah/setup/guide.py:247-257).
pub fn signed_in(exit: Option<i32>, stdout: &str) -> bool {
    if exit != Some(0) {
        return false;
    }
    match serde_json::from_str::<Value>(stdout) {
        Ok(Value::Object(map)) => map
            .get("loggedIn")
            .is_none_or(|flag| *flag == Value::Bool(true)),
        _ => true,
    }
}

/// Whether `token` is a strict `v?N.N.N` semver token (optionally `-prerelease` / `+build`) with no
/// spaces, punctuation diagnostics, or embedded secrets.
pub(crate) fn is_strict_semver_token(token: &str) -> bool {
    is_strict_version_token(token, 3)
}

/// Whether `token` is a strict `v?N.N(.N)?` version token (2 or 3 numeric segments, optional prerelease/build).
pub(crate) fn is_strict_version_token(token: &str, min_parts: usize) -> bool {
    if token.is_empty() || token.len() > 64 || !token.is_ascii() {
        return false;
    }
    let rest = match token.strip_prefix('v') {
        Some(after) if after.as_bytes().first().is_some_and(u8::is_ascii_digit) => after,
        _ => token,
    };
    let (core, suffix) = match rest.find(['-', '+']) {
        Some(index) => (&rest[..index], Some(&rest[index + 1..])),
        None => (rest, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() < min_parts || parts.len() > 3 {
        return false;
    }
    if !parts
        .iter()
        .all(|part| !part.is_empty() && part.len() <= 10 && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    if let Some(suffix) = suffix
        && (suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+')))
    {
        return false;
    }
    true
}

/// The first `v?N.N.N` in `text` (v0.4:src/oah/doctor.py:21); a part too large for `u64` saturates.
pub(crate) fn semver(text: &str) -> Option<[u64; 3]> {
    let bytes = text.as_bytes();
    (0..bytes.len())
        .filter(|&at| bytes[at].is_ascii_digit() && (at == 0 || !bytes[at - 1].is_ascii_digit()))
        .find_map(|at| triple(&bytes[at..]))
}

/// `N.N.N` at the start of `bytes`, each part a whole run of digits.
fn triple(bytes: &[u8]) -> Option<[u64; 3]> {
    let mut parts = [0u64; 3];
    let mut rest = bytes;
    for (index, part) in parts.iter_mut().enumerate() {
        if index > 0 {
            rest = rest.strip_prefix(b".")?;
        }
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        *part = rest[..digits].iter().fold(0u64, |value, digit| {
            value
                .saturating_mul(10)
                .saturating_add(u64::from(digit - b'0'))
        });
        rest = &rest[digits..];
    }
    Some(parts)
}

/// Removes `ESC [ [0-9;?]* <letter>` sequences, as v0.4.0's `ANSI` pattern does; anything else is kept.
pub(super) fn strip_ansi(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('\x1b') {
        plain.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let body = after.strip_prefix('[').map(|body| {
            let params = body
                .bytes()
                .take_while(|byte| byte.is_ascii_digit() || *byte == b';' || *byte == b'?')
                .count();
            (body, params)
        });
        match body {
            Some((body, params))
                if body
                    .as_bytes()
                    .get(params)
                    .is_some_and(u8::is_ascii_alphabetic) =>
            {
                rest = &body[params + 1..];
            }
            _ => {
                plain.push('\x1b');
                rest = after;
            }
        }
    }
    plain.push_str(rest);
    plain
}

/// The line boundaries of Python's `str.splitlines`.
fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\x0b'
            | '\x0c'
            | '\x1c'
            | '\x1d'
            | '\x1e'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// The characters Python's `str.strip` removes: Unicode white space plus the information separators.
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// How resolving a command and running its version arguments ended.
#[derive(Debug)]
pub(crate) enum VersionRun {
    Missing,
    UnsupportedShim {
        path: PathBuf,
        reason: String,
    },
    Launch {
        program: Resolved,
        reason: String,
    },
    TimedOut {
        program: Resolved,
    },
    /// It ran to the end; `version` is the first line of stdout, else of stderr.
    Exited {
        program: Resolved,
        exit: Option<i32>,
        version: Option<String>,
    },
}

/// Resolves `command` and runs it with `args` (v0.4:src/oah/doctor.py:80-96).
pub(crate) fn run_version(
    probe: &dyn Probe,
    command: &str,
    args: &[&str],
    deadline: Duration,
) -> VersionRun {
    run_resolved_version(probe, resolve_agent_command(probe, command), args, deadline)
}

/// Runs a resolved agent version command. Non-zero exits ALWAYS drop the version string, and successful
/// exits read stdout only (never stderr) so diagnostic/secret text cannot reach `AgentStatusDto.version`.
pub(super) fn run_resolved_version(
    probe: &dyn Probe,
    resolution: Resolution,
    args: &[&str],
    deadline: Duration,
) -> VersionRun {
    let program = match resolution {
        Resolution::Missing => return VersionRun::Missing,
        Resolution::UnsupportedShim { path, reason } => {
            return VersionRun::UnsupportedShim { path, reason };
        }
        Resolution::Found(program) => program,
    };
    match probe.run(&program, args, deadline) {
        Err(RunError::Launch(reason)) => VersionRun::Launch { program, reason },
        Err(RunError::TimedOut) => VersionRun::TimedOut { program },
        Ok(output) => {
            let version = if output.exit == Some(0) {
                first_line(&output.stdout)
            } else {
                None
            };
            VersionRun::Exited {
                program,
                exit: output.exit,
                version,
            }
        }
    }
}

/// Frozen v0.4.0 conformance helper for `doctor::check_tool`, which preserves the v0.4.0 first-line rule.
pub(super) fn run_tool_version(
    probe: &dyn Probe,
    resolution: Resolution,
    args: &[&str],
    deadline: Duration,
) -> VersionRun {
    let program = match resolution {
        Resolution::Missing => return VersionRun::Missing,
        Resolution::UnsupportedShim { path, reason } => {
            return VersionRun::UnsupportedShim { path, reason };
        }
        Resolution::Found(program) => program,
    };
    match probe.run(&program, args, deadline) {
        Err(RunError::Launch(reason)) => VersionRun::Launch { program, reason },
        Err(RunError::TimedOut) => VersionRun::TimedOut { program },
        Ok(output) => {
            let version = first_line(&output.stdout).or_else(|| first_line(&output.stderr));
            VersionRun::Exited {
                program,
                exit: output.exit,
                version,
            }
        }
    }
}

pub(crate) fn resolve_agent_command(probe: &dyn Probe, command: &str) -> Resolution {
    let found = probe.resolve(command);
    if probe.os() != Os::Windows
        || !matches!(found, Resolution::Missing)
        || !matches!(
            command,
            "claude" | "codex" | "gemini" | "copilot" | "opencode" | "agy" | "grok" | "cursor" | "cursor-agent"
        )
    {
        return found;
    }
    let folders = [
        ("LOCALAPPDATA", &["Microsoft", "WinGet", "Links"][..]),
        ("ProgramFiles", &["WinGet", "Links"][..]),
        ("APPDATA", &["npm"][..]),
    ]
    .into_iter()
    .filter_map(|(name, suffix)| {
        let mut base = PathBuf::from(probe.env().non_empty(name)?);
        if !base.is_absolute() {
            return None;
        }
        base.extend(suffix);
        Some(base)
    });
    let claude_home = if command == "claude" {
        crate::paths::user_home(probe.env())
            .ok()
            .map(|home| home.join(".local").join("bin"))
    } else {
        None
    };
    claude_home
        .into_iter()
        .chain(folders)
        .map(|directory| probe.resolve_in(command, &directory))
        .find(|found| !matches!(found, Resolution::Missing))
        .unwrap_or(Resolution::Missing)
}

/// How a sign-in status run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SignInRun {
    SignedIn,
    SignedOut,
    Launch(String),
    TimedOut,
}

/// Runs a sign-in status command. Only the exit code and the `loggedIn` flag are read; the output is dropped
/// here, so no status text reaches a caller, a log or a kept value (v0.4:src/oah/doctor.py:104-117).
pub(crate) fn run_sign_in(
    probe: &dyn Probe,
    program: &Resolved,
    args: &[&str],
    deadline: Duration,
) -> SignInRun {
    match probe.run(program, args, deadline) {
        Err(RunError::Launch(reason)) => SignInRun::Launch(reason),
        Err(RunError::TimedOut) => SignInRun::TimedOut,
        Ok(output) if signed_in(output.exit, &output.stdout) => SignInRun::SignedIn,
        Ok(_) => SignInRun::SignedOut,
    }
}
