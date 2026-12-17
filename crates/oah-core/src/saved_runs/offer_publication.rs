use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::fsx::{file_identity, links, rename_new, write_private_atomic_until};

pub(crate) fn offer_parent_safe(state: &Path, task: &str) -> bool {
    let runs = state.join("runs");
    [runs.clone(), runs.join(task)].iter().all(|path| {
        matches!(
            links::inspect(path),
            Ok(links::Entry::Directory | links::Entry::Missing)
        )
    })
}

pub(crate) fn publish_native_offer(
    state: &Path,
    task: &str,
    run: &str,
    files: &[(&str, String)],
    recheck: impl Fn() -> io::Result<()>,
) -> Result<(), String> {
    let runs = state.join("runs");
    let parent = runs.join(task);
    let checked_directory = |path: &Path| {
        if links::inspect(path).map_err(io::Error::other)? != links::Entry::Directory {
            return Err(io::Error::other("run storage is not an ordinary directory"));
        }
        File::open(path)
    };
    let ensure_directory = |path: &Path| {
        match fs::create_dir(path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        checked_directory(path)
    };
    let publish = || -> io::Result<()> {
        let runs_dir = ensure_directory(&runs)?;
        let task_dir = ensure_directory(&parent)?;
        let staged = tempfile::Builder::new()
            .prefix(".native-offer-")
            .tempdir_in(&parent)?;
        let staged_dir = checked_directory(staged.path())?;
        let check_paths = || {
            for (dir, path) in [
                (&runs_dir, runs.as_path()),
                (&task_dir, parent.as_path()),
                (&staged_dir, staged.path()),
            ] {
                if file_identity(dir)? != file_identity(&checked_directory(path)?)? {
                    return Err(io::Error::other("run storage changed during publication"));
                }
            }
            Ok(())
        };
        for (name, body) in files {
            check_paths()?;
            write_private_atomic_until(
                &staged.path().join(name),
                body.as_bytes(),
                Instant::now() + Duration::from_secs(2),
                check_paths,
            )
            .map_err(io::Error::other)?;
        }
        recheck()?;
        check_paths()?;
        rename_new(staged.path(), &parent.join(run))?;
        Ok(())
    };
    publish().map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            error.to_string()
        } else {
            format!("OAH_STATE_IO: cannot publish native offer {run}: {error}")
        }
    })
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn staged_offer_is_invisible_until_the_final_check_accepts() {
        let state = tempfile::tempdir().unwrap();
        let run = "r20261217T000000Z-12345678";
        let task = state.path().join("runs/example");
        let files = [("native-offer.json", String::from("{}\n"))];
        let result = publish_native_offer(state.path(), "example", run, &files, || {
            assert!(!task.join(run).exists());
            assert_eq!(fs::read_dir(&task)?.count(), 1);
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "OAH_LEASE_CHANGED: fixture",
            ))
        });
        assert_eq!(result, Err("OAH_LEASE_CHANGED: fixture".into()));
        assert_eq!(fs::read_dir(&task).unwrap().count(), 0);
        publish_native_offer(state.path(), "example", run, &files, || Ok(())).unwrap();
        let replacement = [("native-offer.json", String::from("changed\n"))];
        assert!(
            publish_native_offer(state.path(), "example", run, &replacement, || Ok(())).is_err()
        );
        assert_eq!(
            fs::read(task.join(run).join("native-offer.json")).unwrap(),
            b"{}\n"
        );
    }
}
