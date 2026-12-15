use super::*;

const CHILD: &str = "OAH_TEST_BUFFERED_INPUT";
const TEST: &str = "buffered_input_obeys_pipe_limits_and_deadline";

#[test]
fn buffered_input_obeys_pipe_limits_and_deadline() {
    if let Ok(mode) = std::env::var(CHILD) {
        match mode.as_str() {
            "echo" => {
                io::copy(&mut io::stdin().lock(), &mut io::stdout().lock()).unwrap();
                std::process::exit(0);
            }
            "stdout" => io::stdout().write_all(&[b'x'; 8192]).unwrap(),
            "stderr" => io::stderr()
                .write_all(&[b'x'; BUFFERED_STDERR_LIMIT + 1])
                .unwrap(),
            "stall" => std::fs::write("pid", std::process::id().to_string()).unwrap(),
            _ => panic!("unknown fixture mode"),
        }
        std::thread::park_timeout(Duration::from_secs(30));
        std::process::exit(2);
    }

    let dir = tempfile::tempdir().unwrap();
    let program = std::env::current_exe().unwrap();
    let (_, module) = module_path!().split_once("::").unwrap();
    let test = format!("{module}::{TEST}");
    let env = Env::from_process().unwrap();
    let run = Run {
        program: &program,
        args: &["--exact", &test, "--nocapture"],
        deadline: Duration::from_secs(10),
        limit: BUFFERED_INPUT_LIMIT + 256,
    };
    let input = b"\x00\r\n\xff".repeat(BUFFERED_INPUT_LIMIT / 4);
    let echoed = run_buffered_input(
        &env.clone().with(CHILD, "echo"),
        &run,
        dir.path(),
        input.clone(),
    )
    .unwrap();
    assert!(echoed.status.success());
    assert!(echoed.stdout.ends_with(&input));

    let over_limit = vec![b'x'; BUFFERED_INPUT_LIMIT + 1];
    let buffered = run_buffered_input(&env, &run, dir.path(), over_limit);
    assert!(
        matches!(buffered, Err(ProcError::Wait(error)) if error.kind() == io::ErrorKind::InvalidInput)
    );
    let small = run_args_in(
        &env,
        &program,
        run.args,
        run.deadline,
        run.limit,
        Some(dir.path()),
        Some(&input[..1025]),
    );
    assert!(
        matches!(small, Err(ProcError::Wait(error)) if error.kind() == io::ErrorKind::InvalidInput)
    );

    let restricted = Run { limit: 4096, ..run };
    for mode in ["stdout", "stderr"] {
        let failed = run_buffered_input(
            &env.clone().with(CHILD, mode),
            &restricted,
            dir.path(),
            input.clone(),
        );
        assert!(
            matches!(failed, Err(ProcError::TooLarge)),
            "{mode}: {failed:?}"
        );
    }

    let stalled = Run {
        deadline: Duration::from_secs(2),
        ..run
    };
    let started = Instant::now();
    let failed = run_buffered_input(&env.with(CHILD, "stall"), &stalled, dir.path(), input);
    assert!(matches!(failed, Err(ProcError::Timeout)), "{failed:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid: i32 = std::fs::read_to_string(dir.path().join("pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(pid > 0);
    #[cfg(unix)]
    {
        use rustix::io::Errno;
        use rustix::process::{Pid, test_kill_process};
        let child = Pid::from_raw(pid).unwrap();
        assert_eq!(test_kill_process(child), Err(Errno::SRCH));
    }
}
