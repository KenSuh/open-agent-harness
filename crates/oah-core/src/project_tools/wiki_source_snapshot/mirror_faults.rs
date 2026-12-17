use super::*;

#[cfg(unix)]
use crate::fsx::skill_publish::PublishError;

#[test]
fn refuses_an_occupied_generation_without_claiming_it() {
    let f = Fixture::new("sha1");
    let unrelated = f.generation.join("keep");
    fs::write(&unrelated, b"directly owned by another operation").unwrap();
    let cancel = CancelToken::new();
    let ctx = f.session.ctx(&cancel, &NoProgress);
    let failure = prepare(&ctx, &f.snapshot, &f.generation, SALT).unwrap_err();
    assert!(matches!(failure.cause, Cause::Occupied));
    assert_eq!(failure.incomplete, None);
    assert_eq!(
        fs::read(unrelated).unwrap(),
        b"directly owned by another operation"
    );
}

#[test]
fn refuses_a_generation_link_without_touching_its_target() {
    let f = Fixture::new("sha1");
    let link = f.generation.with_file_name("g-link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&f.generation, &link).unwrap();
    #[cfg(windows)]
    junction::create(&f.generation, &link).unwrap();
    let failure = prepare(
        &f.session.ctx(&CancelToken::new(), &NoProgress),
        &f.snapshot,
        &link,
        SALT,
    )
    .unwrap_err();
    assert!(matches!(failure.cause, Cause::State(_)));
    assert_eq!(failure.incomplete, None);
    assert_eq!(fs::read_dir(&f.generation).unwrap().count(), 0);
}

#[test]
fn rejects_a_corrupt_source_object_that_git_returns_with_the_expected_header() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new("sha1");
    let replacement = b"x".repeat(FIRST.len());
    let replacement_oid = f.repo.blob(&replacement);
    let note = f
        .snapshot
        .entries
        .iter()
        .find(|entry| entry.path == RETRY)
        .unwrap();
    let loose = |oid: &str| {
        f.repo
            .root
            .join(".git/objects")
            .join(&oid[..2])
            .join(&oid[2..])
    };
    let target = loose(&note.oid);
    #[cfg(windows)]
    {
        use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, SetFileAttributesW,
        };

        let attributes = fs::metadata(&target).unwrap().file_attributes();
        if attributes & FILE_ATTRIBUTE_READONLY != 0 {
            let remaining = attributes & !FILE_ATTRIBUTE_READONLY;
            let attributes = if remaining == 0 {
                FILE_ATTRIBUTE_NORMAL
            } else {
                remaining
            };
            let path = target.canonicalize().unwrap();
            let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: wide is a NUL-terminated path to the fixture's loose object.
            let updated = unsafe { SetFileAttributesW(wide.as_ptr(), attributes) };
            assert_ne!(
                updated,
                0,
                "failed to clear the fixture's read-only attribute: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    fs::remove_file(&target).unwrap();
    fs::copy(loose(&replacement_oid), &target).unwrap();
    let observed = f
        .repo
        .command(&f.repo.root, &["cat-file", "blob", &note.oid], None);
    assert!(observed.status.success());
    assert_eq!(observed.stdout, replacement);

    let failure = prepare(
        &f.session.ctx(&CancelToken::new(), &NoProgress),
        &f.snapshot,
        &f.generation,
        SALT,
    )
    .unwrap_err();
    assert!(matches!(failure.cause, Cause::Source(Error::GitOutput)));
    assert_eq!(failure.incomplete, Some(f.generation.clone()));
    assert!(!f.generation.join("manifest.json").exists());
}

#[test]
fn cancellation_before_preparation_leaves_the_reservation_empty() {
    let f = Fixture::new("sha1");
    let cancel = CancelToken::new();
    cancel.cancel();
    let failure = prepare(
        &f.session.ctx(&cancel, &NoProgress),
        &f.snapshot,
        &f.generation,
        SALT,
    )
    .unwrap_err();
    assert!(matches!(failure.cause, Cause::Source(Error::Cancelled)));
    assert_eq!(failure.incomplete, None);
    assert_eq!(fs::read_dir(&f.generation).unwrap().count(), 0);
}

#[cfg(unix)]
fn wrapper(repo: &Repo, program: &str) -> Env {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let bin = repo.root.with_file_name("fixture-bin");
    fs::create_dir_all(bin.join("real")).unwrap();
    symlink(find_git(&repo.env).unwrap(), bin.join("real/git")).unwrap();
    let git = bin.join("git");
    fs::write(
        &git,
        format!("#!/bin/sh\n{program}\nexec \"$(/usr/bin/dirname \"$0\")/real/git\" \"$@\"\n"),
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    let paths = std::iter::once(bin).chain(std::env::split_paths(repo.env.var("PATH").unwrap()));
    repo.env
        .clone()
        .with("PATH", std::env::join_paths(paths).unwrap())
}

#[cfg(unix)]
#[test]
fn a_failed_manifest_write_leaves_only_the_reserved_generation_incomplete() {
    let f = Fixture::new("sha1");
    let index = f.generation.parent().unwrap().parent().unwrap();
    let active = f.generation.with_file_name("g-active");
    private_dir(&active);
    let cancel = CancelToken::new();
    let ctx = f.session.ctx(&cancel, &NoProgress);
    let active_prepared = prepare(&ctx, &f.snapshot, &active, SALT).unwrap();
    let active_manifest = fs::read(active.join("manifest.json")).unwrap();
    let current = serde_json::to_vec(&json!({
        "schema": 1, "rule": 1, "generation": "g-active", "model": {},
        "worktree": f.snapshot.worktree, "wiki_dir": WIKI, "commit": f.snapshot.commit,
        "exclude": f.snapshot.exclude, "manifest_digest": active_prepared.manifest()["digest"],
        "files": f.snapshot.entries.len(), "bytes": f.snapshot.total_bytes,
    }))
    .unwrap();
    fs::write(index.join("current.json"), &current).unwrap();
    fs::write(index.join("unrelated"), b"other data").unwrap();
    let env = wrapper(
        &f.repo,
        r#"
for arg do
    if [ "$arg" = 'HEAD^{commit}' ] && [ -d .git ]; then
        /bin/mkdir -p ../manifest.json || exit 1
    fi
done
"#,
    );
    let ctx = Ctx {
        env: &env,
        ..f.session.ctx(&cancel, &NoProgress)
    };
    let failure = prepare(&ctx, &f.snapshot, &f.generation, SALT).unwrap_err();
    assert!(matches!(
        failure.cause,
        Cause::Filesystem(PublishError::Occupied)
    ));
    assert_eq!(failure.incomplete, Some(f.generation.clone()));
    assert!(f.generation.join("manifest.json").is_dir());
    active_prepared.directory().check().unwrap();
    assert_eq!(fs::read(index.join("current.json")).unwrap(), current);
    assert_eq!(
        fs::read(active.join("manifest.json")).unwrap(),
        active_manifest
    );
    assert_eq!(fs::read(index.join("unrelated")).unwrap(), b"other data");
}

#[cfg(unix)]
#[test]
fn cancellation_during_a_blob_read_names_the_unpublished_reservation() {
    let f = Fixture::new("sha1");
    let env = wrapper(
        &f.repo,
        r#"
for arg do
    if [ "$arg" = cat-file ]; then
        : > "$TMPDIR/read-started"
        exec /bin/sleep 30
    fi
done
"#,
    );
    let cancel = CancelToken::new();
    let ctx = Ctx {
        env: &env,
        ..f.session.ctx(&cancel, &NoProgress)
    };
    let started = f.generation.join("tmp/read-started");
    let failure = std::thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !started.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            cancel.cancel();
            started.exists()
        });
        let failure = prepare(&ctx, &f.snapshot, &f.generation, SALT).unwrap_err();
        assert!(waiter.join().unwrap());
        failure
    });
    assert!(matches!(failure.cause, Cause::Source(Error::Cancelled)));
    assert_eq!(failure.incomplete, Some(f.generation.clone()));
    assert!(!f.generation.join("manifest.json").exists());
}

#[cfg(unix)]
#[test]
fn refuses_mirror_bytes_changed_after_the_git_commit() {
    let f = Fixture::new("sha1");
    let env = wrapper(
        &f.repo,
        r#"
for arg do
    if [ "$arg" = fsck ]; then
        for note in ./w*.md; do
            printf 'X' | /bin/dd of="$note" bs=1 count=1 conv=notrunc 2>/dev/null || exit 1
        done
    fi
done
"#,
    );
    let cancel = CancelToken::new();
    let ctx = Ctx {
        env: &env,
        ..f.session.ctx(&cancel, &NoProgress)
    };
    let failure = prepare(&ctx, &f.snapshot, &f.generation, SALT).unwrap_err();
    assert!(matches!(failure.cause, Cause::ChangedNote));
    assert_eq!(failure.incomplete, Some(f.generation.clone()));
    assert!(!f.generation.join("manifest.json").exists());
}

#[cfg(unix)]
#[test]
fn mirror_git_overrides_local_config_and_accepts_successful_diagnostics() {
    let f = Fixture::new("sha1");
    let env = wrapper(
        &f.repo,
        r#"
for arg do
    if [ "$arg" = init ]; then
        [ "$GIT_CEILING_DIRECTORIES" = "${PWD%/*}" ] || exit 1
        git="$(/usr/bin/dirname "$0")/real/git"
        "$git" "$@" || exit 1
        "$git" config --local commit.gpgsign true || exit 1
        "$git" config --local gpg.program /usr/bin/false || exit 1
        printf 'advisory from successful init\n' >&2
        exit 0
    fi
done
"#,
    );
    let cancel = CancelToken::new();
    let ctx = Ctx {
        env: &env,
        ..f.session.ctx(&cancel, &NoProgress)
    };
    let prepared = prepare(&ctx, &f.snapshot, &f.generation, SALT).unwrap();
    assert_eq!(reopen(&f, &prepared).len(), 2);
}
