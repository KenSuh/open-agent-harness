use crate::bridge::workers::process::Process;
use std::io;

fn unauthenticated() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Unverified local Bridge peer.",
    )
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{Process, unauthenticated};
    use crate::bridge::workers::process;
    use crate::fsx::{FileLock, LockOptions};
    use std::fs::{self, DirBuilder};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tokio::net::{UnixListener, UnixStream};

    pub(in crate::bridge::broker) type Client = UnixStream;
    pub(in crate::bridge::broker) type Server = UnixStream;

    fn uid() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    fn directory(key: &str) -> PathBuf {
        // A short, fixed parent works for long custom OAH_HOME values and different agent TMPDIRs.
        Path::new("/tmp").join(format!("oah-gemini-{}-{key}", uid()))
    }

    pub(in crate::bridge::broker) struct Listener {
        socket: UnixListener,
        path: PathBuf,
        _lease: FileLock,
    }

    impl Listener {
        pub(in crate::bridge::broker) fn bind(key: &str) -> io::Result<Self> {
            let folder = directory(key);
            match DirBuilder::new().mode(0o700).create(&folder) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            let metadata = fs::symlink_metadata(&folder)?;
            if !metadata.is_dir() || metadata.uid() != uid() || metadata.mode() & 0o077 != 0 {
                return Err(unauthenticated());
            }
            let path = folder.join("bridge.sock");
            let lease = FileLock::acquire(
                &path,
                LockOptions {
                    wait: Duration::ZERO,
                    ..LockOptions::default()
                },
            )
            .map_err(io::Error::other)?;
            match fs::symlink_metadata(&path) {
                Ok(entry) if entry.file_type().is_socket() && entry.uid() == uid() => {
                    fs::remove_file(&path)?;
                }
                Ok(_) => return Err(unauthenticated()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            Ok(Self {
                socket: UnixListener::bind(&path)?,
                path,
                _lease: lease,
            })
        }

        pub(in crate::bridge::broker) async fn accept(&mut self) -> io::Result<Server> {
            loop {
                match self.socket.accept().await {
                    Ok((peer, _)) => return Ok(peer),
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub(in crate::bridge::broker) async fn connect(key: &str) -> io::Result<Client> {
        UnixStream::connect(directory(key).join("bridge.sock")).await
    }

    pub(in crate::bridge::broker) fn peer(stream: &UnixStream) -> io::Result<Process> {
        let peer = stream.peer_cred()?;
        let pid = peer
            .pid()
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 0 && peer.uid() == uid())
            .ok_or_else(unauthenticated)?;
        let socket_uuid = socket_peer_uuid(stream)?;
        let identity = process::identity(pid).ok_or_else(unauthenticated)?;
        if socket_uuid == [0_u8; 16] || Some(socket_uuid) != process::executable_uuid(pid) {
            return Err(unauthenticated());
        }
        Ok(identity)
    }

    fn socket_peer_uuid(stream: &UnixStream) -> io::Result<[u8; 16]> {
        let mut uuid = [0_u8; 16];
        let mut size = uuid.len() as libc::socklen_t;
        // SAFETY: The live socket and writable 16-byte UUID buffer match LOCAL_PEERUUID.
        let result = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERUUID,
                uuid.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        if size as usize != uuid.len() {
            return Err(unauthenticated());
        }
        Ok(uuid)
    }

    pub(in crate::bridge::broker) fn missing(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        )
    }

    pub(in crate::bridge::broker) fn busy(_: &io::Error) -> bool {
        false
    }

    pub(in crate::bridge::broker) use peer as client_peer;
    pub(in crate::bridge::broker) use peer as server_peer;
}

#[cfg(windows)]
mod platform {
    use super::{Process, unauthenticated};
    use crate::bridge::workers::process;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED,
    };
    use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
    use windows_sys::Win32::System::Pipes::{
        GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    };

    pub(in crate::bridge::broker) type Client = NamedPipeClient;
    pub(in crate::bridge::broker) type Server = NamedPipeServer;

    fn name(key: &str) -> String {
        format!(r"\\.\pipe\oah-gemini-{key}")
    }

    pub(in crate::bridge::broker) struct Listener {
        name: String,
        accepting: Server,
    }

    impl Listener {
        pub(in crate::bridge::broker) fn bind(key: &str) -> io::Result<Self> {
            let name = name(key);
            let accepting = ServerOptions::new()
                .reject_remote_clients(true)
                .first_pipe_instance(true)
                .create(&name)?;
            Ok(Self { name, accepting })
        }

        pub(in crate::bridge::broker) async fn accept(&mut self) -> io::Result<Server> {
            loop {
                let connected = match self.accepting.connect().await {
                    Ok(()) => true,
                    Err(error)
                        if pipe_error(&error, ERROR_NO_DATA)
                            || pipe_error(&error, ERROR_BROKEN_PIPE)
                            || pipe_error(&error, ERROR_PIPE_NOT_CONNECTED) =>
                    {
                        false
                    }
                    Err(error) => return Err(error),
                };
                let next = ServerOptions::new()
                    .reject_remote_clients(true)
                    .create(&self.name)?;
                let previous = std::mem::replace(&mut self.accepting, next);
                if connected {
                    return Ok(previous);
                }
            }
        }
    }

    pub(in crate::bridge::broker) async fn connect(key: &str) -> io::Result<Client> {
        ClientOptions::new()
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name(key))
    }

    pub(in crate::bridge::broker) fn server_peer(stream: &Client) -> io::Result<Process> {
        let mut pid = 0;
        // SAFETY: The client owns a live pipe handle and `pid` is a writable DWORD.
        let found = unsafe { GetNamedPipeServerProcessId(stream.as_raw_handle(), &mut pid) };
        verified_peer(found, pid)
    }

    pub(in crate::bridge::broker) fn client_peer(stream: &Server) -> io::Result<Process> {
        let mut pid = 0;
        // SAFETY: The server owns a live pipe handle and `pid` is a writable DWORD.
        let found = unsafe { GetNamedPipeClientProcessId(stream.as_raw_handle(), &mut pid) };
        verified_peer(found, pid)
    }

    fn verified_peer(found: i32, pid: u32) -> io::Result<Process> {
        if found == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 || !crate::fsx::process_uses_current_user(pid)? {
            return Err(unauthenticated());
        }
        process::identity(pid).ok_or_else(unauthenticated)
    }

    pub(in crate::bridge::broker) fn missing(error: &io::Error) -> bool {
        error.kind() == io::ErrorKind::NotFound
    }

    pub(in crate::bridge::broker) fn busy(error: &io::Error) -> bool {
        pipe_error(error, ERROR_PIPE_BUSY)
    }

    fn pipe_error(error: &io::Error, code: u32) -> bool {
        error
            .raw_os_error()
            .and_then(|code| u32::try_from(code).ok())
            == Some(code)
    }
}

pub(super) use platform::{
    Client, Listener, Server, busy, client_peer, connect, missing, server_peer,
};
