// 크로스플랫폼 로컬 인증 IPC: 길이 접두사 JSON 프레이밍과 OS별 상호 피어 검증(macOS/Linux UDS · Windows Owner-DACL Pipe)을 묶는다.
//! Platform-neutral authenticated local IPC facade and bounded length-prefixed JSON framing (§10).

#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

use crate::paths::Env;
use crate::supervisor::protocol::{MAX_IPC_FRAME, MAX_IPC_REPLY};
use serde::{Serialize, de::DeserializeOwned};
use std::io;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Default per-frame IPC read/write deadline (§10.2).
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Keepalive cadence for long-lived `Subscribe` streams (§10.2).
pub const STREAM_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
/// Maximum concurrent IPC connections accepted by a Supervisor daemon (§10.2).
pub const MAX_IPC_CONNECTIONS: usize = 64;

/// Verified identity of a local IPC peer process, bound to `(pid, started_at, image, uid_or_sid)` (§10.3 #3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentity {
    pub pid: u32,
    pub started_at: u64,
    pub image: PathBuf,
    pub uid_or_sid: String,
    #[cfg(target_os = "linux")]
    pub exe_dev_ino: Option<(u64, u64)>,
}

pub use platform::{
    ClientProof, IpcClient, IpcListener, IpcServer, authenticate_client_initial,
    authenticate_server, connect, current_process_identity, endpoint_display, is_busy_error,
    is_current_user_process, is_missing_error, is_process_alive, process_identity,
    remove_stale_endpoint_if_owned, reverify_client_after_frame,
};

pub fn endpoint_for(key: &str, env: &Env) -> String {
    endpoint_display(key, env)
}

/// Writes one length-prefixed JSON frame (`4-byte LE u32` + UTF-8 JSON bytes), enforcing `limit`.
pub async fn write_frame<W, T>(stream: &mut W, message: &T, limit: u32) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = serde_json::to_vec(message)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let len = u32::try_from(bytes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "IPC frame exceeds u32 length"))?;
    if len == 0 || len > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("IPC frame length {len} outside allowed bounds 1..={limit}"),
        ));
    }
    let mut frame = Vec::with_capacity(4 + bytes.len());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&bytes);
    stream.write_all(&frame).await?;
    stream.flush().await
}

/// Reads one length-prefixed JSON frame (`4-byte LE u32` + UTF-8 JSON bytes), rejecting oversized
/// lengths before allocating memory.
pub async fn read_frame<R, T>(stream: &mut R, limit: u32) -> io::Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let len = stream.read_u32_le().await?;
    if len == 0 || len > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("IPC frame length {len} outside allowed bounds 1..={limit}"),
        ));
    }
    let mut bytes = vec![0u8; len as usize];
    stream.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// Writes a request frame capped at `MAX_IPC_FRAME` (256 KiB).
pub async fn write_request<W, T>(stream: &mut W, message: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    write_frame(stream, message, MAX_IPC_FRAME).await
}

/// Reads a request frame capped at `MAX_IPC_FRAME` (256 KiB).
pub async fn read_request<R, T>(stream: &mut R) -> io::Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    read_frame(stream, MAX_IPC_FRAME).await
}

/// Writes a reply frame capped at `MAX_IPC_REPLY` (512 KiB).
pub async fn write_reply<W, T>(stream: &mut W, message: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    write_frame(stream, message, MAX_IPC_REPLY).await
}

/// Reads a reply frame capped at `MAX_IPC_REPLY` (512 KiB).
pub async fn read_reply<R, T>(stream: &mut R) -> io::Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    read_frame(stream, MAX_IPC_REPLY).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::protocol::{IpcRequest, RequestOp};

    #[tokio::test]
    async fn frame_rejects_oversized_and_zero_length_before_allocating() {
        let (mut tx, mut rx) = tokio::io::duplex(64);
        tx.write_u32_le(0).await.unwrap();
        let err = read_request::<_, IpcRequest>(&mut rx).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let (mut tx, mut rx) = tokio::io::duplex(64);
        tx.write_u32_le(MAX_IPC_FRAME + 1).await.unwrap();
        let err = read_request::<_, IpcRequest>(&mut rx).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn frame_roundtrip_little_endian() {
        let (mut tx, mut rx) = tokio::io::duplex(1024);
        let req = IpcRequest::new(42, RequestOp::Ping);
        write_request(&mut tx, &req).await.unwrap();
        let decoded: IpcRequest = read_request(&mut rx).await.unwrap();
        assert_eq!(decoded, req);
    }
}
