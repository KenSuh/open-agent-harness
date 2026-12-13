use super::*;

mod startup;

fn native_fixture(shell: &str) -> Fixture {
    let f = Fixture::new(shell);
    if let Some(native) = std::env::var_os("OAH_TEST_NATIVE_CLI") {
        fs::copy(native, &f.bundle).unwrap();
        assert_eq!(cli_copy(&f.ctx(), &f.bundle).state, CliState::Copied);
    }
    f
}

#[test]
fn fresh_login_uses_the_maintained_binary_and_updates_follow_the_link() {
    let f = native_fixture("/bin/zsh");
    assert_eq!(f.status(), state(State::NotInstalled));
    assert!(!f.home.join(".local").exists());
    assert!(!f.home.join(".zprofile").exists());
    let installed = f.install();
    assert_eq!(
        installed,
        Status {
            state: State::Installed,
            path: Some("~/.local/bin/oah".into())
        }
    );
    assert_eq!(fs::read_link(f.link()).unwrap(), f.dest());
    f.login("/bin/zsh");
    let profile = f.home.join(".zprofile");
    let old = fs::metadata(&profile).unwrap().ino();
    let link = fs::symlink_metadata(f.link()).unwrap().ino();
    assert_eq!(f.install(), installed);
    assert_eq!(f.status(), installed);
    assert_eq!(fs::metadata(&profile).unwrap().ino(), old);
    assert_eq!(fs::symlink_metadata(f.link()).unwrap().ino(), link);
    fs::write(
        &f.bundle,
        format!("#!/bin/sh\n# update\necho 'oah {}'\n", crate::VERSION),
    )
    .unwrap();
    assert_eq!(f.status().state, State::Unavailable);
    assert_eq!(cli_copy(&f.ctx(), &f.bundle).state, CliState::Copied);
    assert_eq!(f.status(), installed);
    assert_eq!(fs::read(f.link()).unwrap(), fs::read(&f.bundle).unwrap());
}

#[test]
fn bash_uses_the_first_login_file_without_replacing_bytes_or_permissions() {
    for selected in [".profile", ".bash_login", ".bash_profile"] {
        let f = native_fixture("/bin/bash");
        let profile = f.home.join(selected);
        let original = "# 사용자 설정\nexport DEVICE='one two'";
        fs::write(f.home.join(".profile"), "# fallback").unwrap();
        fs::write(&profile, original).unwrap();
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o640)).unwrap();
        let before = fs::metadata(&profile).unwrap();
        assert_eq!(f.status().state, State::NotInstalled);
        assert_eq!(f.install().state, State::Installed);
        f.login("/bin/bash");
        let after = fs::metadata(&profile).unwrap();
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        assert_eq!(after.mode() & 0o777, 0o640);
        assert!(
            fs::read_to_string(&profile)
                .unwrap()
                .starts_with(&format!("{original}\n"))
        );
        if selected != ".profile" {
            assert_eq!(
                fs::read_to_string(f.home.join(".profile")).unwrap(),
                "# fallback"
            );
        }
        if selected != ".bash_profile" {
            assert!(!f.home.join(".bash_profile").exists());
        }
        assert!(!f.home.join(".zprofile").exists());
    }
}

#[test]
fn benign_edits_and_later_resets_match_interactive_logins() {
    for (shell, name) in [("/bin/zsh", ".zprofile"), ("/bin/bash", ".bash_profile")] {
        let f = native_fixture(shell);
        let path = f.home.join(name);
        fs::write(&path, "export PATH=/usr/bin:/bin\n").unwrap();
        let installed = f.install();
        assert_eq!(installed.state, State::Installed);
        f.login(shell);
        let block = fs::read_to_string(&path).unwrap();
        let benign = format!(
            "{block}# after\nexport GOPATH=$HOME/go MANPATH=/usr/share/man\nexport PKG_CONFIG_PATH=/opt/pkg\nexport PATH=\"$PATH:/opt/tools\"\n"
        );
        fs::write(&path, &benign).unwrap();
        f.login(shell);
        assert_eq!(f.status(), installed);
        assert_eq!(f.install(), installed);
        assert_eq!(fs::read_to_string(&path).unwrap(), benign);
        for reset in [
            "export PATH=/usr/bin:/bin # $PATH",
            "export PATH='$PATH'",
            "export PATH='/bin:$PATH:/usr/bin'",
            "export PATH=$PATH_BACKUP",
            "export PATH=/bin; echo \"$PATH\" >/dev/null",
        ] {
            let edited = format!("{benign}{reset}\n");
            fs::write(&path, &edited).unwrap();
            assert!(!f.login_output(shell).status.success());
            assert_eq!(f.status().state, State::NeedsShellSetup);
            assert_eq!(f.install(), f.status());
            assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        }
        for damaged in [
            format!("{block}{block}"),
            block.replace("# >>>", ": # >>>"),
            block.replace("esac", ":"),
        ] {
            fs::write(&path, &damaged).unwrap();
            assert_eq!(f.install(), at(&f.ctx(), State::Conflict, &path));
            assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
        }
    }
}

#[test]
fn zsh_distinguishes_path_names_from_real_overrides() {
    let f = native_fixture("/bin/zsh");
    let rc = f.home.join(".zshrc");
    fs::write(&rc,"export GOPATH=$HOME/go\nexport MANPATH=/usr/share/man\nexport PKG_CONFIG_PATH=/opt/pkg\nexport PYTHONPATH=$HOME/lib\n").unwrap();
    assert_eq!(f.install().state, State::Installed);
    f.login("/bin/zsh");
    fs::write(&rc, "path=(/bin $path)").unwrap();
    assert_eq!(f.status().state, State::Installed);
    f.login("/bin/zsh");
    for reset in [
        "path=(/bin /usr/bin)",
        "path=('$path')",
        "export PATH=/bin; export GOPATH=$PATH",
        "unset PATH",
    ] {
        fs::write(&rc, reset).unwrap();
        assert_eq!(f.status().state, State::NeedsShellSetup);
        assert!(!f.login_output("/bin/zsh").status.success());
    }
}

#[test]
fn framework_pip_user_wins_without_being_in_desktop_path() {
    let f = native_fixture("/bin/zsh");
    let launcher = f.home.join("Library/Python/3.12/bin/oah");
    fs::create_dir_all(launcher.parent().unwrap()).unwrap();
    let script = "#!/bin/sh\necho 'python oah 0.4.0'\n";
    fs::write(&launcher, script).unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    let profile = f.home.join(".zprofile");
    let original = "export PATH=\"$HOME/Library/Python/3.12/bin:$PATH\"\n";
    fs::write(&profile, original).unwrap();
    let output = f.login_output("/bin/zsh");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("{}\npython oah 0.4.0\n", launcher.display())
    );
    assert_eq!(f.status(), at(&f.ctx(), State::Conflict, &launcher));
    assert_eq!(f.install(), f.status());
    assert!(!f.link().exists());
    assert_eq!(fs::read_to_string(&profile).unwrap(), original);
    assert_eq!(fs::read_to_string(&launcher).unwrap(), script);
}

#[test]
fn protected_profile_conflict_names_the_selected_file() {
    for (program, args) in [
        ("/bin/chmod", &["400"][..]),
        ("/bin/chmod", &["+a", "group:everyone allow read"]),
        ("/usr/bin/chflags", &["hidden"]),
        (
            "/usr/bin/xattr",
            &["-w", "com.apple.quarantine", "0081;0;test;"],
        ),
    ] {
        let f = Fixture::new("/bin/zsh");
        let profile = f.home.join(".zprofile");
        fs::write(&profile, "# original\n").unwrap();
        assert!(
            Command::new(program)
                .args(args)
                .arg(&profile)
                .status()
                .unwrap()
                .success()
        );
        let inode = fs::metadata(&profile).unwrap().ino();
        let expected = at(&f.ctx(), State::Conflict, &profile);
        assert_eq!(f.status(), expected);
        assert_eq!(f.install(), expected);
        assert_eq!(fs::metadata(&profile).unwrap().ino(), inode);
        assert_eq!(fs::read_to_string(&profile).unwrap(), "# original\n");
        assert!(!f.home.join(".local").exists());
    }
}

#[test]
fn profile_group_mismatch_is_a_persistent_conflict_before_link_creation() {
    for (shell, name) in [("/bin/zsh", ".zprofile"), ("/bin/bash", ".bash_login")] {
        let f = Fixture::new(shell);
        let path = f.home.join(name);
        fs::write(&path, "# mine\n").unwrap();
        let file = fs::File::open(&path).unwrap();
        let ordinary = file.metadata().unwrap();
        let home_gid = fs::metadata(&f.home).unwrap().gid();
        assert_eq!(ordinary.gid(), home_gid);
        let group = rustix::process::getgroups()
            .unwrap()
            .into_iter()
            .find(|gid| gid.as_raw() != home_gid)
            .expect("the macOS test account needs a second group");
        rustix::fs::fchown(&file, None, Some(group)).unwrap();
        let expected = at(&f.ctx(), State::Conflict, &path);
        let status = f.status();
        let action = cli_path_install(&f.ctx(), Empty {});
        let meta = fs::metadata(&path).unwrap();
        eprintln!(
            "{name} home_gid={home_gid} profile_gid={} status={status:?} install={action:?}",
            meta.gid()
        );
        assert_eq!(meta.gid(), group.as_raw());
        assert_eq!(meta.ino(), ordinary.ino());
        assert_eq!(fs::read(&path).unwrap(), b"# mine\n");
        assert!(!f.home.join(".local").try_exists().unwrap());
        assert!(fs::read_dir(&f.home).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".oah-path-")
        }));
        assert_eq!(status, expected);
        assert_eq!(action.unwrap(), expected);
        assert_eq!(f.install(), expected);
    }
}

#[test]
fn foreign_search_skips_unusable_entries_and_finds_executable_in_read_only_folder() {
    let f = Fixture::new("/bin/zsh");
    fs::write(f.home.join("file"), "not a folder").unwrap();
    let blocked = f.home.join("blocked");
    fs::create_dir(&blocked).unwrap();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
    fs::create_dir_all(f.home.join("other/oah")).unwrap();
    let later = f.home.join("later");
    fs::create_dir(&later).unwrap();
    let rival = later.join("oah");
    fs::write(&rival, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&later, fs::Permissions::from_mode(0o555)).unwrap();
    let idle = cli_path_status(&f.ctx(), Empty {});
    fs::set_permissions(&rival, fs::Permissions::from_mode(0o755)).unwrap();
    let active = cli_path_install(&f.ctx(), Empty {});
    fs::set_permissions(&later, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(idle.unwrap().state, State::NotInstalled);
    assert_eq!(active.unwrap(), at(&f.ctx(), State::Conflict, &rival));
    assert!(!f.link().exists());
}

#[test]
fn process_search_accepts_both_managed_directories_but_keeps_checking_for_rivals() {
    let f = native_fixture("/bin/zsh");
    symlink(".local/bin", f.home.join("other")).unwrap();
    assert_eq!(f.status(), state(State::NotInstalled));
    let installed = at(&f.ctx(), State::Installed, &f.link());
    assert_eq!(f.install(), installed);
    let inode = fs::symlink_metadata(f.link()).unwrap().ino();
    assert_eq!(f.status(), installed);
    symlink(".oah/bin", f.home.join("later")).unwrap();
    assert_eq!(f.install(), installed);
    assert_eq!(f.status(), installed);
    f.login("/bin/zsh");

    let dir = f.home.join("file");
    fs::create_dir(&dir).unwrap();
    let other = dir.join("oah");
    symlink(f.dest(), &other).unwrap();
    assert_eq!(f.install(), at(&f.ctx(), State::Conflict, &other));
    assert_eq!(fs::read_link(other).unwrap(), f.dest());
    assert_eq!(fs::symlink_metadata(f.link()).unwrap().ino(), inode);
}

#[test]
fn profile_search_recognizes_a_manual_path_to_the_copy_without_creating_a_launcher() {
    for (shell, name) in [("/bin/zsh", ".zshrc"), ("/bin/bash", ".bash_profile")] {
        let f = native_fixture(shell);
        symlink(".oah/bin", f.home.join("tools")).unwrap();
        let profile = f.home.join(name);
        let text = "export PATH=\"$HOME/tools:$PATH\"\n";
        fs::write(&profile, text).unwrap();
        let direct = at(&f.ctx(), State::Installed, &f.dest());
        assert_eq!(f.status(), direct);
        assert_eq!(f.install(), direct);
        assert_eq!(fs::read_to_string(&profile).unwrap(), text);
        assert!(!f.home.join(".local").try_exists().unwrap());
        assert!(!f.home.join(".zprofile").try_exists().unwrap());
        let output = f.login_output(shell);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            format!(
                "{}\noah {}\n",
                f.home.join("tools/oah").display(),
                crate::VERSION
            )
            .as_bytes()
        );

        fs::write(&profile, "export PATH=~/.oah/bin:$PATH\n").unwrap();
        assert_eq!(f.status(), direct);
        let output = f.login_output(shell);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            format!("{}\noah {}\n", f.dest().display(), crate::VERSION).as_bytes()
        );

        let foreign = f.home.join("separate");
        fs::create_dir(&foreign).unwrap();
        symlink(f.dest(), foreign.join("oah")).unwrap();
        fs::write(&profile, "export PATH=\"$HOME/separate:$PATH\"\n").unwrap();
        assert_eq!(f.install(), at(&f.ctx(), State::Conflict, &profile));
        assert!(!f.home.join(".local").try_exists().unwrap());
    }
}

#[test]
fn a_prospective_launcher_is_found_through_an_equivalent_directory() {
    for directory in ["other", ".local/bin"] {
        let f = native_fixture("/bin/zsh");
        if directory == "other" {
            fs::create_dir_all(f.link().parent().unwrap()).unwrap();
            symlink(".local/bin", f.home.join(directory)).unwrap();
        }
        let profile = f.home.join(".zshrc");
        let text = format!("export PATH=\"$HOME/{directory}:/usr/bin:/bin\"\n");
        fs::write(&profile, &text).unwrap();

        let installed = at(&f.ctx(), State::Installed, &f.link());
        assert_eq!(
            (f.status(), f.install()),
            (state(State::NotInstalled), installed.clone()),
            "{directory}"
        );
        let inode = fs::symlink_metadata(f.link()).unwrap().ino();
        assert_eq!(f.status(), installed);
        assert_eq!(f.install(), installed);
        assert_eq!(fs::symlink_metadata(f.link()).unwrap().ino(), inode);
        assert_eq!(fs::read_link(f.link()).unwrap(), f.dest());
        assert_eq!(fs::read_to_string(profile).unwrap(), text);
        assert!(!f.home.join(".zprofile").try_exists().unwrap());

        let output = f.login_output("/bin/zsh");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            format!(
                "{}\noah {}\n",
                f.home.join(directory).join("oah").display(),
                crate::VERSION
            )
            .as_bytes()
        );
    }
}

#[test]
fn a_proposed_launcher_cannot_hide_an_existing_command_later_on_path() {
    for (prefix, alias) in [
        ("$PATH", false),
        ("$HOME/.local/bin", false),
        ("$HOME/other", true),
    ] {
        let f = Fixture::new("/bin/zsh");
        let rc = f.home.join(".zshrc");
        let rival = f.home.join("legacy/oah");
        fs::create_dir(rival.parent().unwrap()).unwrap();
        fs::write(&rival, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&rival, fs::Permissions::from_mode(0o700)).unwrap();
        if alias {
            fs::create_dir_all(f.link().parent().unwrap()).unwrap();
            symlink(".local/bin", f.home.join("other")).unwrap();
        }

        let line = format!("export PATH=\"{prefix}:$HOME/legacy\"\n");
        fs::write(&rc, &line).unwrap();
        assert_eq!(f.status(), at(&f.ctx(), State::Conflict, &rc), "{line}");
        assert_eq!(f.install(), f.status());
        assert_eq!(fs::read_to_string(&rc).unwrap(), line);
        assert_eq!(f.home.join(".local").try_exists().unwrap(), alias);
        assert!(!f.link().try_exists().unwrap());
        assert!(!f.home.join(".zprofile").try_exists().unwrap());
    }
}
