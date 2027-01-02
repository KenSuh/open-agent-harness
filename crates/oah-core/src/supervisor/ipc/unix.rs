// Unix 로컬 IPC: 0700 소유자 전용 소켓 폴더·0600 소켓 권한·심볼릭 링크 차단과
// macOS(LOCAL_PEERUUID + 배타 FD)/Linux(SO_PEERCRED + /proc starttime) 상호 검증을 수행한다.
//! Hardened Unix domain socket IPC for macOS and Linux (§10.1, §10.3 #1 & #3).

use super::PeerIdentity;
use crate::paths::Env;
use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::fd::AsFd;
#[cfg(target_os = "macos")]
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tokio::net::{UnixListener, UnixStream};

pub type IpcClient = UnixStream;
pub type IpcServer = UnixStream;

#[cfg(target_os = "macos")]
const SHARED_SOCKET_LIMIT: std::time::Duration = std::time::Duration::from_millis(250);
#[cfg(target_os = "macos")]
const SHARED_SOCKET_BACKOFF: std::time::Duration = std::time::Duration::from_millis(5);
const SOCKET_NAME: &str = "supervisor.sock";
/// Maximum safe `sun_path` length across macOS (104) and Linux (108) with headroom.
const MAX_SOCKET_PATH_LEN: usize = 99;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn oah_macos_connected_socket_state(
        socket: RawFd,
        peer_pid: libc::pid_t,
        peer_fd: RawFd,
    ) -> libc::c_int;
}

/// Opaque client-supplied handshake proof retained between initial auth and post-frame re-check.
#[derive(Debug, Clone, Copy)]
pub struct ClientProof {
    #[cfg(target_os = "macos")]
    peer_fd: RawFd,
    #[cfg(not(target_os = "macos"))]
    _marker: (),
}

fn unauthenticated(detail: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, detail)
}

fn current_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(target_os = "linux")]
fn current_gid() -> u32 {
    rustix::process::getegid().as_raw()
}

/// Computes the private socket directory for `key`.
///
/// - Linux: prefers `$XDG_RUNTIME_DIR/oah-sup-<key>/` when `$XDG_RUNTIME_DIR` is owned by
///   `geteuid()`, mode `0700`, non-symlink, and the full socket path is `< 100` bytes.
/// - macOS (and Linux fallback): `/tmp/oah-sup-<uid>-<key>/` (avoids the 104-byte `sun_path` limit).
pub fn socket_directory(key: &str, env: &Env) -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(xdg) = env.var("XDG_RUNTIME_DIR") {
        let base = PathBuf::from(xdg);
        if base.is_absolute()
            && let Ok(meta) = fs::symlink_metadata(&base)
            && !meta.file_type().is_symlink()
            && meta.is_dir()
            && meta.uid() == current_uid()
            && meta.mode() & 0o077 == 0
        {
            let candidate_dir = base.join(format!("oah-sup-{key}"));
            let candidate_sock = candidate_dir.join(SOCKET_NAME);
            if candidate_sock.as_os_str().len() <= MAX_SOCKET_PATH_LEN {
                return candidate_dir;
            }
        }
    }
    let _ = env;
    let fallback = Path::new("/tmp").join(format!("oah-sup-{}-{key}", current_uid()));
    debug_assert!(fallback.join(SOCKET_NAME).as_os_str().len() <= MAX_SOCKET_PATH_LEN);
    fallback
}

pub fn socket_path(key: &str, env: &Env) -> PathBuf {
    socket_directory(key, env).join(SOCKET_NAME)
}

pub fn endpoint_display(key: &str, env: &Env) -> String {
    socket_path(key, env).display().to_string()
}

/// Creates or opens `folder` without following symlinks (`O_NOFOLLOW | O_DIRECTORY | O_CLOEXEC`)
/// and verifies ownership (`uid == geteuid()`) and private permissions (`mode & 0o077 == 0`).
fn ensure_private_socket_dir(folder: &Path) -> io::Result<File> {
    let uid = current_uid();
    match DirBuilder::new().mode(0o700).create(folder) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    let dir_file = open_verified_private_dir(folder, uid)?;
    Ok(dir_file)
}

fn open_verified_private_dir(folder: &Path, uid: u32) -> io::Result<File> {
    let sym = fs::symlink_metadata(folder)?;
    if sym.file_type().is_symlink() || !sym.is_dir() || sym.uid() != uid || sym.mode() & 0o077 != 0
    {
        return Err(unauthenticated(
            "Supervisor socket directory failed ownership or 0700 permission verification.",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(folder)?;
    let fstat = file.metadata()?;
    if !fstat.is_dir()
        || fstat.uid() != uid
        || fstat.mode() & 0o077 != 0
        || fstat.dev() != sym.dev()
        || fstat.ino() != sym.ino()
    {
        return Err(unauthenticated(
            "Supervisor socket directory identity changed during verification.",
        ));
    }
    Ok(file)
}

fn ensure_cloexec(fd: &impl AsFd) -> io::Result<()> {
    let flags = fcntl_getfd(fd).map_err(io::Error::from)?;
    if !flags.contains(FdFlags::CLOEXEC) {
        fcntl_setfd(fd, flags | FdFlags::CLOEXEC).map_err(io::Error::from)?;
    }
    Ok(())
}

/// Removes a stale socket file if (and only if) the directory is private and owned by us and the
/// entry is a Unix socket owned by `geteuid()`. Caller MUST hold `daemon.lock`.
pub fn remove_stale_endpoint_if_owned(key: &str, env: &Env) -> io::Result<()> {
    let folder = socket_directory(key, env);
    let uid = current_uid();
    let _dir = match open_verified_private_dir(&folder, uid) {
        Ok(dir) => dir,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let path = folder.join(SOCKET_NAME);
    match fs::symlink_metadata(&path) {
        Ok(entry) if entry.file_type().is_socket() && entry.uid() == uid => {
            fs::remove_file(&path)?;
            Ok(())
        }
        Ok(_) => Err(unauthenticated(
            "Refusing to remove non-socket or foreign-owned path at Supervisor socket location.",
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Bound Unix domain socket listener holding its validated directory anchor and socket identity.
pub struct IpcListener {
    listener: UnixListener,
    path: PathBuf,
    socket_dev_ino: (u64, u64),
    _dir_anchor: File,
}

impl IpcListener {
    /// Binds the Supervisor Unix domain socket with `0o700` directory and `0o600` socket permissions.
    /// Caller MUST hold the exclusive `daemon.lock` before calling `bind`.
    pub fn bind(key: &str, env: &Env) -> io::Result<Self> {
        let folder = socket_directory(key, env);
        let dir_anchor = ensure_private_socket_dir(&folder)?;
        let path = folder.join(SOCKET_NAME);
        if path.as_os_str().len() > MAX_SOCKET_PATH_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Supervisor socket path exceeds Unix sun_path limit.",
            ));
        }

        let uid = current_uid();
        match fs::symlink_metadata(&path) {
            Ok(entry) if entry.file_type().is_socket() && entry.uid() == uid => {
                fs::remove_file(&path)?;
            }
            Ok(_) => {
                return Err(unauthenticated(
                    "Unexpected non-socket or foreign entry at Supervisor socket path.",
                ));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }

        let listener = UnixListener::bind(&path)?;
        ensure_cloexec(&listener)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;

        let meta = fs::symlink_metadata(&path)?;
        if !meta.file_type().is_socket() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            let _ = fs::remove_file(&path);
            return Err(unauthenticated(
                "Supervisor socket failed post-bind ownership or 0600 permission check.",
            ));
        }

        Ok(Self {
            listener,
            path,
            socket_dev_ino: (meta.dev(), meta.ino()),
            _dir_anchor: dir_anchor,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn accept(&mut self) -> io::Result<IpcServer> {
        loop {
            match self.listener.accept().await {
                Ok((stream, _)) => {
                    ensure_cloexec(&stream)?;
                    return Ok(stream);
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for IpcListener {
    fn drop(&mut self) {
        if let Ok(meta) = fs::symlink_metadata(&self.path)
            && meta.file_type().is_socket()
            && meta.dev() == self.socket_dev_ino.0
            && meta.ino() == self.socket_dev_ino.1
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Connects to the Supervisor Unix domain socket after verifying directory (`0700`) and socket (`0600`)
/// ownership and permissions without following symlinks.
pub async fn connect(key: &str, env: &Env) -> io::Result<IpcClient> {
    let folder = socket_directory(key, env);
    let uid = current_uid();
    let _dir = open_verified_private_dir(&folder, uid)?;
    let path = folder.join(SOCKET_NAME);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.file_type().is_socket() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(unauthenticated(
            "Supervisor socket failed client-side ownership or 0600 permission check.",
        ));
    }
    let stream = UnixStream::connect(&path).await?;
    ensure_cloexec(&stream)?;
    Ok(stream)
}

pub fn is_missing_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

pub fn is_busy_error(_err: &io::Error) -> bool {
    false
}

/// Returns the verified identity of the current process.
pub fn current_process_identity() -> Option<PeerIdentity> {
    process_identity(std::process::id())
}

/// Checks whether `pid` is alive and (when `expected_started_at > 0`) still has the same start time,
/// preventing PID-reuse false positives (§10.3 #3).
pub fn is_process_alive(pid: u32, expected_started_at: u64) -> bool {
    let Some(id) = process_identity(pid) else {
        return false;
    };
    expected_started_at == 0 || id.started_at == expected_started_at
}

/// Verifies that `pid` currently runs under `geteuid()` so force-recovery can never signal a
/// foreign user's process.
pub fn is_current_user_process(pid: u32) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::mem::MaybeUninit;
        let Ok(pid_i32) = i32::try_from(pid) else {
            return false;
        };
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: `info` is a writable proc_bsdinfo buffer matching `size`.
        let bytes = unsafe {
            libc::proc_pidinfo(
                pid_i32,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if bytes != size {
            return false;
        }
        // SAFETY: `proc_pidinfo` initialized the full `proc_bsdinfo`.
        let info = unsafe { info.assume_init() };
        info.pbi_uid == current_uid()
    }
    #[cfg(target_os = "linux")]
    {
        fs::metadata(format!("/proc/{pid}")).is_ok_and(|meta| meta.uid() == current_uid())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        false
    }
}

// ---------------------------------------------------------------------------
// macOS peer authentication (LOCAL_PEERUUID + exclusive CLOEXEC connected FD)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod peer {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time;

    enum SocketState {
        Invalid,
        Exclusive,
        Shared,
    }

    pub fn process_identity(pid: u32) -> Option<PeerIdentity> {
        let (created, image) = macos_process_info(pid)?;
        Some(PeerIdentity {
            pid,
            started_at: created,
            image,
            uid_or_sid: current_uid().to_string(),
        })
    }

    fn macos_process_info(pid: u32) -> Option<(u64, PathBuf)> {
        use std::ffi::OsStr;
        use std::mem::MaybeUninit;
        use std::os::unix::ffi::OsStrExt;

        let pid_i32 = i32::try_from(pid).ok()?;
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: `info` is a writable proc_bsdinfo buffer matching `size`.
        let bytes = unsafe {
            libc::proc_pidinfo(
                pid_i32,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if bytes != size {
            return None;
        }
        // SAFETY: `proc_pidinfo` initialized the full `proc_bsdinfo`.
        let info = unsafe { info.assume_init() };
        let mut image = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: `image` is a writable buffer of length `image.len()`.
        let length =
            unsafe { libc::proc_pidpath(pid_i32, image.as_mut_ptr().cast(), image.len() as u32) };
        if length <= 0 {
            return None;
        }
        let end = image.iter().position(|byte| *byte == 0)?;
        let created = info
            .pbi_start_tvsec
            .checked_mul(1_000_000)?
            .checked_add(info.pbi_start_tvusec)?;
        Some((created, PathBuf::from(OsStr::from_bytes(&image[..end]))))
    }

    fn executable_uuid(pid: u32) -> Option<[u8; 16]> {
        #[repr(C)]
        struct Identifier {
            uuid: [u8; 16],
            reserved: [u64; 5],
        }
        const PROC_PIDUNIQIDENTIFIERINFO: i32 = 17;
        let pid_i32 = i32::try_from(pid).ok()?;
        let mut info = Identifier {
            uuid: [0; 16],
            reserved: [0; 5],
        };
        let size = size_of::<Identifier>() as i32;
        // SAFETY: Darwin flavor 17 writes one 56-byte `proc_uniqidentifierinfo`.
        let bytes = unsafe {
            libc::proc_pidinfo(
                pid_i32,
                PROC_PIDUNIQIDENTIFIERINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        (bytes == size).then_some(info.uuid)
    }

    fn socket_peer_uuid(stream: &UnixStream) -> io::Result<[u8; 16]> {
        let mut uuid = [0u8; 16];
        let mut size = uuid.len() as libc::socklen_t;
        // SAFETY: Live socket FD and writable 16-byte buffer match `LOCAL_PEERUUID`.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERUUID,
                uuid.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if size as usize != uuid.len() {
            return Err(unauthenticated("Invalid LOCAL_PEERUUID response size."));
        }
        Ok(uuid)
    }

    fn parse_peer_fd(fd: RawFd) -> io::Result<RawFd> {
        if fd <= libc::STDERR_FILENO {
            return Err(unauthenticated("Invalid peer socket descriptor proof."));
        }
        Ok(fd)
    }

    fn connected_socket_state(socket: RawFd, pid: libc::pid_t, peer_fd: RawFd) -> SocketState {
        // SAFETY: `oah_macos_connected_socket_state` takes scalars and allocates libproc buffers itself.
        let state = unsafe { oah_macos_connected_socket_state(socket, pid, peer_fd) };
        match state {
            1 => SocketState::Exclusive,
            2 => SocketState::Shared,
            _ => SocketState::Invalid,
        }
    }

    async fn verify_peer_socket(stream: &UnixStream, peer_fd: RawFd, pid: u32) -> io::Result<()> {
        let pid_t = libc::pid_t::try_from(pid).map_err(|_| unauthenticated("Invalid peer PID."))?;
        time::timeout(SHARED_SOCKET_LIMIT, async {
            loop {
                match connected_socket_state(stream.as_raw_fd(), pid_t, peer_fd) {
                    SocketState::Exclusive => return Ok(()),
                    SocketState::Invalid => {
                        return Err(unauthenticated(
                            "Peer socket is not an exclusive CLOEXEC connected descriptor.",
                        ));
                    }
                    SocketState::Shared => time::sleep(SHARED_SOCKET_BACKOFF).await,
                }
            }
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Peer socket stayed shared."))?
    }

    fn peer_identity_of(stream: &UnixStream) -> io::Result<PeerIdentity> {
        let cred = stream.peer_cred()?;
        let pid = cred
            .pid()
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p > 0 && cred.uid() == current_uid())
            .ok_or_else(|| unauthenticated("Peer UID or PID failed verification."))?;
        let sock_uuid = socket_peer_uuid(stream)?;
        let identity = process_identity(pid)
            .ok_or_else(|| unauthenticated("Could not resolve peer process identity."))?;
        if sock_uuid == [0u8; 16] || Some(sock_uuid) != executable_uuid(pid) {
            return Err(unauthenticated(
                "Peer LOCAL_PEERUUID did not match process image.",
            ));
        }
        Ok(identity)
    }

    pub async fn authenticate_client_initial(
        stream: &mut IpcServer,
    ) -> io::Result<(PeerIdentity, ClientProof)> {
        let peer_fd = parse_peer_fd(stream.read_i32_le().await?)?;
        let identity = peer_identity_of(stream)?;
        verify_peer_socket(stream, peer_fd, identity.pid).await?;
        stream.write_i32_le(stream.as_raw_fd()).await?;
        stream.flush().await?;
        Ok((identity, ClientProof { peer_fd }))
    }

    pub async fn reverify_client_after_frame(
        stream: &IpcServer,
        expected: &PeerIdentity,
        proof: ClientProof,
    ) -> io::Result<()> {
        verify_peer_socket(stream, proof.peer_fd, expected.pid).await?;
        let current = peer_identity_of(stream)?;
        if &current != expected {
            return Err(unauthenticated(
                "Client process identity changed during handshake.",
            ));
        }
        Ok(())
    }

    pub async fn authenticate_server(stream: &mut IpcClient) -> io::Result<PeerIdentity> {
        stream.write_i32_le(stream.as_raw_fd()).await?;
        stream.flush().await?;
        let server_fd = parse_peer_fd(stream.read_i32_le().await?)?;
        let identity = peer_identity_of(stream)?;
        verify_peer_socket(stream, server_fd, identity.pid).await?;
        let current = peer_identity_of(stream)?;
        if current != identity {
            return Err(unauthenticated(
                "Server process identity changed during handshake.",
            ));
        }
        Ok(current)
    }
}

// ---------------------------------------------------------------------------
// Linux peer authentication (SO_PEERCRED + /proc/<pid>/stat starttime + /proc/<pid>/exe)
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod peer {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const HANDSHAKE_MAGIC: i32 = 0x4f41_4831; // "OAH1"

    pub fn process_identity(pid: u32) -> Option<PeerIdentity> {
        let started_at = parse_proc_stat_starttime(pid)?;
        let exe_link = PathBuf::from(format!("/proc/{pid}/exe"));
        let image = fs::read_link(&exe_link).ok()?;
        let exe_meta = fs::metadata(&exe_link).ok();
        let exe_dev_ino = exe_meta.map(|m| (m.dev(), m.ino()));
        Some(PeerIdentity {
            pid,
            started_at,
            image,
            uid_or_sid: current_uid().to_string(),
            exe_dev_ino,
        })
    }

    /// Parses field 22 (`starttime`) from `/proc/<pid>/stat`, skipping past the last `')'` of `comm`
    /// so process names containing spaces or parentheses cannot spoof field offsets.
    pub(crate) fn parse_proc_stat_starttime_str(stat: &str) -> Option<u64> {
        let close = stat.rfind(')')?;
        let after = stat.get(close + 1..)?.trim_start();
        // Field 3 (`state`) is index 0 in `after`; field 22 (`starttime`) is index 19.
        after.split_whitespace().nth(19)?.parse::<u64>().ok()
    }

    fn parse_proc_stat_starttime(pid: u32) -> Option<u64> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        parse_proc_stat_starttime_str(&stat)
    }

    fn peer_identity_of(stream: &UnixStream) -> io::Result<PeerIdentity> {
        let cred = stream.peer_cred()?;
        let pid = cred
            .pid()
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p > 0 && cred.uid() == current_uid() && cred.gid() == current_gid())
            .ok_or_else(|| unauthenticated("Linux SO_PEERCRED UID/GID/PID check failed."))?;
        let identity = process_identity(pid)
            .ok_or_else(|| unauthenticated("Could not read /proc peer identity."))?;
        if identity.exe_dev_ino.is_none() {
            return Err(unauthenticated("Could not verify /proc/<pid>/exe inode."));
        }
        Ok(identity)
    }

    pub async fn authenticate_client_initial(
        stream: &mut IpcServer,
    ) -> io::Result<(PeerIdentity, ClientProof)> {
        let magic = stream.read_i32_le().await?;
        if magic != HANDSHAKE_MAGIC {
            return Err(unauthenticated("Invalid Supervisor IPC handshake magic."));
        }
        let identity = peer_identity_of(stream)?;
        stream.write_i32_le(HANDSHAKE_MAGIC).await?;
        stream.flush().await?;
        Ok((identity, ClientProof { _marker: () }))
    }

    pub async fn reverify_client_after_frame(
        stream: &IpcServer,
        expected: &PeerIdentity,
        _proof: ClientProof,
    ) -> io::Result<()> {
        let current = peer_identity_of(stream)?;
        if &current != expected {
            return Err(unauthenticated(
                "Linux peer identity changed (possible PID reuse).",
            ));
        }
        Ok(())
    }

    pub async fn authenticate_server(stream: &mut IpcClient) -> io::Result<PeerIdentity> {
        stream.write_i32_le(HANDSHAKE_MAGIC).await?;
        stream.flush().await?;
        let reply = stream.read_i32_le().await?;
        if reply != HANDSHAKE_MAGIC {
            return Err(unauthenticated(
                "Invalid Supervisor server handshake magic.",
            ));
        }
        let identity = peer_identity_of(stream)?;
        let current = peer_identity_of(stream)?;
        if current != identity {
            return Err(unauthenticated(
                "Server process identity changed during handshake.",
            ));
        }
        Ok(current)
    }
}

// ---------------------------------------------------------------------------
// Generic Unix fallback (other BSD/Unix targets)
// ---------------------------------------------------------------------------

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod peer {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const HANDSHAKE_MAGIC: i32 = 0x4f41_4831;

    pub fn process_identity(pid: u32) -> Option<PeerIdentity> {
        if pid == 0 {
            return None;
        }
        // SAFETY: signal 0 checks process existence without delivering a signal.
        let alive = unsafe { libc::kill(pid as libc::pid_t, 0) == 0 };
        alive.then(|| PeerIdentity {
            pid,
            started_at: 0,
            image: PathBuf::new(),
            uid_or_sid: current_uid().to_string(),
        })
    }

    fn peer_identity_of(stream: &UnixStream) -> io::Result<PeerIdentity> {
        let cred = stream.peer_cred()?;
        let pid = cred
            .pid()
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p > 0 && cred.uid() == current_uid())
            .ok_or_else(|| unauthenticated("Unix peer_cred UID/PID verification failed."))?;
        Ok(PeerIdentity {
            pid,
            started_at: 0,
            image: PathBuf::new(),
            uid_or_sid: current_uid().to_string(),
        })
    }

    pub async fn authenticate_client_initial(
        stream: &mut IpcServer,
    ) -> io::Result<(PeerIdentity, ClientProof)> {
        let magic = stream.read_i32_le().await?;
        if magic != HANDSHAKE_MAGIC {
            return Err(unauthenticated("Invalid Supervisor IPC handshake magic."));
        }
        let identity = peer_identity_of(stream)?;
        stream.write_i32_le(HANDSHAKE_MAGIC).await?;
        stream.flush().await?;
        Ok((identity, ClientProof { _marker: () }))
    }

    pub async fn reverify_client_after_frame(
        stream: &IpcServer,
        expected: &PeerIdentity,
        _proof: ClientProof,
    ) -> io::Result<()> {
        let current = peer_identity_of(stream)?;
        if &current != expected {
            return Err(unauthenticated("Unix peer identity changed."));
        }
        Ok(())
    }

    pub async fn authenticate_server(stream: &mut IpcClient) -> io::Result<PeerIdentity> {
        stream.write_i32_le(HANDSHAKE_MAGIC).await?;
        stream.flush().await?;
        let reply = stream.read_i32_le().await?;
        if reply != HANDSHAKE_MAGIC {
            return Err(unauthenticated(
                "Invalid Supervisor server handshake magic.",
            ));
        }
        peer_identity_of(stream)
    }
}

pub use peer::{
    authenticate_client_initial, authenticate_server, process_identity, reverify_client_after_frame,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::ipc::{read_reply, read_request, write_reply, write_request};
    use crate::supervisor::protocol::{IpcRequest, IpcResponse, RequestOp, ResponsePayload};

    #[tokio::test]
    async fn unix_socket_enforces_0600_and_mutual_peer_auth() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::new(dir.path()).unwrap();
        let key = format!("test-{}", std::process::id());
        let mut listener = IpcListener::bind(&key, &env).unwrap();

        let sock_meta = fs::symlink_metadata(listener.path()).unwrap();
        assert!(sock_meta.file_type().is_socket());
        assert_eq!(sock_meta.mode() & 0o777, 0o600);
        assert_eq!(sock_meta.uid(), current_uid());

        let dir_meta = fs::symlink_metadata(listener.path().parent().unwrap()).unwrap();
        assert!(dir_meta.is_dir());
        assert_eq!(dir_meta.mode() & 0o777, 0o700);

        let key_c = key.clone();
        let env_c = env.clone();
        let client_task = tokio::spawn(async move {
            let mut client = connect(&key_c, &env_c).await.unwrap();
            let server_peer = authenticate_server(&mut client).await.unwrap();
            assert_eq!(server_peer.pid, std::process::id());
            write_request(&mut client, &IpcRequest::new(1, RequestOp::Ping))
                .await
                .unwrap();
            let reply: IpcResponse = read_reply(&mut client).await.unwrap();
            assert_eq!(reply.request_id, 1);
        });

        let mut server = listener.accept().await.unwrap();
        let (peer, proof) = authenticate_client_initial(&mut server).await.unwrap();
        assert_eq!(peer.pid, std::process::id());
        let req: IpcRequest = read_request(&mut server).await.unwrap();
        reverify_client_after_frame(&server, &peer, proof)
            .await
            .unwrap();
        assert_eq!(req.request_id, 1);
        write_reply(
            &mut server,
            &IpcResponse::ok(
                1,
                ResponsePayload::Acked {
                    seq: 1,
                    acked: true,
                },
            ),
        )
        .await
        .unwrap();

        client_task.await.unwrap();
        let sock_path = listener.path().to_path_buf();
        drop(listener);
        assert!(!sock_path.exists());
    }

    #[tokio::test]
    async fn symlink_at_socket_path_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::new(dir.path()).unwrap();
        let key = format!("symlink-test-{}", std::process::id());
        let folder = socket_directory(&key, &env);
        let _anchor = ensure_private_socket_dir(&folder).unwrap();
        let path = folder.join(SOCKET_NAME);
        let _ = fs::remove_file(&path);
        std::os::unix::fs::symlink("/tmp/nonexistent-target", &path).unwrap();

        let err = IpcListener::bind(&key, &env)
            .err()
            .expect("symlink must be rejected");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&folder);
    }
}
