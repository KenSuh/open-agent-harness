// Windows 로컬 IPC: 현재 사용자 SID 전용 보호 DACL(D:P(A;;GA;;;<USER_SID>))과 first_pipe_instance 로
// 명명된 파이프를 만들고, 상호 프로세스 SID·생성 시각·이미지 경로를 검증한다.
//! Hardened Windows Named Pipe IPC with explicit owner-only protected DACL (`D:P(A;;GA;;;<USER_SID>)`),
//! `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, and `SECURITY_IDENTIFICATION` (§10.1, §10.3 #2 & #3).

use super::PeerIdentity;
use crate::paths::Env;
use std::ffi::{OsString, c_void};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{NonNull, null_mut};
use std::time::Duration;
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::time;
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, FILETIME,
    LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

pub type IpcClient = NamedPipeClient;
pub type IpcServer = NamedPipeServer;

#[derive(Debug, Clone, Copy)]
pub struct ClientProof;

fn unauthenticated(detail: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, detail)
}

pub fn pipe_name(key: &str) -> String {
    format!(r"\\.\pipe\oah-supervisor-{key}")
}

pub fn endpoint_display(key: &str, _env: &Env) -> String {
    pipe_name(key)
}

pub fn remove_stale_endpoint_if_owned(_key: &str, _env: &Env) -> io::Result<()> {
    // Windows destroys named pipe instances automatically when all handles close.
    Ok(())
}

/// RAII owner of a Windows security descriptor allocated via `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
struct OwnerOnlyDescriptor(NonNull<c_void>);

impl OwnerOnlyDescriptor {
    fn current_user() -> io::Result<Self> {
        let sid = crate::fsx::current_user_sid()?;
        Self::for_sid(&sid)
    }

    fn for_sid(sid: &str) -> io::Result<Self> {
        if !is_valid_sid(sid) {
            return Err(unauthenticated("Invalid current user SID string."));
        }
        // Explicit owner + Protected DACL (P blocks inherited ACEs) granting GENERIC_ALL only to the current user SID.
        let sddl = format!("O:{sid}D:P(A;;GA;;;{sid})\0");
        let wide: Vec<u16> = sddl.encode_utf16().collect();
        let mut raw: *mut c_void = null_mut();
        // SAFETY: `wide` is NUL-terminated UTF-16 and `raw` receives the LocalAlloc security descriptor.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut raw,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let ptr = NonNull::new(raw).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "ConvertStringSecurityDescriptorToSecurityDescriptorW returned null",
            )
        })?;
        Ok(Self(ptr))
    }

    fn security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(u32::MAX),
            lpSecurityDescriptor: self.0.as_ptr(),
            bInheritHandle: 0,
        }
    }
}

impl Drop for OwnerOnlyDescriptor {
    fn drop(&mut self) {
        // SAFETY: `self.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW` and is freed once.
        unsafe { LocalFree(self.0.as_ptr()) };
    }
}

fn is_valid_sid(sid: &str) -> bool {
    let Some(rest) = sid.strip_prefix("S-1-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let Some(auth) = parts.next() else {
        return false;
    };
    let auth_ok = match auth.strip_prefix("0x").or_else(|| auth.strip_prefix("0X")) {
        Some(hex) => !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => !auth.is_empty() && auth.bytes().all(|b| b.is_ascii_digit()),
    };
    auth_ok && parts.all(|sub| !sub.is_empty() && sub.bytes().all(|b| b.is_ascii_digit()))
}

fn create_pipe_instance(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let descriptor = OwnerOnlyDescriptor::current_user()?;
    let mut sa = descriptor.security_attributes();
    let mut opts = ServerOptions::new();
    opts.reject_remote_clients(true);
    if first {
        opts.first_pipe_instance(true);
    }
    // SAFETY: `sa` and `descriptor` stay live and valid for the duration of `CreateNamedPipeW`.
    unsafe { opts.create_with_security_attributes_raw(name, (&raw mut sa).cast()) }
}

pub struct IpcListener {
    name: String,
    accepting: NamedPipeServer,
}

impl IpcListener {
    /// Creates the initial owner-only protected-DACL Named Pipe with `FILE_FLAG_FIRST_PIPE_INSTANCE`.
    /// Caller MUST hold `daemon.lock` before calling `bind`.
    pub fn bind(key: &str, _env: &Env) -> io::Result<Self> {
        let name = pipe_name(key);
        let accepting = create_pipe_instance(&name, true)?;
        Ok(Self { name, accepting })
    }

    pub async fn accept(&mut self) -> io::Result<IpcServer> {
        loop {
            let connected = match self.accepting.connect().await {
                Ok(()) => true,
                Err(err)
                    if pipe_error(&err, ERROR_NO_DATA)
                        || pipe_error(&err, ERROR_BROKEN_PIPE)
                        || pipe_error(&err, ERROR_PIPE_NOT_CONNECTED) =>
                {
                    false
                }
                Err(err) => return Err(err),
            };
            let next = create_pipe_instance(&self.name, false)?;
            let previous = std::mem::replace(&mut self.accepting, next);
            if connected {
                return Ok(previous);
            }
        }
    }
}

/// Bounded retry budget when a Windows Named Pipe temporarily reports `ERROR_PIPE_BUSY`
/// between server accept handoff and creation of the next pipe instance.
const CONNECT_BUSY_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_BUSY_BACKOFF: Duration = Duration::from_millis(10);

pub async fn connect(key: &str, _env: &Env) -> io::Result<IpcClient> {
    let name = pipe_name(key);
    let deadline = time::Instant::now() + CONNECT_BUSY_TIMEOUT;
    loop {
        // `SECURITY_IDENTIFICATION` prevents server impersonation of client privileges (§10.1).
        match ClientOptions::new()
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(&name)
        {
            Ok(client) => return Ok(client),
            Err(err) if is_busy_error(&err) => {
                if time::Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Windows named pipe connect timed out while pipe was busy",
                    ));
                }
                time::sleep(CONNECT_BUSY_BACKOFF).await;
            }
            Err(err) => return Err(err),
        }
    }
}

pub async fn authenticate_client_initial(
    stream: &mut IpcServer,
) -> io::Result<(PeerIdentity, ClientProof)> {
    let peer = client_peer_identity(stream)?;
    Ok((peer, ClientProof))
}

pub async fn reverify_client_after_frame(
    stream: &IpcServer,
    expected: &PeerIdentity,
    _proof: ClientProof,
) -> io::Result<()> {
    let current = client_peer_identity(stream)?;
    if &current != expected {
        return Err(unauthenticated("Windows pipe client identity changed."));
    }
    Ok(())
}

pub async fn authenticate_server(stream: &mut IpcClient) -> io::Result<PeerIdentity> {
    let first = server_peer_identity(stream)?;
    let second = server_peer_identity(stream)?;
    if first != second {
        return Err(unauthenticated("Windows pipe server identity changed."));
    }
    Ok(second)
}

fn client_peer_identity(stream: &IpcServer) -> io::Result<PeerIdentity> {
    let mut pid = 0u32;
    // SAFETY: `stream` owns a live named pipe handle and `pid` is a writable DWORD.
    let ok = unsafe { GetNamedPipeClientProcessId(stream.as_raw_handle(), &mut pid) };
    verify_windows_peer(ok, pid)
}

fn server_peer_identity(stream: &IpcClient) -> io::Result<PeerIdentity> {
    let mut pid = 0u32;
    // SAFETY: `stream` owns a live named pipe handle and `pid` is a writable DWORD.
    let ok = unsafe { GetNamedPipeServerProcessId(stream.as_raw_handle(), &mut pid) };
    verify_windows_peer(ok, pid)
}

fn verify_windows_peer(ok: i32, pid: u32) -> io::Result<PeerIdentity> {
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 || !crate::fsx::process_uses_current_user(pid)? {
        return Err(unauthenticated(
            "Windows pipe peer does not run as current user.",
        ));
    }
    process_identity(pid).ok_or_else(|| unauthenticated("Could not resolve Windows peer identity."))
}

pub fn current_process_identity() -> Option<PeerIdentity> {
    process_identity(std::process::id())
}

pub fn is_process_alive(pid: u32, expected_started_at: u64) -> bool {
    let Some(id) = process_identity(pid) else {
        return false;
    };
    expected_started_at == 0 || id.started_at == expected_started_at
}

pub fn is_current_user_process(pid: u32) -> bool {
    pid > 0 && crate::fsx::process_uses_current_user(pid).unwrap_or(false)
}

pub fn process_identity(pid: u32) -> Option<PeerIdentity> {
    // SAFETY: `OpenProcess` takes scalar values and returns null on failure.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: `OpenProcess` succeeded and transferred ownership of `handle`.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    let mut name = vec![0u16; 32_768];
    let mut size = name.len() as u32;
    // SAFETY: `handle` is live and all output buffers are valid writable storage.
    let got_times = unsafe {
        GetProcessTimes(
            handle.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    // SAFETY: `name` has capacity `size`.
    let got_name = unsafe {
        QueryFullProcessImageNameW(handle.as_raw_handle(), 0, name.as_mut_ptr(), &mut size)
    };
    if got_times == 0 || got_name == 0 || exited.dwHighDateTime != 0 || exited.dwLowDateTime != 0 {
        return None;
    }
    let started_at = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    let image = OsString::from_wide(name.get(..size as usize)?).into();
    let sid = crate::fsx::current_user_sid().ok()?;
    Some(PeerIdentity {
        pid,
        started_at,
        image,
        uid_or_sid: sid,
    })
}

pub fn is_missing_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::NotFound
}

pub fn is_busy_error(err: &io::Error) -> bool {
    pipe_error(err, ERROR_PIPE_BUSY)
}

fn pipe_error(err: &io::Error, code: u32) -> bool {
    err.raw_os_error().and_then(|c| u32::try_from(c).ok()) == Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::ipc::{read_reply, read_request, write_reply, write_request};
    use crate::supervisor::protocol::{IpcRequest, IpcResponse, RequestOp, ResponsePayload};
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SUCCESS};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACL, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION,
        GetAclInformation, GetSecurityDescriptorControl, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SE_DACL_PRESENT, SE_DACL_PROTECTED,
    };

    struct LocalMemGuard(*mut c_void);

    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by Win32 `GetSecurityInfo` or
                // `ConvertSecurityDescriptorToStringSecurityDescriptorW`.
                unsafe { LocalFree(self.0) };
            }
        }
    }

    fn inspect_pipe_security(handle: *mut c_void) -> (u16, u32, String) {
        let mut dacl: *mut ACL = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `handle` is a live named pipe server handle and outputs are writable.
        let status = unsafe {
            GetSecurityInfo(
                handle,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(status, ERROR_SUCCESS, "GetSecurityInfo failed: {status}");
        let _sd_guard = LocalMemGuard(descriptor);
        assert!(!descriptor.is_null());
        assert!(!dacl.is_null(), "pipe must have an explicit non-null DACL");

        let (mut control, mut revision) = (0u16, 0u32);
        // SAFETY: `descriptor` is live and non-null.
        let got_ctrl =
            unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) };
        assert_ne!(got_ctrl, 0, "GetSecurityDescriptorControl failed");

        let mut acl_size = ACL_SIZE_INFORMATION::default();
        // SAFETY: `dacl` points into `descriptor`, which stays alive for this scope.
        let got_acl = unsafe {
            GetAclInformation(
                dacl,
                (&raw mut acl_size).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        assert_ne!(got_acl, 0, "GetAclInformation failed");

        let mut sddl_ptr: *mut u16 = null_mut();
        let mut sddl_len = 0u32;
        // SAFETY: `descriptor` is live; `sddl_ptr` receives a LocalAlloc UTF-16 string.
        let got_sddl = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut sddl_ptr,
                &mut sddl_len,
            )
        };
        assert_ne!(
            got_sddl, 0,
            "ConvertSecurityDescriptorToStringSecurityDescriptorW failed"
        );
        let _sddl_guard = LocalMemGuard(sddl_ptr.cast());
        // SAFETY: `sddl_ptr` holds `sddl_len` valid UTF-16 code units while `_sddl_guard` is alive.
        let slice = unsafe { std::slice::from_raw_parts(sddl_ptr, sddl_len as usize) };
        let sddl = String::from_utf16_lossy(slice)
            .trim_end_matches('\0')
            .to_string();
        (control, acl_size.AceCount, sddl)
    }

    #[tokio::test]
    async fn windows_named_pipe_enforces_owner_only_protected_dacl_and_mutual_peer_auth() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::new(dir.path()).unwrap();
        let key = format!("win-dacl-test-{}", std::process::id());
        let mut listener = IpcListener::bind(&key, &env).unwrap();

        let sid = crate::fsx::current_user_sid().unwrap();
        let (control, ace_count, sddl) = inspect_pipe_security(listener.accepting.as_raw_handle());
        assert_ne!(
            control & SE_DACL_PRESENT,
            0,
            "pipe security descriptor must have DACL present: {sddl}"
        );
        assert_ne!(
            control & SE_DACL_PROTECTED,
            0,
            "pipe DACL must be protected (no inherited ACEs): {sddl}"
        );
        assert_eq!(
            ace_count, 1,
            "pipe DACL must grant access to exactly one owner ACE: {sddl}"
        );
        assert!(
            sddl.contains("D:P("),
            "pipe SDDL must carry protected DACL marker D:P: {sddl}"
        );
        let expected_trustee = if sid.ends_with("-500") {
            "LA"
        } else {
            sid.as_str()
        };
        assert!(
            sddl.contains(&format!(";;;{sid})"))
                || sddl.contains(&format!(";;;{expected_trustee})")),
            "pipe SDDL ACE must target only current user SID {sid}: {sddl}"
        );

        let key_c = key.clone();
        let env_c = env.clone();
        let client_task = tokio::spawn(async move {
            let mut client = connect(&key_c, &env_c).await.unwrap();
            let server_peer = authenticate_server(&mut client).await.unwrap();
            assert_eq!(server_peer.pid, std::process::id());
            assert_eq!(server_peer.uid_or_sid, sid);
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
    }

    #[tokio::test]
    async fn windows_named_pipe_rejects_duplicate_first_pipe_instance() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::new(dir.path()).unwrap();
        let key = format!("win-first-instance-{}", std::process::id());

        let _first = IpcListener::bind(&key, &env).unwrap();
        let err = IpcListener::bind(&key, &env)
            .err()
            .expect("second first_pipe_instance bind on an active pipe must be rejected");
        assert!(
            err.kind() == io::ErrorKind::PermissionDenied || pipe_error(&err, ERROR_ACCESS_DENIED),
            "expected access denied for duplicate first_pipe_instance, got {err:?}"
        );
    }

    #[test]
    fn owner_only_descriptor_rejects_malformed_and_injected_sids() {
        for bad in [
            "",
            "not-a-sid",
            "S-1-5-21-abc",
            "S-1-5-21-1000)(A;;GA;;;WD",
            "S-1-5-21-1000\0",
        ] {
            let err = OwnerOnlyDescriptor::for_sid(bad)
                .err()
                .expect("invalid SID must be rejected");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }
    }
}
