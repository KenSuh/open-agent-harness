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
    let has_identity_fields =
        plist.contains("CFBundleName") || plist.contains("CFBundleIdentifier");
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
        && !list
            .iter()
            .any(|existing| existing.source == program.source)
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
                push_unique(
                    &mut candidates,
                    probe.resolve_in("cursor", Path::new(folder)),
                );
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
        .trim_start_matches(['✓', '✔', '•', '-', '*', ' '])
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

fn strip_status_prefixes(lower: &str) -> (&str, bool, bool) {
    let mut rest = lower;
    let mut is_error = false;
    let mut is_auth_header = false;
    loop {
        if let Some(after) = rest.strip_prefix("error:") {
            is_error = true;
            rest = after.trim();
        } else if let Some(after) = rest.strip_prefix("status:") {
            rest = after.trim();
        } else if let Some(after) = rest
            .strip_prefix("auth:")
            .or_else(|| rest.strip_prefix("authentication:"))
        {
            is_auth_header = true;
            rest = after.trim();
        } else {
            break;
        }
    }
    (rest, is_error, is_auth_header)
}

fn unquote_trimmed(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].trim()
    } else {
        trimmed
    }
}

fn starts_with_token(text: &str, token: &str) -> bool {
    let Some(rest) = text.strip_prefix(token) else {
        return false;
    };
    match rest.chars().next() {
        None => true,
        Some(c) => c.is_ascii_whitespace() || matches!(c, '.' | '!' | ',' | ';' | ':' | '(' | ')'),
    }
}

fn contains_phrase(haystack: &str, phrase: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = phrase.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(phrase) {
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

fn is_uncertain_token(value: &str) -> bool {
    let v = unquote_trimmed(value).trim_end_matches(['.', '!', '?']);
    matches!(
        v,
        "" | "unknown"
            | "pending"
            | "checking"
            | "checking..."
            | "maybe"
            | "n/a"
            | "null"
            | "nil"
            | "anonymous"
            | "guest"
            | "nobody"
    )
}

fn is_email_token(token: &str) -> bool {
    let Some((local, domain)) = token.split_once('@') else {
        return false;
    };
    if domain.contains('@') || local.is_empty() || domain.is_empty() {
        return false;
    }
    let local_ok = local.bytes().any(|b| b.is_ascii_alphanumeric())
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'));
    let domain_ok = domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    local_ok && domain_ok
}

fn value_is_explicit_negative(raw_value: &str) -> bool {
    let v = unquote_trimmed(raw_value);
    if v.is_empty() {
        return false;
    }
    if contains_word(v, "unauthenticated") {
        return true;
    }
    if ["false", "no", "none", "0", "expired", "unauthenticated"]
        .iter()
        .any(|tok| starts_with_token(v, tok))
    {
        return true;
    }
    if [
        "not logged in",
        "not signed in",
        "not authenticated",
        "logged out",
        "signed out",
        "login required",
        "authentication required",
        "token expired",
        "session expired",
        "please log in",
        "please sign in",
        "run cursor-agent login",
    ]
    .iter()
    .any(|phrase| contains_phrase(v, phrase))
    {
        return true;
    }
    if let Some(open) = v.find('(')
        && let Some(close_rel) = v[open + 1..].find(')')
    {
        let inner = v[open + 1..open + 1 + close_rel].trim();
        if inner.len() < v.len() && value_is_explicit_negative(inner) {
            return true;
        }
    }
    false
}

fn is_affirmative_identity(raw: &str) -> bool {
    let v = unquote_trimmed(raw).trim_end_matches(['.', '!']).trim();
    if v.is_empty()
        || v.contains('?')
        || v.contains('(')
        || v.contains(')')
        || v.contains(char::is_whitespace)
        || value_is_explicit_negative(v)
        || is_uncertain_token(v)
    {
        return false;
    }
    v.bytes().any(|b| b.is_ascii_alphanumeric())
}

/// Parses the value part of an auth field (`Authenticated: <value>`, `Logged in: <value>`, etc.).
/// Explicit negatives always map to `Some(false)`, explicit affirmatives (`true`, `yes`,
/// `as <identity>`, or a non-negative email account) map to `Some(true)`, and everything else
/// maps to `None` (`SignIn::Unknown`).
fn parse_auth_field_value(raw_value: &str) -> Option<bool> {
    let v = unquote_trimmed(raw_value);
    if v.is_empty() {
        return None;
    }
    if value_is_explicit_negative(v) {
        return Some(false);
    }
    if v.contains('?') || is_uncertain_token(v) {
        return None;
    }
    if matches!(v, "true" | "true." | "true!" | "yes" | "yes." | "yes!") {
        return Some(true);
    }
    if let Some(identity) = v.strip_prefix("as ") {
        return is_affirmative_identity(identity).then_some(true);
    }
    let first = v.trim_end_matches(['.', '!']);
    if is_email_token(first) {
        return Some(true);
    }
    None
}

fn line_has_standalone_negative_phrase(body: &str) -> bool {
    if contains_word(body, "unauthenticated") {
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
        "token expired",
        "session expired",
        "please log in",
        "please sign in",
        "run cursor-agent login",
    ]
    .iter()
    .any(|phrase| starts_with_token(body, phrase))
}

/// Classifies a single `cursor-agent status` output line as explicit negative (`Some(false)`),
/// explicit positive (`Some(true)`), or ambiguous/unrelated (`None`).
fn classify_status_line(raw_line: &str) -> Option<bool> {
    let normalized = strip_leading_bullet(raw_line).to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let (body, is_error, is_auth_header) = strip_status_prefixes(&normalized);
    let verdict = if let Some((label, value)) = body.split_once(':')
        && matches!(label.trim(), "authenticated" | "logged in" | "signed in")
    {
        parse_auth_field_value(value)
    } else if line_has_standalone_negative_phrase(body) {
        Some(false)
    } else if is_auth_header {
        if let Some(parsed) = parse_auth_field_value(body) {
            Some(parsed)
        } else {
            classify_affirmative_phrase_line(body)
        }
    } else {
        classify_affirmative_phrase_line(body)
    };
    match verdict {
        Some(true) if is_error => None,
        other => other,
    }
}

fn classify_affirmative_phrase_line(body: &str) -> Option<bool> {
    for phrase in ["logged in", "signed in", "authenticated"] {
        if body == phrase || body == format!("{phrase}.") || body == format!("{phrase}!") {
            return Some(true);
        }
        if let Some(identity) = body.strip_prefix(&format!("{phrase} as ")) {
            if value_is_explicit_negative(identity) {
                return Some(false);
            }
            return is_affirmative_identity(identity).then_some(true);
        }
        if let Some(rest) = body.strip_prefix(&format!("{phrase} ("))
            && let Some(inner) = rest.strip_suffix(')')
        {
            let inner = inner.trim();
            if value_is_explicit_negative(inner) {
                return Some(false);
            }
            return None;
        }
    }
    None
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
            "unauthenticated"
                | "not_authenticated"
                | "logged_out"
                | "signed_out"
                | "not_logged_in"
                | "expired"
        ) {
            return Some(false);
        }
        if exit == Some(0) && matches!(lower.as_str(), "authenticated" | "logged_in" | "signed_in")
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
        .any(|line| classify_status_line(line) == Some(false))
    {
        return Some(false);
    }
    // Pass 2: explicit anchored positive status on stdout ONLY when exit code is 0.
    if exit == Some(0)
        && plain_out
            .lines()
            .any(|line| classify_status_line(line) == Some(true))
    {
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
            && let Some(signed_in) =
                parse_status_output(output.exit, &output.stdout, &output.stderr)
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

    #[test]
    fn cursor_status_field_parser_rejects_negative_and_ambiguous_values_after_affirmative_labels() {
        // Explicit negative table: label x negative-value x punctuation/prefix variants (L2-C6 guard)
        let labels = [
            "Authenticated",
            "Logged in",
            "Signed in",
            "Status: authenticated",
            "Status: logged in",
            "Status: signed in",
            "Auth: authenticated",
            "✓ Authenticated",
        ];
        let negative_values = [
            "false",
            "False.",
            "FALSE!",
            "false (token expired)",
            "false, expired",
            "no",
            "No",
            "no.",
            "none",
            "0",
            "expired",
            "token expired",
            "unauthenticated",
            "signed out",
            "logged out",
            "not logged in",
            "not signed in",
            "not authenticated",
            "'false'",
            "\"no\"",
        ];
        for label in labels {
            for val in negative_values {
                let line = format!("{label}: {val}\n");
                assert_eq!(
                    parse_status_output(Some(0), &line, ""),
                    Some(false),
                    "expected SignedOut for {line:?}"
                );
            }
        }

        // Parenthetical negative after affirmative phrase must never be SignedIn
        for case in [
            "Authenticated (false)\n",
            "Authenticated (token expired)\n",
            "Logged in (no)\n",
            "Authenticated: true (token expired)\n",
            "Error: Authenticated: true\n",
        ] {
            assert_ne!(
                parse_status_output(Some(0), case, ""),
                Some(true),
                "must never treat {case:?} as SignedIn"
            );
        }

        // Ambiguous values after colon must yield Unknown (None), never SignedIn
        for ambiguous in [
            "Authenticated: \n",
            "Authenticated: unknown\n",
            "Logged in: pending\n",
            "Signed in: checking...\n",
            "Status: logged in: maybe\n",
            "Authenticated: true?\n",
            "Logged in: yes?\n",
            "Logged in: see docs\n",
            "Logged in as unknown\n",
            "Logged in as none\n",
            "Authenticated (unknown)\n",
        ] {
            let parsed = parse_status_output(Some(0), ambiguous, "");
            assert_ne!(
                parsed,
                Some(true),
                "ambiguous status must never return SignedIn: {ambiguous:?}"
            );
            if ambiguous != "Logged in as none\n" {
                assert_eq!(
                    parsed, None,
                    "expected Unknown (None) for ambiguous status: {ambiguous:?}"
                );
            }
        }

        // Positive controls: explicit affirmative values & identities on exit 0
        for positive in [
            "Authenticated: true\n",
            "Authenticated: True.\n",
            "Authenticated: yes\n",
            "Logged in: true\n",
            "Signed in: yes\n",
            "Status: Authenticated: true\n",
            "Logged in: user@example.com\n",
            "Logged in: no-reply@example.com\n",
            "Logged in: as user@example.com\n",
            "Logged in as user@example.com\n",
            "✓ Authenticated as synthetic@example.test\n",
            "Status: Authenticated\n",
        ] {
            assert_eq!(
                parse_status_output(Some(0), positive, ""),
                Some(true),
                "expected SignedIn for positive control {positive:?}"
            );
            assert_eq!(
                parse_status_output(Some(1), positive, ""),
                None,
                "non-zero exit must never return SignedIn for {positive:?}"
            );
        }
    }

    #[test]
    fn closed_affirmative_grammar_rejects_failure_glyphs_and_qualifiers_l2_c6() {
        let non_positive = [
            "✗ Authenticated\n",
            "✕ Signed in\n",
            "✖ Logged in as user@example.com\n",
            "✗ Authenticated: true\n",
            "Authenticated: true (invalid token)\n",
            "Authenticated: yes (revoked)\n",
            "Authenticated (invalid)\n",
            "Logged in (failed)\n",
            "Logged in as user@example.com (session invalid)\n",
            "Logged in as user@example.com (not verified)\n",
            "Authenticated: true\nError: token expired\n",
        ];
        for case in non_positive {
            assert_ne!(
                parse_status_output(Some(0), case, ""),
                Some(true),
                "failure glyph or qualifier must never return SignedIn: {case:?}"
            );
        }

        let positive = [
            "Authenticated\n",
            "Signed in\n",
            "Logged in\n",
            "Authenticated: true\n",
            "Authenticated: yes\n",
            "Logged in as user@example.com\n",
            "✓ Authenticated\n",
        ];
        for case in positive {
            assert_eq!(
                parse_status_output(Some(0), case, ""),
                Some(true),
                "closed affirmative form must return SignedIn: {case:?}"
            );
        }
    }
}
