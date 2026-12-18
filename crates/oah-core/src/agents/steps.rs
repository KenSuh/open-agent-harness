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

/// Verified sign-in status classification from an agent status command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignInEvidence {
    SignedIn,
    SignedOut,
    Unknown,
}

const AUTH_JSON_BOOL_KEYS: &[&str] = &[
    "loggedIn",
    "logged_in",
    "authenticated",
    "isAuthenticated",
    "is_authenticated",
    "signedIn",
    "signed_in",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JsonAuthClassification {
    Affirmative,
    Negative,
    ConflictingOrInvalid,
    NoFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelEvidence {
    Empty,
    SignedIn,
    SignedOut,
    Unknown,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineStatus {
    Affirmative,
    Negative,
    Unknown,
    Neutral,
}

/// Evaluate ALL recognized boolean auth flags in a status JSON object.
///
/// Any non-boolean recognized flag or conflicting `true` + `false` pair returns
/// `ConflictingOrInvalid` (never `Affirmative`).
pub(crate) fn classify_json_auth_object(
    map: &serde_json::Map<String, Value>,
) -> JsonAuthClassification {
    let mut saw_true = false;
    let mut saw_false = false;
    let mut saw_invalid = false;
    for key in AUTH_JSON_BOOL_KEYS {
        if let Some(flag) = map.get(*key) {
            match flag {
                Value::Bool(true) => saw_true = true,
                Value::Bool(false) => saw_false = true,
                _ => saw_invalid = true,
            }
        }
    }
    for key in ["status", "state"] {
        if let Some(Value::String(text)) = map.get(key)
            && matches!(
                classify_text_evidence(text),
                ChannelEvidence::SignedOut | ChannelEvidence::Conflict
            )
        {
            saw_false = true;
        }
    }
    if let Some(err) = map.get("error") {
        let has_error = match err {
            Value::Null | Value::Bool(false) => false,
            Value::String(text) => !text.trim().is_empty(),
            _ => true,
        };
        if has_error {
            saw_false = true;
        }
    }
    if saw_invalid || (saw_true && saw_false) {
        JsonAuthClassification::ConflictingOrInvalid
    } else if saw_false {
        JsonAuthClassification::Negative
    } else if saw_true {
        JsonAuthClassification::Affirmative
    } else {
        JsonAuthClassification::NoFlags
    }
}

fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn classify_status_line(line: &str) -> LineStatus {
    let plain = strip_ansi(line).to_ascii_lowercase();
    let collapsed: String = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return LineStatus::Neutral;
    }

    const EXPLICIT_NEGATIVES: &[&str] = &[
        "not logged in",
        "not signed in",
        "not authenticated",
        "not authorized",
        "logged out",
        "signed out",
        "unauthenticated",
        "unauthorized",
        "no account",
        "login required",
        "please log in",
        "please sign in",
        "expired session",
        "session expired",
        "session has expired",
        "token expired",
        "authentication failed",
        "auth failed",
        "login failed",
    ];
    if EXPLICIT_NEGATIVES
        .iter()
        .any(|phrase| collapsed.contains(phrase))
    {
        return LineStatus::Negative;
    }

    const NEGATION_WORDS: &[&str] = &[
        "not", "no", "never", "none", "neither", "nor", "without", "cannot", "can't", "cant",
        "isn't", "isnt", "aren't", "arent", "wasn't", "wasnt", "weren't", "werent", "don't",
        "dont", "doesn't", "doesnt", "didn't", "didnt", "haven't", "havent", "hasn't", "hasnt",
        "won't", "wont", "failed", "unable", "refused", "denied", "expired",
    ];
    const UNCERTAIN_WORDS: &[&str] = &[
        "unknown",
        "uncertain",
        "pending",
        "whether",
        "if",
        "check",
        "checking",
        "error",
        "warning",
    ];
    const NEGATIVE_VALUES: &[&str] = &[
        "false", "no", "0", "off", "none", "null", "disabled", "inactive", "expired", "invalid",
        "denied", "failed",
    ];
    const AFFIRMATIVE_VALUES: &[&str] = &["true", "yes", "1", "ok", "active", "valid"];

    let bytes = collapsed.as_bytes();
    let mut saw_pos = false;
    let mut saw_neg = false;
    let mut saw_unk = false;

    for phrase in ["logged in", "signed in", "authenticated"] {
        let mut search_from = 0;
        while let Some(rel) = collapsed[search_from..].find(phrase) {
            let start = search_from + rel;
            let end = start + phrase.len();
            search_from = end;

            let left_ok = start == 0 || !is_word_char(bytes[start - 1]);
            let right_ok = end == bytes.len() || !is_word_char(bytes[end]);
            if !left_ok || !right_ok {
                continue;
            }

            let prefix = &collapsed[..start];
            let prefix_words: Vec<&str> = prefix
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
                .filter(|w| !w.is_empty())
                .collect();
            if prefix_words.iter().any(|w| NEGATION_WORDS.contains(w)) {
                saw_neg = true;
                continue;
            }
            if prefix.contains('?') || prefix_words.iter().any(|w| UNCERTAIN_WORDS.contains(w)) {
                saw_unk = true;
                continue;
            }

            let suffix = collapsed[end..].trim_start();
            if let Some(rest) = suffix
                .strip_prefix(':')
                .or_else(|| suffix.strip_prefix('='))
            {
                let first_val = rest
                    .trim_start()
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                    .find(|w| !w.is_empty())
                    .unwrap_or("");
                if AFFIRMATIVE_VALUES.contains(&first_val) {
                    saw_pos = true;
                } else if NEGATIVE_VALUES.contains(&first_val) {
                    saw_neg = true;
                } else {
                    saw_unk = true;
                }
            } else if suffix.is_empty() {
                saw_pos = true;
            } else {
                let first_token = suffix
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                    .find(|w| !w.is_empty())
                    .unwrap_or("");
                if NEGATIVE_VALUES.contains(&first_token) {
                    saw_neg = true;
                } else if matches!(first_token, "unknown" | "pending" | "maybe") {
                    saw_unk = true;
                } else {
                    saw_pos = true;
                }
            }
        }
    }

    if saw_neg {
        LineStatus::Negative
    } else if saw_unk {
        LineStatus::Unknown
    } else if saw_pos {
        LineStatus::Affirmative
    } else {
        LineStatus::Neutral
    }
}

fn classify_text_evidence(text: &str) -> ChannelEvidence {
    let plain = strip_ansi(text);
    if plain.trim().is_empty() {
        return ChannelEvidence::Empty;
    }
    let mut saw_pos = false;
    let mut saw_neg = false;
    let mut saw_unk = false;
    for line in plain.split(is_line_break) {
        match classify_status_line(line) {
            LineStatus::Affirmative => saw_pos = true,
            LineStatus::Negative => saw_neg = true,
            LineStatus::Unknown => saw_unk = true,
            LineStatus::Neutral => {}
        }
    }
    if saw_neg && saw_pos {
        ChannelEvidence::Conflict
    } else if saw_neg {
        ChannelEvidence::SignedOut
    } else if saw_pos && !saw_unk {
        ChannelEvidence::SignedIn
    } else {
        ChannelEvidence::Unknown
    }
}

fn classify_channel(text: &str) -> ChannelEvidence {
    let plain = strip_ansi(text);
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return ChannelEvidence::Empty;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return match value {
            Value::Object(map) => match classify_json_auth_object(&map) {
                JsonAuthClassification::Affirmative => ChannelEvidence::SignedIn,
                JsonAuthClassification::Negative => ChannelEvidence::SignedOut,
                JsonAuthClassification::ConflictingOrInvalid => ChannelEvidence::Conflict,
                JsonAuthClassification::NoFlags => ChannelEvidence::Unknown,
            },
            Value::Bool(false) => ChannelEvidence::SignedOut,
            Value::String(s) => classify_text_evidence(&s),
            _ => ChannelEvidence::Unknown,
        };
    }
    classify_text_evidence(trimmed)
}

/// Strictly verify affirmative sign-in evidence across stdout and stderr (fail-closed).
///
/// Requires exit code 0, rejects any negative/conflicting JSON flags or phrases, rejects empty
/// objects `{}` and unrecognized text (`Status unknown`), and checks stderr when stdout is empty
/// (e.g., Codex `Logged in using ChatGPT` written on stderr).
pub(crate) fn verify_affirmative_sign_in(
    exit: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> SignInEvidence {
    if exit != Some(0) {
        return SignInEvidence::SignedOut;
    }
    let out = classify_channel(stdout);
    let err = classify_channel(stderr);
    if out == ChannelEvidence::Conflict || err == ChannelEvidence::Conflict {
        return SignInEvidence::Unknown;
    }
    if out == ChannelEvidence::SignedOut || err == ChannelEvidence::SignedOut {
        if out == ChannelEvidence::SignedIn || err == ChannelEvidence::SignedIn {
            return SignInEvidence::Unknown;
        }
        return SignInEvidence::SignedOut;
    }
    if out == ChannelEvidence::SignedIn {
        return SignInEvidence::SignedIn;
    }
    if out == ChannelEvidence::Empty && err == ChannelEvidence::SignedIn {
        return SignInEvidence::SignedIn;
    }
    SignInEvidence::Unknown
}

/// Whether status output text explicitly reports a signed-out / unauthenticated state.
pub(crate) fn is_negative_sign_in_text(text: &str) -> bool {
    matches!(
        classify_channel(text),
        ChannelEvidence::SignedOut | ChannelEvidence::Conflict
    )
}

/// Whether plain-text status output contains consistent affirmative sign-in evidence.
#[allow(dead_code)]
pub(crate) fn is_affirmative_sign_in_text(text: &str) -> bool {
    classify_channel(text) == ChannelEvidence::SignedIn
}

/// Legacy v0.4.0 doctor sign-in predicate (`oah.setup.guide.signed_in`, pinned by
/// `conformance/v0.4.0/doctor/signed-in`): exit code 0, rejecting any negative/non-boolean/
/// conflicting auth JSON flags or negative sign-in phrases (`Authenticated: false`,
/// `Not currently logged in`, `Not logged in`, etc.).
///
/// Router discovery and fail-closed adapters MUST use [`verify_affirmative_sign_in`] instead,
/// which requires explicit consistent affirmative evidence and rejects `{}` / unknown text.
pub fn signed_in(exit: Option<i32>, stdout: &str) -> bool {
    if exit != Some(0) {
        return false;
    }
    match serde_json::from_str::<Value>(stdout) {
        Ok(Value::Object(map)) => match classify_json_auth_object(&map) {
            JsonAuthClassification::Affirmative | JsonAuthClassification::NoFlags => true,
            JsonAuthClassification::Negative | JsonAuthClassification::ConflictingOrInvalid => {
                false
            }
        },
        _ => !is_negative_sign_in_text(stdout),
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
    if !parts.iter().all(|part| {
        !part.is_empty() && part.len() <= 10 && part.bytes().all(|b| b.is_ascii_digit())
    }) {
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
            "claude"
                | "codex"
                | "gemini"
                | "copilot"
                | "opencode"
                | "agy"
                | "grok"
                | "cursor"
                | "cursor-agent"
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
        Ok(output)
            if signed_in(output.exit, &output.stdout)
                && !is_negative_sign_in_text(&output.stderr) =>
        {
            SignInRun::SignedIn
        }
        Ok(_) => SignInRun::SignedOut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_affirmative_sign_in_rejects_expired_and_error_json() {
        for sample in [
            "Logged in, but session has expired",
            "Logged in (token expired)",
            r#"{"loggedIn":true,"error":"token expired"}"#,
        ] {
            let outcome = verify_affirmative_sign_in(Some(0), sample, "");
            assert!(
                !matches!(outcome, SignInEvidence::SignedIn),
                "expected {sample:?} to be rejected, got {outcome:?}"
            );
        }
        assert_eq!(
            verify_affirmative_sign_in(Some(0), "Logged in using ChatGPT", ""),
            SignInEvidence::SignedIn
        );
    }
}
