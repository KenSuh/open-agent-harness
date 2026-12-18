// 내장 코딩 에이전트 어댑터 8종: claude·codex·antigravity(agy)·gemini·opencode·copilot·cursor·grok 의
// 프로브, 비셸 argv/env 조립, effort <= high 강제 매핑을 구현한다.
//! Built-in coding agent adapters for all 8 supported engines (§4.2):
//! `claude`, `codex`, `antigravity` (`agy`), `gemini`, `opencode`, `copilot`, `cursor`, and `grok`.

use super::{
    EngineCapabilities, EngineExecutionAdapter, EngineId, EngineProbe, ProbeSignIn, SpawnRequest,
    SpawnSpec, clamp_auto_effort, common_worker_env, compose_worker_prompt, find_executable_in_env,
    validate_non_shell_invocation,
};
use crate::agents::{Probe, SignIn, SignInCheck, Status, check_sign_in, detect};
use crate::error::{Coded, codes};
use crate::paths::Env;
use crate::supervisor::SupervisorError;
use crate::supervisor::inject::InjectionBundle;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Returns all 8 built-in engine execution adapters.
pub fn all_builtin_adapters() -> Vec<Arc<dyn EngineExecutionAdapter>> {
    vec![
        Arc::new(BuiltinEngineAdapter::new(EngineId::Claude)),
        Arc::new(BuiltinEngineAdapter::new(EngineId::Codex)),
        Arc::new(BuiltinEngineAdapter::new(EngineId::Antigravity)),
        Arc::new(BuiltinEngineAdapter::new(EngineId::Gemini)),
        Arc::new(BuiltinEngineAdapter::new(EngineId::Opencode)),
        Arc::new(BuiltinEngineAdapter::new(EngineId::Copilot)),
        Arc::new(BuiltinEngineAdapter::new(EngineId::Cursor)),
        Arc::new(BuiltinEngineAdapter::new(EngineId::Grok)),
    ]
}

/// Built-in execution adapter parameterized by one of the 8 canonical [`EngineId`] variants.
#[derive(Debug, Clone)]
pub struct BuiltinEngineAdapter {
    id: EngineId,
}

impl BuiltinEngineAdapter {
    pub fn new(id: EngineId) -> Self {
        Self { id }
    }

    fn candidate_binaries(&self) -> &'static [&'static str] {
        match self.id {
            EngineId::Claude => &["claude"],
            EngineId::Codex => &["codex"],
            EngineId::Antigravity => &["agy", "antigravity"],
            EngineId::Gemini => &["gemini"],
            EngineId::Opencode => &["opencode"],
            EngineId::Copilot => &["copilot"],
            EngineId::Cursor => &["cursor-agent", "agent"],
            EngineId::Grok => &["grok"],
            EngineId::Custom(_) => &[],
        }
    }

    fn resolve_binary(&self, env: &Env) -> Option<PathBuf> {
        for name in self.candidate_binaries() {
            if let Some(found) = find_executable_in_env(env, name) {
                return Some(found);
            }
        }
        None
    }
}

impl EngineExecutionAdapter for BuiltinEngineAdapter {
    fn id(&self) -> &EngineId {
        &self.id
    }

    fn display_name(&self) -> &str {
        match self.id {
            EngineId::Claude => "Claude Code",
            EngineId::Codex => "Codex",
            EngineId::Antigravity => "Antigravity (agy)",
            EngineId::Gemini => "Gemini CLI",
            EngineId::Opencode => "OpenCode",
            EngineId::Copilot => "GitHub Copilot CLI",
            EngineId::Cursor => "Cursor",
            EngineId::Grok => "Grok CLI",
            EngineId::Custom(ref name) => name.as_str(),
        }
    }

    fn capabilities(&self) -> EngineCapabilities {
        match self.id {
            EngineId::Claude
            | EngineId::Codex
            | EngineId::Antigravity
            | EngineId::Gemini
            | EngineId::Opencode
            | EngineId::Grok => EngineCapabilities {
                root_capable: true,
                managed_spawn: true,
                external_checkin: true,
                mcp_stdio: true,
                effort_flag_supported: true,
            },
            EngineId::Copilot => EngineCapabilities {
                root_capable: true,
                managed_spawn: true,
                external_checkin: true,
                mcp_stdio: true,
                effort_flag_supported: false,
            },
            EngineId::Cursor => EngineCapabilities {
                root_capable: true,
                managed_spawn: false, // managed spawn works only when CLI (`agent`/`cursor-agent`) is installed
                external_checkin: true,
                mcp_stdio: true,
                effort_flag_supported: false,
            },
            EngineId::Custom(_) => EngineCapabilities {
                root_capable: true,
                managed_spawn: true,
                external_checkin: true,
                mcp_stdio: true,
                effort_flag_supported: false,
            },
        }
    }

    fn probe_with(&self, env: &Env, probe: &dyn Probe) -> Result<EngineProbe, SupervisorError> {
        // 1. If the engine maps to a compiled-in `oah_core::config::AgentId`, reuse `oah_core::agents` detection + sign-in.
        if let Some(agent_id) = self.id.to_agent_id() {
            let detection = detect(agent_id, probe, None);
            let sign_in_check = check_sign_in(agent_id, probe, None, &detection);

            let detected_installed = !matches!(
                detection.status,
                Status::Missing | Status::UnsupportedShim | Status::Error
            );
            let path_binary = self.resolve_binary(env);

            // Extract executable path from detection source if it's an absolute file, else PATH binary.
            let executable = detection
                .source
                .as_deref()
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file())
                .or(path_binary);

            if detected_installed {
                let sign_in = match sign_in_check {
                    SignInCheck::Checked(SignIn::SignedIn) => ProbeSignIn::SignedIn,
                    SignInCheck::Checked(SignIn::SignedOut { .. }) => ProbeSignIn::SignedOut,
                    SignInCheck::Checked(SignIn::Unknown)
                    | SignInCheck::NotChecked
                    | SignInCheck::Failed(_) => ProbeSignIn::Unknown,
                };
                let detail = match sign_in {
                    ProbeSignIn::SignedOut => Some(String::from("detected but not signed in")),
                    _ => None,
                };
                return Ok(EngineProbe {
                    engine: self.id.clone(),
                    installed: true,
                    sign_in,
                    executable,
                    version: detection.version,
                    detail,
                });
            }

            // Fallback: for Cursor CLI (`cursor-agent`/`agent`) or minimal test environments where
            // a standalone binary exists on PATH without a full desktop bundle.
            if let Some(exe) = executable {
                return Ok(EngineProbe {
                    engine: self.id.clone(),
                    installed: true,
                    sign_in: ProbeSignIn::Unknown,
                    executable: Some(exe),
                    version: detection.version,
                    detail: detection.problem.map(|p| p.message()),
                });
            }

            return Ok(EngineProbe {
                engine: self.id.clone(),
                installed: false,
                sign_in: ProbeSignIn::Unknown,
                executable: None,
                version: None,
                detail: Some(format!("{} not found", self.display_name())),
            });
        }

        // 2. Grok CLI (built-in extensible adapter not yet in legacy `AgentId` enum).
        if let Some(exe) = self.resolve_binary(env) {
            return Ok(EngineProbe {
                engine: self.id.clone(),
                installed: true,
                sign_in: ProbeSignIn::Unknown,
                executable: Some(exe),
                version: None,
                detail: None,
            });
        }

        Ok(EngineProbe {
            engine: self.id.clone(),
            installed: false,
            sign_in: ProbeSignIn::Unknown,
            executable: None,
            version: None,
            detail: Some(format!(
                "{} executable not found on PATH",
                self.display_name()
            )),
        })
    }

    fn build_spawn_spec(
        &self,
        req: &SpawnRequest,
        bundle: &InjectionBundle,
        probe: &EngineProbe,
    ) -> Result<SpawnSpec, SupervisorError> {
        if !probe.is_usable() {
            return Err(SupervisorError::new(
                codes::SUP_ENGINE_UNAVAILABLE,
                format!(
                    "engine '{}' is not usable ({})",
                    self.id,
                    probe.detail.as_deref().unwrap_or("missing or signed out")
                ),
            ));
        }

        let Some(program) = probe.executable.clone() else {
            let hint = if self.id == EngineId::Cursor {
                "Cursor IDE does not expose a spawnable CLI here; use `oah checkin --multiplexer cursor` instead"
            } else {
                "no spawnable executable found for engine"
            };
            return Err(SupervisorError::new(
                codes::SUP_ENGINE_UNAVAILABLE,
                format!("engine '{}': {hint}", self.id),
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
        let mut args: Vec<String> = Vec::new();

        match self.id {
            EngineId::Claude => {
                args.push(String::from("-p"));
                args.push(prompt);
                args.push(String::from("--effort"));
                args.push(effective_effort.clone());
                if let Some(ref model) = req.model {
                    args.push(String::from("--model"));
                    args.push(model.clone());
                }
            }
            EngineId::Codex => {
                args.push(String::from("exec"));
                args.push(String::from("-c"));
                args.push(format!("model_reasoning_effort=\"{effective_effort}\""));
                if let Some(ref model) = req.model {
                    args.push(String::from("-m"));
                    args.push(model.clone());
                }
                args.push(prompt);
            }
            EngineId::Antigravity => {
                args.push(String::from("--effort"));
                args.push(effective_effort.clone());
                if let Some(ref model) = req.model {
                    args.push(String::from("--model"));
                    args.push(model.clone());
                }
                args.push(String::from("-p"));
                args.push(prompt);
                env.insert(
                    String::from("OAH_ANTIGRAVITY_EFFORT"),
                    effective_effort.clone(),
                );
            }
            EngineId::Gemini => {
                args.push(String::from("-p"));
                args.push(prompt);
                args.push(String::from("--effort"));
                args.push(effective_effort.clone());
                if let Some(ref model) = req.model {
                    args.push(String::from("--model"));
                    args.push(model.clone());
                }
                env.insert(String::from("OAH_GEMINI_EFFORT"), effective_effort.clone());
            }
            EngineId::Opencode => {
                args.push(String::from("run"));
                args.push(String::from("--variant"));
                args.push(effective_effort.clone());
                if let Some(ref model) = req.model {
                    args.push(String::from("--model"));
                    args.push(model.clone());
                }
                args.push(prompt);
            }
            EngineId::Copilot => {
                args.push(String::from("-p"));
                args.push(prompt);
                if let Some(ref model) = req.model {
                    args.push(String::from("--model"));
                    args.push(model.clone());
                }
                env.insert(String::from("OAH_COPILOT_EFFORT"), effective_effort.clone());
            }
            EngineId::Cursor => {
                args.push(String::from("-p"));
                args.push(prompt);
                env.insert(String::from("OAH_CURSOR_EFFORT"), effective_effort.clone());
            }
            EngineId::Grok => {
                args.push(String::from("--non-interactive"));
                args.push(String::from("--effort"));
                args.push(effective_effort.clone());
                if let Some(ref model) = req.model {
                    args.push(String::from("--model"));
                    args.push(model.clone());
                }
                args.push(prompt);
                env.insert(String::from("OAH_GROK_EFFORT"), effective_effort.clone());
            }
            EngineId::Custom(_) => {
                return Err(SupervisorError::invalid_request(
                    "custom engine must use CustomEngineAdapter",
                ));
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

pub(super) fn resolve_spawn_cwd(req: &SpawnRequest) -> Result<PathBuf, SupervisorError> {
    let dir: &Path = req.worktree.as_deref().unwrap_or(&req.project_root);
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(SupervisorError::invalid_request(format!(
            "worker working directory does not exist or is not absolute: {}",
            dir.display()
        )));
    }
    Ok(dir.to_path_buf())
}
