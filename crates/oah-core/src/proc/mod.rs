// 프로세스 실행: 절대 경로 하나를 셸 없이 인자 벡터로 실행하고, 마감 시간과 출력 상한을 넘으면 멈춘다.
//! Runs one program by absolute path, without a shell, with a deadline and an output limit (CONTRACTS C1).
//!
//! Crate-private. The child gets exactly the session's environment (`Env`) and piped output.
//! Reader threads drain stdout and stderr. Buffered input has its own writer so blocking on stdin
//! cannot hide a deadline or output overflow from the caller, which kills and reaps the owned child.

pub(crate) mod resolve;
pub(crate) mod tree;

use crate::paths::Env;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// One run: the program's absolute path, its arguments, the whole deadline and the byte limit of each stream.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Run<'a> {
    pub program: &'a Path,
    pub args: &'a [&'a str],
    pub deadline: Duration,
    pub limit: usize,
}

#[derive(Debug)]
pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum ProcError {
    /// The program path is not absolute; nothing was started.
    NotAbsolute,
    /// The program could not be started.
    Spawn(io::Error),
    /// The deadline passed; the child was killed.
    Timeout,
    /// A stream passed the byte limit; the child was killed.
    TooLarge,
    /// Waiting for the child or reading its output failed; the child was killed.
    Wait(io::Error),
}

impl fmt::Display for ProcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProcError::NotAbsolute => f.write_str("the program path is not absolute"),
            ProcError::Spawn(error) => write!(f, "it could not be started: {error}"),
            ProcError::Timeout => f.write_str("it did not finish in time"),
            ProcError::TooLarge => f.write_str("it printed more than expected"),
            ProcError::Wait(error) => write!(f, "waiting for it failed: {error}"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Stream {
    Out,
    Err,
}

enum Completed {
    Output(Stream, Vec<u8>),
    Input(io::Result<()>),
}

enum Input<'a> {
    Absent,
    Small(&'a [u8]),
    Buffered(Vec<u8>),
}

const BUFFERED_INPUT_LIMIT: usize = 128 * 1024;
const BUFFERED_STDERR_LIMIT: usize = 4096;

#[cfg(test)]
mod buffered_input_tests;

#[cfg(all(test, windows))]
mod tests;

/// Runs `run.program` with `run.args` and the variables of `env`, and returns its exit status and output.
pub(crate) fn run(env: &Env, run: &Run<'_>) -> Result<Output, ProcError> {
    run_args(env, run.program, run.args, run.deadline, run.limit)
}

pub(crate) fn background_command(program: &Path) -> Command {
    let command = Command::new(program);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let mut command = command;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    command
}

/// [`run`] with arguments that need not be UTF-8: an npm shim's script path, or a configured command's own.
pub(crate) fn run_args<A: AsRef<std::ffi::OsStr>>(
    env: &Env,
    program: &Path,
    args: &[A],
    deadline: Duration,
    limit: usize,
) -> Result<Output, ProcError> {
    run_args_in(env, program, args, deadline, limit, None, None)
}

pub(crate) fn run_args_in<A: AsRef<std::ffi::OsStr>>(
    env: &Env,
    program: &Path,
    args: &[A],
    deadline: Duration,
    limit: usize,
    directory: Option<&Path>,
    input: Option<&[u8]>,
) -> Result<Output, ProcError> {
    if !program.is_absolute() {
        return Err(ProcError::NotAbsolute);
    }
    if input.is_some_and(|bytes| bytes.len() > 1024) {
        return Err(ProcError::Wait(io::Error::new(
            io::ErrorKind::InvalidInput,
            "status request is too large",
        )));
    }
    let deadline = Instant::now() + deadline;
    let command = configured_command(env, program, args, directory);
    let input = input.map_or(Input::Absent, Input::Small);
    capture(command, deadline, [limit, limit], input)
}

/// Runs with a bounded request while draining both output streams. `run.limit` applies to stdout.
pub(crate) fn run_buffered_input(
    env: &Env,
    run: &Run<'_>,
    directory: &Path,
    input: Vec<u8>,
) -> Result<Output, ProcError> {
    if !run.program.is_absolute() {
        return Err(ProcError::NotAbsolute);
    }
    if input.len() > BUFFERED_INPUT_LIMIT {
        return Err(ProcError::Wait(io::Error::new(
            io::ErrorKind::InvalidInput,
            "buffered request is too large",
        )));
    }
    let deadline = Instant::now() + run.deadline;
    let command = configured_command(env, run.program, run.args, Some(directory));
    capture(
        command,
        deadline,
        [run.limit, BUFFERED_STDERR_LIMIT],
        Input::Buffered(input),
    )
}

fn configured_command(
    env: &Env,
    program: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    directory: Option<&Path>,
) -> Command {
    let mut command = background_command(program);
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    command.args(args).env_clear().envs(env.vars());
    command
}

/// Retries a transient Linux `ETXTBSY` (`ExecutableFileBusy`) error on spawn.
///
/// On Linux, a freshly written executable can briefly fail `execve` with `ETXTBSY` while a
/// sibling thread's concurrently forked child still holds an inherited `O_CLOEXEC` writable
/// descriptor before calling `execve`. Retrying briefly within the existing deadline clears
/// that race without weakening security or timeout contracts.
pub(super) fn retry_spawn_busy<T>(
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
    mut spawn: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    retry_spawn_busy_with(
        cfg!(target_os = "linux"),
        deadline,
        cancelled,
        10,
        Duration::from_millis(10),
        &mut spawn,
    )
}

fn retry_spawn_busy_with<T>(
    retry_on_busy: bool,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
    max_retries: u32,
    backoff: Duration,
    spawn: &mut impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let mut attempts = 0;
    loop {
        match spawn() {
            Err(error)
                if retry_on_busy
                    && error.kind() == io::ErrorKind::ExecutableFileBusy
                    && attempts < max_retries
                    && !cancelled() =>
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(error);
                }
                attempts += 1;
                std::thread::sleep(backoff.min(remaining));
            }
            other => return other,
        }
    }
}

fn capture(
    mut command: Command,
    deadline: Instant,
    [stdout_limit, stderr_limit]: [usize; 2],
    input: Input<'_>,
) -> Result<Output, ProcError> {
    command
        .stdin(if matches!(input, Input::Absent) {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child =
        retry_spawn_busy(deadline, &|| false, || command.spawn()).map_err(ProcError::Spawn)?;
    let (sender, receiver) = mpsc::channel();
    let readers = [
        drain(
            child.stdout.take(),
            Stream::Out,
            stdout_limit,
            sender.clone(),
        ),
        drain(
            child.stderr.take(),
            Stream::Err,
            stderr_limit,
            sender.clone(),
        ),
    ];
    if let Some(error) = readers.into_iter().find_map(Result::err) {
        return Err(stop(&mut child, ProcError::Spawn(error)));
    }
    let mut pending_input = false;
    match (input, child.stdin.take()) {
        (Input::Small(bytes), Some(mut stdin)) => stdin
            .write_all(bytes)
            .map_err(|error| stop(&mut child, ProcError::Wait(error)))?,
        (Input::Buffered(bytes), Some(mut stdin)) => {
            let writer = sender.clone();
            std::thread::Builder::new()
                .name(String::from("oah-proc-input"))
                .spawn(move || {
                    let result = stdin.write_all(&bytes);
                    drop(stdin);
                    let _ = writer.send(Ok(Completed::Input(result)));
                })
                .map_err(|error| stop(&mut child, ProcError::Spawn(error)))?;
            pending_input = true;
        }
        _ => {}
    }
    drop(sender);
    let (mut stdout, mut stderr) = (None, None);
    let mut broken_pipe = None;
    while pending_input || stdout.is_none() || stderr.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(left) {
            Ok(Ok(Completed::Output(Stream::Out, bytes))) => stdout = Some(bytes),
            Ok(Ok(Completed::Output(Stream::Err, bytes))) => stderr = Some(bytes),
            Ok(Ok(Completed::Input(Ok(())))) => pending_input = false,
            Ok(Ok(Completed::Input(Err(error)))) if error.kind() == io::ErrorKind::BrokenPipe => {
                broken_pipe = Some(error);
                pending_input = false;
            }
            Ok(Ok(Completed::Input(Err(error)))) => {
                return Err(stop(&mut child, ProcError::Wait(error)));
            }
            Ok(Err(error)) => return Err(stop(&mut child, error)),
            Err(RecvTimeoutError::Timeout) => return Err(stop(&mut child, ProcError::Timeout)),
            Err(RecvTimeoutError::Disconnected) => {
                let error = io::Error::other("an output reader stopped");
                return Err(stop(&mut child, ProcError::Wait(error)));
            }
        }
    }
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success()
                    && let Some(error) = broken_pipe
                {
                    return Err(ProcError::Wait(error));
                }
                return Ok(Output {
                    status,
                    stdout: stdout.unwrap_or_default(),
                    stderr: stderr.unwrap_or_default(),
                });
            }
            Ok(None) if Instant::now() >= deadline => {
                return Err(stop(&mut child, ProcError::Timeout));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => return Err(stop(&mut child, ProcError::Wait(error))),
        }
    }
}

fn stop(child: &mut Child, error: ProcError) -> ProcError {
    let _ = child.kill();
    let _ = child.wait();
    error
}

/// Reads one stream on its own thread and sends the bytes, or `TooLarge` as soon as they pass `limit`.
fn drain(
    source: Option<impl Read + Send + 'static>,
    stream: Stream,
    limit: usize,
    sender: Sender<Result<Completed, ProcError>>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name(String::from("oah-proc-output"))
        .spawn(move || {
            let result = match source {
                Some(mut source) => read_bounded(&mut source, limit),
                None => Ok(Vec::new()),
            };
            let _ = sender.send(result.map(|bytes| Completed::Output(stream, bytes)));
        })
        .map(|_| ())
}

fn read_bounded(source: &mut impl Read, limit: usize) -> Result<Vec<u8>, ProcError> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = match source.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(ProcError::Wait(error)),
        };
        if out.len() + count > limit {
            return Err(ProcError::TooLarge);
        }
        out.extend_from_slice(&chunk[..count]);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn env() -> Env {
        let mut env = Env::new(std::env::temp_dir()).unwrap();
        env.set("PATH", "/usr/bin:/bin");
        env
    }

    fn sh(script: &str, deadline: Duration, limit: usize) -> Result<Output, ProcError> {
        let program = PathBuf::from("/bin/sh");
        run(
            &env(),
            &Run {
                program: &program,
                args: &["-c", script],
                deadline,
                limit,
            },
        )
    }

    #[test]
    fn a_finished_run_returns_its_status_and_both_streams() {
        let output = sh(
            "echo out; echo err >&2; exit 3",
            Duration::from_secs(10),
            64,
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
    }

    #[test]
    fn the_child_sees_only_the_session_environment() {
        let mut env = env();
        env.set("OAH_SAMPLE", "from-env");
        let program = PathBuf::from("/bin/sh");
        let output = run(
            &env,
            &Run {
                program: &program,
                args: &["-c", "echo \"$OAH_SAMPLE:${CARGO:-unset}\""],
                deadline: Duration::from_secs(10),
                limit: 64,
            },
        )
        .unwrap();
        assert_eq!(output.stdout, b"from-env:unset\n");
    }

    #[test]
    fn a_relative_program_is_refused_before_anything_starts() {
        let program = PathBuf::from("sh");
        let refused = run(
            &env(),
            &Run {
                program: &program,
                args: &["-c", "exit 0"],
                deadline: Duration::from_secs(1),
                limit: 64,
            },
        );
        assert!(matches!(refused, Err(ProcError::NotAbsolute)));
    }

    #[test]
    fn a_missing_program_is_a_spawn_failure() {
        let program = PathBuf::from("/nonexistent-oah-sample/oah");
        let failed = run(
            &env(),
            &Run {
                program: &program,
                args: &[],
                deadline: Duration::from_secs(1),
                limit: 64,
            },
        );
        assert!(matches!(failed, Err(ProcError::Spawn(_))));
    }

    #[test]
    fn a_run_past_its_deadline_is_killed_promptly() {
        let started = Instant::now();
        let failed = sh("sleep 5", Duration::from_millis(200), 64);
        assert!(matches!(failed, Err(ProcError::Timeout)), "{failed:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_grandchild_holding_the_pipes_does_not_extend_the_deadline() {
        let started = Instant::now();
        let failed = sh("sleep 5 & echo started", Duration::from_millis(300), 64);
        assert!(matches!(failed, Err(ProcError::Timeout)), "{failed:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn output_past_the_limit_stops_the_run() {
        let started = Instant::now();
        let failed = sh(
            "while :; do echo 0123456789; done",
            Duration::from_secs(10),
            1024,
        );
        assert!(matches!(failed, Err(ProcError::TooLarge)), "{failed:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn retry_spawn_busy_clears_transient_etxtbsy_and_preserves_other_errors() {
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut tries = 0;
        let value = retry_spawn_busy_with(
            true,
            deadline,
            &|| false,
            5,
            Duration::from_millis(1),
            &mut || {
                tries += 1;
                if tries < 3 {
                    Err(io::Error::new(
                        io::ErrorKind::ExecutableFileBusy,
                        "text file busy",
                    ))
                } else {
                    Ok("spawned")
                }
            },
        )
        .unwrap();
        assert_eq!(value, "spawned");
        assert_eq!(tries, 3);

        let mut non_busy_tries = 0;
        let err = retry_spawn_busy_with::<()>(
            true,
            deadline,
            &|| false,
            5,
            Duration::from_millis(1),
            &mut || {
                non_busy_tries += 1;
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(non_busy_tries, 1);

        let mut cancelled_tries = 0;
        let err = retry_spawn_busy_with::<()>(
            true,
            deadline,
            &|| true,
            5,
            Duration::from_millis(1),
            &mut || {
                cancelled_tries += 1;
                Err(io::Error::new(
                    io::ErrorKind::ExecutableFileBusy,
                    "text file busy",
                ))
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ExecutableFileBusy);
        assert_eq!(cancelled_tries, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn run_and_tree_recover_from_transient_linux_etxtbsy() {
        use std::fs::{self, OpenOptions};
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let make_busy = |name: &str| {
            let script = dir.path().join(name);
            let mut writer = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&script)
                .unwrap();
            writer.write_all(b"#!/bin/sh\nprintf 'ok\\n'\n").unwrap();
            writer.flush().unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
            let holder = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(25));
                drop(writer);
            });
            (script, holder)
        };

        let (script, holder) = make_busy("transient-busy-run");
        let output = run(
            &env(),
            &Run {
                program: &script,
                args: &[],
                deadline: Duration::from_secs(5),
                limit: 64,
            },
        )
        .expect("proc::run should recover from transient Linux ETXTBSY");
        holder.join().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"ok\n");

        let (tree_script, tree_holder) = make_busy("transient-busy-tree");
        let vars = [(
            std::ffi::OsString::from("PATH"),
            std::ffi::OsString::from("/usr/bin:/bin"),
        )];
        let tree_output = tree::run_tree(
            &tree::TreeRun {
                program: &tree_script,
                args: &[],
                env: &vars,
                cwd: dir.path(),
                deadline: Duration::from_secs(5),
                stdout_limit: 64,
                stderr_limit: 64,
                grace: Duration::from_millis(200),
            },
            &oah_core::tasks::CancelToken::new(),
        )
        .expect("proc::tree::run_tree should recover from transient Linux ETXTBSY");
        tree_holder.join().unwrap();
        assert!(tree_output.status.success());
        assert_eq!(tree_output.stdout, b"ok\n");
    }
}
