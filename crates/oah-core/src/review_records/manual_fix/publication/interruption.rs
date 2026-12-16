use std::io;
use std::sync::{Mutex, MutexGuard};

static PUBLICATION: Mutex<()> = Mutex::new(());

pub(in crate::review_records::manual_fix) struct Hold {
    _handlers: platform::Handlers,
    _exclusive: MutexGuard<'static, ()>,
}

impl Hold {
    pub(in crate::review_records::manual_fix) fn install() -> io::Result<Self> {
        let exclusive = PUBLICATION
            .lock()
            .map_err(|_| io::Error::other("another publication failed while holding signals"))?;
        Ok(Self {
            _handlers: platform::Handlers::install()?,
            _exclusive: exclusive,
        })
    }
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::mem::MaybeUninit;
    use std::ptr::null_mut;

    pub(super) const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

    extern "C" fn hold(_: libc::c_int) {}

    pub(super) struct Handlers(Vec<(libc::c_int, libc::sigaction)>);

    impl Handlers {
        pub(super) fn install() -> io::Result<Self> {
            let mut handlers = Self(Vec::with_capacity(SIGNALS.len()));
            // SAFETY: zero initializes scalar fields and storage. sigemptyset initializes the mask.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = hold as *const () as usize;
            action.sa_flags = libc::SA_RESTART;
            // SAFETY: action contains writable sigset_t storage.
            if unsafe { libc::sigemptyset(&mut action.sa_mask) } != 0 {
                return Err(io::Error::last_os_error());
            }
            for signal in SIGNALS {
                let mut previous = MaybeUninit::uninit();
                // SAFETY: action is initialized and previous is writable sigaction storage.
                if unsafe { libc::sigaction(signal, &action, previous.as_mut_ptr()) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: sigaction initialized previous on success.
                handlers.0.push((signal, unsafe { previous.assume_init() }));
            }
            Ok(handlers)
        }
    }

    impl Drop for Handlers {
        fn drop(&mut self) {
            for (signal, previous) in self.0.iter().rev() {
                // SAFETY: previous contains the OS action saved for this signal.
                unsafe { libc::sigaction(*signal, previous, null_mut()) };
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };

    extern "system" fn hold(event: u32) -> i32 {
        i32::from(matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT))
    }

    pub(super) struct Handlers;

    impl Handlers {
        pub(super) fn install() -> io::Result<Self> {
            // SAFETY: Windows invokes a static handler that uses no process state.
            if unsafe { SetConsoleCtrlHandler(Some(hold), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self)
        }
    }

    impl Drop for Handlers {
        fn drop(&mut self) {
            // SAFETY: this is the same handler registered by install.
            unsafe { SetConsoleCtrlHandler(Some(hold), 0) };
        }
    }

    #[cfg(test)]
    pub(super) fn assert_cancellation_protocol() {
        use windows_sys::Win32::System::Console::CTRL_CLOSE_EVENT;

        assert_eq!(hold(CTRL_C_EVENT), 1);
        assert_eq!(hold(CTRL_BREAK_EVENT), 1);
        assert_eq!(hold(CTRL_CLOSE_EVENT), 0);
    }
}

#[cfg(test)]
pub(super) fn deliver_cancellation() {
    #[cfg(unix)]
    for signal in platform::SIGNALS {
        // SAFETY: this sends a supported signal to this fixture process only.
        assert_eq!(unsafe { libc::raise(signal) }, 0);
    }
    #[cfg(windows)]
    platform::assert_cancellation_protocol();
}
