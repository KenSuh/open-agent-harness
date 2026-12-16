use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

static OWNER: Mutex<()> = Mutex::new(());
static PENDING: AtomicBool = AtomicBool::new(false);

extern "C" fn receive(_: libc::c_int) {
    PENDING.store(true, Ordering::Relaxed);
}

pub(super) struct Interrupt {
    previous: libc::sigaction,
    _owner: MutexGuard<'static, ()>,
}

impl Interrupt {
    pub(super) fn install() -> io::Result<Option<Self>> {
        let owner = OWNER
            .lock()
            .map_err(|_| io::Error::other("scheduler interrupt handler lock failed"))?;
        let action = libc::sigaction {
            sa_sigaction: receive as *const () as usize,
            sa_mask: 0,
            sa_flags: libc::SA_RESTART,
        };
        let mut previous = action;
        // SAFETY: the null action queries the disposition into a writable sigaction.
        if unsafe { libc::sigaction(libc::SIGINT, std::ptr::null(), &mut previous) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if previous.sa_sigaction == libc::SIG_IGN {
            return Ok(None);
        }
        PENDING.store(false, Ordering::Relaxed);
        // SAFETY: action is an initialized sigaction and the old-action output is optional.
        if unsafe { libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(Self {
            previous,
            _owner: owner,
        }))
    }

    pub(super) fn pending(&self) -> bool {
        PENDING.load(Ordering::Relaxed)
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        // SAFETY: previous is the saved SIGINT disposition and the old-action output is optional.
        unsafe { libc::sigaction(libc::SIGINT, &self.previous, std::ptr::null_mut()) };
    }
}
