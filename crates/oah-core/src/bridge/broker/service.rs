use super::{Operation, Rejection, Reply, Request, execute, transport};
use crate::bridge::{BridgeError, Device, device_file, read_device, workers::process};
use crate::fsx::{self, Fingerprint};
use crate::paths::{self, Env};
use crate::tasks::CancelToken;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time;

#[cfg(test)]
mod tests;

const FRAME_LIMIT: u32 = 256 * 1024;
const REPLY_LIMIT: u32 = 513 * 1024;
const QUEUE_LIMIT: usize = 8;
const IO_LIMIT: Duration = Duration::from_secs(4);
const START_LIMIT: Duration = Duration::from_secs(6);
const TICK: Duration = Duration::from_millis(100);

#[derive(Clone, PartialEq, Eq)]
struct Launcher {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
}

impl Launcher {
    fn resolve(env: &Env, device: &Device) -> Result<Self, BridgeError> {
        let path = match &device.registered {
            Some(registration) => PathBuf::from(registration.launcher()),
            None => paths::cli_bin(env)?,
        };
        let path = path.canonicalize().map_err(BridgeError::io)?;
        let metadata = path.metadata().map_err(BridgeError::io)?;
        Ok(Self {
            path,
            bytes: metadata.len(),
            modified: metadata.modified().map_err(BridgeError::io)?,
        })
    }

    fn unchanged(&self) -> bool {
        self.path.metadata().is_ok_and(|metadata| {
            metadata.len() == self.bytes
                && metadata
                    .modified()
                    .is_ok_and(|modified| modified == self.modified)
        })
    }

    fn daemon(&self, home: &Path) -> PathBuf {
        if !cfg!(windows) {
            return self.path.clone();
        }
        let mut identity = self.path.as_os_str().as_encoded_bytes().to_vec();
        identity.extend_from_slice(format!("{}:{:?}", self.bytes, self.modified).as_bytes());
        let stamp = Fingerprint::of(&identity).to_hex();
        home.join("gemini-bridge-runtime").join(format!(
            "oah-{}-{}.exe",
            crate::VERSION,
            &stamp[..24]
        ))
    }
}

#[derive(Clone)]
struct Address {
    device_home: PathBuf,
    launcher: Launcher,
    daemon: PathBuf,
    generation: u64,
    key: String,
}

impl Address {
    fn resolve(env: &Env) -> Result<Self, BridgeError> {
        let device = device_file(env)?;
        let device_home = paths::oah_home(env)?
            .canonicalize()
            .map_err(BridgeError::io)?;
        let state = read_device(&device)?;
        let launcher = Launcher::resolve(env, &state)?;
        let daemon = launcher.daemon(&device_home);
        let digest = Fingerprint::of(device_home.as_os_str().as_encoded_bytes()).to_hex();
        Ok(Self {
            device_home,
            launcher,
            daemon,
            generation: state.generation,
            key: format!("v1-{}", &digest[..32]),
        })
    }

    fn launch(&self, env: &Env) -> Result<(), BridgeError> {
        #[cfg(windows)]
        self.stage_windows_daemon()?;
        let mut command = crate::proc::background_command(&self.daemon);
        let mut child = command
            .args(["bridge", "serve-local", "--device"])
            .arg(&self.device_home)
            .current_dir(paths::user_home(env)?)
            .env_clear()
            .envs(
                [
                    "PATH",
                    "PATHEXT",
                    "HOME",
                    "USERPROFILE",
                    "LOCALAPPDATA",
                    "APPDATA",
                    "SystemRoot",
                    "WINDIR",
                ]
                .into_iter()
                .filter_map(|name| env.var(name).map(|value| (name, value))),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(BridgeError::io)?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    #[cfg(windows)]
    fn stage_windows_daemon(&self) -> Result<(), BridgeError> {
        use crate::fsx::{FileLock, LockOptions};
        use std::convert::Infallible;

        let folder = self.daemon.parent().expect("daemon has a directory");
        std::fs::create_dir_all(folder).map_err(BridgeError::io)?;
        let _lock = FileLock::acquire(&self.daemon, LockOptions::default())?;
        let (source, _) = fsx::read_regular_optional(&self.launcher.path)?
            .ok_or_else(|| Rejection::Unavailable.error())?;
        if fsx::read_regular_optional(&self.daemon)?
            .is_some_and(|(installed, _)| installed == source)
        {
            return Ok(());
        }
        fsx::publish_executable(&self.daemon, &source, |_| Ok::<(), Infallible>(()))?
            .unwrap_or_else(|never| match never {});
        Ok(())
    }

    fn still_current(&self, env: &Env, device: &Path) -> bool {
        read_device(device).is_ok_and(|state| {
            state.enabled
                && state.generation == self.generation
                && Launcher::resolve(env, &state).is_ok_and(|launcher| launcher == self.launcher)
        })
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct DesktopPeer {
    pid: u32,
    created: u64,
    image: PathBuf,
}

impl DesktopPeer {
    fn from_process(process: &process::Process) -> io::Result<Self> {
        Ok(Self {
            pid: process.pid,
            created: process.created,
            image: process.image.canonicalize()?,
        })
    }

    fn receipt_path(home: &Path) -> PathBuf {
        home.join("gemini-bridge-desktop.json")
    }

    fn registered(&self, home: &Path) -> bool {
        let Ok((file, _)) = fsx::open_regular(&Self::receipt_path(home)) else {
            return false;
        };
        serde_json::from_reader::<_, Self>(file.take(u64::from(FRAME_LIMIT)))
            .is_ok_and(|receipt| receipt == *self)
    }
}

pub fn register_desktop(env: &Env) -> Result<(), BridgeError> {
    let home = paths::oah_home(env)?;
    let process =
        process::identity(std::process::id()).ok_or_else(|| Rejection::Refused.error())?;
    let peer = DesktopPeer::from_process(&process).map_err(BridgeError::io)?;
    if !peer
        .image
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("oah-desktop"))
    {
        return Err(Rejection::Refused.error());
    }
    std::fs::create_dir_all(&home).map_err(BridgeError::io)?;
    let receipt = DesktopPeer::receipt_path(&home);
    let contents = serde_json::to_vec(&peer).map_err(|_| Rejection::Refused.error())?;
    fsx::write_atomic(&receipt, &contents)?;
    Ok(())
}

struct Work {
    request: Request,
    cancel: CancelToken,
    response: oneshot::Sender<Reply>,
}

struct CancelOnDrop(CancelToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn runtime() -> io::Result<Runtime> {
    Builder::new_current_thread().enable_all().build()
}

pub(super) fn exchange(env: &Env, request: Request, cancel: &CancelToken) -> Reply {
    if cancel.is_cancelled() {
        return Err(Rejection::Unavailable);
    }
    let address = Address::resolve(env).map_err(|_| Rejection::Unavailable)?;
    let runtime = runtime().map_err(|_| Rejection::Unavailable)?;
    runtime.block_on(async {
        tokio::select! {
            biased;
            _ = cancelled(cancel) => Err(Rejection::Unavailable),
            result = time::timeout(request.operation.budget(), call(env, &address, request)) => {
                result.unwrap_or(Err(Rejection::Unavailable))
            },
        }
    })
}

async fn cancelled(token: &CancelToken) {
    while !token.is_cancelled() {
        time::sleep(TICK).await;
    }
}

async fn call(env: &Env, address: &Address, request: Request) -> Reply {
    if request.generation != address.generation {
        return Err(Rejection::Reconfigured);
    }
    let device = device_file(env).map_err(|_| Rejection::Unavailable)?;
    let deadline = time::Instant::now() + START_LIMIT;
    loop {
        if !address.still_current(env, &device) {
            return Err(Rejection::Reconfigured);
        }
        let result = call_once(env, address, &request).await;
        if !matches!(result, Err(Rejection::StaleBroker)) {
            return result;
        }
        if time::Instant::now() >= deadline {
            return Err(Rejection::Reconfigured);
        }
        time::sleep(TICK).await;
    }
}

async fn call_once(env: &Env, address: &Address, request: &Request) -> Reply {
    let mut connection = connect(env, address, request.operation.can_start_broker()).await?;
    let server = time::timeout(IO_LIMIT, transport::server_peer(&mut connection))
        .await
        .map_err(|_| Rejection::Unavailable)?
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::TimedOut => Rejection::Unavailable,
            _ => Rejection::Refused,
        })?;
    if server.image.canonicalize().ok().as_deref() != Some(address.daemon.as_path()) {
        return Err(Rejection::Refused);
    }
    write_frame(&mut connection, request, FRAME_LIMIT)
        .await
        .map_err(|_| Rejection::Unavailable)?;
    read_frame(&mut connection, REPLY_LIMIT)
        .await
        .map_err(|_| Rejection::Unavailable)?
}

async fn connect(
    env: &Env,
    address: &Address,
    may_start: bool,
) -> Result<transport::Client, Rejection> {
    let deadline = time::Instant::now() + START_LIMIT;
    let mut launched = false;
    loop {
        let retry = match transport::connect(&address.key).await {
            Ok(stream) => return Ok(stream),
            Err(error) if transport::busy(&error) => Rejection::Busy,
            Err(error) if transport::missing(&error) => {
                if !may_start {
                    return Err(Rejection::Disconnected);
                }
                if !launched {
                    address.launch(env).map_err(|_| Rejection::Unavailable)?;
                    launched = true;
                }
                Rejection::Unavailable
            }
            Err(_) => return Err(Rejection::Refused),
        };
        if time::Instant::now() >= deadline {
            return Err(retry);
        }
        time::sleep(TICK).await;
    }
}

pub fn serve_local(env: &Env) -> Result<(), BridgeError> {
    let address = Address::resolve(env)?;
    let image = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(BridgeError::io)?;
    if image != address.daemon {
        return Err(Rejection::Refused.error());
    }
    #[cfg(target_os = "macos")]
    if rustix::process::getpgrp() != rustix::process::getpid() {
        rustix::process::setsid()
            .map_err(io::Error::from)
            .map_err(BridgeError::io)?;
    }
    run(env, address)
}

fn run(env: &Env, address: Address) -> Result<(), BridgeError> {
    let browser_env = env.clone();
    let runtime = runtime().map_err(BridgeError::io)?;
    let mut listener = runtime
        .block_on(async { transport::Listener::bind(&address.key) })
        .map_err(BridgeError::io)?;
    let (queue, mut work) = mpsc::channel::<Work>(QUEUE_LIMIT);
    let browser = std::thread::Builder::new()
        .name("oah-gemini-browser".into())
        .spawn(move || {
            let mut client = None;
            while let Some(work) = work.blocking_recv() {
                let result = execute(&browser_env, &mut client, work.request, &work.cancel);
                let _ = work.response.send(result);
            }
        })
        .map_err(BridgeError::io)?;
    let result = runtime.block_on(listen(env, &mut listener, Arc::new(address), queue));
    drop(runtime);
    browser.join().map_err(|_| Rejection::Unavailable.error())?;
    result.map_err(BridgeError::io)
}

async fn listen(
    env: &Env,
    listener: &mut transport::Listener,
    address: Arc<Address>,
    queue: mpsc::Sender<Work>,
) -> io::Result<()> {
    let device = device_file(env).map_err(|_| io::Error::other("Bridge device missing"))?;
    let channels = Arc::new(Semaphore::new(QUEUE_LIMIT + 2));
    let mut state_check = time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            stream = listener.accept() => {
                let stream = stream?;
                if let Ok(permit) = channels.clone().try_acquire_owned() {
                    let (address, queue) = (address.clone(), queue.clone());
                    drop(tokio::spawn(async move {
                        let _permit = permit;
                        handle(stream, &address, &queue).await;
                    }));
                }
            }
            _ = state_check.tick() => {
                if !address.still_current(env, &device) {
                    return Ok(());
                }
            }
        }
    }
}

async fn handle(mut connection: transport::Server, address: &Address, queue: &mpsc::Sender<Work>) {
    let Ok(Ok((cli, request))) =
        time::timeout(IO_LIMIT, authenticated_request(&mut connection, address)).await
    else {
        return;
    };
    if !cli && !matches!(request.operation, Operation::Check) {
        reply(&mut connection, Err(Rejection::Refused)).await;
        return;
    }
    if request.generation != address.generation || !address.launcher.unchanged() {
        reply(&mut connection, Err(Rejection::StaleBroker)).await;
        return;
    }
    let cancel = CancelOnDrop(CancelToken::new());
    let (response, answer) = oneshot::channel();
    let work = Work {
        request,
        cancel: cancel.0.clone(),
        response,
    };
    let result = if queue.try_send(work).is_ok() {
        let mut extra = [0_u8; 1];
        tokio::select! {
            reply = answer => reply.unwrap_or(Err(Rejection::Unavailable)),
            _ = connection.read(&mut extra) => return,
        }
    } else {
        Err(Rejection::Busy)
    };
    reply(&mut connection, result).await;
}

async fn authenticated_request(
    connection: &mut transport::Server,
    address: &Address,
) -> io::Result<(bool, Request)> {
    let peer = peer_at(connection)?;
    let cli = peer.image == address.launcher.path;
    if !cli && !peer.registered(&address.device_home) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let proof = transport::client_proof(connection).await?;
    transport::verify_peer_socket(connection, proof, peer.pid).await?;
    transport::confirm_server(connection).await?;
    let request = read_frame(connection, FRAME_LIMIT).await?;
    transport::verify_peer_socket(connection, proof, peer.pid).await?;
    if peer_at(connection)? != peer {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((cli, request))
}

fn peer_at(connection: &transport::Server) -> io::Result<DesktopPeer> {
    DesktopPeer::from_process(&transport::client_peer(connection)?)
}

async fn reply(connection: &mut transport::Server, result: Reply) {
    let _ = time::timeout(IO_LIMIT, async {
        write_frame(connection, &result, REPLY_LIMIT).await?;
        connection.read(&mut [0_u8]).await.map(|_| ())
    })
    .await;
}

async fn read_frame<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
    limit: u32,
) -> io::Result<T> {
    let size = stream.read_u32().await?;
    if size > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized Bridge frame.",
        ));
    }
    let mut bytes = vec![0; size as usize];
    stream.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

async fn write_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
    limit: u32,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    let size = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    if size > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized Bridge frame.",
        ));
    }
    stream.write_u32(size).await?;
    stream.write_all(&bytes).await
}
