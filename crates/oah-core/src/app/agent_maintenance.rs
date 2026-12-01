use super::{
    Session,
    agent_models::model_action,
    agent_packages::{PackageProbes, package_action},
};
use crate::agents::SystemProbe;
use crate::dto::{
    AgentMaintenanceAction as Action, AgentMaintenanceReason as Reason, AgentMaintenanceReq as Req,
    AgentMaintenanceResult as ResultDto, AgentMaintenanceState as State,
};
use crate::paths::{Env, user_home};
use std::path::Path;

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
        &req,
        PackageProbes {
            manager: &SystemProbe::at_invocation_directory(&package_env),
            device: &SystemProbe::at_invocation_directory(&agent_env),
        },
        session,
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
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "NODE_EXTRA_CA_CERTS",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
    ] {
        if let Some(value) = source.var(name) {
            target.set(name, value);
        }
    }
    for name in ["NPM_CONFIG_PREFIX", "npm_config_prefix"] {
        if let Some(prefix) = source
            .non_empty(name)
            .filter(|value| Path::new(value).is_absolute())
        {
            target.set(name, prefix);
        }
    }
    target
        .with("LC_ALL", "C")
        .with("NO_COLOR", "1")
        .with("HOMEBREW_NO_COLOR", "1")
        .with("HOMEBREW_NO_ENV_HINTS", "1")
        .with("NPM_CONFIG_UPDATE_NOTIFIER", "false")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installers_keep_network_and_absolute_prefix_configuration_while_dropping_credentials() {
        let home = std::env::temp_dir();
        let prefix = home.join("npm-prefix");
        let clean = Env::new(&home).unwrap();
        let source = clean
            .clone()
            .with("HTTPS_PROXY", "https://proxy.example.invalid")
            .with("NODE_EXTRA_CA_CERTS", home.join("test-ca.pem"))
            .with("NPM_CONFIG_PREFIX", &prefix)
            .with("GITHUB_TOKEN", "synthetic-secret-sentinel")
            .with("NODE_OPTIONS", "--require untrusted.js")
            .with("NPM_CONFIG_USERCONFIG", home.join("test-npmrc"));
        let env = package_env(&source, clean.clone());
        for key in ["HTTPS_PROXY", "NODE_EXTRA_CA_CERTS", "NPM_CONFIG_PREFIX"] {
            assert_eq!(env.var(key), source.var(key));
        }
        for key in ["GITHUB_TOKEN", "NODE_OPTIONS", "NPM_CONFIG_USERCONFIG"] {
            assert!(env.var(key).is_none());
        }
        let env = package_env(&source.with("NPM_CONFIG_PREFIX", "project-relative"), clean);
        assert!(env.var("NPM_CONFIG_PREFIX").is_none());
    }
}
