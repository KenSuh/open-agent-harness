pub(crate) mod breaker;
#[cfg(test)]
mod tests;

use crate::app::Ctx;
use crate::config::{SourceConfig, SourceTable, SourceValue, Value};
use crate::dto::{JevApprovalScope, rfc3339_utc};
use crate::fsx;
use crate::net::{Client, Token, jev_difficulty};
use crate::paths::{PathsErrorKind, ProjectKind, locate_project};
use crate::project_tools::jev_project::{RerankAdmission, admit_rerank, rerank_settings};
use crate::worker_tier::{Axes, Recommendation, Tier, floor_tier, recommend};
use regex::Regex;
use serde::Serialize;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

const REQUEST_LIMIT: u64 = 1024 * 1024;
const NOTICE: &str = "OAH_RERANK_SCOPE_WIDENED: Jev now receives this task's Intent text and Scope paths (up to 16,000 characters) to judge its difficulty; set enabled = false under [rerank] to stop it.";
const NOTICE_MARKER: &str = "OAH_RERANK_SCOPE_WIDENED shown\n";

pub struct Request<'a, 'scope> {
    pub kind: &'a str,
    pub task: &'a str,
    pub file: &'a Path,
    pub scope: &'scope [&'a str],
    pub intensity: Option<&'a str>,
    pub reasoning: Option<&'a str>,
    pub risk: Option<&'a str>,
}

pub struct Judged<'a> {
    pub axes: Axes<'a>,
    pub rule: Recommendation,
    pub tier: Tier,
    pub used: bool,
    pub jev: Jev,
    pub reasons: Vec<String>,
    pub warning: Option<String>,
}

#[derive(Serialize)]
pub struct Jev {
    pub status: String,
    pub tier: Option<Tier>,
    pub confidence: Option<f64>,
    pub truncated: bool,
}

impl Jev {
    fn unused(reason: &str, truncated: bool) -> Self {
        Self {
            status: format!("unused({reason})"),
            tier: None,
            confidence: None,
            truncated,
        }
    }
}

pub fn judge<'a>(
    ctx: &Ctx<'_>,
    request: Request<'a, '_>,
    notice: impl FnOnce(&str),
) -> Result<Judged<'a>, String> {
    judge_with(ctx, request, notice, |admission| admission.key(ctx))
}

fn judge_with<'a>(
    ctx: &Ctx<'_>,
    request: Request<'a, '_>,
    notice: impl FnOnce(&str),
    key: impl FnOnce(&RerankAdmission) -> Result<Token, &'static str>,
) -> Result<Judged<'a>, String> {
    let check_cancel = || {
        ctx.cancel
            .check()
            .map_err(|error| crate::Error::from(error).to_string())
    };
    check_cancel()?;
    let file = ctx.env.cwd().join(request.file);
    let text = read_request(request.file, &file)?;
    let not_repo = || {
        format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            ctx.env.cwd().display()
        )
    };
    let project = locate_project(ctx.env, ctx.env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => "OAH_GIT_MISSING: git was not found on PATH".into(),
        PathsErrorKind::GitProbeFailed | PathsErrorKind::HomeUnavailable => not_repo(),
        _ => error.to_string(),
    })?;
    let ProjectKind::Git { .. } = project.kind else {
        return Err(not_repo());
    };
    let state = project
        .state_dir
        .parent()
        .expect("Git project state includes v1");
    let state = crate::paths::canonical_folder(state).unwrap_or_else(|_| state.to_path_buf());
    let state = state.as_path();
    let path = judgement_path(state, request.task, request.kind)?;
    let scope = crate::scope::normalize(request.scope, &project.root)?;
    let axes = request_axes(
        request.kind,
        &scope,
        request.intensity,
        request.reasoning,
        request.risk,
    );
    let rule = recommend(axes).map_err(|error| error.to_string())?;
    let config = SourceConfig::load(&project.root).map_err(config_error)?;
    let settings = rerank_settings(&config).map_err(config_error)?;
    let threshold = number(&settings, "difficulty_min_confidence");
    if !(0.0..=1.0).contains(&threshold) {
        return Err(config_error(format!(
            "OAH_CONFIG_INVALID: .oah/config.toml: rerank.difficulty_min_confidence = {threshold} must be a number from 0 to 1, such as 0.6; change it, or remove it to use the default 0.6"
        )));
    }
    let probe = DifficultyProbe {
        root: &project.root,
        state,
        config: &config,
        settings: &settings,
        breaker: breaker::Breaker::new(state, &settings).map_err(config_error)?,
        work: Work::new(&text, &scope),
        threshold,
    };
    let (mut jev, warning) = probe.run(ctx, axes, notice, key)?;
    let (tier, used, reasons) = if let Some(advised) = jev.tier {
        if let Some(confidence) = jev.confidence.filter(|confidence| *confidence >= threshold) {
            let floor = floor_tier(request.kind);
            let mut reasons = vec![format!(
                "jev {} at confidence {}",
                advised.as_str(),
                confidence_text(confidence)
            )];
            if advised < floor {
                reasons.push(format!(
                    "floor {}: jev asked {}",
                    floor.as_str(),
                    advised.as_str()
                ));
            }
            (advised.max(floor), true, reasons)
        } else {
            jev.status = format!(
                "below-threshold {}",
                jev.confidence
                    .map_or_else(|| "none".into(), confidence_text)
            );
            fallback(request.kind, rule.tier, &jev.status)
        }
    } else {
        fallback(request.kind, rule.tier, &jev.status)
    };
    let record = json!({
        "kind": request.kind, "rule_tier": rule.tier, "jev_tier": jev.tier,
        "jev_confidence": jev.confidence, "jev_status": jev.status, "tier": tier,
        "at": rfc3339_utc(SystemTime::now()), "oah_version": crate::VERSION
    });
    check_cancel()?;
    fs::create_dir_all(path.parent().expect("judgement has a parent"))
        .map_err(|error| storage(&path, error))?;
    let path = judgement_path(state, request.task, request.kind)?;
    fsx::write_private_atomic(&path, format!("{record:#}\n").as_bytes())
        .map_err(|error| storage(&path, error))?;
    Ok(Judged {
        axes,
        rule,
        tier,
        used,
        jev,
        reasons,
        warning,
    })
}

pub(crate) struct DifficultyProbe<'a> {
    root: &'a Path,
    state: &'a Path,
    config: &'a SourceConfig,
    settings: &'a SourceTable,
    breaker: breaker::Breaker<'a>,
    work: Work,
    threshold: f64,
}

impl<'a> DifficultyProbe<'a> {
    pub(crate) fn for_scope(
        root: &'a Path,
        state: &'a Path,
        config: &'a SourceConfig,
        settings: &'a SourceTable,
        breaker: breaker::Breaker<'a>,
        scope: &[&str],
    ) -> Self {
        let scope = scope
            .iter()
            .copied()
            .filter(|path| !path.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let secret = flagged(&scope).then_some("the Scope paths");
        let text = if scope.is_empty() {
            scope
        } else {
            format!("### Scope\n{scope}")
        };
        let threshold = number(settings, "difficulty_min_confidence");
        Self {
            root,
            state,
            config,
            settings,
            breaker,
            work: Work::bounded(text, secret),
            threshold: if (0.0..=1.0).contains(&threshold) {
                threshold
            } else {
                0.0
            },
        }
    }

    pub(crate) fn advisory(
        &self,
        ctx: &Ctx<'_>,
        axes: Axes<'_>,
        notice: impl FnOnce(&str),
    ) -> Result<String, String> {
        let (jev, _) = self.run(ctx, axes, notice, |admission| admission.key(ctx))?;
        Ok(match jev.tier {
            Some(tier) => format!("{} tier={}", jev.status, tier.as_str()),
            None if jev.status == "unused(not-enabled)" => "unused(not-configured)".into(),
            None => jev.status,
        })
    }

    fn run(
        &self,
        ctx: &Ctx<'_>,
        axes: Axes<'_>,
        notice: impl FnOnce(&str),
        key: impl FnOnce(&RerankAdmission) -> Result<Token, &'static str>,
    ) -> Result<(Jev, Option<String>), String> {
        let Self {
            root,
            state,
            config,
            settings,
            breaker,
            work,
            threshold,
        } = self;
        let check_cancel = || {
            ctx.cancel
                .check()
                .map_err(|error| crate::Error::from(error).to_string())
        };
        let mut warning = None;
        let jev = 'advice: {
            check_cancel()?;
            let admission =
                match admit_rerank(ctx, root, config, settings, JevApprovalScope::Difficulty) {
                    Ok(admission) => admission,
                    Err(reason) => break 'advice Jev::unused(reason, work.truncated),
                };
            if let Some(reason) = breaker.refusal() {
                break 'advice Jev::unused(reason, work.truncated);
            }
            if work.text.is_empty() {
                break 'advice Jev::unused("no-text", false);
            }
            if let Some(part) = work.secret {
                warning = Some(format!(
                    "OAH_RERANK_SECRET: Jev was not asked how hard this task is: a privacy rule flagged {part} as holding a key or a private path, so nothing was sent and the rule tier runs. Remove that text from the request file, or keep the rule tier"
                ));
                break 'advice Jev::unused("secret", work.truncated);
            }
            check_cancel()?;
            let key = key(&admission);
            check_cancel()?;
            let key = match key {
                Ok(key) => key,
                Err(reason) => break 'advice Jev::unused(reason, work.truncated),
            };
            if let Err(reason) = breaker.reserve() {
                break 'advice Jev::unused(reason, work.truncated);
            }
            let marker = state.join("rerank-scope-notice");
            let shown = bounded_state(&marker, 256)
                .is_some_and(|bytes| bytes.starts_with(b"OAH_RERANK_SCOPE_WIDENED"));
            if !shown {
                notice(NOTICE);
            }
            let seconds = number(settings, "timeout_seconds");
            let deadline = if seconds > 0.0 && seconds <= 10.0 {
                Duration::from_secs_f64(seconds).max(Duration::from_nanos(1))
            } else {
                Duration::from_secs(10)
            };
            let transport = ctx.session.transport();
            check_cancel()?;
            let reply = jev_difficulty::advise(
                Client::new(transport.as_ref()),
                &key,
                &admission.model,
                axes,
                &work.text,
                deadline,
            );
            drop(key);
            check_cancel()?;
            if !shown {
                let _ = fs::create_dir_all(state).and_then(|()| {
                    fsx::write_private_atomic(&marker, NOTICE_MARKER.as_bytes())
                        .map_err(std::io::Error::other)
                });
            }
            match reply {
                Ok(answer) => {
                    if answer
                        .confidence
                        .is_some_and(|confidence| confidence >= *threshold)
                    {
                        breaker.record(Ok(()));
                    }
                    Jev {
                        status: "used".into(),
                        tier: Some(answer.tier),
                        confidence: answer.confidence,
                        truncated: work.truncated,
                    }
                }
                Err(failure) => {
                    breaker.record(Err(&failure));
                    Jev::unused(&format!("error:{failure}"), work.truncated)
                }
            }
        };
        Ok((jev, warning))
    }
}

fn request_axes<'a>(
    kind: &'a str,
    scope: &[String],
    intensity: Option<&'a str>,
    reasoning: Option<&'a str>,
    risk: Option<&'a str>,
) -> Axes<'a> {
    let risky = scope.iter().any(|path| {
        let path = path.replace('\\', "/").to_ascii_lowercase();
        path == ".github/workflows"
            || path.starts_with(".github/workflows/")
            || path.split('/').any(|part| part == "migrations")
            || path.ends_with(".sql")
            || path
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|part| {
                    matches!(
                        part,
                        "auth"
                            | "oauth"
                            | "authn"
                            | "authz"
                            | "security"
                            | "billing"
                            | "payment"
                            | "payments"
                    )
                })
    });
    let whole_repo = scope.iter().any(|path| path == "repo");
    let docs = !scope.is_empty()
        && scope.iter().all(|path| {
            let path = path.to_ascii_lowercase();
            [".md", ".markdown", ".txt", ".rst", ".adoc"]
                .iter()
                .any(|suffix| path.ends_with(suffix))
        });
    Axes {
        kind,
        intensity: intensity.unwrap_or(if whole_repo || scope.len() >= 13 {
            "high"
        } else if scope.len() >= 4 {
            "medium"
        } else {
            "low"
        }),
        reasoning: reasoning.unwrap_or(if risky {
            "high"
        } else if docs {
            "low"
        } else {
            "medium"
        }),
        risk: risk.unwrap_or(if risky { "high" } else { "normal" }),
    }
}

fn fallback(kind: &str, rule: Tier, status: &str) -> (Tier, bool, Vec<String>) {
    if kind == "design" {
        (Tier::Max, false, vec![format!("design unjudged: {status}")])
    } else {
        (rule, false, vec![format!("rule tier: jev {status}")])
    }
}

fn confidence_text(confidence: f64) -> String {
    if confidence == 0.0 {
        return confidence.to_string();
    }
    let scientific = format!("{confidence:.2e}");
    let (significand, exponent) = scientific.split_once('e').expect("scientific format");
    let exponent: i32 = exponent.parse().expect("numeric exponent");
    if exponent < -4 {
        format!(
            "{}e{exponent:03}",
            significand.trim_end_matches('0').trim_end_matches('.')
        )
    } else {
        let decimal = format!(
            "{confidence:.precision$}",
            precision = (2 - exponent) as usize
        );
        decimal.trim_end_matches('0').trim_end_matches('.').into()
    }
}

fn config_error(error: impl std::fmt::Display) -> String {
    format!("{error}. Nothing was sent or launched")
}

fn storage(path: &Path, error: impl std::fmt::Display) -> String {
    format!(
        "OAH_STATE_WRITE_FAILED: cannot write {}: {error}",
        path.display()
    )
}

pub fn valid_task(task: &str) -> bool {
    crate::intent::valid_id(task)
}

pub fn judgement_path(state: &Path, task: &str, kind: &str) -> Result<PathBuf, String> {
    if !valid_task(task) || !matches!(kind, "design" | "packet") {
        return Err("OAH_RUN_PATH_UNSAFE: invalid judgement task or kind".into());
    }
    let dir = state.join("difficulty");
    let task_dir = dir.join(task);
    let path = task_dir.join(format!("{kind}.json"));
    let unsafe_path = || {
        format!(
            "OAH_RUN_PATH_UNSAFE: {} is linked or outside {}; remove the linked path and retry with run storage inside the state folder",
            path.display(),
            state.display()
        )
    };
    if cfg!(windows) {
        let base = task
            .split('.')
            .next()
            .expect("task component")
            .to_ascii_uppercase();
        let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.starts_with("COM") || base.starts_with("LPT"))
                && base.len() == 4
                && matches!(base.as_bytes()[3], b'1'..=b'9');
        if task.ends_with('.') || reserved {
            return Err(unsafe_path());
        }
    }
    for (entry, is_dir) in [(&dir, true), (&task_dir, true), (&path, false)] {
        match fs::symlink_metadata(entry) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(metadata)
                if (is_dir && metadata.is_dir() || !is_dir && metadata.is_file())
                    && !metadata.is_symlink() =>
            {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        return Err(unsafe_path());
                    }
                }
            }
            _ => return Err(unsafe_path()),
        }
    }
    Ok(path)
}

fn read_request(shown: &Path, path: &Path) -> Result<String, String> {
    let name = shown.display();
    let unreadable = "OAH_RECOMMEND_REQUEST_UNREADABLE";
    if !path.is_file() {
        return Err(format!(
            "{unreadable}: {name} is not a file; give the path of a UTF-8 text file that holds the user's request"
        ));
    }
    let mut data = Vec::new();
    let mut read = || -> std::io::Result<_> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        }
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        file.take(REQUEST_LIMIT + 1).read_to_end(&mut data)
    };
    read().map_err(|error| format!("{unreadable}: {name} cannot be read ({error}); give the path of a readable UTF-8 text file that holds the user's request"))?;
    if data.len() as u64 > REQUEST_LIMIT {
        return Err(format!(
            "OAH_RECOMMEND_REQUEST_TOO_LARGE: {name} is over 1 MB. Jev reads at most 16,000 characters, so write the request itself to a smaller file and run the command again"
        ));
    }
    let mut text = String::from_utf8(data).map_err(|error| {
        format!("{unreadable}: {name} is not UTF-8 (byte {}); save it as UTF-8 text and run the command again", error.utf8_error().valid_up_to())
    })?;
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    Ok(text)
}

fn number(settings: &SourceTable, key: &str) -> f64 {
    let Some(SourceValue::Value(value)) = settings.get(key) else {
        unreachable!()
    };
    let Value::Float(number) = value.value() else {
        unreachable!()
    };
    *number
}

fn bounded_state(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let (file, _) = fsx::open_regular(path).ok()?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

struct Work {
    text: String,
    truncated: bool,
    secret: Option<&'static str>,
}

impl Work {
    fn new(text: &str, scope: &[String]) -> Self {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut text = text.as_str();
        while let Some((line, rest)) = text.split_once('\n') {
            if !line.trim().is_empty() {
                break;
            }
            text = rest;
        }
        while let Some((rest, line)) = text.rsplit_once('\n') {
            if !line.trim().is_empty() {
                break;
            }
            text = rest;
        }
        let text = if text.trim().is_empty() { "" } else { text };
        let scope = scope.join("\n");
        let secret = if flagged(text) {
            Some("the request text")
        } else if flagged(&scope) {
            Some("the Scope paths")
        } else {
            None
        };
        let mut work = String::new();
        if !text.is_empty() || !scope.is_empty() {
            work.push_str("### Request");
            if !text.is_empty() {
                work.push('\n');
                work.push_str(text);
            }
            if !scope.is_empty() {
                work.push_str("\n### Scope\n");
                work.push_str(&scope);
            }
        }
        Self::bounded(work, secret)
    }

    fn bounded(mut text: String, secret: Option<&'static str>) -> Self {
        let cut = text
            .char_indices()
            .nth(jev_difficulty::WORK_LIMIT)
            .map(|(offset, _)| offset);
        if let Some(offset) = cut {
            text.truncate(offset);
        }
        Self {
            text,
            truncated: cut.is_some(),
            secret,
        }
    }
}

fn flagged(text: &str) -> bool {
    static PATTERNS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:^|[^A-Za-z0-9_])/(?:Users|home)/[\p{L}\p{N}_.-]+|",
            r#"(?i:(?:^|[^A-Za-z0-9])[A-Z]:\\{1,2}Users\\{1,2}[^\\/\s"'<>]+)|"#,
            r"(?:^|[^A-Za-z0-9])(?:s",
            r"k-[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{36,}|",
            r"github_pat_[A-Za-z0-9_]{22,}|xox[abprs]-[A-Za-z0-9-]{10,}|AK",
            r"IA[0-9A-Z]{16}(?:[^A-Za-z0-9]|$))|",
            r"-----BEGIN [A-Z ]*PRIV",
            r"ATE KEY-----|secu",
            r"rity\s+find-(?:generic|internet)-password"
        ))
        .expect("privacy patterns")
    });
    static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:^|[^A-Za-z0-9_])(?:[A-Z][A-Z0-9_]*)?(?:K",
            "EY|T",
            "OKEN|SEC",
            "RET|PASS",
            r"WORD)\s*[:=]"
        ))
        .expect("credential assignment")
    });
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"^['"]?(?:\$\{\{|\$\{[A-Za-z_][A-Za-z0-9_]*\}|\$[A-Za-z_][A-Za-z0-9_]*(?:['"\s]|$)|<)"#
    ).expect("credential placeholder")
    });
    static VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:'[^'\r\n]{12,}'|"[^"\r\n]{12,}"|[^'"\s]\S{11,})"#)
            .expect("credential value")
    });
    PATTERNS.is_match(text)
        || ASSIGNMENT.find_iter(text).any(|assignment| {
            let value = text[assignment.end()..].trim_start();
            !PLACEHOLDER.is_match(value) && VALUE.is_match(value)
        })
}
