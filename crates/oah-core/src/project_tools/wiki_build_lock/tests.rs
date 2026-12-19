use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use tempfile::TempDir;

use super::{Error, File, Guard, StateError, acquire};
use crate::project_tools::wiki_state::open_state;

const ID: &str = "0123456789abcdef";
const OTHER_ID: &str = "fedcba9876543210";
const NAME: &str = "build.lock";

struct Fixture {
    state: File,
    index: PathBuf,
    scratch: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap().join("state");
        let indexes = root.join("wiki-index");
        let index = indexes.join(ID);
        for path in [&root, &indexes, &index] {
            private_dir(path);
        }
        let state = open_state(&root).unwrap();
        Self {
            state,
            index,
            scratch,
        }
    }

    fn acquire(&self) -> Result<Guard<'_>, Error> {
        acquire(&self.state, ID)
    }
}

fn private_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }
    #[cfg(windows)]
    crate::fsx::create_test_private_directory(path).unwrap();
}

#[test]
fn rust_writers_contend_and_reuse_the_persistent_file() {
    let f = Fixture::new();
    let path = f.index.join(NAME);
    let first = f.acquire().unwrap();
    assert!(matches!(f.acquire(), Err(Error::Busy)));
    assert!(path.is_file());
    #[cfg(unix)]
    let inherited = first.file.try_clone().unwrap();
    drop(first);
    assert!(path.is_file());

    fs::write(&path, b"existing lock bytes").unwrap();
    let second = f.acquire().unwrap();
    assert!(matches!(f.acquire(), Err(Error::Busy)));
    #[cfg(unix)]
    drop(inherited);
    drop(second);
    assert_eq!(fs::read(&path).unwrap(), b"existing lock bytes");
}

#[cfg(unix)]
#[test]
fn drop_releases_flock_even_when_a_duplicate_descriptor_outlives_guard() {
    let f = Fixture::new();
    let guard = f.acquire().unwrap();
    // Models another thread's fork/posix_spawn transiently duplicating the open file
    // description before exec closes O_CLOEXEC descriptors.
    let inherited = guard.file.try_clone().unwrap();
    drop(guard);
    let reacquired = f
        .acquire()
        .expect("explicit flock unlock on drop must release lock before duplicate fd closes");
    drop(reacquired);
    drop(inherited);
}

#[cfg(windows)]
#[test]
fn leaves_the_byte_after_the_released_lock_range_available() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{LockFile, UnlockFile};

    let f = Fixture::new();
    let held = f.acquire().unwrap();
    let another = held.index.open_lock().unwrap();
    // SAFETY: this synchronous handle is live for both operations on byte one.
    unsafe {
        assert_ne!(LockFile(another.as_raw_handle(), 1, 0, 1, 0), 0);
        assert_ne!(UnlockFile(another.as_raw_handle(), 1, 0, 1, 0), 0);
    }
    assert!(matches!(f.acquire(), Err(Error::Busy)));
}

#[test]
fn lock_scope_is_the_selected_index_and_does_not_touch_records() {
    let f = Fixture::new();
    let current = f.index.join("current.json");
    let pending = f.index.join("pending.json");
    fs::write(&current, b"opaque current bytes").unwrap();
    assert!(matches!(
        acquire(&f.state, "../0123456789abcdef"),
        Err(Error::State(StateError::Refused))
    ));
    assert!(matches!(
        acquire(&f.state, OTHER_ID),
        Err(Error::State(StateError::Missing))
    ));

    let held = f.acquire().unwrap();
    let other = f.index.with_file_name(OTHER_ID);
    private_dir(&other);
    let other_lock = acquire(&f.state, OTHER_ID).unwrap();
    assert!(other.join(NAME).is_file());
    assert!(!pending.exists());
    assert!(!f.index.join("generations").exists());

    fs::write(&pending, b"opaque pending bytes").unwrap();
    held.check().unwrap();
    other_lock.check().unwrap();
    assert_eq!(fs::read(current).unwrap(), b"opaque current bytes");
    assert_eq!(fs::read(pending).unwrap(), b"opaque pending bytes");
}

#[test]
fn a_directory_at_the_lock_name_is_an_open_error() {
    let f = Fixture::new();
    private_dir(&f.index.join(NAME));
    assert!(matches!(f.acquire(), Err(Error::Io(error)) if error.raw_os_error().is_some()));
    assert!(f.index.join(NAME).is_dir());
}

#[test]
fn refuses_a_hard_link_at_the_lock_name() {
    let f = Fixture::new();
    let other = f.index.join("ordinary-file");
    fs::write(&other, b"keep my bytes").unwrap();
    fs::hard_link(&other, f.index.join(NAME)).unwrap();
    assert!(matches!(
        f.acquire(),
        Err(Error::State(StateError::Refused))
    ));
    assert_eq!(fs::read(&other).unwrap(), b"keep my bytes");
}

#[test]
fn refuses_a_redirected_index_even_with_a_private_target() {
    let f = Fixture::new();
    let target = f.index.with_file_name("renamed-index");
    fs::rename(&f.index, &target).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &f.index).unwrap();
    #[cfg(windows)]
    junction::create(&target, &f.index).unwrap();
    assert!(matches!(f.acquire(), Err(Error::State(_))));
    assert!(!target.join(NAME).exists());
    #[cfg(windows)]
    junction::delete(&f.index).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn rechecks_the_named_file_and_private_index_while_held() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let f = Fixture::new();
    let held = f.acquire().unwrap();
    let path = f.index.join(NAME);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    let acl = Command::new("/bin/chmod")
        .args(["+a", "everyone allow list"])
        .arg(&f.index)
        .status()
        .unwrap();
    assert!(acl.success());
    assert!(matches!(
        held.check(),
        Err(Error::State(StateError::Refused))
    ));
    assert!(matches!(
        f.acquire(),
        Err(Error::State(StateError::Refused))
    ));
    assert!(
        Command::new("/bin/chmod")
            .arg("-N")
            .arg(&f.index)
            .status()
            .unwrap()
            .success()
    );

    fs::rename(&path, f.index.join("moved-lock")).unwrap();
    fs::write(&path, b"replacement").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(
        held.check(),
        Err(Error::State(StateError::Changed))
    ));
}

#[test]
#[ignore = "requires CPython 3.14 and the published 1.7.14 commit in local Git"]
fn released_python_and_rust_contend_in_both_directions() {
    let f = Fixture::new();
    let source = Command::new("git")
        .args([
            "--no-replace-objects",
            "show",
            "a02ace8a61a86562eced2d32a093739584f47150:src/oah/lockfile.py",
        ])
        .output()
        .unwrap();
    assert!(source.status.success(), "{:?}", source);
    let oracle = f.scratch.path().join("released_lockfile.py");
    fs::write(&oracle, source.stdout).unwrap();

    let native = f.acquire().unwrap();
    let python = std::env::var_os("OAH_WIKI_LOCK_PYTHON").unwrap_or_else(|| "python3.14".into());
    let mut child = Command::new(python)
        .args(["-I", "-S", "-B", "-u", "-c", RELEASED_PROBE])
        .arg(oracle)
        .arg(f.index.join(NAME))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in output.lines() {
            if send.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let next = || receive.recv_timeout(Duration::from_secs(10)).unwrap();

    assert_eq!(next(), "busy");
    drop(native);
    writeln!(input, "acquire").unwrap();
    assert_eq!(next(), "held");
    assert!(matches!(f.acquire(), Err(Error::Busy)));
    writeln!(input, "release").unwrap();
    assert_eq!(next(), "released");
    let native = f.acquire().unwrap();
    drop(native);
    assert!(f.index.join(NAME).is_file());
    assert!(child.wait().unwrap().success());
    reader.join().unwrap();
}

const RELEASED_PROBE: &str = r#"
import pathlib, runpy, sys
assert sys.implementation.name == 'cpython' and sys.version_info[:2] == (3, 14)
released = runpy.run_path(sys.argv[1])
lock = released['StateLock'](pathlib.Path(sys.argv[2]), timeout=0.0)
try:
    with lock:
        raise AssertionError('released writer acquired the held Rust lock')
except released['LockTimeout']:
    print('busy')
assert sys.stdin.readline().strip() == 'acquire'
with lock:
    print('held')
    assert sys.stdin.readline().strip() == 'release'
print('released')
"#;
