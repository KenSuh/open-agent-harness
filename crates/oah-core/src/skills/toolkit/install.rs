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

pub(super) fn io_error(error: impl std::fmt::Display) -> InstallError {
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
    #[cfg(any(target_os = "macos", windows))]
    return publication::apply(env, project, plan, &super::shipped_catalog()?);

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

pub fn post_install_notice(
    env: &Env,
    project: &Project,
    state: &Path,
    home: &Path,
    bundle: Option<&Path>,
) -> Result<Option<String>, InstallError> {
    #[cfg(any(target_os = "macos", windows))]
    {
        let settings = super::update::Settings::read(project)?;
        let cache = super::update::Cache::new(env, state, home, bundle);
        Ok(cache
            .scheduled_update(&settings, chrono::Utc::now())?
            .notice())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (env, project, state, home, bundle);
        Err(io_error(
            "native toolkit publication requires macOS or Windows",
        ))
    }
}

#[cfg(any(target_os = "macos", windows))]
#[path = "install/publication.rs"]
pub(super) mod publication;
