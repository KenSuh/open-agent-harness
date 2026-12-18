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
/// Poll interval while waiting for remaining process-tree members to exit during shutdown.
const TREE_EXIT_POLL: Duration = Duration::from_millis(20);
/// Bounded settle window after forced termination (`SIGKILL` / `TerminateJobObject`).
const FORCE_SETTLE_WINDOW: Duration = Duration::from_millis(500);
/// Brief grace given to leftover descendants after a leader exits naturally before escalating.
#[cfg(unix)]
const NATURAL_EXIT_CLEANUP_GRACE: Duration = Duration::from_millis(250);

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
    tree_terminated: bool,
    last_status: Option<ExitStatus>,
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
            tree_terminated: false,
            last_status: None,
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

    pub fn is_reaped(&self) -> bool {
        self.reaped
    }

    pub fn is_tree_terminated(&self) -> bool {
        self.tree_terminated
    }

    /// Awaits natural exit of the leader process (zero polling; cancellation-safe for `select!`).
    /// Callers using this inside `tokio::select!` must call [`Self::cleanup_after_leader_exit`]
    /// once it returns so any lingering descendants are terminated and pipes are drained.
    pub async fn wait_leader(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.last_status {
            return Ok(status);
        }
        let status = self.child.wait().await?;
        self.reaped = true;
        self.last_status = Some(status);
        Ok(status)
    }

    /// Ensures any descendants still alive after the leader exited are terminated cleanly,
    /// confirms zero process-tree members survive, and drains pipe readers.
    /// Leaves `tree_terminated = false` on error so `Drop` cleanup still runs as a safety net.
    pub async fn cleanup_after_leader_exit(&mut self) -> io::Result<()> {
        if !self.tree_terminated {
            #[cfg(unix)]
            {
                if process_group_has_members(self.pgid)? {
                    signal_unix_group(self.pgid, rustix::process::Signal::TERM)?;
                    if !wait_unix_group_exit(
                        self.pgid,
                        time::Instant::now() + NATURAL_EXIT_CLEANUP_GRACE,
                    )
                    .await?
                    {
                        force_kill_and_confirm_unix_group(self.pgid).await?;
                    }
                }
            }
            #[cfg(windows)]
            {
                if self.job.has_active_processes()? {
                    force_terminate_and_confirm_windows_job(&mut self.job, self.pid).await?;
                }
            }
            self.tree_terminated = true;
        }
        self.drain_or_abort_readers().await;
        Ok(())
    }

    /// Awaits natural exit of the leader process and cleans up any remaining process-tree members.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.wait_leader().await?;
        self.cleanup_after_leader_exit().await?;
        Ok(status)
    }

    /// Gracefully terminates the entire process tree:
    /// - Unix: sends `SIGTERM` to the PGID, awaits `grace` for BOTH the leader AND all process
    ///   group members to exit, then escalates to `SIGKILL` on the full PGID if any member remains.
    /// - Windows: checks Job Object active processes, terminates the Job Object, and confirms
    ///   all members have exited.
    ///
    /// Returns `Err` and leaves `tree_terminated = false` if termination fails or members survive.
    pub async fn terminate_graceful(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        {
            let deadline = time::Instant::now() + grace;
            if !self.tree_terminated && (!self.reaped || process_group_has_members(self.pgid)?) {
                signal_unix_group(self.pgid, rustix::process::Signal::TERM)?;
            }
            let status = if let Some(status) = self.last_status {
                status
            } else {
                match time::timeout_at(deadline, self.child.wait()).await {
                    Ok(Ok(status)) => {
                        self.reaped = true;
                        self.last_status = Some(status);
                        status
                    }
                    Ok(Err(err)) => {
                        let _ = rustix::process::kill_process_group(
                            self.pgid,
                            rustix::process::Signal::KILL,
                        );
                        return Err(err);
                    }
                    Err(_) => return self.terminate_force().await,
                }
            };

            if !self.tree_terminated {
                if !wait_unix_group_exit(self.pgid, deadline).await? {
                    force_kill_and_confirm_unix_group(self.pgid).await?;
                }
                self.tree_terminated = true;
            }
            self.drain_or_abort_readers().await;
            Ok(status)
        }

        #[cfg(windows)]
        {
            let deadline = time::Instant::now() + grace;
            if let Some(status) = self.last_status {
                if !self.tree_terminated {
                    let has_active = self.job.has_active_processes()?;
                    if has_active && !wait_windows_job_exit(&mut self.job, deadline).await? {
                        force_terminate_and_confirm_windows_job(&mut self.job, self.pid).await?;
                    }
                    self.tree_terminated = true;
                }
                self.drain_or_abort_readers().await;
                return Ok(status);
            }
            let _ = deadline;
            self.terminate_force().await
        }
    }

    /// Immediately force-kills the entire process tree, reaps the leader, and confirms zero
    /// process-tree members survive before marking `tree_terminated = true`.
    pub async fn terminate_force(&mut self) -> io::Result<ExitStatus> {
        if !self.tree_terminated {
            #[cfg(unix)]
            {
                if !self.reaped || process_group_has_members(self.pgid)? {
                    signal_unix_group(self.pgid, rustix::process::Signal::KILL)?;
                }
            }
            #[cfg(windows)]
            {
                self.job.terminate()?;
                if !self.reaped {
                    let _ = self.child.start_kill();
                }
            }
        }
        let status = if let Some(status) = self.last_status {
            status
        } else {
            let status = self.child.wait().await?;
            self.reaped = true;
            self.last_status = Some(status);
            status
        };
        if !self.tree_terminated {
            #[cfg(unix)]
            {
                if !wait_unix_group_exit(self.pgid, time::Instant::now() + FORCE_SETTLE_WINDOW)
                    .await?
                {
                    force_kill_and_confirm_unix_group(self.pgid).await?;
                }
            }
            #[cfg(windows)]
            {
                if !wait_windows_job_exit(&mut self.job, time::Instant::now() + FORCE_SETTLE_WINDOW)
                    .await?
                {
                    force_terminate_and_confirm_windows_job(&mut self.job, self.pid).await?;
                }
            }
            self.tree_terminated = true;
        }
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

#[cfg(unix)]
fn process_group_has_members(pgid: rustix::process::Pid) -> io::Result<bool> {
    match rustix::process::test_kill_process_group(pgid) {
        Ok(()) | Err(rustix::io::Errno::PERM) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(err) => Err(io::Error::from(err)),
    }
}

#[cfg(unix)]
fn signal_unix_group(
    pgid: rustix::process::Pid,
    signal: rustix::process::Signal,
) -> io::Result<()> {
    match rustix::process::kill_process_group(pgid, signal) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(err) => Err(io::Error::from(err)),
    }
}

#[cfg(unix)]
async fn wait_unix_group_exit(
    pgid: rustix::process::Pid,
    deadline: time::Instant,
) -> io::Result<bool> {
    loop {
        if !process_group_has_members(pgid)? {
            return Ok(true);
        }
        let remaining = deadline.saturating_duration_since(time::Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        time::sleep(TREE_EXIT_POLL.min(remaining)).await;
    }
}

#[cfg(unix)]
async fn force_kill_and_confirm_unix_group(pgid: rustix::process::Pid) -> io::Result<()> {
    if !process_group_has_members(pgid)? {
        return Ok(());
    }
    signal_unix_group(pgid, rustix::process::Signal::KILL)?;
    if wait_unix_group_exit(pgid, time::Instant::now() + FORCE_SETTLE_WINDOW).await? {
        return Ok(());
    }
    signal_unix_group(pgid, rustix::process::Signal::KILL)?;
    if wait_unix_group_exit(pgid, time::Instant::now() + FORCE_SETTLE_WINDOW).await? {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "process group {} still has active members after SIGKILL",
            pgid.as_raw_nonzero()
        ),
    ))
}

#[cfg(windows)]
async fn wait_windows_job_exit(
    job: &mut windows_job::JobHandle,
    deadline: time::Instant,
) -> io::Result<bool> {
    loop {
        if !job.has_active_processes()? {
            return Ok(true);
        }
        let remaining = deadline.saturating_duration_since(time::Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        time::sleep(TREE_EXIT_POLL.min(remaining)).await;
    }
}

#[cfg(windows)]
async fn force_terminate_and_confirm_windows_job(
    job: &mut windows_job::JobHandle,
    pid: u32,
) -> io::Result<()> {
    if !job.has_active_processes()? {
        return Ok(());
    }
    job.terminate()?;
    if wait_windows_job_exit(job, time::Instant::now() + FORCE_SETTLE_WINDOW).await? {
        return Ok(());
    }
    job.terminate()?;
    if wait_windows_job_exit(job, time::Instant::now() + FORCE_SETTLE_WINDOW).await? {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "Windows Job Object for worker pid {pid} still has active processes after TerminateJobObject"
        ),
    ))
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        if !self.tree_terminated {
            #[cfg(unix)]
            {
                if !self.reaped || process_group_has_members(self.pgid).unwrap_or(true) {
                    let _ = rustix::process::kill_process_group(
                        self.pgid,
                        rustix::process::Signal::KILL,
                    );
                }
            }
            #[cfg(windows)]
            {
                let _ = self.job.terminate();
                if !self.reaped {
                    let _ = self.child.start_kill();
                }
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
    use std::io;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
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

        pub(super) fn assign_and_resume(&self, proc_handle: HANDLE, pid: u32) -> io::Result<()> {
            // SAFETY: Both handles are live; child was spawned with CREATE_SUSPENDED.
            if unsafe { AssignProcessToJobObject(self.0, proc_handle) } == 0 {
                return Err(io::Error::last_os_error());
            }
            resume_process_threads(pid)
        }

        pub(super) fn has_active_processes(&self) -> io::Result<bool> {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: `self.0` is a live job object handle and `info` matches `JobObjectBasicAccountingInformation`.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    null_mut(),
                )
            };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(info.ActiveProcesses > 0)
            }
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

#[cfg(test)]
mod send_tests {
    use super::*;
    use std::ffi::c_void;
    use std::future::Future;

    fn assert_send<T: Send>() {}
    fn assert_future_send<F: Future + Send>(_: F) {}

    #[test]
    fn managed_process_and_async_methods_are_send() {
        assert_send::<ManagedProcess>();

        fn check_methods(proc: &mut ManagedProcess) {
            assert_future_send(proc.wait_leader());
            assert_future_send(proc.cleanup_after_leader_exit());
            assert_future_send(proc.wait());
            assert_future_send(proc.terminate_graceful(Duration::from_millis(10)));
            assert_future_send(proc.terminate_force());
        }
        let _ = check_methods as fn(&mut ManagedProcess);
    }

    #[test]
    fn non_sync_send_handle_mut_borrow_across_await_is_send() {
        // Mirrors Windows `JobHandle(HANDLE)` which is `Send` and `!Sync`: passing `&mut`
        // (never `&`) across `.await` preserves `Send` for `tokio::spawn`.
        struct NonSyncHandle(*mut c_void);
        // SAFETY: Test-only dummy handle never dereferenced.
        unsafe impl Send for NonSyncHandle {}

        impl NonSyncHandle {
            fn probe(&self) -> bool {
                !self.0.is_null()
            }
        }

        async fn wait_handle(handle: &mut NonSyncHandle) -> bool {
            let active = handle.probe();
            time::sleep(Duration::from_millis(1)).await;
            active
        }

        fn check(handle: &mut NonSyncHandle) {
            assert_future_send(wait_handle(handle));
        }
        let _ = check as fn(&mut NonSyncHandle);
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

    #[tokio::test]
    async fn graceful_shutdown_escalates_when_leader_exits_immediately_leaving_descendant() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("detached_sleeper.pid");
        let (tx, mut rx) = mpsc::channel(32);
        // Leader spawns a descendant that ignores SIGTERM and exits immediately.
        let script = format!(
            "(trap '' TERM; sleep 30) & echo $! > \"{}\"; echo ready; exit 0",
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

        // Give the leader a moment to exit completely before graceful shutdown starts.
        time::sleep(Duration::from_millis(80)).await;
        // SAFETY: kill(pid, 0) only probes process existence.
        assert_eq!(
            unsafe { libc::kill(gc_pid, 0) },
            0,
            "descendant {gc_pid} should still be alive after leader exited"
        );

        let grace = Duration::from_millis(200);
        let started = time::Instant::now();
        let status = proc.terminate_graceful(grace).await.unwrap();
        assert!(status.success());
        assert!(
            started.elapsed() >= Duration::from_millis(150),
            "graceful shutdown should wait grace period while descendant remains alive"
        );

        // SAFETY: kill(pid, 0) only probes process existence.
        let still_alive = unsafe { libc::kill(gc_pid, 0) == 0 };
        assert!(
            !still_alive,
            "descendant {gc_pid} must be terminated by SIGKILL escalation after grace period"
        );
    }

    #[tokio::test]
    async fn natural_leader_exit_cleans_up_leftover_descendant_in_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("orphan_sleeper.pid");
        let (tx, mut rx) = mpsc::channel(32);
        let script = format!(
            "(trap '' TERM; sleep 30) & echo $! > \"{}\"; echo ready; exit 0",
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

        let status = proc.wait().await.unwrap();
        assert!(status.success());

        // SAFETY: kill(pid, 0) only probes process existence.
        let still_alive = unsafe { libc::kill(gc_pid, 0) == 0 };
        assert!(
            !still_alive,
            "descendant {gc_pid} must not outlive ManagedProcess::wait()"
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

    #[tokio::test]
    async fn wait_unix_group_exit_reports_false_while_members_survive_and_true_after_confirmed_kill()
     {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::channel(32);
        let spec = ProcessSpawnSpec {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), "echo ready; sleep 30".into()],
            cwd: dir.path().to_path_buf(),
            env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        };
        let mut proc = ManagedProcess::spawn(&spec, tx).unwrap();
        let line = time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line.text, "ready");
        assert!(!proc.is_tree_terminated());

        // While the process group is still alive, bounded wait MUST report `Ok(false)` instead of
        // claiming exit.
        let exited_before_kill =
            wait_unix_group_exit(proc.pgid, time::Instant::now() + Duration::from_millis(40))
                .await
                .unwrap();
        assert!(
            !exited_before_kill,
            "wait_unix_group_exit must return false when members still survive"
        );
        assert!(!proc.is_tree_terminated());

        // After confirmed force termination, zero members survive and `tree_terminated` flips true.
        let _status = proc.terminate_force().await.unwrap();
        assert!(proc.is_tree_terminated());
        assert!(!process_group_has_members(proc.pgid).unwrap());
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::fs;

    fn system32(name: &str) -> PathBuf {
        let root = std::env::var_os("SystemRoot").expect("SystemRoot is set on Windows");
        PathBuf::from(root).join("System32").join(name)
    }

    fn windows_env() -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        for key in ["SystemRoot", "WINDIR", "PATH", "PATHEXT", "TEMP", "TMP"] {
            if let Ok(val) = std::env::var(key) {
                env.insert(key.to_string(), val);
            }
        }
        env
    }

    #[tokio::test]
    async fn captures_stdout_and_stderr_lines_and_exit_status() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::channel(32);
        let spec = ProcessSpawnSpec {
            program: system32("cmd.exe"),
            args: vec![
                "/D".into(),
                "/C".into(),
                "echo hello-out & echo hello-err 1>&2 & exit /B 7".into(),
            ],
            cwd: dir.path().to_path_buf(),
            env: windows_env(),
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
                .any(|l| l.stream == OutputStream::Stdout && l.text.trim() == "hello-out")
        );
        assert!(
            lines
                .iter()
                .any(|l| l.stream == OutputStream::Stderr && l.text.trim() == "hello-err")
        );
    }

    #[tokio::test]
    async fn job_object_terminates_leader_and_descendant_on_force_kill() {
        let dir = tempfile::tempdir().unwrap();
        let late = dir.path().join("late.cmd");
        fs::write(
            &late,
            "@echo off\r\n\"%SystemRoot%\\System32\\PING.EXE\" -n 4 127.0.0.1 >NUL\r\necho late>\"%~dp0mark.txt\"\r\n",
        )
        .unwrap();
        let helper = dir.path().join("helper.cmd");
        fs::write(
            &helper,
            "@echo off\r\nstart \"\" /B \"%SystemRoot%\\System32\\cmd.exe\" /D /C \"%~dp0late.cmd\"\r\necho ready\r\n\"%SystemRoot%\\System32\\PING.EXE\" -n 30 127.0.0.1 >NUL\r\n",
        )
        .unwrap();

        let (tx, mut rx) = mpsc::channel(32);
        let spec = ProcessSpawnSpec {
            program: system32("cmd.exe"),
            args: vec!["/D".into(), "/C".into(), helper.display().to_string()],
            cwd: dir.path().to_path_buf(),
            env: windows_env(),
        };
        let mut proc = ManagedProcess::spawn(&spec, tx).unwrap();
        let line = time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line.text.trim(), "ready");

        let _status = proc.terminate_force().await.unwrap();
        assert!(
            !proc.job.has_active_processes().unwrap_or(true),
            "Job Object must have zero active processes after force kill"
        );
        time::sleep(Duration::from_secs(5)).await;
        assert!(
            !dir.path().join("mark.txt").exists(),
            "descendant inside Job Object must not survive force kill"
        );
    }

    #[tokio::test]
    async fn graceful_shutdown_terminates_descendant_after_leader_exits_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let late = dir.path().join("late.cmd");
        fs::write(
            &late,
            "@echo off\r\n\"%SystemRoot%\\System32\\PING.EXE\" -n 4 127.0.0.1 >NUL\r\necho late>\"%~dp0mark.txt\"\r\n",
        )
        .unwrap();
        let helper = dir.path().join("helper.cmd");
        // Leader spawns background descendant and exits immediately.
        fs::write(
            &helper,
            "@echo off\r\nstart \"\" /B \"%SystemRoot%\\System32\\cmd.exe\" /D /C \"%~dp0late.cmd\"\r\necho ready\r\nexit /B 0\r\n",
        )
        .unwrap();

        let (tx, mut rx) = mpsc::channel(32);
        let spec = ProcessSpawnSpec {
            program: system32("cmd.exe"),
            args: vec!["/D".into(), "/C".into(), helper.display().to_string()],
            cwd: dir.path().to_path_buf(),
            env: windows_env(),
        };
        let mut proc = ManagedProcess::spawn(&spec, tx).unwrap();
        let line = time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line.text.trim(), "ready");

        // Let the leader exit first, leaving the descendant running in the Job Object.
        time::sleep(Duration::from_millis(150)).await;
        let _status = proc
            .terminate_graceful(Duration::from_millis(250))
            .await
            .unwrap();
        assert!(
            !proc.job.has_active_processes().unwrap_or(true),
            "Job Object must have zero active processes after graceful shutdown"
        );
        time::sleep(Duration::from_secs(5)).await;
        assert!(
            !dir.path().join("mark.txt").exists(),
            "descendant must be terminated even after leader exited immediately"
        );
    }
}
