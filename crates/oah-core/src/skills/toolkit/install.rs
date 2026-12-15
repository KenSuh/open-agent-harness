use super::{InstallConsent, InstallError, InstallPlan, Linked, Step};
use crate::paths::{Env, Project};
use crate::proc::resolve::{Resolution, Rule, resolve};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub struct Installed {
    pub paths: Vec<PathBuf>,
    pub released_scope: Option<Vec<String>>,
}

fn io_error(error: impl std::fmt::Display) -> InstallError {
    InstallError(
        "OAH_SKILLS_IO",
        format!("{error}. Check permissions and free disk space, then retry."),
    )
}

pub fn apply_install(
    env: &Env,
    project: &Project,
    plan: &InstallPlan,
    consent: InstallConsent,
) -> Result<Installed, InstallError> {
    plan.check_refusals(false, consent)?;
    if plan.copies.is_empty() {
        return Ok(Installed {
            paths: Vec::new(),
            released_scope: None,
        });
    }
    if let Some((item, _)) = plan.sources.iter().find(|(item, source)| {
        source.is_none()
            && plan
                .copies
                .iter()
                .any(|copy| copy.item == *item && copy.action != super::CopyAction::Keep)
    }) {
        return Err(InstallError(
            "OAH_SKILLS_FETCH_UNAVAILABLE",
            format!(
                "{item} has no local source for its pinned commit; install the release's bundled skills directory or restore the kit cache, then retry"
            ),
        ));
    }
    #[cfg(any(target_os = "macos", windows))]
    return publication::apply(env, project, plan);

    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (env, project, plan.level);
        Err(io_error(
            "native toolkit publication requires macOS or Windows",
        ))
    }
}

pub fn run_linked<'a>(env: &Env, entry: &'a Linked) -> Result<Vec<&'a str>, InstallError> {
    let mut manual_steps = Vec::new();
    for step in &entry.steps {
        let run = match step {
            Step::Manual { manual } => {
                manual_steps.push(manual.as_str());
                continue;
            }
            Step::Run { run } => run,
        };
        let [name, arguments @ ..] = run.as_slice() else {
            return Err(InstallError(
                "OAH_TOOLKIT_CATALOG_INVALID",
                format!("{} has an empty installer command", entry.name),
            ));
        };
        let tool = match resolve(env, name, Rule::host()) {
            Resolution::Found(found) => found,
            Resolution::Missing => {
                return Err(InstallError(
                    "OAH_SKILLS_TOOL_MISSING",
                    format!(
                        "{name} is not installed; install it first (oah doctor shows how), then run oah skills install {} again",
                        entry.name
                    ),
                ));
            }
            Resolution::UnsupportedShim { path, reason } => {
                return Err(InstallError(
                    "OAH_SKILLS_TOOL_MISSING",
                    format!(
                        "OAH_UNSUPPORTED_BATCH_SHIM: {}: {reason}. Install the tool's native executable, or configure an explicit command such as [\"node.exe\", \"<path to the script>\"] in .oah/config.toml.",
                        path.display()
                    ),
                ));
            }
        };
        let mut child = Command::new(&tool.argv[0])
            .args(&tool.argv[1..])
            .args(arguments)
            .env_clear()
            .envs(env.vars())
            .current_dir(env.cwd())
            .spawn()
            .map_err(io_error)?;
        let deadline = Instant::now() + Duration::from_secs(900);
        let code = loop {
            let status = child.try_wait().map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                io_error(error)
            })?;
            if let Some(status) = status {
                #[cfg(unix)]
                use std::os::unix::process::ExitStatusExt;
                #[cfg(unix)]
                let signal = status.signal().map_or(1, |signal| -signal);
                #[cfg(not(unix))]
                let signal = 1;
                break status.code().unwrap_or(signal);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                child.wait().map_err(io_error)?;
                break 124;
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        if code != 0 {
            return Err(InstallError(
                "OAH_SKILLS_LINKED_FAILED",
                format!(
                    "{} exited with {code}; read its output above, fix it, and retry",
                    step.describe()
                ),
            ));
        }
    }
    Ok(manual_steps)
}

pub fn post_install_notice(project: &Project, state: &Path) -> Result<Option<String>, String> {
    use chrono::{DateTime, TimeDelta, Utc};
    let config = crate::config::ProjectConfig::read(&project.config_file())
        .map_err(|error| error.to_string())?;
    let settings = &config.effective().skills;
    if config
        .file()
        .values()
        .get_path(&["skills", "pins"])
        .is_some_and(|pins| {
            pins.as_array()
                .is_none_or(|pins| pins.iter().any(|name| name.as_str().is_none()))
        })
    {
        return Err("OAH_CONFIG_INVALID: skills.pins must be an array of item names, such as [\"ponytail\"]; oah skills list shows the names".into());
    }
    if settings.update_interval_days <= 0 {
        return Err("OAH_CONFIG_INVALID: skills.update_interval_days must be above 0; set auto_update = false to turn the check off".into());
    }
    if !settings.auto_update {
        return Ok(None);
    }
    let now = Utc::now();
    let check_path = state.join("toolkit/updates.json");
    let recent = match crate::fsx::read_optional(&check_path).map_err(|error| error.to_string())? {
        Some(raw) => {
            let record: serde_json::Value = serde_json::from_slice(&raw)
                .map_err(|error| format!("{}: {error}", check_path.display()))?;
            record["last_check"]
                .as_str()
                .and_then(|stamp| DateTime::parse_from_rfc3339(stamp).ok())
                .is_some_and(|last| {
                    last <= now
                        && TimeDelta::try_days(settings.update_interval_days)
                            .is_some_and(|interval| now.signed_duration_since(last) < interval)
                })
        }
        None => false,
    };
    if recent {
        return Ok(None);
    }
    let active = crate::lease_document::with_lease_status_entries(
        state,
        || now.to_rfc3339(),
        |_, entries| {
            entries
                .iter()
                .filter(|entry| !entry.stale)
                .map(|entry| String::from_utf8_lossy(&entry.record.task))
                .collect::<Vec<_>>()
                .join(", ")
        },
    )
    .map_err(|error| error.to_string())?;
    if !active.is_empty() {
        return Ok(Some(format!(
            "OAH_SKILLS_AUTO_UPDATE deferred: waiting for active leases: {active}; it runs once no lease is active"
        )));
    }
    Err("native toolkit cache refresh is unavailable".into())
}

#[cfg(any(target_os = "macos", windows))]
#[path = "install/publication.rs"]
mod publication;
