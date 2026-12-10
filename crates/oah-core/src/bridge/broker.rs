use super::{
    BridgeError, active_checkout, chrome, device_file, requests, setup::Phase, workers::WorkerGrant,
};
use crate::paths::Env;
use crate::tasks::CancelToken;
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "macos", windows))]
use std::time::Duration;

#[cfg(any(target_os = "macos", windows))]
mod service;
#[cfg(any(target_os = "macos", windows))]
mod transport;

#[cfg(any(target_os = "macos", windows))]
pub use service::{register_desktop, serve_local};

#[cfg(not(any(target_os = "macos", windows)))]
pub fn register_desktop(_: &Env) -> Result<(), BridgeError> {
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn serve_local(_: &Env) -> Result<(), BridgeError> {
    Err(BridgeError::invalid(
        "The local Gemini Bridge requires macOS or Windows.",
    ))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    generation: u64,
    operation: Operation,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Check,
    Ask {
        question: String,
        deep_research: bool,
        worker: Option<WorkerGrant>,
    },
}

impl Operation {
    #[cfg(any(target_os = "macos", windows))]
    fn can_start_broker(&self) -> bool {
        match self {
            Self::Check => true,
            Self::Ask { worker, .. } => worker.is_none(),
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    fn budget(&self) -> Duration {
        Duration::from_secs(match self {
            Self::Check => 75,
            Self::Ask {
                deep_research: true,
                ..
            } => 1_910,
            Self::Ask {
                deep_research: false,
                ..
            } => 270,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Rejection {
    Disconnected,
    Busy,
    Reconfigured,
    StaleBroker,
    Unavailable,
    Refused,
}

impl Rejection {
    fn error(self) -> BridgeError {
        let (code, message) = match self {
            Self::Disconnected => (
                "OAH_BRIDGE_CHROME",
                "Connect Chrome in OAH Desktop or from a verified local terminal before asking from a worker.",
            ),
            Self::Busy => (
                "OAH_BRIDGE_BUSY",
                "The local Gemini Bridge is busy. Try again shortly.",
            ),
            Self::Reconfigured | Self::StaleBroker => (
                "OAH_BRIDGE_OFF",
                "Gemini Bridge was turned off or reconfigured.",
            ),
            Self::Unavailable => (
                "OAH_BRIDGE_CHROME",
                "The local Gemini Bridge could not connect or finish the Chrome request.",
            ),
            Self::Refused => (
                "OAH_BRIDGE_INVALID",
                "The local Gemini Bridge refused the request.",
            ),
        };
        BridgeError::Refused(code, message.into())
    }
}

type Reply = Result<chrome::Answer, Rejection>;

pub(super) fn ask(
    env: &Env,
    generation: u64,
    question: &str,
    deep_research: bool,
    worker: Option<WorkerGrant>,
    cancel: &CancelToken,
) -> Result<String, BridgeError> {
    let request = Request {
        generation,
        operation: Operation::Ask {
            question: question.into(),
            deep_research,
            worker,
        },
    };
    exchange(env, request, cancel)?.response()
}

pub(super) fn check(env: &Env, generation: u64) -> Result<Phase, BridgeError> {
    let request = Request {
        generation,
        operation: Operation::Check,
    };
    exchange(env, request, &CancelToken::new())?.setup_phase()
}

fn exchange(
    env: &Env,
    request: Request,
    cancel: &CancelToken,
) -> Result<chrome::Answer, BridgeError> {
    #[cfg(any(target_os = "macos", windows))]
    let reply = service::exchange(env, request, cancel);
    #[cfg(not(any(target_os = "macos", windows)))]
    let reply = execute(env, &mut None, request, cancel);
    reply.map_err(Rejection::error)
}

fn execute(
    env: &Env,
    client: &mut Option<chrome::Client>,
    request: Request,
    cancel: &CancelToken,
) -> Reply {
    if cancel.is_cancelled() {
        return Err(Rejection::Unavailable);
    }
    let (checkout, generation) = active_checkout(env).map_err(|_| Rejection::Reconfigured)?;
    if request.generation != generation {
        return Err(Rejection::Reconfigured);
    }
    let device = device_file(env).map_err(|_| Rejection::Unavailable)?;
    let reuse_only = match &request.operation {
        Operation::Check => false,
        Operation::Ask { worker, .. } => {
            if worker
                .as_ref()
                .is_some_and(|grant| !grant.still_allowed(env, &device))
            {
                return Err(Rejection::Refused);
            }
            worker.is_some()
        }
    };
    if !client
        .as_mut()
        .is_some_and(|client| client.usable(&checkout, generation))
    {
        *client = None;
        if reuse_only {
            return Err(Rejection::Disconnected);
        }
        *client = Some(
            chrome::Client::start(env, &checkout, generation)
                .map_err(|_| Rejection::Unavailable)?,
        );
    }
    let Some(active) = client.as_mut() else {
        return Err(Rejection::Unavailable);
    };
    let response = match request.operation {
        Operation::Check => active.check(&device, cancel),
        Operation::Ask {
            question,
            deep_research,
            worker,
        } => {
            let question =
                requests::validate_question(&question).map_err(|_| Rejection::Refused)?;
            active.ask(
                chrome::Ask {
                    checkout: &checkout,
                    device: &device,
                    generation,
                    question,
                    deep_research,
                    worker_scope: worker.as_ref().map(WorkerGrant::scope),
                },
                cancel,
            )
        }
    };
    if response.is_err() || response.as_ref().is_ok_and(chrome::Answer::end_connection) {
        *client = None;
    }
    response.map_err(|_| Rejection::Unavailable)
}
