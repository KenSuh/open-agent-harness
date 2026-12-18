// 선언적 사용자 정의 엔진 어댑터: .oah/config.toml 의 [supervisor.engines.<id>] 정의를 읽어
// 셸 래퍼 없이 안전한 argv/env 를 조립하고 effort <= high 상한을 강제한다.
//! Declarative custom CLI engine adapter loaded from `.oah/config.toml` `[supervisor.engines.<id>]` (§4.2, §12.1).

use super::builtin::resolve_spawn_cwd;
use super::{
    EngineCapabilities, EngineExecutionAdapter, EngineId, EngineProbe, ProbeSignIn, SpawnRequest,
    SpawnSpec, clamp_auto_effort, common_worker_env, compose_worker_prompt, find_executable_in_env,
    validate_non_shell_invocation,
};
use crate::agents::Probe;
use crate::error::codes;
use crate::paths::Env;
use crate::supervisor::SupervisorError;
use crate::supervisor::config::CustomEngineConfig;
use crate::supervisor::inject::InjectionBundle;

/// Declarative adapter backed by `[supervisor.engines.<id>]` in `.oah/config.toml`.
#[derive(Debug, Clone)]
pub struct CustomEngineAdapter {
    id: EngineId,
    display: String,
    cfg: CustomEngineConfig,
}

impl CustomEngineAdapter {
    pub fn new(
        id: EngineId,
        display: String,
        cfg: CustomEngineConfig,
    ) -> Result<Self, SupervisorError> {
        let cmd = cfg.command.trim();
        if cmd.is_empty() || cmd.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err(SupervisorError::invalid_request(format!(
                "custom engine '{display}' has an empty or invalid command"
            )));
        }
        for arg in &cfg.spawn_args {
            if arg.contains('\0') {
                return Err(SupervisorError::invalid_request(format!(
                    "custom engine '{display}' spawn_args contains an embedded NUL byte"
                )));
            }
        }
        if let Some(ref flag) = cfg.effort_flag
            && (flag.trim().is_empty() || flag.bytes().any(|b| b < 0x20 || b == 0x7f))
        {
            return Err(SupervisorError::invalid_request(format!(
                "custom engine '{display}' effort_flag contains invalid characters"
            )));
        }
        Ok(Self { id, display, cfg })
    }
}

impl EngineExecutionAdapter for CustomEngineAdapter {
    fn id(&self) -> &EngineId {
        &self.id
    }

    fn display_name(&self) -> &str {
        &self.display
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            root_capable: true,
            managed_spawn: true,
            external_checkin: true,
            mcp_stdio: true,
            effort_flag_supported: self.cfg.effort_flag.is_some(),
        }
    }

    fn probe_with(&self, env: &Env, _probe: &dyn Probe) -> Result<EngineProbe, SupervisorError> {
        match find_executable_in_env(env, &self.cfg.command) {
            Some(exe) => Ok(EngineProbe {
                engine: self.id.clone(),
                installed: true,
                sign_in: ProbeSignIn::Unknown,
                executable: Some(exe),
                version: None,
                detail: None,
            }),
            None => Ok(EngineProbe {
                engine: self.id.clone(),
                installed: false,
                sign_in: ProbeSignIn::Unknown,
                executable: None,
                version: None,
                detail: Some(format!(
                    "custom engine '{}' executable '{}' not found on PATH",
                    self.display, self.cfg.command
                )),
            }),
        }
    }

    fn build_spawn_spec(
        &self,
        req: &SpawnRequest,
        bundle: &InjectionBundle,
        probe: &EngineProbe,
    ) -> Result<SpawnSpec, SupervisorError> {
        let Some(program) = probe.executable.clone() else {
            return Err(SupervisorError::new(
                codes::SUP_ENGINE_UNAVAILABLE,
                format!(
                    "custom engine '{}' executable '{}' is not available",
                    self.display, self.cfg.command
                ),
            ));
        };

        let cwd = resolve_spawn_cwd(req)?;
        let (effective_effort, effort_clamped_from) = clamp_auto_effort(
            req.requested_effort.as_deref(),
            req.effort_cap
                .as_deref()
                .or(Some(bundle.effective_effort_cap.as_str())),
        );
        let prompt = compose_worker_prompt(req, bundle);
        let mut env = common_worker_env(&self.id, req, bundle, &effective_effort);

        let mut args = Vec::with_capacity(self.cfg.spawn_args.len() + 3);
        let mut substituted_prompt = false;
        let mut substituted_effort = false;
        for template in &self.cfg.spawn_args {
            if template == "{prompt}" {
                args.push(prompt.clone());
                substituted_prompt = true;
            } else if template == "{effort}" {
                args.push(effective_effort.clone());
                substituted_effort = true;
            } else {
                args.push(template.clone());
            }
        }

        if !substituted_effort && let Some(ref flag) = self.cfg.effort_flag {
            if flag.ends_with('=') {
                args.push(format!("{flag}{effective_effort}"));
            } else {
                args.push(flag.clone());
                args.push(effective_effort.clone());
            }
        }

        if !substituted_prompt {
            let uses_stdin = self
                .cfg
                .spawn_args
                .iter()
                .any(|a| a.eq_ignore_ascii_case("--prompt-stdin"));
            if uses_stdin {
                env.insert(String::from("OAH_SUPERVISOR_PROMPT"), prompt);
            } else {
                args.push(prompt);
            }
        }

        validate_non_shell_invocation(&program, &args)?;

        Ok(SpawnSpec {
            engine: self.id.clone(),
            program,
            args,
            cwd,
            env,
            effective_effort,
            effort_clamped_from,
            model: req.model.clone(),
        })
    }
}
