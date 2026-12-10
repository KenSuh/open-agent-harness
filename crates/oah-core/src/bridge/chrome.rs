use super::{BridgeError, browser, setup::Phase, workers::Scope};
use crate::paths::{self, Env};
use crate::proc::background_command;
use crate::proc::resolve::{self, Resolution, Rule};
use crate::tasks::CancelToken;
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

const MODULE: &str = "src/chrome-autoconnect.mjs";
const SHA: &str = "60a820fd04273f3d4aa43cc87b74316ea3ca87cfdfa1d46471144fac3ef47f9c";
const RUNNER: &str = include_str!("chrome.mjs");
const MAX_ANSWER: u64 = 512 * 1024;
const CANCEL_DRAIN_LIMIT: Duration = Duration::from_secs(2);

pub(super) fn compatible_checkout(path: &Path) -> Result<PathBuf, BridgeError> {
    if !path.is_absolute() {
        return Err(BridgeError::invalid(
            "Use an absolute Bridge on Gemini folder.",
        ));
    }
    #[cfg(windows)]
    if !local_drive(path) {
        return Err(BridgeError::invalid(
            "Choose a Bridge on Gemini folder on this device.",
        ));
    }
    let checkout = paths::canonical_folder(path)?;
    #[cfg(windows)]
    if !local_drive(&checkout) {
        return Err(BridgeError::invalid(
            "Choose a Bridge on Gemini folder on this device.",
        ));
    }
    if checkout.to_str().is_none() {
        return Err(BridgeError::invalid(
            "The Bridge on Gemini folder must be valid Unicode.",
        ));
    }
    let (file, metadata) = crate::fsx::open_regular(&checkout.join(MODULE))
        .map_err(|_| BridgeError::invalid("Cannot read the Bridge on Gemini Chrome adapter."))?;
    let mut data = Vec::new();
    file.take(65_537)
        .read_to_end(&mut data)
        .map_err(BridgeError::io)?;
    if metadata.len() > 65_536 || crate::fsx::Fingerprint::of(&data).to_hex() != SHA {
        return Err(BridgeError::invalid(
            "The local Chrome adapter differs from supported Bridge on Gemini commit 8ecf68f2979c.",
        ));
    }
    Ok(checkout)
}

#[cfg(windows)]
fn local_drive(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
    )
}

pub(super) fn discover_checkout(env: &Env) -> Result<PathBuf, BridgeError> {
    let home = paths::user_home(env)?;
    ["Projects/bridge-on-gemini", "bridge-on-gemini"]
        .into_iter()
        .find_map(|folder| compatible_checkout(&home.join(folder)).ok())
        .ok_or_else(|| BridgeError::invalid("Choose your installed Bridge on Gemini checkout."))
}

pub(super) fn node(env: &Env) -> Result<PathBuf, BridgeError> {
    if let Resolution::Found(node) = resolve::resolve(env, "node", Rule::host())
        && node.argv.len() == 1
    {
        return Ok(node.source);
    }
    Err(BridgeError::invalid(
        "Install Node.js 22 or newer and make node available on PATH.",
    ))
}

pub(super) struct Ask<'a> {
    pub checkout: &'a Path,
    pub device: &'a Path,
    pub generation: u64,
    pub question: &'a str,
    pub deep_research: bool,
    pub worker_scope: Option<&'a Scope>,
}

#[derive(Deserialize, serde::Serialize)]
pub(super) struct Answer {
    response: Option<String>,
    reason: Option<String>,
    phase: Option<Phase>,
}

pub(super) struct Client {
    checkout: PathBuf,
    generation: u64,
    worker: Child,
    input: SyncSender<Packet>,
    answers: Receiver<Answer>,
}

struct Packet {
    bytes: Vec<u8>,
    cancel: CancelToken,
    written: SyncSender<bool>,
}

impl Client {
    pub(super) fn start(env: &Env, checkout: &Path, generation: u64) -> Result<Self, BridgeError> {
        let program = node(env)?;
        let home = paths::user_home(env)?;
        let env_vars = [
            "HOME",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "SystemRoot",
            "WINDIR",
        ]
        .into_iter()
        .filter_map(|name| env.var(name).map(|value| (name, value)));
        let mut worker = background_command(&program)
            .args(["--input-type=module", "--eval", RUNNER])
            .current_dir(home)
            .env_clear()
            .envs(env_vars)
            .env("BRIDGE_NO_AUTO_OPEN", "1")
            .env("CHROME_DEVTOOLS_ACTIVE_PORT", browser::endpoint_file(env)?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| transport_error("The local Chrome adapter could not start."))?;
        let mut stdin = worker.stdin.take().expect("piped adapter stdin");
        let output = worker.stdout.take().expect("piped adapter stdout");
        let (input, packets) = mpsc::sync_channel::<Packet>(1);
        std::thread::spawn(move || {
            for packet in packets {
                let send = !packet.cancel.is_cancelled();
                if (send && stdin.write_all(&packet.bytes).is_err())
                    || packet.written.try_send(send).is_err()
                {
                    break;
                }
            }
        });
        let (sender, answers) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            let mut line = Vec::new();
            loop {
                line.clear();
                let Ok(size) = (&mut output)
                    .take(MAX_ANSWER + 1)
                    .read_until(b'\n', &mut line)
                else {
                    break;
                };
                if size == 0 || size as u64 > MAX_ANSWER {
                    break;
                }
                let Ok(answer) = serde_json::from_slice(&line) else {
                    break;
                };
                if sender.try_send(answer).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            checkout: checkout.into(),
            generation,
            worker,
            input,
            answers,
        })
    }

    pub(super) fn usable(&mut self, checkout: &Path, generation: u64) -> bool {
        self.checkout == checkout
            && self.generation == generation
            && matches!(self.worker.try_wait(), Ok(None))
    }

    pub(super) fn ask(
        &mut self,
        request: Ask<'_>,
        cancel: &CancelToken,
    ) -> Result<Answer, BridgeError> {
        let input = json!({
            "action": "ask",
            "adapter": request.checkout.join(MODULE),
            "checkout": request.checkout,
            "sha": SHA,
            "device": request.device,
            "generation": request.generation,
            "prompt": request.question,
            "deepResearch": request.deep_research,
            "reuseOnly": request.worker_scope.is_some(),
            "workerScope": request.worker_scope,
        });
        let budget = if request.deep_research { 1_900 } else { 260 };
        self.exchange(input, cancel, budget)
    }

    pub(super) fn check(
        &mut self,
        device: &Path,
        cancel: &CancelToken,
    ) -> Result<Answer, BridgeError> {
        let input = json!({
            "action":"check",
            "adapter": self.checkout.join(MODULE),
            "checkout": self.checkout,
            "sha": SHA,
            "device": device,
            "generation": self.generation,
        });
        self.exchange(input, cancel, 65)
    }

    fn exchange(
        &mut self,
        input: serde_json::Value,
        cancel: &CancelToken,
        budget: u64,
    ) -> Result<Answer, BridgeError> {
        let deadline = Instant::now() + Duration::from_secs(budget);
        if cancel.is_cancelled() {
            return Ok(Answer::cancelled());
        }
        let mut bytes = serde_json::to_vec(&input)
            .map_err(|_| BridgeError::invalid("The bridge request cannot be encoded."))?;
        bytes.push(b'\n');
        let completion = self.queue(bytes, cancel)?;
        match wait(&completion, cancel, deadline) {
            Ok(true) => {}
            Ok(false) => return Ok(Answer::cancelled()),
            Err(_) if cancel.is_cancelled() => return self.cancel_exchange(Some(&completion)),
            Err(error) => return Err(error),
        }
        match wait(&self.answers, cancel, deadline) {
            Err(_) if cancel.is_cancelled() || Instant::now() >= deadline => {
                self.cancel_exchange(None)
            }
            result => result,
        }
    }

    fn queue(&self, bytes: Vec<u8>, cancel: &CancelToken) -> Result<Receiver<bool>, BridgeError> {
        let (written, completion) = mpsc::sync_channel(1);
        self.input
            .try_send(Packet {
                bytes,
                cancel: cancel.clone(),
                written,
            })
            .map_err(|_| request_ended())?;
        Ok(completion)
    }

    fn cancel_exchange(&self, delivery: Option<&Receiver<bool>>) -> Result<Answer, BridgeError> {
        let deadline = Instant::now() + CANCEL_DRAIN_LIMIT;
        let cleanup = CancelToken::new();
        if let Some(delivery) = delivery
            && !wait(delivery, &cleanup, deadline)?
        {
            return Ok(Answer::cancelled());
        }
        let completion = self.queue(b"{\"action\":\"cancel\"}\n".to_vec(), &cleanup)?;
        wait(&completion, &cleanup, deadline)?;
        wait(&self.answers, &cleanup, deadline)?;
        Ok(Answer::cancelled())
    }
}

fn wait<T>(
    receiver: &Receiver<T>,
    cancel: &CancelToken,
    deadline: Instant,
) -> Result<T, BridgeError> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if cancel.is_cancelled() || remaining.is_zero() {
            return Err(request_ended());
        }
        match receiver.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(value) => return Ok(value),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return Err(request_ended()),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.worker.kill();
        let _ = self.worker.wait();
    }
}

impl Answer {
    fn cancelled() -> Self {
        Self {
            response: None,
            reason: Some("cancelled".into()),
            phase: None,
        }
    }

    pub(super) fn setup_phase(self) -> Result<Phase, BridgeError> {
        match self.phase {
            Some(phase) => Ok(phase),
            None => self.response().map(|_| Phase::GeminiSignInUnverified),
        }
    }

    pub(super) fn end_connection(&self) -> bool {
        matches!(self.reason.as_deref(), Some("node" | "adapter" | "off"))
    }

    pub(super) fn response(self) -> Result<String, BridgeError> {
        if let Some(response) = self.response {
            return Ok(response);
        }
        Err(transport_error(match self.reason.as_deref() {
            Some("node") => "Use Node.js 22 or newer.",
            Some("adapter") => {
                "The local Chrome adapter changed. Select a compatible checkout in Settings."
            }
            Some("off") => "Gemini Bridge was turned off or reconfigured.",
            Some("sign_in") => "Open Gemini in Chrome and verify that you are signed in.",
            Some("approval_required") => {
                "Connect Chrome in OAH Desktop or from a verified local terminal before asking from a worker."
            }
            Some("worker_revoked") => {
                "The project's Gemini Bridge worker permission was withdrawn."
            }
            Some("cancelled") => "The local Gemini Bridge request ended.",
            Some("debugging") => {
                "Open Chrome's remote debugging settings and enable local debugging."
            }
            _ => {
                "Open Gemini in Chrome, enable local remote debugging, and check Chrome's approval prompt."
            }
        }))
    }
}

fn request_ended() -> BridgeError {
    transport_error("The local Chrome request could not finish.")
}

fn transport_error(text: &str) -> BridgeError {
    BridgeError::Refused("OAH_BRIDGE_CHROME", text.into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn stalled_adapter_input_respects_the_request_deadline() {
        let home = tempfile::tempdir().unwrap();
        let node = home.path().join("node");
        std::fs::write(&node, "#!/bin/sh\nexec /bin/sleep 5\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
        let env = Env::new(home.path())
            .unwrap()
            .with("HOME", home.path())
            .with("PATH", home.path());
        let mut client = Client::start(&env, home.path(), 1).unwrap();

        let started = Instant::now();
        let packet = json!({ "prompt": "x".repeat(512 * 1024) });
        let result = client.exchange(packet, &CancelToken::new(), 1);

        assert!(matches!(
            result,
            Err(BridgeError::Refused("OAH_BRIDGE_CHROME", _))
        ));
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
