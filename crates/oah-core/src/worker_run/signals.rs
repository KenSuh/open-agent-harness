use crate::tasks::CancelToken;
use std::io;
use std::sync::{Mutex, MutexGuard, OnceLock};

static ACTIVE: Mutex<()> = Mutex::new(());
static CANCEL: OnceLock<CancelToken> = OnceLock::new();

extern "C" fn interrupt(_: libc::c_int) {
    if let Some(token) = CANCEL.get() {
        token.cancel();
    }
}

pub(super) struct Signals {
    _active: MutexGuard<'static, ()>,
    previous: Vec<(libc::c_int, libc::sigaction)>,
}

pub(super) fn install() -> io::Result<Signals> {
    let active = ACTIVE
        .try_lock()
        .map_err(|_| io::Error::other("worker signal handlers are already in use"))?;
    let token = CANCEL.get_or_init(CancelToken::new);
    if token.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "worker interrupted",
        ));
    }
    let mut handlers = Signals {
        _active: active,
        previous: Vec::new(),
    };
    let action = libc::sigaction {
        sa_sigaction: interrupt as *const () as usize,
        sa_mask: 0,
        sa_flags: libc::SA_RESTART,
    };
    for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP] {
        let mut previous = action;
        // SAFETY: the handler only sets an atomic flag and both sigaction pointers are valid.
        if unsafe { libc::sigaction(signal, &action, &mut previous) } != 0 {
            return Err(io::Error::last_os_error());
        }
        handlers.previous.push((signal, previous));
    }
    Ok(handlers)
}

impl Signals {
    pub(super) fn token(&self) -> &'static CancelToken {
        CANCEL.get().expect("installed signal handlers")
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        for (signal, previous) in self.previous.iter().rev() {
            // SAFETY: restore the action saved by sigaction for this signal.
            unsafe { libc::sigaction(*signal, previous, std::ptr::null_mut()) };
        }
    }
}
