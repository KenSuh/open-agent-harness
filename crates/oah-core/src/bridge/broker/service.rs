use super::{Operation, Rejection, Reply, Request, execute, transport};
use crate::bridge::{BridgeError, device_file, read_device, workers::process};
use crate::fsx::{self, Fingerprint};
use crate::paths::{self, Env};
use crate::tasks::CancelToken;
use serde::{Serialize, de::DeserializeOwned};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time;

#[cfg(test)]
mod tests;

const FRAME_LIMIT: u32 = 32 * 1024;
const REPLY_LIMIT: u32 = 513 * 1024;
const QUEUE_LIMIT: usize = 8;
const IO_LIMIT: Duration = Duration::from_secs(4);
const START_LIMIT: Duration = Duration::from_secs(6);
const TICK: Duration = Duration::from_millis(100);

struct Address {
    device_home: PathBuf,
    launcher: PathBuf,
    key: String,
}

impl Address {
    fn resolve(env: &Env) -> Result<Self, BridgeError> {
        let device = device_file(env)?;
        let device_home = paths::canonical_folder(&paths::oah_home(env)?)?;
        let launcher = match read_device(&device)?.registered {
            Some(registration) => PathBuf::from(registration.launcher()),
            None => paths::cli_bin(env)?,
        };
        let launcher = launcher.canonicalize().map_err(BridgeError::io)?;
        let digest = Fingerprint::of(device_home.as_os_str().as_encoded_bytes()).to_hex();
        Ok(Self {
            device_home,
            launcher,
            key: format!("v1-{}", &digest[..32]),
        })
    }

    fn launch(&self, env: &Env) -> Result<(), BridgeError> {
        let mut command = crate::proc::background_command(&self.launcher);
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
    let mut connection = match transport::connect(&address.key).await {
        Ok(stream) => stream,
        Err(error) if transport::missing(&error) && request.operation.can_start_broker() => {
            address.launch(env).map_err(|_| Rejection::Unavailable)?;
            time::timeout(START_LIMIT, async {
                loop {
                    match transport::connect(&address.key).await {
                        Ok(stream) => break Ok(stream),
                        Err(error) if transport::missing(&error) => time::sleep(TICK).await,
                        Err(_) => break Err(Rejection::Refused),
                    }
                }
            })
            .await
            .map_err(|_| Rejection::Unavailable)??
        }
        Err(error) if transport::missing(&error) => return Err(Rejection::Disconnected),
        Err(_) => return Err(Rejection::Refused),
    };
    let pid = transport::server_pid(&connection).map_err(|_| Rejection::Refused)?;
    if peer_image(pid).as_deref() != Some(address.launcher.as_path()) {
        return Err(Rejection::Refused);
    }
    write_frame(&mut connection, &request, FRAME_LIMIT)
        .await
        .map_err(|_| Rejection::Unavailable)?;
    read_frame(&mut connection, REPLY_LIMIT)
        .await
        .map_err(|_| Rejection::Unavailable)?
}

pub fn serve_local(env: &Env) -> Result<(), BridgeError> {
    let address = Address::resolve(env)?;
    let image = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(BridgeError::io)?;
    if image != address.launcher {
        return Err(Rejection::Refused.error());
    }
    #[cfg(target_os = "macos")]
    rustix::process::setsid()
        .map_err(io::Error::from)
        .map_err(BridgeError::io)?;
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
                if !read_device(&device).is_ok_and(|state| state.enabled) {
                    return Ok(());
                }
            }
        }
    }
}

async fn handle(mut connection: transport::Server, address: &Address, queue: &mpsc::Sender<Work>) {
    let Ok(pid) = transport::client_pid(&connection) else {
        return;
    };
    let Some(image) = peer_image(pid) else {
        return;
    };
    let cli = image == address.launcher;
    if !cli && !is_desktop_installation(&image, &address.launcher) {
        return;
    }
    let Ok(Ok(request)) = time::timeout(
        IO_LIMIT,
        read_frame::<Request>(&mut connection, FRAME_LIMIT),
    )
    .await
    else {
        return;
    };
    if !cli && !matches!(request.operation, Operation::Check) {
        reply(&mut connection, Err(Rejection::Refused)).await;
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

async fn reply(connection: &mut transport::Server, result: Reply) {
    let _ = time::timeout(IO_LIMIT, async {
        write_frame(connection, &result, REPLY_LIMIT).await?;
        connection.read(&mut [0_u8]).await.map(|_| ())
    })
    .await;
}

fn peer_image(pid: u32) -> Option<PathBuf> {
    process::identity(pid)?.image.canonicalize().ok()
}

fn is_desktop_installation(image: &Path, launcher: &Path) -> bool {
    image
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("oah-desktop"))
        && matching_files(
            &image.with_file_name(format!("oah{}", std::env::consts::EXE_SUFFIX)),
            launcher,
        )
}

fn matching_files(left: &Path, right: &Path) -> bool {
    let (Ok((mut left, left_meta)), Ok((mut right, right_meta))) =
        (fsx::open_regular(left), fsx::open_regular(right))
    else {
        return false;
    };
    if left_meta.len() == 0 || left_meta.len() != right_meta.len() {
        return false;
    }
    let mut left_buf = [0; 16_384];
    let mut right_buf = [0; 16_384];
    let mut remaining = left_meta.len();
    while remaining > 0 {
        let size = remaining.min(left_buf.len() as u64) as usize;
        if left.read_exact(&mut left_buf[..size]).is_err()
            || right.read_exact(&mut right_buf[..size]).is_err()
            || left_buf[..size] != right_buf[..size]
        {
            return false;
        }
        remaining -= size as u64;
    }
    left.read(&mut left_buf[..1]).is_ok_and(|n| n == 0)
        && right.read(&mut right_buf[..1]).is_ok_and(|n| n == 0)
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
