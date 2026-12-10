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
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::time;

    pub(in crate::bridge::broker) type Client = UnixStream;
    pub(in crate::bridge::broker) type Server = UnixStream;

    const SHARED_SOCKET_LIMIT: Duration = Duration::from_millis(250);
    const SHARED_SOCKET_BACKOFF: Duration = Duration::from_millis(5);

    #[derive(Clone, Copy)]
    pub(in crate::bridge::broker) struct ClientProof(RawFd);

    impl ClientProof {
        fn parse(fd: RawFd) -> io::Result<Self> {
            if fd <= libc::STDERR_FILENO {
                return Err(unauthenticated());
            }
            Ok(Self(fd))
        }
    }

    enum SocketState {
        Invalid,
        Exclusive,
        Shared,
    }

    unsafe extern "C" {
        fn oah_macos_connected_socket_state(
            socket: RawFd,
            peer_pid: libc::pid_t,
            peer_fd: RawFd,
        ) -> libc::c_int;
    }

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

    pub(in crate::bridge::broker) fn client_peer(stream: &Server) -> io::Result<Process> {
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

    pub(in crate::bridge::broker) async fn server_peer(stream: &mut Client) -> io::Result<Process> {
        stream.write_i32(stream.as_raw_fd()).await?;
        let proof = client_proof(stream).await?;
        let peer = client_peer(stream)?;
        verify_peer_socket(stream, proof, peer.pid).await?;
        let current = client_peer(stream)?;
        if current.pid != peer.pid || current.created != peer.created || current.image != peer.image
        {
            return Err(unauthenticated());
        }
        Ok(current)
    }

    pub(in crate::bridge::broker) async fn client_proof(
        stream: &mut Server,
    ) -> io::Result<ClientProof> {
        ClientProof::parse(stream.read_i32().await?)
    }

    pub(in crate::bridge::broker) async fn confirm_server(stream: &mut Server) -> io::Result<()> {
        stream.write_i32(stream.as_raw_fd()).await
    }

    pub(in crate::bridge::broker) async fn verify_peer_socket(
        stream: &impl AsRawFd,
        proof: ClientProof,
        pid: u32,
    ) -> io::Result<()> {
        let pid = libc::pid_t::try_from(pid).map_err(|_| unauthenticated())?;
        time::timeout(SHARED_SOCKET_LIMIT, async {
            loop {
                match connected_socket_state(stream.as_raw_fd(), pid, proof) {
                    SocketState::Exclusive => return Ok(()),
                    SocketState::Invalid => return Err(unauthenticated()),
                    SocketState::Shared => time::sleep(SHARED_SOCKET_BACKOFF).await,
                }
            }
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
    }

    fn connected_socket_state(socket: RawFd, pid: libc::pid_t, peer: ClientProof) -> SocketState {
        // SAFETY: The C helper takes scalars and allocates each libproc buffer itself.
        let state = unsafe { oah_macos_connected_socket_state(socket, pid, peer.0) };
        match state {
            1 => SocketState::Exclusive,
            2 => SocketState::Shared,
            _ => SocketState::Invalid,
        }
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

    #[cfg(test)]
    mod tests {
        use super::{
            ClientProof, client_peer, client_proof, confirm_server, server_peer, verify_peer_socket,
        };
        use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};
        use std::io;
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixStream;
        use std::process::Command;
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{UnixListener, UnixStream as AsyncStream};
        use tokio::time::{sleep, timeout};

        #[tokio::test]
        async fn macos_requires_the_exclusive_connected_peer_descriptor() {
            let pid = std::process::id();
            let (local, peer) = UnixStream::pair().unwrap();
            let (_other_local, other_peer) = UnixStream::pair().unwrap();
            let proof = ClientProof::parse(peer.as_raw_fd()).unwrap();
            let wrong_peer = ClientProof::parse(other_peer.as_raw_fd()).unwrap();

            verify_peer_socket(&local, proof, pid).await.unwrap();
            assert_eq!(
                verify_peer_socket(&local, wrong_peer, pid)
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied,
            );
            for fd in -1..=2 {
                assert!(ClientProof::parse(fd).is_err());
            }

            let original = fcntl_getfd(&peer).unwrap();
            fcntl_setfd(&peer, original & !FdFlags::CLOEXEC).unwrap();
            let without_cloexec = verify_peer_socket(&local, proof, pid).await;
            fcntl_setfd(&peer, original).unwrap();
            assert_eq!(
                without_cloexec.unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }

        #[tokio::test]
        async fn macos_waits_for_exclusive_peer_socket() {
            let pid = std::process::id();
            let (local, peer) = UnixStream::pair().unwrap();
            let proof = ClientProof::parse(peer.as_raw_fd()).unwrap();
            let duplicate = peer.try_clone().unwrap();
            let release = async move {
                sleep(Duration::from_millis(25)).await;
                drop(duplicate);
            };
            let (recheck, ()) = tokio::join!(verify_peer_socket(&local, proof, pid), release);
            recheck.unwrap();

            let _persistent_duplicate = peer.try_clone().unwrap();
            assert_eq!(
                verify_peer_socket(&local, proof, pid)
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::TimedOut,
            );
        }

        #[tokio::test]
        async fn macos_authenticates_distinct_peer_processes() {
            const CHILD_SOCKET: &str = "OAH_TEST_MACOS_PEER_AUTH_SOCKET";
            const DEADLINE: Duration = Duration::from_secs(10);
            const CONNECTIONS: usize = 12;
            if let Some(path) = std::env::var_os(CHILD_SOCKET) {
                for _ in 0..CONNECTIONS {
                    let mut client = AsyncStream::connect(&path).await.unwrap();
                    let server = timeout(DEADLINE, server_peer(&mut client))
                        .await
                        .unwrap()
                        .unwrap();
                    assert_ne!(server.pid, std::process::id());
                    client.write_u8(1).await.unwrap();
                }
                return;
            }

            let scratch = tempfile::tempdir_in("/tmp").unwrap();
            let path = scratch.path().join("bridge.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .arg("macos_authenticates_distinct_peer_processes")
                .env(CHILD_SOCKET, path)
                .spawn()
                .unwrap();
            let expected = child.id();
            let spawning = std::thread::spawn(|| {
                for _ in 0..CONNECTIONS * 2 {
                    assert!(Command::new("/usr/bin/true").status().unwrap().success());
                }
            });
            let authenticated = timeout(DEADLINE, async {
                for _ in 0..CONNECTIONS {
                    let (mut stream, _) = listener.accept().await?;
                    let proof = client_proof(&mut stream).await?;
                    let peer = client_peer(&stream)?;
                    verify_peer_socket(&stream, proof, peer.pid).await?;
                    confirm_server(&mut stream).await?;
                    if stream.read_u8().await? != 1 || peer.pid != expected {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                }
                Ok::<_, io::Error>(())
            })
            .await;
            assert!(child.wait().unwrap().success());
            spawning.join().unwrap();
            authenticated.unwrap().unwrap();
        }
    }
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

    #[derive(Clone, Copy)]
    pub(in crate::bridge::broker) struct ClientProof;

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

    pub(in crate::bridge::broker) async fn server_peer(stream: &mut Client) -> io::Result<Process> {
        let mut pid = 0;
        // SAFETY: The client owns a live pipe handle and `pid` is a writable DWORD.
        let found = unsafe { GetNamedPipeServerProcessId(stream.as_raw_handle(), &mut pid) };
        verified_peer(found, pid)
    }

    pub(in crate::bridge::broker) async fn client_proof(_: &mut Server) -> io::Result<ClientProof> {
        Ok(ClientProof)
    }

    pub(in crate::bridge::broker) async fn confirm_server(_: &mut Server) -> io::Result<()> {
        Ok(())
    }

    pub(in crate::bridge::broker) async fn verify_peer_socket(
        _: &Server,
        _: ClientProof,
        _: u32,
    ) -> io::Result<()> {
        Ok(())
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
    Client, Listener, Server, busy, client_peer, client_proof, confirm_server, connect, missing,
    server_peer, verify_peer_socket,
};
