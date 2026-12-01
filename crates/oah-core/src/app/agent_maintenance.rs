use super::{Session, agent_models::model_action, agent_packages::package_action};
use crate::agents::SystemProbe;
use crate::dto::{
    AgentMaintenanceAction as Action, AgentMaintenanceReason as Reason, AgentMaintenanceReq as Req,
    AgentMaintenanceResult as ResultDto, AgentMaintenanceState as State,
};
use crate::paths::{Env, user_home};

pub fn agent_maintenance(session: &Session, req: Req) -> ResultDto {
    let _exclusive = if matches!(
        req.action,
        Action::Install | Action::Update | Action::UseModel
    ) {
        match session.agent_maintenance.try_lock() {
            Ok(lock) => Some(lock),
            Err(_) => return ResultDto::stopped(State::Unavailable, Reason::OperationInProgress),
        }
    } else {
        None
    };
    let source = session.env();
    let Ok(home) = user_home(source) else {
        return ResultDto::stopped(State::Unavailable, Reason::DistributionUnverified);
    };
    let Ok(clean) = Env::new(home) else {
        return ResultDto::stopped(State::Unavailable, Reason::DistributionUnverified);
    };
    let mut agent_env = clean.clone();
    for (name, value) in source.vars() {
        agent_env.set(name, value);
    }
    if matches!(req.action, Action::ListModels | Action::UseModel) {
        return model_action(
            req.action,
            req.agent.0,
            req.model.as_deref(),
            &SystemProbe::at_invocation_directory(&agent_env).with_output_limit(2 * 1024 * 1024),
        );
    }
    if req.model.is_some() {
        return ResultDto::stopped(State::Failed, Reason::InstallerFailed);
    }
    let package_env = package_env(source, clean);
    package_action(
        req.action,
        req.agent.0,
        &SystemProbe::at_invocation_directory(&package_env),
        &SystemProbe::at_invocation_directory(&agent_env),
        session.transport().as_ref(),
    )
}

fn package_env(source: &Env, mut target: Env) -> Env {
    for name in [
        "HOME",
        "USERPROFILE",
        "USER",
        "USERNAME",
        "LOGNAME",
        "PATH",
        "PATHEXT",
        "SYSTEMROOT",
        "WINDIR",
        "SYSTEMDRIVE",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMDATA",
        "LOCALAPPDATA",
        "APPDATA",
        "TEMP",
        "TMP",
        "TMPDIR",
        "SHELL",
        "COMSPEC",
        "CLAUDE_CONFIG_DIR",
        "DISABLE_AUTOUPDATER",
    ] {
        if let Some(value) = source.var(name) {
            target.set(name, value);
        }
    }
    target
        .with("LC_ALL", "C")
        .with("NO_COLOR", "1")
        .with("HOMEBREW_NO_COLOR", "1")
        .with("HOMEBREW_NO_ENV_HINTS", "1")
        .with("NPM_CONFIG_UPDATE_NOTIFIER", "false")
}
