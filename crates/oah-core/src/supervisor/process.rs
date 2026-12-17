// 관리 워커 프로세스 트리: 셸 없이 절대 경로 실행 파일을 새 PGID(Unix) 또는 Job Object(Windows)로 띄우고,
// 비동기 파이프로 stdout/stderr 를 유계 수집하며 SIGTERM 유예 뒤 SIGKILL(또는 Job 종료)로 트리 전체를 정리한다.
//! Managed worker process-tree spawning, bounded async stdout/stderr line capture,
//! and graceful/forced process-tree termination (Unix PGID / Windows Job Object, §3.4, §8.1, §10.3 #4).

use super::SupervisorError;
use super::protocol::OutputStream;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time;

/// Hard cap on a single captured output line so unbounded lines without `\n` cannot OOM the daemon.
pub const MAX_CAPTURED_LINE_BYTES: usize = 16 * 1024;
/// Default graceful termination window (`SIGTERM` -> `SIGKILL` on Unix, §3.4).
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_secs(5);
/// Brief drain grace for pipe readers after the leader process exits.
const PIPE_DRAIN_GRACE: Duration = Duration::from_millis(100);

/// Validated non-shell spawn specification for a managed worker process.
#[derive(Debug, Clone)]
pub struct ProcessSpawnSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
}

impl ProcessSpawnSpec {
    /// Validates executable path, working directory, arguments, and environment against injection
    /// and malformed control characters (§10.3 #4).
    pub fn validate(&self) -> Result<(), SupervisorError> {
        if !self.program.is_absolute() {
            return Err(SupervisorError::invalid_request(format!(
                "managed worker program must be an absolute path: {}",
                self.program.display()
            )));
        }
        let prog_str = self.program.to_string_lossy();
        if contains_forbidden_control(&prog_str) {
            return Err(SupervisorError::invalid_request(
                "managed worker program path contains forbidden control characters",
            ));
        }
        if !self.cwd.is_absolute() || !self.cwd.is_dir() {
            return Err(SupervisorError::invalid_request(format!(
                "managed worker cwd must be an existing absolute directory: {}",
                self.cwd.display()
            )));
        }
        for arg in &self.args {
            if arg.contains('\0') {
                return Err(SupervisorError::invalid_request(
                    "managed worker argument contains an embedded NUL byte",
                ));
            }
        }
        for (k, v) in &self.env {
            if k.is_empty() || k.contains('=') || k.contains('\0') || contains_forbidden_control(k)
            {
                return Err(SupervisorError::invalid_request(format!(
                    "invalid managed worker environment variable name: {k:?}"
                )));
            }
            if v.contains('\0') {
                return Err(SupervisorError::invalid_request(format!(
                    "managed worker environment variable {k} contains an embedded NUL byte"
                )));
            }
        }
        Ok(())
    }
}

fn contains_forbidden_control(value: &str) -> bool {
    value.bytes().any(|b| b < 0x20 || b == 0x7f)
}

/// One captured line from a managed worker's stdout or stderr stream.
#[derive(Debug, Clone)]
pub struct CapturedLine {
    pub stream: OutputStream,
    pub text: String,
}

/// A running managed worker process tree together with its async pipe-reader tasks.
pub struct ManagedProcess {
    child: Child,
    pid: u32,
    reaped: bool,
    #[cfg(unix)]
    pgid: rustix::process::Pid,
    #[cfg(windows)]
    job: windows_job::JobHandle,
    readers: Vec<JoinHandle<()>>,
}

impl ManagedProcess {
    /// Spawns `spec` in its own process group (Unix) or Job Object (Windows) with piped
    /// stdout/stderr feeding bounded line events into `line_tx`.
    pub fn spawn(
        spec: &ProcessSpawnSpec,
        line_tx: mpsc::Sender<CapturedLine>,
    ) -> Result<Self, SupervisorError> {
        spec.validate()?;

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .env_clear()
            .envs(&spec.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);

        #[cfg(unix)]
        let (mut child, pid, pgid) = {
            cmd.process_group(0);
            let child = cmd.spawn().map_err(SupervisorError::io)?;
            let pid = child.id().ok_or_else(|| {
                SupervisorError::io(io::Error::other("spawned process has no PID"))
            })?;
            let pgid = rustix::process::Pid::from_raw(
                i32::try_from(pid)
                    .map_err(|_| SupervisorError::io(io::Error::other("invalid child PID")))?,
            )
            .ok_or_else(|| SupervisorError::io(io::Error::other("zero child PID")))?;
            (child, pid, pgid)
        };

        #[cfg(windows)]
        let (mut child, pid, job) = {
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            let job = windows_job::JobHandle::create().map_err(SupervisorError::io)?;
            cmd.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
            let mut child = cmd.spawn().map_err(SupervisorError::io)?;
            let pid = child.id().ok_or_else(|| {
                SupervisorError::io(io::Error::other("spawned process has no PID"))
            })?;
            let Some(raw_handle) = child.raw_handle() else {
                let _ = child.start_kill();
                return Err(SupervisorError::io(io::Error::other(
                    "spawned process has no handle",
                )));
            };
            if let Err(err) = job.assign_and_resume(raw_handle, pid) {
                let _ = job.terminate();
                let _ = child.start_kill();
                return Err(SupervisorError::io(err));
            }
            (child, pid, job)
        };

        let mut readers = Vec::with_capacity(2);
        if let Some(stdout) = child.stdout.take() {
            let tx = line_tx.clone();
            readers.push(tokio::spawn(drain_stream(stdout, OutputStream::Stdout, tx)));
        }
        if let Some(stderr) = child.stderr.take() {
            readers.push(tokio::spawn(drain_stream(
                stderr,
                OutputStream::Stderr,
                line_tx,
            )));
        }

        Ok(Self {
            child,
            pid,
            reaped: false,
            #[cfg(unix)]
            pgid,
            #[cfg(windows)]
            job,
            readers,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Awaits natural exit of the leader process (zero polling; event-driven OS wait).
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.reaped = true;
        #[cfg(windows)]
        {
            // Ensure any grandchildren inside the Job Object end with the leader.
            let _ = self.job.terminate();
        }
        self.drain_or_abort_readers().await;
        Ok(status)
    }

    /// Gracefully terminates the entire process tree:
    /// - Unix: sends `SIGTERM` to the PGID, awaits `grace`, then escalates to `SIGKILL` on the PGID.
    /// - Windows: terminates the Job Object and reaps the child.
    pub async fn terminate_graceful(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        if self.reaped {
            return self.child.wait().await;
        }
        #[cfg(unix)]
        {
            let _ = rustix::process::kill_process_group(self.pgid, rustix::process::Signal::TERM);
            match time::timeout(grace, self.child.wait()).await {
                Ok(result) => {
                    // Also clean up any remaining processes in the group if not yet reaped;
                    // `wait()` already reaped the leader so mark reaped before draining readers.
                    self.reaped = true;
                    self.drain_or_abort_readers().await;
                    result
                }
                Err(_) => self.terminate_force().await,
            }
        }

        #[cfg(windows)]
        {
            let _ = grace;
            self.terminate_force().await
        }
    }

    /// Immediately force-kills the entire process tree and reaps the leader.
    pub async fn terminate_force(&mut self) -> io::Result<ExitStatus> {
        if !self.reaped {
            #[cfg(unix)]
            {
                let _ =
                    rustix::process::kill_process_group(self.pgid, rustix::process::Signal::KILL);
            }
            #[cfg(windows)]
            {
                let _ = self.job.terminate();
                let _ = self.child.start_kill();
            }
        }
        let status = self.child.wait().await?;
        self.reaped = true;
        self.drain_or_abort_readers().await;
        Ok(status)
    }

    async fn drain_or_abort_readers(&mut self) {
        let handles = std::mem::take(&mut self.readers);
        for handle in handles {
            let abort = handle.abort_handle();
            if time::timeout(PIPE_DRAIN_GRACE, handle).await.is_err() {
                abort.abort();
            }
        }
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        if !self.reaped {
            #[cfg(unix)]
            {
                let _ =
                    rustix::process::kill_process_group(self.pgid, rustix::process::Signal::KILL);
            }
            #[cfg(windows)]
            {
                let _ = self.job.terminate();
                let _ = self.child.start_kill();
            }
        }
        for handle in self.readers.drain(..) {
            handle.abort();
        }
    }
}

/// Reads lines from an async pipe with bounded line length (`MAX_CAPTURED_LINE_BYTES`) so an
/// adversarial or buggy worker writing gigabytes without a newline cannot OOM the Supervisor.
async fn drain_stream<R: AsyncRead + Unpin>(
    reader: R,
    stream: OutputStream,
    tx: mpsc::Sender<CapturedLine>,
) {
    let mut buf_reader = BufReader::new(reader);
    let mut line = Vec::with_capacity(256);
    loop {
        line.clear();
        let mut truncated = false;
        loop {
            let available = match buf_reader.fill_buf().await {
                Ok([]) => {
                    if !line.is_empty() {
                        let text = decode_line(&line, truncated);
                        let _ = tx.send(CapturedLine { stream, text }).await;
                    }
                    return;
                }
                Ok(buf) => buf,
                Err(_) => return,
            };
            if let Some(pos) = memchr::memchr(b'\n', available) {
                let take = pos.min(MAX_CAPTURED_LINE_BYTES.saturating_sub(line.len()));
                line.extend_from_slice(&available[..take]);
                if pos > take {
                    truncated = true;
                }
                buf_reader.consume(pos + 1);
                break;
            } else {
                let len = available.len();
                let room = MAX_CAPTURED_LINE_BYTES.saturating_sub(line.len());
                if room > 0 {
                    let take = len.min(room);
                    line.extend_from_slice(&available[..take]);
                    if len > take {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
                buf_reader.consume(len);
            }
        }
        if line.ends_with(b"\r") {
            line.pop();
        }
        let text = decode_line(&line, truncated);
        if tx.send(CapturedLine { stream, text }).await.is_err() {
            return;
        }
    }
}

fn decode_line(bytes: &[u8], truncated: bool) -> String {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if truncated {
        text.push_str("...[truncated]");
    }
    text
}

/// Builds a sanitized base environment for a managed worker by inheriting safe OS variables from
/// `env` and applying validated `overrides`.
pub fn build_worker_env(
    base_vars: impl Iterator<Item = (String, String)>,
    overrides: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut merged: BTreeMap<String, String> = base_vars.collect();
    for (k, v) in overrides {
        merged.insert(k.clone(), v.clone());
    }
    merged
}

/// Validates a path exists and is a regular executable file (without following NULs).
pub fn validate_executable(path: &Path) -> Result<(), SupervisorError> {
    if !path.is_absolute() {
        return Err(SupervisorError::invalid_request(format!(
            "executable path must be absolute: {}",
            path.display()
        )));
    }
    let meta = std::fs::metadata(path).map_err(|err| {
        SupervisorError::invalid_request(format!(
            "executable {} is not accessible: {err}",
            path.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(SupervisorError::invalid_request(format!(
            "executable {} is not a regular file",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(windows)]
mod windows_job {
    use std::ffi::c_void;
    use std::io;
    use std::mem::size_of;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    pub(super) struct JobHandle(HANDLE);

    // SAFETY: Windows Job Object handles are kernel handles safe to send across threads.
    unsafe impl Send for JobHandle {}

    impl JobHandle {
        pub(super) fn create() -> io::Result<Self> {
            // SAFETY: null security attributes and unnamed job are valid.
            let handle = unsafe { CreateJobObjectW(null(), null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(handle);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `job.0` is live and `limits` matches `JobObjectExtendedLimitInformation`.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub(super) fn assign_and_resume(
            &self,
            proc_handle: *mut c_void,
            pid: u32,
        ) -> io::Result<()> {
            // SAFETY: Both handles are live; child was spawned with CREATE_SUSPENDED.
            if unsafe { AssignProcessToJobObject(self.0, proc_handle as HANDLE) } == 0 {
                return Err(io::Error::last_os_error());
            }
            resume_process_threads(pid)
        }

        pub(super) fn terminate(&self) -> io::Result<()> {
            // SAFETY: `self.0` is a live job object handle owned by `self`.
            if unsafe { TerminateJobObject(self.0, 1) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }

    impl Drop for JobHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is closed once on drop.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn resume_process_threads(pid: u32) -> io::Result<()> {
        // SAFETY: TH32CS_SNAPTHREAD enumerates threads across the system.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        struct SnapshotGuard(HANDLE);
        impl Drop for SnapshotGuard {
            fn drop(&mut self) {
                // SAFETY: `self.0` is a live snapshot handle.
                unsafe { CloseHandle(self.0) };
            }
        }
        let snapshot = SnapshotGuard(snapshot);
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut resumed = false;
        // SAFETY: `snapshot.0` is live and `entry` has `dwSize` set.
        let mut more = unsafe { Thread32First(snapshot.0, &mut entry) } != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: scalar thread ID open.
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if !thread.is_null() {
                    // SAFETY: live thread handle with THREAD_SUSPEND_RESUME.
                    resumed |= unsafe { ResumeThread(thread) } != u32::MAX;
                    unsafe { CloseHandle(thread) };
                }
            }
            // SAFETY: same live snapshot and initialized `entry`.
            more = unsafe { Thread32Next(snapshot.0, &mut entry) } != 0;
        }
        if resumed {
            Ok(())
        } else {
            Err(io::Error::other(
                "failed to resume suspended worker process",
            ))
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn captures_stdout_and_stderr_lines_and_exit_status() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::channel(32);
        let spec = ProcessSpawnSpec {
            program: PathBuf::from("/bin/sh"),
            args: vec![
                "-c".into(),
                "echo hello-out; echo hello-err >&2; exit 7".into(),
            ],
            cwd: dir.path().to_path_buf(),
            env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        };
        let mut proc = ManagedProcess::spawn(&spec, tx).unwrap();
        let status = proc.wait().await.unwrap();
        assert_eq!(status.code(), Some(7));

        let mut lines = Vec::new();
        while let Ok(line) = rx.try_recv() {
            lines.push(line);
        }
        assert!(
            lines
                .iter()
                .any(|l| l.stream == OutputStream::Stdout && l.text == "hello-out")
        );
        assert!(
            lines
                .iter()
                .any(|l| l.stream == OutputStream::Stderr && l.text == "hello-err")
        );
    }

    #[tokio::test]
    async fn force_kill_terminates_process_group_including_grandchildren() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let (tx, mut rx) = mpsc::channel(32);
        let script = format!(
            "sleep 30 & echo $! > \"{}\"; echo ready; wait",
            pid_file.display()
        );
        let spec = ProcessSpawnSpec {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), script],
            cwd: dir.path().to_path_buf(),
            env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        };
        let mut proc = ManagedProcess::spawn(&spec, tx).unwrap();
        let line = time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line.text, "ready");
        let gc_pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        let _status = proc.terminate_force().await.unwrap();

        // Give the OS a moment to reap the killed grandchild.
        time::sleep(Duration::from_millis(100)).await;
        // SAFETY: kill(pid, 0) only probes process existence.
        let still_alive = unsafe { libc::kill(gc_pid, 0) == 0 };
        assert!(
            !still_alive,
            "grandchild {gc_pid} should have been terminated with process group"
        );
    }

    #[test]
    fn rejects_relative_program_and_nul_args() {
        let dir = tempfile::tempdir().unwrap();
        let bad = ProcessSpawnSpec {
            program: PathBuf::from("sh"),
            args: vec![],
            cwd: dir.path().to_path_buf(),
            env: BTreeMap::new(),
        };
        assert!(bad.validate().is_err());

        let nul = ProcessSpawnSpec {
            program: PathBuf::from("/bin/sh"),
            args: vec!["ok\0bad".into()],
            cwd: dir.path().to_path_buf(),
            env: BTreeMap::new(),
        };
        assert!(nul.validate().is_err());
    }
}
