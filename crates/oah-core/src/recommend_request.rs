pub(crate) mod breaker;
#[cfg(test)]
mod tests;

use crate::agents::{Probe, SystemProbe};
use crate::app::Ctx;
use crate::config::{SourceConfig, SourceTable, SourceValue, Value};
use crate::dto::rfc3339_utc;
use crate::fsx;
use crate::paths::{PathsErrorKind, ProjectKind, locate_project};
use crate::project_tools::jev_project::rerank_settings;
use crate::router::{
    RouterInput, RouterOutput, RouterRefusal,
    discovery::discover_agents,
    route,
    signals::{PROMPT_SCAN_CHAR_LIMIT, SignalInput, Stage1Result, bound_scan_window, score_stage1},
    to_worker_tier,
};
use crate::stored_models::{
    SelectionSettings, configured_agent_commands_from_config, router_candidates_checked,
};
use crate::worker_tier::{Axes, Recommendation, Tier, floor_tier, recommend};
use regex::Regex;
use serde::Serialize;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

const REQUEST_LIMIT: u64 = 1024 * 1024;
const JEV_DISABLED_REASON: &str = "disabled-local-router";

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
    pub tier_source: &'static str,
    pub used: bool,
    pub jev: Jev,
    pub local_router: Option<Stage1Result>,
    pub routing: Option<Result<RouterOutput, RouterRefusal>>,
    pub work_text: String,
    pub full_bytes: usize,
    pub reasons: Vec<String>,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Jev {
    pub status: String,
    pub tier: Option<Tier>,
    pub confidence: Option<f64>,
    pub truncated: bool,
}

impl Jev {
    pub fn unused(reason: &str, truncated: bool) -> Self {
        Self {
            status: format!("unused({reason})"),
            tier: None,
            confidence: None,
            truncated,
        }
    }
}

/// Judge a `design` or `packet` request file using the Pure Rust 3-stage local router.
///
/// Runs completely outside Jev remote admission, credential lookup, circuit-breaker
/// reservations, daily quota accounting, and remote transmission notices.
pub fn judge<'a>(
    ctx: &Ctx<'_>,
    request: Request<'a, '_>,
    _notice: impl FnOnce(&str),
) -> Result<Judged<'a>, String> {
    let probe = SystemProbe::new(ctx.env);
    judge_with_probe_mode(ctx, &probe, request, true)
}

/// Judge a `design` or `packet` request file for tier/signals only, deferring Stage 2/3 model
/// routing to a single constrained `route_model_for_project` call (when `--engine` or `--stage`
/// is provided).
pub fn judge_tier_only<'a>(
    ctx: &Ctx<'_>,
    request: Request<'a, '_>,
    _notice: impl FnOnce(&str),
) -> Result<Judged<'a>, String> {
    let probe = SystemProbe::new(ctx.env);
    judge_with_probe_mode(ctx, &probe, request, false)
}

/// Same as [`judge`], accepting an explicit [`Probe`] seam for deterministic offline testing.
pub fn judge_with_probe<'a>(
    ctx: &Ctx<'_>,
    probe: &dyn Probe,
    request: Request<'a, '_>,
) -> Result<Judged<'a>, String> {
    judge_with_probe_mode(ctx, probe, request, true)
}

fn judge_with_probe_mode<'a>(
    ctx: &Ctx<'_>,
    probe: &dyn Probe,
    request: Request<'a, '_>,
    run_unconstrained_routing: bool,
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
    // Validate circuit-breaker and model-selection settings strictly fail-closed before routing or writing.
    let _ = breaker::Breaker::new(state, &settings).map_err(config_error)?;
    let selection_settings = SelectionSettings::from_config(&config).map_err(config_error)?;
    selection_settings
        .validate_preview()
        .map_err(config_error)?;

    let work = Work::new(&text, &scope);
    let warning = work.secret.map(|part| {
        format!(
            "OAH_LOCAL_PRIVACY_NOTE: a privacy rule matched {part}; local routing stayed offline and no request text was transmitted or written to judgement records"
        )
    });

    check_cancel()?;
    let jev = Jev::unused(JEV_DISABLED_REASON, false);
    let floor = floor_tier(request.kind);

    let (tier, tier_source, used, local_router, routing, reasons) = if work.text.is_empty() {
        let fallback_tier = rule.tier.max(floor);
        (
            fallback_tier,
            "rules",
            false,
            None,
            None,
            vec!["local-router skipped: empty request; using rule tier".to_owned()],
        )
    } else {
        let stage1 = score_stage1(&SignalInput {
            prompt: &work.text,
            full_prompt_bytes: Some(work.full_bytes),
            kind_hint: Some(request.kind),
            ..Default::default()
        });
        let advised = to_worker_tier(stage1.tier);
        let effective_tier = advised.max(floor);
        let mut reasons = vec![format!(
            "local-router tier={} raw_tier={} effort={} shape={} score={:.3}",
            stage1.tier.as_str(),
            stage1.raw_tier.as_str(),
            stage1.effort.as_str(),
            stage1.shape.as_str(),
            stage1.weighted_score,
        )];
        if to_worker_tier(stage1.raw_tier) < floor {
            reasons.push(format!(
                "policy floor {}: kind {} (prompt raw_tier={})",
                floor.as_str(),
                request.kind,
                stage1.raw_tier.as_str()
            ));
        }

        // Run all 3 stages end-to-end against verified local agent probe state & live catalog
        // unless the caller will immediately perform a single constrained `--engine`/`--stage` route.
        let routed = if run_unconstrained_routing {
            let router_profile = selection_settings.router_profile();
            let fetch_scores = selection_settings.fetch_scores_enabled();
            let configured_commands =
                configured_agent_commands_from_config(&config, Some(&selection_settings));
            let discovery = discover_agents(probe, &configured_commands, None);
            let signed_in = discovery.signed_in_agents();
            let verified_opencode_providers = discovery.verified_opencode_providers();
            let candidates =
                router_candidates_checked(state, fetch_scores, Some(&selection_settings))?
                    .candidates;
            Some(route(
                &RouterInput {
                    prompt: &work.text,
                    full_prompt_bytes: Some(work.full_bytes),
                    kind_hint: Some(request.kind),
                    profile: router_profile,
                    verified_opencode_providers,
                    ..RouterInput::default()
                },
                &candidates,
                &signed_in,
            ))
        } else {
            None
        };

        (
            effective_tier,
            "local-router",
            true,
            Some(stage1),
            routed,
            reasons,
        )
    };

    let record = json!({
        "kind": request.kind,
        "rule_tier": rule.tier,
        "tier_source": tier_source,
        "local_router_tier": local_router.as_ref().map(|s| s.tier.as_str()),
        "local_router_raw_tier": local_router.as_ref().map(|s| s.raw_tier.as_str()),
        "local_router_effort": local_router.as_ref().map(|s| s.effort.as_str()),
        "local_router_shape": local_router.as_ref().map(|s| s.shape.as_str()),
        "local_router_score": local_router.as_ref().map(|s| s.weighted_score),
        "jev_tier": jev.tier,
        "jev_confidence": jev.confidence,
        "jev_status": jev.status,
        "tier": tier,
        "at": rfc3339_utc(SystemTime::now()),
        "oah_version": crate::VERSION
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
        tier_source,
        used,
        jev,
        local_router,
        routing,
        work_text: work.text,
        full_bytes: work.full_bytes,
        reasons,
        warning,
    })
}

/// Pure local difficulty advisory probe for packet stage planning.
///
/// Runs entirely offline with zero Jev admission, zero credential lookups, zero
/// circuit-breaker reservations, zero daily quota consumption, and zero remote notices.
pub(crate) struct DifficultyProbe {
    work: Work,
}

impl DifficultyProbe {
    pub(crate) fn for_scope(scope: &[&str]) -> Self {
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
        Self {
            work: Work::from_full(text, secret),
        }
    }

    pub(crate) fn advisory(&self, ctx: &Ctx<'_>, axes: Axes<'_>) -> Result<String, String> {
        ctx.cancel
            .check()
            .map_err(|error| crate::Error::from(error).to_string())?;
        if self.work.text.is_empty() {
            return Ok("local-router unused(no-text)".into());
        }
        let stage1 = score_stage1(&SignalInput {
            prompt: &self.work.text,
            full_prompt_bytes: Some(self.work.full_bytes),
            kind_hint: Some(axes.kind),
            ..Default::default()
        });
        Ok(format!(
            "local-router tier={} effort={}",
            to_worker_tier(stage1.tier).as_str(),
            stage1.effort.as_str()
        ))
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
            "OAH_RECOMMEND_REQUEST_TOO_LARGE: {name} is over 1 MB; write the request itself to a smaller file and run the command again"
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

pub(crate) fn bounded_state(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let (file, _) = fsx::open_regular(path).ok()?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

struct Work {
    /// Unicode-safe bounded scan window (at most `PROMPT_SCAN_CHAR_LIMIT` chars).
    text: String,
    /// Full untruncated byte length preserved for accurate `LongContext` token estimation.
    full_bytes: usize,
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
        Self::from_full(work, secret)
    }

    fn from_full(work: String, secret: Option<&'static str>) -> Self {
        let full_bytes = work.len();
        let (sample, _) = bound_scan_window(&work, PROMPT_SCAN_CHAR_LIMIT);
        Self {
            text: sample.to_owned(),
            full_bytes,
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
            r#"^['"]?(?:\$\{\{|\$\{[A-Za-z_][A-Za-z0-9_]*\}|\$[A-Za-z_][A-Za-z0-9_]*(?:['"\s]|$)|<)"#,
        )
        .expect("credential placeholder")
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
