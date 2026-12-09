use std::io;
use std::process::{Command, ExitStatus};

#[cfg(target_os = "macos")]
pub(super) fn run(command: &mut Command) -> io::Result<ExitStatus> {
    use std::time::{Duration, Instant};

    let _handlers = apple::Handlers::install()?;
    let mut child = command.spawn()?;
    let child_pid = i32::try_from(child.id()).map_err(io::Error::other)?;
    let terminal = std::fs::File::open("/dev/tty").ok();
    let mut force_after = None;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let pending = apple::take_signals();
        for signal in apple::FORWARDED {
            if pending & (1 << signal) != 0 {
                if matches!(signal, libc::SIGINT | libc::SIGQUIT)
                    && terminal.as_ref().is_some_and(|terminal| {
                        rustix::termios::tcgetpgrp(terminal).ok()
                            == Some(rustix::process::getpgrp())
                    })
                {
                    continue;
                }
                // SAFETY: try_wait has not reaped this child, so its PID cannot have been reused.
                unsafe { libc::kill(child_pid, signal) };
                if matches!(signal, libc::SIGTERM | libc::SIGHUP) {
                    force_after.get_or_insert(Instant::now() + Duration::from_secs(5));
                }
            }
        }
        if force_after.is_some_and(|deadline| Instant::now() >= deadline) {
            let _ = child.kill();
            return child.wait();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "macos")]
mod apple {
    use std::io;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub(super) const FORWARDED: [i32; 4] =
        [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP];
    static PENDING: AtomicU32 = AtomicU32::new(0);

    extern "C" fn receive(signal: i32) {
        PENDING.fetch_or(1 << signal, Ordering::Relaxed);
    }

    pub(super) fn take_signals() -> u32 {
        PENDING.swap(0, Ordering::Relaxed)
    }

    pub(super) struct Handlers(Vec<(i32, libc::sigaction)>);

    impl Handlers {
        pub(super) fn install() -> io::Result<Self> {
            PENDING.store(0, Ordering::Relaxed);
            let mut handlers = Self(Vec::new());
            let action = libc::sigaction {
                sa_sigaction: receive as *const () as usize,
                sa_mask: 0,
                sa_flags: libc::SA_RESTART,
            };
            for signal in FORWARDED {
                let mut previous = action;
                // SAFETY: both arguments point to initialized sigaction values.
                if unsafe { libc::sigaction(signal, &action, &mut previous) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                handlers.0.push((signal, previous));
            }
            Ok(handlers)
        }
    }

    impl Drop for Handlers {
        fn drop(&mut self) {
            for (signal, previous) in self.0.iter().rev() {
                // SAFETY: previous is a saved sigaction, and the old-action output is optional.
                unsafe { libc::sigaction(*signal, previous, std::ptr::null_mut()) };
            }
        }
    }
}

#[cfg(windows)]
pub(super) fn run(command: &mut Command) -> io::Result<ExitStatus> {
    crate::proc::tree::run_inherited(command)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(super) fn run(command: &mut Command) -> io::Result<ExitStatus> {
    command.status()
}
