use super::super::{Bundled, MARKER, UPSTREAM, frontmatter, install::publication::bytes, stage};
use super::{DiffSummary, Settings};
use crate::fsx::scratch::ScratchDirectory;
use crate::fsx::skill_publish::SkillLeaf;
use crate::fsx::skill_publish::toolkit::{Entry, Payload, Root};
use crate::init::render::changed_lines;
use crate::paths::Env;
use crate::proc::resolve::{Resolution, Rule, resolve};
use crate::proc::tree::{TreeError, TreeRun, run_tree_quiet};
use crate::tasks::CancelToken;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

const PRIVATE_CONTENT: &str = "remove the private content upstream before retrying";
const KEY: &str = "looks like an API key or private key";
static PRIVACY: LazyLock<Vec<(&str, Regex, Boundary)>> = LazyLock::new(|| {
    use Boundary::*;
    [
        ("home-path", r"/(?:Users|home)/[\w.-]+", Word),
        (
            "home-path",
            r#"(?i)[a-z]:\\{1,2}Users\\{1,2}[^\\/\s"'<>]+"#,
            Alnum,
        ),
        (KEY, r"sk-[A-Za-z0-9_-]{20,}", Alnum),
        (KEY, r"gh[pousr]_[A-Za-z0-9]{36,}", Alnum),
        (KEY, r"github_pat_[A-Za-z0-9_]{22,}", Alnum),
        (KEY, r"xox[abprs]-[A-Za-z0-9-]{10,}", Alnum),
        (KEY, r"AKIA[0-9A-Z]{16}", Both),
        (KEY, r"-----BEGIN [A-Z ]*PRIVATE KEY-----", None),
        (
            "keychain",
            r"security\s+find-(?:generic|internet)-password",
            None,
        ),
    ]
    .into_iter()
    .map(|(rule, pattern, boundary)| (rule, Regex::new(pattern).unwrap(), boundary))
    .collect()
});
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:[A-Z][A-Z0-9_]*)?(?:KEY|TOKEN|SECRET|PASSWORD)\s*[:=]\s*('[^'\r\n]{12,}'|"[^"\r\n]{12,}"|[^'"\s]\S{11,})"#).unwrap()
});
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^['"]?(?:\$\{\{|\$\{[A-Za-z_][A-Za-z0-9_]*\}|\$[A-Za-z_][A-Za-z0-9_]*(?:['"\s]|$)|<)"#,
    )
    .unwrap()
});
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").unwrap());
static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+"[^"]*")?\s*\)"#).unwrap());
static SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").unwrap());

#[derive(Clone, Copy)]
enum Boundary {
    None,
    Word,
    Alnum,
    Both,
}

impl Boundary {
    fn accepts(self, line: &str, matched: regex::Match<'_>) -> bool {
        let left = line
            .as_bytes()
            .get(matched.start().wrapping_sub(1))
            .copied();
        let right = line.as_bytes().get(matched.end()).copied();
        match self {
            Self::None => true,
            Self::Word => !left.is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            Self::Alnum => !left.is_some_and(|byte| byte.is_ascii_alphanumeric()),
            Self::Both => {
                !left.is_some_and(|byte| byte.is_ascii_alphanumeric())
                    && !right.is_some_and(|byte| byte.is_ascii_alphanumeric())
            }
        }
    }
}

pub(super) struct Inspection {
    pub diff: DiffSummary,
    pub reasons: Vec<String>,
}

pub(super) fn privacy(
    env: &Env,
    staged: &Payload,
    scratch: &ScratchDirectory,
    workspace: &str,
) -> Vec<String> {
    let mut reasons = builtin_privacy(&files(staged));
    if let Some(reason) = gitleaks(env, staged, scratch, workspace) {
        reasons.push(reason);
    }
    reasons
}

pub(super) fn inspect(
    item: &Bundled,
    (before, before_receipt): (&Payload, &Value),
    after: &Payload,
    settings: &Settings,
    display: &Path,
    installed: bool,
    mut reasons: Vec<String>,
) -> Inspection {
    let old = files(before);
    let new = files(after);
    let receipt_file = if installed { MARKER } else { UPSTREAM };
    let after_receipt: Value =
        serde_json::from_slice(bytes(after, receipt_file).expect("staged receipt"))
            .expect("validated receipt");
    let license = after_receipt["license_file"]
        .as_str()
        .expect("license path");
    let Some(license_bytes) = bytes(after, license) else {
        reasons.push(format!(
            "the license file {license} is missing from the new copy"
        ));
        return Inspection {
            diff: diff_with_limit(&old, &new, receipt_file, &mut reasons),
            reasons,
        };
    };
    let actual_license = stage::identify_license(license_bytes);
    if before_receipt["spdx"].as_str() != actual_license {
        reasons.push(format!(
            "license changed from {} to {}",
            before_receipt["spdx"].as_str().unwrap_or_default(),
            actual_license.unwrap_or("an unrecognized license")
        ));
    } else if before_receipt["license_sha256"].as_str()
        != Some(stage::text_digest(license_bytes).as_str())
    {
        reasons.push("license text changed".into());
    }
    let executable = |record: &Value| {
        record["executables"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    };
    for name in executable(&after_receipt).difference(&executable(&before_receipt)) {
        reasons.push(format!("new executable file {name}"));
    }
    for (&name, &data) in &new {
        if binary(data) && old.get(name).copied() != Some(data) {
            reasons.push(format!("new or changed binary file {name}"));
        }
    }
    let old_size: i64 = old.values().map(|data| data.len() as i64).sum();
    let new_size: i64 = new.values().map(|data| data.len() as i64).sum();
    if new_size - old_size > settings.size_jump_min_bytes
        && new_size as f64 > old_size as f64 * settings.size_jump_ratio
    {
        reasons.push(format!("size grew from {old_size} to {new_size} bytes"));
    }
    if let Err(error) = stage::verify_copy(after, after, &[], &executable(&after_receipt)) {
        reasons.push(error.to_string());
    }
    if installed {
        check_skill(after, ".", display, &mut reasons);
    } else {
        for relative in &item.skills {
            check_skill(after, relative, display, &mut reasons);
        }
    }
    let diff = diff_with_limit(&old, &new, receipt_file, &mut reasons);
    Inspection { diff, reasons }
}

fn diff_with_limit(
    old: &BTreeMap<&str, &[u8]>,
    new: &BTreeMap<&str, &[u8]>,
    receipt_file: &str,
    reasons: &mut Vec<String>,
) -> DiffSummary {
    diff_summary(old, new, receipt_file).unwrap_or_else(|| {
        reasons.push("the line diff exceeds the native toolkit comparison limit".into());
        DiffSummary {
            files_changed: 0,
            added: 0,
            removed: 0,
        }
    })
}

fn files(payload: &Payload) -> BTreeMap<&str, &[u8]> {
    payload
        .iter()
        .filter_map(|(name, entry)| match entry {
            Entry::File { bytes, .. } if !name.split('/').any(|part| part == ".git") => {
                Some((name.as_str(), bytes.as_slice()))
            }
            _ => None,
        })
        .collect()
}

fn binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

fn text_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split_terminator([
        '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
    ])
}

fn diff_summary(
    old: &BTreeMap<&str, &[u8]>,
    new: &BTreeMap<&str, &[u8]>,
    receipt_file: &str,
) -> Option<DiffSummary> {
    let names: BTreeSet<_> = old
        .keys()
        .chain(new.keys())
        .filter(|&&name| name != receipt_file)
        .collect();
    let mut diff = DiffSummary {
        files_changed: 0,
        added: 0,
        removed: 0,
    };
    for name in names {
        let before = old.get(name).copied().unwrap_or_default();
        let after = new.get(name).copied().unwrap_or_default();
        if before == after {
            continue;
        }
        let (added, removed) = if binary(before) || binary(after) {
            let count = |data: &[u8]| {
                if binary(data) {
                    1
                } else {
                    text_lines(&String::from_utf8_lossy(data).replace("\r\n", "\n")).count()
                }
            };
            (count(after), count(before))
        } else {
            let before = String::from_utf8_lossy(before).replace("\r\n", "\n");
            let after = String::from_utf8_lossy(after).replace("\r\n", "\n");
            let left = text_lines(&before).collect::<Vec<_>>();
            let right = text_lines(&after).collect::<Vec<_>>();
            if left == right {
                continue;
            }
            if left.len().saturating_mul(right.len()) > 16_000_000 {
                return None;
            }
            changed_lines(&left, &right)
        };
        diff.files_changed += 1;
        diff.added += added;
        diff.removed += removed;
    }
    Some(diff)
}

fn builtin_privacy(files: &BTreeMap<&str, &[u8]>) -> Vec<String> {
    let mut problems = Vec::new();
    for (&name, &data) in files {
        if name == UPSTREAM {
            continue;
        }
        let text = match data {
            [0xff, 0xfe, rest @ ..] | [0xfe, 0xff, rest @ ..] => {
                let decode = if data[0] == 0xff {
                    u16::from_le_bytes
                } else {
                    u16::from_be_bytes
                };
                let mut chunks = rest.chunks_exact(2);
                let mut text = String::from_utf16_lossy(
                    &chunks
                        .by_ref()
                        .map(|pair| decode([pair[0], pair[1]]))
                        .collect::<Vec<_>>(),
                );
                if !chunks.remainder().is_empty() {
                    text.push('\u{fffd}');
                }
                text
            }
            _ if binary(data) => continue,
            _ => String::from_utf8_lossy(data).into_owned(),
        }
        .replace("\r\n", "\n");
        for (number, line) in text_lines(&text).enumerate() {
            let number = number + 1;
            for (rule, pattern, boundary) in &*PRIVACY {
                if *rule == "keychain"
                    && SECRET.captures_iter(line).any(|capture| {
                        Boundary::Word.accepts(line, capture.get(0).unwrap())
                            && !PLACEHOLDER.is_match(&capture[1])
                    })
                {
                    problems.push(format!("{name}:{number}: env-secret; {PRIVATE_CONTENT}"));
                }
                if pattern
                    .find_iter(line)
                    .any(|matched| boundary.accepts(line, matched))
                {
                    problems.push(format!("{name}:{number}: {rule}; {PRIVATE_CONTENT}"));
                }
            }
            for address in EMAIL
                .find_iter(line)
                .map(|found| found.as_str().to_ascii_lowercase())
            {
                let domain = address.rsplit_once('@').unwrap().1;
                let allowed = matches!(
                    address.as_str(),
                    "noreply@github.com" | "noreply@anthropic.com" | "git@github.com"
                ) || [
                    "users.noreply.github.com",
                    "example.com",
                    "example.org",
                    "example.net",
                ]
                .iter()
                .any(|allowed| {
                    domain == *allowed
                        || domain
                            .strip_suffix(allowed)
                            .is_some_and(|prefix| prefix.ends_with('.'))
                }) || [".example", ".test", ".invalid", ".localhost"]
                    .iter()
                    .any(|suffix| domain.ends_with(suffix));
                if !allowed {
                    problems.push(format!("{name}:{number}: email; remove the private address upstream before retrying"));
                }
            }
        }
    }
    problems
}

fn gitleaks(
    env: &Env,
    payload: &Payload,
    scratch: &ScratchDirectory,
    workspace: &str,
) -> Option<String> {
    let tool = match resolve(env, "gitleaks", Rule::host()) {
        Resolution::Missing => return None,
        Resolution::UnsupportedShim { .. } => {
            return Some("gitleaks cannot run through an unsupported batch shim".into());
        }
        Resolution::Found(tool) => tool,
    };
    let work = scratch.environment_path().join(workspace);
    let staged = SkillLeaf::new("staged").expect("constant scan directory name");
    let source = work.join("staged");
    let report = work.join("gitleaks.json");
    if let Err(error) = Root::stage_in_scratch(scratch, workspace, &staged, payload) {
        return Some(format!("could not prepare the gitleaks scan: {error}"));
    }
    let args = tool.argv[1..]
        .iter()
        .map(|arg| arg.as_os_str())
        .chain([
            OsStr::new("detect"),
            OsStr::new("--no-git"),
            OsStr::new("--source"),
            source.as_os_str(),
            OsStr::new("--redact"),
            OsStr::new("--no-banner"),
            OsStr::new("--exit-code"),
            OsStr::new("1"),
            OsStr::new("--report-format"),
            OsStr::new("json"),
            OsStr::new("--report-path"),
            report.as_os_str(),
        ])
        .collect::<Vec<_>>();
    let vars = env
        .vars()
        .filter(|(name, _)| {
            [
                "PATH",
                "SYSTEMROOT",
                "WINDIR",
                "SYSTEMDRIVE",
                "PATHEXT",
                "TEMP",
                "TMP",
            ]
            .iter()
            .any(|allow| name.eq_ignore_ascii_case(allow))
        })
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect::<Vec<_>>();
    let result = run_tree_quiet(
        &TreeRun {
            program: Path::new(&tool.argv[0]),
            args: &args,
            env: &vars,
            cwd: &work,
            deadline: Duration::from_secs(300),
            stdout_limit: 4096,
            stderr_limit: 4096,
            grace: Duration::from_millis(100),
        },
        &CancelToken::default(),
    );
    match result {
        Ok(output) => match output.status.code() {
            Some(0) => None,
            Some(1) => Some(
                "gitleaks found possible secrets (run gitleaks detect --no-git on the staged copy)"
                    .into(),
            ),
            Some(code) => Some(format!("gitleaks failed (exit {code})")),
            None => Some("gitleaks terminated before completing the scan".into()),
        },
        Err(TreeError::Timeout) => Some("gitleaks did not finish in time".into()),
        Err(_) => Some("gitleaks could not complete the scan".into()),
    }
}

fn check_skill(payload: &Payload, relative: &str, display: &Path, problems: &mut Vec<String>) {
    let folder = if relative == "." { "" } else { relative };
    let relative_file = if folder.is_empty() {
        "SKILL.md".into()
    } else {
        format!("{folder}/SKILL.md")
    };
    let path = display.join(&relative_file).display().to_string();
    let Some(text) = bytes(payload, &relative_file).and_then(|data| std::str::from_utf8(data).ok())
    else {
        problems.push(format!("{path}: cannot be read as UTF-8"));
        return;
    };
    if let Err(error) = frontmatter::metadata(text, &path) {
        problems.push(error);
        return;
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut fenced = false;
    let body = text
        .lines()
        .skip(1)
        .skip_while(|line| line.trim() != "---")
        .skip(1);
    for line in body {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        for found in LINK.captures_iter(&without_code(line)) {
            let target = &found[1];
            if target.starts_with(['#', '/']) || SCHEME.is_match(target) {
                continue;
            }
            let file = target.split(['#', '?']).next().unwrap_or_default();
            if file.is_empty() {
                continue;
            }
            let mut resolved = folder
                .split('/')
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>();
            let inside = file.split('/').all(|part| match part {
                "" | "." => true,
                ".." => resolved.pop().is_some(),
                part => {
                    resolved.push(part);
                    true
                }
            });
            if !inside {
                problems.push(format!("{path}: link {target} points outside the skill"));
            } else if !resolved.is_empty() && !payload.contains_key(&resolved.join("/")) {
                problems.push(format!("{path}: link {target} points at a missing file"));
            }
        }
    }
}

fn without_code(mut line: &str) -> String {
    let mut result = String::new();
    while let Some(start) = line.find('`') {
        let width = line.as_bytes()[start..]
            .iter()
            .take_while(|&&byte| byte == b'`')
            .count();
        let rest = &line[start + width..];
        match rest.find(&line[start..start + width]) {
            Some(end) => {
                result.push_str(&line[..start]);
                line = &rest[end + width..];
            }
            None => {
                result.push_str(&line[..start + width]);
                line = rest;
            }
        }
    }
    result.push_str(line);
    result
}
