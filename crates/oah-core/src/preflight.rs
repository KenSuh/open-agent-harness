mod git;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod impact;
mod project;
mod scope;

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use crate::app::Ctx;
use crate::config::{ConfigError, SourceConfig, SourceTable, SourceValue, Value};
use crate::intent::Problem;

pub use git::{check_base, check_dirty};
pub use scope::{ScopeReport, check_scope};

const MAX_LISTED: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckLevel {
    Ok,
    Info,
    Warn,
    Abort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub level: CheckLevel,
    pub message: String,
    pub details: Vec<String>,
}

impl Check {
    fn new(name: &'static str, level: CheckLevel, message: impl Into<String>) -> Self {
        Self {
            name,
            level,
            message: message.into(),
            details: Vec::new(),
        }
    }
}

/// The Git settings from `[preflight]`. Empty names select the remote and its default branch automatically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseSettings {
    pub remote: String,
    pub default_branch: String,
    /// Deadline for each remote discovery or fetch command.
    pub fetch_timeout: Duration,
}

impl Default for BaseSettings {
    fn default() -> Self {
        Self {
            remote: String::new(),
            default_branch: String::new(),
            fetch_timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseReport {
    pub check: Check,
    pub evidence: BaseEvidence,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BaseEvidence {
    pub remote: Option<String>,
    pub tracking_ref: Option<TrackingRef>,
    pub not_proven: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackingRef {
    pub full: String,
    pub short: String,
}

#[derive(Debug)]
pub struct Settings {
    base: BaseSettings,
    check_timeout: f64,
    checks: Vec<Vec<String>>,
}

impl Settings {
    pub fn load(root: &Path) -> Result<Self, ConfigError> {
        let config = SourceConfig::load(root)?;
        let mut defaults = SourceTable::new();
        defaults.insert("remote", Value::String(String::new()).into());
        defaults.insert("default_branch", Value::String(String::new()).into());
        defaults.insert("fetch_timeout", Value::Float(60.0).into());
        defaults.insert("check_timeout", Value::Float(300.0).into());
        defaults.insert("checks", Value::Array(Vec::new()).into());
        let section = config.section("preflight", &defaults)?;
        let value = |key| match section.get(key) {
            Some(SourceValue::Value(leaf)) => leaf.value(),
            _ => unreachable!("the strict preflight section supplies typed defaults"),
        };
        let text = |key| value(key).as_str().expect("string setting").to_owned();
        let seconds = |key| value(key).as_float().expect("numeric timeout");
        let checks = value("checks")
            .as_array()
            .expect("checks array")
            .iter()
            .enumerate()
            .map(|(index, item)| {
                item.as_array()
                    .filter(|parts| !parts.is_empty())
                    .and_then(|parts| {
                        parts.iter().map(|part| {
                            part.as_str().filter(|part| !part.is_empty()).map(str::to_owned)
                        }).collect::<Option<Vec<_>>>()
                    })
                    .ok_or_else(|| ConfigError::invalid(format!(
                        "{}: preflight.checks entry {} must be a non-empty array of strings, such as [\"python\", \"tools/check_migrations.py\"]",
                        config.where_(), index + 1
                    )))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            base: BaseSettings {
                remote: text("remote"),
                default_branch: text("default_branch"),
                fetch_timeout: timeout_duration(seconds("fetch_timeout")),
            },
            check_timeout: seconds("check_timeout"),
            checks,
        })
    }
}

fn timeout_duration(seconds: f64) -> Duration {
    if seconds <= 0.0 {
        Duration::ZERO
    } else {
        Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
    }
}

#[derive(Debug)]
pub struct Report {
    checks: [Check; 7],
    impact: &'static str,
    not_proven: Vec<String>,
}

impl Report {
    pub fn exit_code(&self) -> u8 {
        if self.count(CheckLevel::Abort) > 0 {
            2
        } else {
            0
        }
    }

    fn count(&self, level: CheckLevel) -> usize {
        self.checks
            .iter()
            .filter(|check| check.level == level)
            .count()
    }

    pub fn render(&self) -> String {
        let mut output = String::new();
        for check in &self.checks {
            let level = match check.level {
                CheckLevel::Ok => "[ok]",
                CheckLevel::Info => "[info]",
                CheckLevel::Warn => "[warn]",
                CheckLevel::Abort => "[abort]",
            };
            let _ = writeln!(output, "{level:8}{}: {}", check.name, check.message);
            for detail in &check.details {
                let _ = writeln!(output, "          {detail}");
            }
        }
        let aborts = self.count(CheckLevel::Abort);
        let warnings = self.count(CheckLevel::Warn);
        let (verdict, advice) = match (aborts, warnings) {
            (0, 0) => ("PROCEED", ""),
            (0, _) => (
                "PROCEED_WITH_WARNINGS",
                "Read the [warn] lines above before you start.\n",
            ),
            _ => (
                "ABORT",
                "Fix the [abort] lines above, then run oah preflight again.\n",
            ),
        };
        let _ = write!(
            output,
            "impact={}\nOAH_PREFLIGHT verdict={verdict} aborts={aborts} warnings={warnings}\n{advice}Not proven by this preflight:\n",
            self.impact
        );
        for item in &self.not_proven {
            let _ = writeln!(output, "- {item}");
        }
        output
    }
}

pub fn run_checks(
    ctx: &Ctx<'_>,
    root: &Path,
    state: &Path,
    task: Option<&str>,
    touch: &[&str],
    offline: bool,
    settings: &Settings,
) -> Result<Report, Problem> {
    let prepared = scope::prepare_scope(root, state, task, touch)?;
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    let (impact, touch_scope) = {
        let requested = touch
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<_>>();
        let touch_scope =
            crate::lease_document::normalize_lease_scope(root, &requested).unwrap_or_default();
        (impact::run(ctx, root, state, &touch_scope), touch_scope)
    };
    let base = check_base(ctx.env, root, &settings.base, offline);
    let dirty = check_dirty(ctx.env, root);
    let scope = prepared.complete(ctx.env, root, task, base.evidence.tracking_ref.as_ref());

    let mut not_proven = vec![
        "that the code builds, the tests pass or the success conditions are met".into(),
        "that nobody takes an overlapping lease or pushes after this check; take your lease now with oah start".into(),
    ];
    not_proven.extend(base.evidence.not_proven);
    not_proven.extend(scope.not_proven);
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    let (impact, impact_state) = impact.check(&touch_scope, &mut not_proven);
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let (impact, impact_state) = {
        let (code, message) = crate::project_tools::NATIVE_IMPACT_UNAVAILABLE;
        not_proven.push("what else the touched paths affect (impact is unavailable)".into());
        (
            Check::new("impact", CheckLevel::Abort, format!("{code}: {message}")),
            "unavailable(native platform unsupported)",
        )
    };
    packet_limits(task, &mut not_proven);
    let project = project::check(ctx, root, settings, &mut not_proven);
    Ok(Report {
        checks: [
            base.check,
            dirty,
            scope.leases,
            scope.recent,
            impact,
            scope.packet,
            project,
        ],
        impact: impact_state,
        not_proven,
    })
}

fn packet_limits(task: Option<&str>, not_proven: &mut Vec<String>) {
    if task.is_none() {
        not_proven.push("that the task has an accepted packet (no --task)".into());
    }
}
