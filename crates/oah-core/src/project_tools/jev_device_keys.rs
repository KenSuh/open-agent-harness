#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use super::runner::RunnerError;
use crate::Error;
use crate::dto::{JevDeviceKey, JevDeviceReply, JevInput, JevKeyState, JevResult};
use crate::paths::Env;
use crate::tasks::CancelToken;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const KEY_NAME: &str = "TYPESAFE_API_KEY";
#[cfg(any(target_os = "macos", windows))]
const SERVICE: &str = "oah";
const VALUE_LIMIT: usize = 1024;

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= VALUE_LIMIT && key.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Handle the three device key requests without opening a project or using the packaged runner.
/// Only an explicit store or delete request changes the credential slot.
pub fn device_key_action(
    env: &Env,
    cancel: &CancelToken,
    input: &JevInput,
) -> Result<JevDeviceReply, Error> {
    cancel.check()?;
    #[cfg(target_os = "macos")]
    let store = macos::MacKeychain::system(env, cancel);
    #[cfg(windows)]
    let store = windows::WindowsCredentials::system();
    #[cfg(not(any(target_os = "macos", windows)))]
    let store = NoKeychain;
    key_action(input, env, &store).map_err(Into::into)
}

struct Secret(Zeroizing<String>);

impl Secret {
    fn matches(&self, input: &str) -> bool {
        self.0.as_bytes().ct_eq(input.as_bytes()).into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotError {
    Device(JevDeviceKey),
    #[cfg(any(target_os = "macos", test))]
    Invalid,
    #[cfg(any(target_os = "macos", test))]
    Cancelled,
}

impl SlotError {
    fn mutation_status(self) -> &'static str {
        match self {
            Self::Device(JevDeviceKey::Locked) => "locked",
            Self::Device(JevDeviceKey::Denied) => "denied",
            Self::Device(JevDeviceKey::Unsupported) => "unsupported",
            #[cfg(any(target_os = "macos", test))]
            Self::Invalid => "invalid",
            _ => "error",
        }
    }
}

#[derive(Clone, Copy)]
struct Written {
    replaced: bool,
}

trait DeviceStore {
    fn read(&self) -> Result<Secret, SlotError>;
    fn write(&self, key: &str) -> Result<Written, SlotError>;
    fn remove(&self) -> Result<(), SlotError>;
}

fn key_action(
    input: &JevInput,
    env: &Env,
    store: &impl DeviceStore,
) -> Result<JevDeviceReply, RunnerError> {
    let result = match input {
        JevInput::KeyState => {
            let device = match store.read() {
                Ok(_) => JevDeviceKey::Present,
                Err(SlotError::Device(state)) => state,
                #[cfg(any(target_os = "macos", test))]
                Err(SlotError::Cancelled) => {
                    return Err(RunnerError::Cancelled {
                        may_have_changed: false,
                    });
                }
                #[cfg(any(target_os = "macos", test))]
                Err(SlotError::Invalid) => JevDeviceKey::Error,
            };
            JevResult {
                key_state: Some(JevKeyState {
                    environment: env.non_empty(KEY_NAME).is_some(),
                    device,
                }),
                ..reply(true, "ok")
            }
        }
        JevInput::StoreKey { key } => {
            if !valid_key(key) {
                return Err(RunnerError::Request);
            }
            match store.write(key) {
                Ok(written) => match store.read() {
                    Ok(saved) if saved.matches(key) => {
                        reply(true, if written.replaced { "updated" } else { "added" })
                    }
                    Ok(_) | Err(SlotError::Device(JevDeviceKey::Missing)) => {
                        reply(false, "unconfirmed")
                    }
                    Err(error) => mutation_refusal(error)?,
                },
                Err(error) => mutation_refusal(error)?,
            }
        }
        JevInput::DeleteKey => match store.remove() {
            Ok(()) => reply(true, "removed"),
            Err(SlotError::Device(JevDeviceKey::Missing)) => reply(true, "missing"),
            Err(error) => mutation_refusal(error)?,
        },
        _ => return Err(RunnerError::Request),
    };
    Ok(JevDeviceReply {
        action: input.action(),
        result,
    })
}

fn mutation_refusal(error: SlotError) -> Result<JevResult, RunnerError> {
    #[cfg(any(target_os = "macos", test))]
    if error == SlotError::Cancelled {
        return Err(RunnerError::Cancelled {
            may_have_changed: true,
        });
    }
    Ok(reply(false, error.mutation_status()))
}

fn reply(ok: bool, status: &'static str) -> JevResult {
    JevResult {
        ok,
        status: status.into(),
        destination: None,
        consent: None,
        scopes: None,
        auto_enabled: None,
        active_scopes: None,
        token: None,
        key_state: None,
        source: None,
        requests: None,
        timeout_seconds: None,
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
struct NoKeychain;

#[cfg(not(any(target_os = "macos", windows)))]
impl DeviceStore for NoKeychain {
    fn read(&self) -> Result<Secret, SlotError> {
        Err(SlotError::Device(JevDeviceKey::Unsupported))
    }
    fn write(&self, _: &str) -> Result<Written, SlotError> {
        Err(SlotError::Device(JevDeviceKey::Unsupported))
    }
    fn remove(&self) -> Result<(), SlotError> {
        Err(SlotError::Device(JevDeviceKey::Unsupported))
    }
}

#[cfg(test)]
mod tests;
