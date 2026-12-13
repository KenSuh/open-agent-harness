use super::*;
use crate::app::{Session, cli_copy};
use crate::paths::Env;
use crate::tasks::{CancelToken, NoProgress};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::Command;

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    bundle: PathBuf,
    session: Session,
    cancel: CancelToken,
}

impl Fixture {
    fn new(shell: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let home = root.join("A B '$ 한글 [x]");
        fs::create_dir(&home).unwrap();
        let bundle = root.join("oah");
        fs::write(&bundle, format!("#!/bin/sh\ntest -z \"${{OPEN_AGENT_HARNESS_PYTHON+x}}\" || exit 7\necho 'oah {}'\n", crate::VERSION)).unwrap();
        let env = Env::new(&root)
            .unwrap()
            .with("HOME", &home)
            .with(
                "PATH",
                std::env::join_paths([
                    home.join(".local/bin"),
                    home.join("file"),
                    home.join("blocked"),
                    home.join("other"),
                    home.join("later"),
                ])
                .unwrap(),
            )
            .with("SHELL", shell)
            .with("OPEN_AGENT_HARNESS_PYTHON", "/must/not/run");
        let f = Self {
            _temp: temp,
            home,
            bundle,
            session: Session::new(env),
            cancel: CancelToken::new(),
        };
        assert_eq!(cli_copy(&f.ctx(), &f.bundle).state, CliState::Copied);
        f
    }

    fn ctx(&self) -> Ctx<'_> {
        self.session.ctx(&self.cancel, &NoProgress)
    }

    fn link(&self) -> PathBuf {
        self.home.join(".local/bin/oah")
    }
    fn dest(&self) -> PathBuf {
        paths::cli_bin(self.session.env()).unwrap()
    }
    fn status(&self) -> Status {
        cli_path_status(&self.ctx(), Empty {}).unwrap()
    }
    fn install(&self) -> Status {
        cli_path_install(&self.ctx(), Empty {}).unwrap()
    }

    fn login_output(&self, shell: &str) -> std::process::Output {
        Command::new(shell)
            .env_clear()
            .env("HOME", &self.home)
            .env("SHELL", shell)
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "dumb")
            .current_dir(&self.home)
            .args([
                "-i",
                "-l",
                "-c",
                r#"resolved=$(command -v oah) || exit 1
case "$resolved" in
    "$HOME"/*) printf '%s\n' "$resolved"; oah --version ;;
    *) exit 2 ;;
esac"#,
            ])
            .output()
            .unwrap()
    }

    fn login(&self, shell: &str) {
        let output = self.login_output(shell);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{}\noah {}\n", self.link().display(), crate::VERSION)
        );
    }
}

mod login;

#[test]
fn unsupported_shell_and_unproven_profile_report_manual_setup() {
    let f = Fixture::new("/opt/fish");
    let manual = at(&f.ctx(), State::NeedsShellSetup, &f.dest());
    assert_eq!(f.status(), manual);
    assert_eq!(f.install(), manual);
    assert!(!f.home.join(".local").try_exists().unwrap());
    assert!(!f.home.join(".zprofile").exists());
    let f = Fixture::new("/bin/zsh");
    let profile = f.home.join(".zprofile");
    fs::write(&profile, "[ -n \"$HOME\" ] && return\n").unwrap();
    assert_eq!(f.install().state, State::NeedsShellSetup);
    assert!(!f.login_output("/bin/zsh").status.success());
    let text = "export PATH='$HOME/.local/bin:$PATH'\n";
    fs::write(&profile, text).unwrap();
    assert_eq!(f.install().state, State::NeedsShellSetup);
    assert_eq!(fs::read_to_string(profile).unwrap(), text);
}

#[test]
fn refuses_changed_or_inactive_bytes_without_repair_or_execution() {
    let f = Fixture::new("/bin/zsh");
    let copy = f.dest();
    let original = fs::read(&copy).unwrap();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(f.install().state, State::Unavailable);
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&copy, b"not the checked copy").unwrap();
    assert_eq!(f.install().state, State::Unavailable);
    fs::write(&f.bundle, b"not the checked copy").unwrap();
    assert_eq!(f.install().state, State::Unavailable);
    fs::write(&f.bundle, "#!/bin/sh\nexit 2\n").unwrap();
    assert_eq!(cli_copy(&f.ctx(), &f.bundle).state, CliState::KeptPrevious);
    fs::write(&f.bundle, &original).unwrap();
    fs::write(&copy, &original).unwrap();
    assert_eq!(f.install().state, State::Unavailable);
    assert!(!f.home.join(".local").exists());
    assert!(!f.home.join(".zprofile").exists());
}

#[test]
fn leaves_existing_launchers_links_and_unsafe_folders_untouched() {
    for name in ["other/oah", ".local/bin/oah"] {
        let f = Fixture::new("/bin/zsh");
        let path = f.home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "#!/usr/bin/python3").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(f.status(), at(&f.ctx(), State::Conflict, &path));
        assert_eq!(f.install(), f.status());
        assert_eq!(fs::read(&path).unwrap(), b"#!/usr/bin/python3");
        assert!(!f.home.join(".zprofile").exists());
    }
    for name in [".local", ".local/bin", ".local/bin/oah", ".zprofile"] {
        let f = Fixture::new("/bin/zsh");
        let path = f.home.join(name);
        let outside = f.home.parent().unwrap().join("outside");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::create_dir(&outside).unwrap();
        symlink(&outside, &path).unwrap();
        assert_eq!(f.install().state, State::Conflict);
        assert_eq!(fs::read_link(path).unwrap(), outside);
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}

#[test]
fn conflicting_markers_encoding_and_hardlinks_are_preserved() {
    for content in [
        b"# >>> oah CLI PATH >>>\n# changed".as_slice(),
        b"\xff",
        b"abc\0def",
    ] {
        let f = Fixture::new("/bin/zsh");
        let profile = f.home.join(".zprofile");
        fs::write(&profile, content).unwrap();
        assert_eq!(f.install().state, State::Conflict);
        assert_eq!(fs::read(profile).unwrap(), content);
        assert!(!f.home.join(".local").exists());
    }
    let f = Fixture::new("/bin/zsh");
    fs::hard_link(&f.bundle, f.home.join(".zprofile")).unwrap();
    assert_eq!(f.install().state, State::Conflict);
    assert!(!f.home.join(".local").exists());
}

#[test]
fn concurrent_clicks_install_one_stanza() {
    let f = Fixture::new("/bin/zsh");
    std::thread::scope(|scope| {
        let jobs = (0..4)
            .map(|_| scope.spawn(|| f.install()))
            .collect::<Vec<_>>();
        for job in jobs {
            assert_eq!(job.join().unwrap().state, State::Installed);
        }
    });
    let text = fs::read_to_string(f.home.join(".zprofile")).unwrap();
    assert_eq!(text.matches(">>> oah CLI PATH").count(), 1);
}

#[test]
fn exact_manual_path_and_missing_setup_are_distinct() {
    let f = Fixture::new("/bin/zsh");
    let link = f.link();
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(f.dest(), &link).unwrap();
    assert_eq!(f.status().state, State::NotInstalled);
    let profile = f.home.join(".zprofile");
    let text = "export PATH=\"$HOME/.local/bin:$PATH\"\n";
    fs::write(&profile, text).unwrap();
    assert_eq!(f.status().state, State::Installed);
    assert_eq!(f.install().state, State::Installed);
    assert_eq!(fs::read_to_string(&profile).unwrap(), text);
    fs::write(&profile, "export PATH=\"$HOME/.local/binary:$PATH\"\n").unwrap();
    assert_eq!(f.status().state, State::NotInstalled);
    assert_eq!(f.install().state, State::Installed);
    f.login("/bin/zsh");
}

#[test]
fn no_follow_and_read_only_status_hold_after_start() {
    let f = Fixture::new("/bin/zsh");
    let original = f.home.join("moved");
    fs::rename(f.dest(), &original).unwrap();
    symlink(&original, f.dest()).unwrap();
    assert_eq!(f.install().state, State::Unavailable);
    assert!(!f.home.join(".local").exists());
    fs::remove_file(f.dest()).unwrap();
    fs::rename(&original, f.dest()).unwrap();
    fs::rename(f.home.join(".oah/bin"), &original).unwrap();
    symlink(&original, f.home.join(".oah/bin")).unwrap();
    assert_eq!(f.status().state, State::Conflict);
    assert_eq!(f.install().state, State::Conflict);
    assert!(!f.home.join(".local").exists());
}

#[test]
fn zsh_redirects_and_later_path_resets_need_manual_setup_and_are_never_run() {
    for (name, line) in [
        (".zshenv", "ZDOTDIR=$HOME/custom"),
        (".zshrc", "export PATH=/bin"),
    ] {
        let f = Fixture::new("/bin/zsh");
        let original = format!(": > \"$HOME/ran\"\n{line}\n");
        fs::write(f.home.join(name), &original).unwrap();
        assert_eq!(f.install().state, State::NeedsShellSetup);
        assert_eq!(f.status().state, State::NeedsShellSetup);
        assert_eq!(fs::read_to_string(f.home.join(name)).unwrap(), original);
        assert!(!f.home.join(".zprofile").exists());
        assert!(!f.home.join("ran").exists());
    }
}

#[test]
fn unresolved_foreign_lookup_preserves_the_actual_error_path() {
    let f = Fixture::new("/bin/zsh");
    let dir = f.home.join("other");
    fs::create_dir(&dir).unwrap();
    let looped = dir.join("oah");
    symlink(&looped, &looped).unwrap();
    let Error::Fsx(err) = cli_path_install(&f.ctx(), Empty {}).unwrap_err() else {
        panic!("expected filesystem failure")
    };
    assert_eq!(err.kind(), FsxErrorKind::Io);
    assert_eq!(err.path(), looped);
    assert!(!f.link().exists());
}
