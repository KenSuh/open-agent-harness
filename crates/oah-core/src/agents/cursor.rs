// Cursor 어댑터: 앱 번들(macOS·Windows)과 정체 확인된 CLI(cursor·cursor-agent)를 분리해 검증하고, 자격 증명 파일을 읽지 않고 cursor-agent status 의 명시적 응답만으로 로그인을 판정한다.
//! Cursor adapter: separates validated app-bundle checks (macOS `.app`, Windows `Cursor.exe`) from
//! verified `cursor` / `cursor-agent` CLI lookups (never consulting bare `agent`, N-7; never accepting
//! empty files, unrelated symlinks, or failed version checks), and parses `cursor-agent status` strictly
//! without opening credential files or letting env vars mask negative status.

use super::adapters::{AgentAdapter, profile};
use super::capability::Os;
use super::cli::DEADLINE;
use super::detection::{Detection, SignIn, Status};
use super::probe::{Probe, Resolution, Resolved};
use super::problem::AgentError;
use super::steps::{
    first_line, is_strict_semver_token, is_strict_version_token, resolve_agent_command, strip_ansi,
};
use super::system::{is_cursor_plist, plist_string_value};
use crate::config::AgentId;
use crate::dto::display_path;
use crate::paths::user_home;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The macOS application bundle of DESIGN-C2 §4.2.
const MACOS_BUNDLE: &str = "/Applications/Cursor.app";

pub(crate) struct Cursor;

/// Validated desktop app bundles ONLY (macOS `.app` and Windows `Cursor.exe`).
/// Linux has no app-bundle shortcut; all Linux executables go through CLI lookup + verification.
fn app_bundles(probe: &dyn Probe) -> Vec<PathBuf> {
    let env = probe.env();
    match probe.os() {
        Os::Macos => std::iter::once(PathBuf::from(MACOS_BUNDLE))
            .chain(
                user_home(env)
                    .ok()
                    .map(|home| home.join("Applications/Cursor.app")),
            )
            .collect(),
        Os::Windows => [
            ("LOCALAPPDATA", &["Programs", "cursor", "Cursor.exe"][..]),
            ("ProgramFiles", &["cursor", "Cursor.exe"][..]),
            ("ProgramFiles(x86)", &["cursor", "Cursor.exe"][..]),
        ]
        .into_iter()
        .filter_map(|(var, relative)| {
            env.var(var)
                .map(Path::new)
                .filter(|root| root.is_absolute())
                .map(|root| {
                    let mut found = root.to_path_buf();
                    found.extend(relative);
                    found
                })
        })
        .collect(),
        Os::Linux => Vec::new(),
    }
}

/// Validates a macOS `Cursor.app` bundle (if `Info.plist` is readable) and extracts its strict version.
/// Returns `None` if the plist explicitly belongs to a non-Cursor app; `Some(version)` otherwise.
fn validate_bundle(probe: &dyn Probe, bundle: &Path) -> Option<Option<String>> {
    if !probe.has_app_bundle(bundle) {
        return None;
    }
    if probe.os() != Os::Macos {
        return Some(None);
    }
    let Some(plist) = probe.read_file(&bundle.join("Contents/Info.plist")) else {
        // Synthetic bundle in unit tests with no Info.plist attached.
        return Some(None);
    };
    let has_identity_fields = plist.contains("CFBundleName") || plist.contains("CFBundleIdentifier");
    if has_identity_fields && !is_cursor_plist(&plist) {
        return None;
    }
    let version = plist_string_value(&plist, "CFBundleShortVersionString")
        .filter(|v| is_strict_version_token(v, 2))
        .map(str::to_owned);
    Some(version)
}

fn push_unique(list: &mut Vec<Resolved>, resolution: Resolution) {
    if let Resolution::Found(program) = resolution
        && !list.iter().any(|existing| existing.source == program.source)
    {
        list.push(program);
    }
}

fn cursor_cli_candidates(probe: &dyn Probe) -> Vec<Resolved> {
    let mut candidates = Vec::new();
    push_unique(&mut candidates, resolve_agent_command(probe, "cursor"));
    match probe.os() {
        Os::Linux => {
            for folder in ["/usr/bin", "/usr/share/cursor", "/opt/Cursor"] {
                push_unique(&mut candidates, probe.resolve_in("cursor", Path::new(folder)));
            }
            if let Ok(home) = user_home(probe.env()) {
                push_unique(
                    &mut candidates,
                    probe.resolve_in("cursor", &home.join(".local/bin")),
                );
            }
        }
        Os::Macos => {
            if let Ok(home) = user_home(probe.env()) {
                push_unique(
                    &mut candidates,
                    probe.resolve_in("cursor", &home.join(".local/bin")),
                );
            }
        }
        Os::Windows => {}
    }
    candidates
}

fn cursor_agent_candidates(probe: &dyn Probe) -> Vec<Resolved> {
    let mut candidates = Vec::new();
    push_unique(
        &mut candidates,
        resolve_agent_command(probe, "cursor-agent"),
    );
    if matches!(probe.os(), Os::Macos | Os::Linux)
        && let Ok(home) = user_home(probe.env())
    {
        push_unique(
            &mut candidates,
            probe.resolve_in("cursor-agent", &home.join(".local/bin")),
        );
    }
    candidates
}

fn parse_cursor_version(stdout: &str) -> Option<String> {
    let line = first_line(stdout)?;
    if is_strict_semver_token(&line) {
        return Some(line);
    }
    for prefix in ["cursor ", "Cursor ", "cursor-agent "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            let token = rest.split_ascii_whitespace().next()?;
            if is_strict_semver_token(token) && rest.trim() == token {
                return Some(line);
            }
        }
    }
    None
}

fn has_electron_version_shape(stdout: &str) -> bool {
    let lines: Vec<String> = strip_ansi(stdout)
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 3 {
        return false;
    }
    is_strict_semver_token(&lines[0])
        && lines[1].len() == 40
        && lines[1].bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(
            lines[2].as_str(),
            "arm64" | "x64" | "ia32" | "x86_64" | "aarch64"
        )
}

fn help_identifies_cursor_cli(stdout: &str) -> bool {
    let plain = strip_ansi(stdout);
    plain.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == "Cursor"
            || trimmed.starts_with("Cursor ")
            || trimmed.contains("Cursor IDE")
            || trimmed.contains("Cursor CLI")
            || trimmed.contains("Usage: cursor ")
    })
}

fn verify_cursor_cli(probe: &dyn Probe, program: &Resolved) -> Option<String> {
    let version_out = probe.run(program, &["--version"], DEADLINE).ok()?;
    if version_out.exit != Some(0) {
        return None;
    }
    let version = parse_cursor_version(&version_out.stdout)?;
    let identified_by_version = version.starts_with("Cursor ")
        || version.starts_with("cursor ")
        || has_electron_version_shape(&version_out.stdout);
    if identified_by_version {
        return Some(version);
    }
    let help = probe.run(program, &["--help"], DEADLINE).ok()?;
    if help.exit == Some(0) && help_identifies_cursor_cli(&help.stdout) {
        Some(version)
    } else {
        None
    }
}

fn verify_cursor_agent(probe: &dyn Probe, program: &Resolved) -> Option<String> {
    let help = probe.run(program, &["--help"], DEADLINE).ok()?;
    if help.exit != Some(0) || !strip_ansi(&help.stdout).contains("Cursor Agent") {
        return None;
    }
    let version_out = probe.run(program, &["--version"], DEADLINE).ok()?;
    if version_out.exit != Some(0) {
        return None;
    }
    parse_cursor_version(&version_out.stdout)
}

/// Resolves the first verified `cursor-agent` executable (never bare `agent`, N-7).
/// Reused by both `Cursor::sign_in` and Supervisor adapters.
pub(crate) fn resolve_verified_cursor_agent(probe: &dyn Probe) -> Option<Resolved> {
    cursor_agent_candidates(probe).into_iter().find(|program| {
        probe
            .run(program, &["--help"], DEADLINE)
            .ok()
            .is_some_and(|help| {
                help.exit == Some(0) && strip_ansi(&help.stdout).contains("Cursor Agent")
            })
    })
}

fn strip_leading_bullet(line: &str) -> &str {
    line.trim()
        .trim_start_matches(['✓', '✔', '✕', '✖', '✗', '•', '-', '*', ' '])
        .trim()
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = word.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(word) {
        let abs = start + pos;
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right = abs + needle.len();
        let right_ok = right == bytes.len() || !bytes[right].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn strip_status_prefix(lower: &str) -> &str {
    for prefix in ["status:", "auth:", "authentication:", "error:"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return rest.trim();
        }
    }
    lower
}

fn line_is_explicit_negative(raw_line: &str) -> bool {
    let normalized = strip_leading_bullet(raw_line).to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let body = strip_status_prefix(&normalized);
    if contains_word(body, "unauthenticated") {
        return true;
    }
    if matches!(
        normalized.as_str(),
        "authenticated: false" | "logged in: false" | "signed in: false"
    ) {
        return true;
    }
    [
        "not logged in",
        "not signed in",
        "not authenticated",
        "logged out",
        "signed out",
        "login required",
        "authentication required",
        "please log in",
        "please sign in",
        "run cursor-agent login",
    ]
    .iter()
    .any(|phrase| {
        body == *phrase
            || body.starts_with(&format!("{phrase} "))
            || body.starts_with(&format!("{phrase}."))
            || body.starts_with(&format!("{phrase}!"))
            || body.starts_with(&format!("{phrase}:"))
            || body.starts_with(&format!("{phrase},"))
    })
}

fn line_is_explicit_positive(raw_line: &str) -> bool {
    let normalized = strip_leading_bullet(raw_line).to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    if matches!(
        normalized.as_str(),
        "authenticated: true" | "logged in: true" | "signed in: true"
    ) {
        return true;
    }
    let body = strip_status_prefix(&normalized);
    ["logged in", "signed in", "authenticated"]
        .iter()
        .any(|phrase| {
            body == *phrase
                || body.starts_with(&format!("{phrase} as "))
                || body.starts_with(&format!("{phrase} ("))
                || body.starts_with(&format!("{phrase}."))
                || body.starts_with(&format!("{phrase}:"))
        })
}

fn parse_status_json(exit: Option<i32>, stdout: &str) -> Option<bool> {
    let trimmed = strip_ansi(stdout);
    let value: Value = serde_json::from_str(trimmed.trim()).ok()?;
    let map = value.as_object()?;
    for key in ["authenticated", "isAuthenticated", "loggedIn", "signedIn"] {
        if let Some(flag) = map.get(key).and_then(Value::as_bool) {
            return if !flag {
                Some(false)
            } else if exit == Some(0) {
                Some(true)
            } else {
                None
            };
        }
    }
    if let Some(status) = map.get("status").and_then(Value::as_str) {
        let lower = status.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "unauthenticated" | "not_authenticated" | "logged_out" | "signed_out" | "not_logged_in"
        ) {
            return Some(false);
        }
        if exit == Some(0)
            && matches!(lower.as_str(), "authenticated" | "logged_in" | "signed_in")
        {
            return Some(true);
        }
    }
    None
}

fn parse_status_output(exit: Option<i32>, stdout: &str, stderr: &str) -> Option<bool> {
    if let Some(answer) = parse_status_json(exit, stdout) {
        return Some(answer);
    }
    let plain_out = strip_ansi(stdout);
    let plain_err = strip_ansi(stderr);
    // Pass 1: explicit negative responses ALWAYS win across both streams regardless of exit code.
    if plain_out
        .lines()
        .chain(plain_err.lines())
        .any(line_is_explicit_negative)
    {
        return Some(false);
    }
    // Pass 2: explicit anchored positive status on stdout ONLY when exit code is 0.
    if exit == Some(0) && plain_out.lines().any(line_is_explicit_positive) {
        return Some(true);
    }
    None
}

impl AgentAdapter for Cursor {
    fn id(&self) -> AgentId {
        AgentId::Cursor
    }

    fn detect(&self, probe: &dyn Probe) -> Detection {
        let env = probe.env();
        // 1. Validated desktop app bundles (macOS / Windows only).
        for bundle in app_bundles(probe) {
            if let Some(version) = validate_bundle(probe, &bundle) {
                return Detection::found(
                    self.id(),
                    Status::Ok,
                    version,
                    display_path(env, &bundle),
                );
            }
        }
        // 2. Verified `cursor` CLI candidates (continue after mismatches/failures).
        for program in cursor_cli_candidates(probe) {
            if let Some(version) = verify_cursor_cli(probe, &program) {
                return Detection::found(
                    self.id(),
                    Status::Ok,
                    Some(version),
                    display_path(env, &program.source),
                );
            }
        }
        // 3. Verified `cursor-agent` CLI candidates (never bare `agent`, N-7).
        for program in cursor_agent_candidates(probe) {
            if let Some(version) = verify_cursor_agent(probe, &program) {
                return Detection::found(
                    self.id(),
                    Status::Ok,
                    Some(version),
                    display_path(env, &program.source),
                );
            }
        }
        Detection::missing(self.id())
    }

    fn sign_in(&self, probe: &dyn Probe, detection: &Detection) -> Result<SignIn, AgentError> {
        if detection.status != Status::Ok {
            return Ok(SignIn::Unknown);
        }
        if let Some(program) = resolve_verified_cursor_agent(probe)
            && let Ok(output) = probe.run(&program, &["status"], DEADLINE)
            && let Some(signed_in) = parse_status_output(output.exit, &output.stdout, &output.stderr)
        {
            return Ok(if signed_in {
                SignIn::SignedIn
            } else {
                SignIn::SignedOut {
                    login: profile(self.id()).login,
                }
            });
        }
        Ok(SignIn::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cursor_agent_status_text_without_false_positive_substrings() {
        assert_eq!(
            parse_status_output(Some(0), "Logged in as synthetic@example.test\n", ""),
            Some(true)
        );
        assert_eq!(
            parse_status_output(Some(0), "✓ Authenticated as synthetic@example.test\n", ""),
            Some(true)
        );
        assert_eq!(
            parse_status_output(Some(0), r#"{"authenticated":true}"#, ""),
            Some(true)
        );
        assert_eq!(
            parse_status_output(Some(0), "Unauthenticated\n", ""),
            Some(false)
        );
        assert_eq!(
            parse_status_output(Some(0), "Status: Unauthenticated\n", ""),
            Some(false)
        );
        assert_eq!(
            parse_status_output(Some(0), r#"{"authenticated":false}"#, ""),
            Some(false)
        );
        assert_eq!(
            parse_status_output(Some(1), "Not logged in. Run cursor-agent login.", ""),
            Some(false)
        );
        assert_eq!(
            parse_status_output(Some(0), "Docs mention authenticated endpoints\n", ""),
            None
        );
        assert_eq!(parse_status_output(Some(0), "", ""), None);
    }
}
