use std::io;

fn unauthenticated() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Unverified local Bridge peer.",
    )
}

#[cfg(target_os = "macos")]
mod platform {
    use super::unauthenticated;
    use crate::fsx::{FileLock, LockOptions};
    use std::fs::{self, DirBuilder};
    use std::io;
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
            self.socket.accept().await.map(|(peer, _)| peer)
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

    pub(in crate::bridge::broker) fn server_pid(stream: &Client) -> io::Result<u32> {
        peer_pid(stream)
    }

    pub(in crate::bridge::broker) fn client_pid(stream: &Server) -> io::Result<u32> {
        peer_pid(stream)
    }

    fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
        let peer = stream.peer_cred()?;
        peer.pid()
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 0 && peer.uid() == uid())
            .ok_or_else(unauthenticated)
    }

    pub(in crate::bridge::broker) fn missing(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        )
    }
}

#[cfg(windows)]
mod platform {
    use super::unauthenticated;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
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
            self.accepting.connect().await?;
            let next = ServerOptions::new()
                .reject_remote_clients(true)
                .create(&self.name)?;
            Ok(std::mem::replace(&mut self.accepting, next))
        }
    }

    pub(in crate::bridge::broker) async fn connect(key: &str) -> io::Result<Client> {
        ClientOptions::new()
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name(key))
    }

    pub(in crate::bridge::broker) fn server_pid(stream: &Client) -> io::Result<u32> {
        let mut pid = 0;
        // SAFETY: The client owns a live pipe handle and `pid` is a writable DWORD.
        let found = unsafe { GetNamedPipeServerProcessId(stream.as_raw_handle(), &mut pid) };
        verified_pid(found, pid)
    }

    pub(in crate::bridge::broker) fn client_pid(stream: &Server) -> io::Result<u32> {
        let mut pid = 0;
        // SAFETY: The server owns a live pipe handle and `pid` is a writable DWORD.
        let found = unsafe { GetNamedPipeClientProcessId(stream.as_raw_handle(), &mut pid) };
        verified_pid(found, pid)
    }

    fn verified_pid(found: i32, pid: u32) -> io::Result<u32> {
        if found == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 || !crate::fsx::process_uses_current_user(pid)? {
            return Err(unauthenticated());
        }
        Ok(pid)
    }

    pub(in crate::bridge::broker) fn missing(error: &io::Error) -> bool {
        error.kind() == io::ErrorKind::NotFound
            || error.raw_os_error() == i32::try_from(ERROR_PIPE_BUSY).ok()
    }
}

pub(super) use platform::{Listener, Server, client_pid, connect, missing, server_pid};
