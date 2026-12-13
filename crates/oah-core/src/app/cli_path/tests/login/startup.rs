use super::*;
use Site::*;

#[derive(Clone, Copy, Debug)]
enum Site {
    Env,
    ZBefore,
    ZAfter,
    Rc,
    Login,
    BashBefore,
    BashAfter,
}

const ALL: [Site; 7] = [Env, ZBefore, ZAfter, Rc, Login, BashBefore, BashAfter];

impl Site {
    fn check(self, program: &str, expected: State) {
        let (shell, file) = match self {
            Env => ("/bin/zsh", ".zshenv"),
            ZBefore | ZAfter => ("/bin/zsh", ".zprofile"),
            Rc => ("/bin/zsh", ".zshrc"),
            Login => ("/bin/zsh", ".zlogin"),
            BashBefore | BashAfter => ("/bin/bash", ".bash_profile"),
        };
        let f = native_fixture(shell);
        let previous = f.home.join("previous");
        let script = b"#!/bin/sh\necho 'python oah 0.4.0'\n";
        fs::write(&previous, script).unwrap();
        fs::set_permissions(&previous, fs::Permissions::from_mode(0o755)).unwrap();
        let path = f.home.join(file);
        let seeded = matches!(self, ZAfter | BashAfter);
        let prefix = if seeded {
            assert_eq!(f.install().state, State::Installed);
            f.login(shell);
            fs::read_to_string(&path).unwrap()
        } else {
            String::new()
        };
        let text = format!("{prefix}{program}\n");
        fs::write(&path, &text).unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        let link = fs::symlink_metadata(f.link()).ok().map(|m| m.ino());
        let status = f.status();
        let result = f.install();
        eprintln!("{self:?} {program:?} status={status:?} install={result:?}");
        if result.state == State::Installed {
            assert_eq!(fs::read_link(f.link()).unwrap(), f.dest());
            f.login(shell);
        }
        assert_eq!(result.state, expected, "{self:?} {program:?}");
        assert_eq!(f.status(), result);
        assert_eq!(f.install(), result);
        if expected == State::Conflict {
            assert_eq!(status, at(&f.ctx(), State::Conflict, &path));
            assert_eq!(result, status);
            assert_eq!(fs::symlink_metadata(f.link()).ok().map(|m| m.ino()), link);
            let output = Command::new(shell)
                .env_clear()
                .env("HOME", &f.home)
                .env("PATH", "/usr/bin:/bin")
                .env("TERM", "dumb")
                .current_dir(&f.home)
                .args([
                    "-ilc",
                    r#"case "$(command -v oah)" in oah|alias\ oah=*) oah --version ;; *) exit 1 ;; esac"#,
                ])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(output.stdout, b"python oah 0.4.0\n");
        } else if expected == State::NeedsShellSetup {
            let verified = if seeded { f.link() } else { f.dest() };
            assert_eq!(status, at(&f.ctx(), State::NeedsShellSetup, &verified));
            assert_eq!(result, status);
            assert_eq!(fs::symlink_metadata(f.link()).ok().map(|m| m.ino()), link);
            assert_eq!(f.home.join(".local").try_exists().unwrap(), seeded);
            assert!(
                !f.login_output(shell).status.success(),
                "{self:?} {program:?}"
            );
        }
        if expected != State::Installed || !matches!(self, ZBefore | BashBefore) {
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        } else {
            assert!(fs::read_to_string(&path).unwrap().starts_with(&text));
        }
        assert_eq!(fs::read(previous).unwrap(), script);
    }
}

#[test]
fn helpers_do_not_run_during_login() {
    for site in ALL {
        for helper in [
            r#"mkcd() { mkdir -p "$1" && cd "$1" || return 1; }"#,
            "die() {\n  echo \"$1\" >&2\n  return 1\n}",
            "restore () { PATH=/bin; return; }",
            "alias ll='ls -l'\n# alias oah=false",
            "alias ll='ls -l'\nfunction ll { ls -la; }",
            r#"gco() { git checkout "$@"; }
ll()
{
    ls -la "$@"
}
function serve { python3 -m http.server 8000; }
o() { open "${1:-.}"; }
mk() { local dir="$1"; [ -n "$dir" ] && { mkdir "$dir"; cd "$dir"; }; }
unused() { alias oah=false; return 1; }"#,
        ] {
            site.check(helper, State::Installed);
        }
    }
}

#[test]
fn ordinary_interactive_settings_work_before_and_after_registration() {
    for site in [ZBefore, ZAfter, Rc, Login] {
        site.check(
            "setopt AUTO_CD\nsetopt HIST_IGNORE_DUPS SHARE_HISTORY\nunsetopt BEEP\n\
             HISTSIZE=10000\nSAVEHIST=5000\nHISTFILE=~/.zsh_history\n\
             PROMPT='%n@%m %1~ %# '\nRPROMPT='%*'\nPS2='more input> '\nbindkey -e\n\
             zstyle ':completion:*' menu select\nfpath=(~/.zfunc $fpath)\n\
             export MANPATH=\"/usr/local/man:$MANPATH\"\nexport CLASSPATH=.:/opt/x.jar\n\
             NODE_PATH=/opt/node; export NODE_PATH",
            State::Installed,
        );
    }
    for site in [BashBefore, BashAfter] {
        site.check(
            "PS1='\\u@\\h:\\w\\$ '\nexport PS2='more input> '\nHISTFILE=~/.bash_history\nHISTSIZE=1000\n\
             HISTCONTROL=ignoreboth\nshopt -s histappend checkwinsize\nexport EDITOR=vim",
            State::Installed,
        );
    }
}

#[test]
fn an_encoded_prompt_requires_manual_setup_without_changes() {
    for (shell, name, text) in [
        ("/bin/bash", ".bash_profile", "PS1='\\101> '\n"),
        ("/bin/bash", ".bash_profile", "PS1='\\D{%H}> '\n"),
        ("/bin/zsh", ".zprofile", "PROMPT='%D{%H}> '\n"),
    ] {
        let f = native_fixture(shell);
        let profile = f.home.join(name);
        fs::write(&profile, text).unwrap();
        let inode = fs::metadata(&profile).unwrap().ino();

        let manual = at(&f.ctx(), State::NeedsShellSetup, &f.dest());
        assert_eq!(
            (f.status(), f.install()),
            (manual.clone(), manual),
            "{text}"
        );
        assert_eq!(fs::read_to_string(&profile).unwrap(), text);
        assert_eq!(fs::metadata(&profile).unwrap().ino(), inode);
        assert!(!f.home.join(".local").try_exists().unwrap());
    }
}

#[test]
fn an_opaque_profile_never_creates_a_launcher_or_executes_code() {
    for (shell, name) in [("/bin/zsh", ".zshenv"), ("/bin/bash", ".bash_profile")] {
        let f = Fixture::new(shell);
        let file = f.home.join(name);
        let manual = at(&f.ctx(), State::NeedsShellSetup, &f.dest());
        let snapshot = || {
            let mut entries: Vec<_> = fs::read_dir(&f.home)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    (e.file_name(), e.metadata().unwrap().ino())
                })
                .collect();
            entries.sort();
            entries
        };
        for program in [
            "source \"$HOME/.unverified\"",
            "eval 'PATH=/bin'",
            "alias ll='ls -l'\nll() { echo hi; }",
            "alias foo='oah'\nfoo() { :; }",
            "PPID=1",
            "export EUID=0",
            "PROMPT_COMMAND=':'",
            "PS1='$(echo hi)'",
            "PS1='\\$(echo hi)'",
            "export PATH=\"~/.oah/bin:$PATH\"",
            "set -e",
            "export EDITOR=$(touch \"$HOME/ran\")",
            "helper() { echo hi",
            "helper() { if ; }",
            "helper() { echo ${oops; }",
            "helper() { { echo ok; } missing_separator; }",
            "helper() { echo a ;; echo b; }",
            "alias export='echo'",
            "export ARGC=5",
            "setopt NO_EXEC",
            "set -o auto_cd no_rcs",
            "HISTSIZE=other",
            "function precmd { :; }",
            "alias ll='echo hello' && return",
            "export PATH=\"$PATH\"\\",
        ] {
            fs::write(&file, program).unwrap();
            let before = snapshot();
            assert_eq!(f.status(), manual, "{program}");
            assert_eq!(f.install(), manual, "{program}");
            assert_eq!(snapshot(), before, "{program}");
            assert_eq!(fs::read_to_string(&file).unwrap(), program);
            assert_eq!(fs::read(f.dest()).unwrap(), fs::read(&f.bundle).unwrap());
        }
    }
}

#[test]
fn known_declarations_survive_grouping_and_uncertain_neighbors() {
    let f = Fixture::new("/bin/zsh");
    let rc = f.home.join(".zshrc");
    let conflict = at(&f.ctx(), State::Conflict, &rc);
    for program in [
        "alias oah=false\nfoo() { echo hi; } >/dev/null",
        "alias oah=false\ncase $- in *i*) ;; *) return;; esac && true",
        "foo()\n{\n  echo hi\n}\nalias oah=false",
        "foo() ( echo hi )\nalias oah=false",
        "function foo oah { :; }",
        "if [ -n \"$OTHER\" ]; then\n  echo hi\n  return 0\nfi\nalias oah=false",
        "f() {\n [ -n \"$1\" ] && { echo hi; }\n return 1\n}\nalias oah=false",
        "[ -x \"$HOME/.oah/bin/oah\" ] && alias oah=false",
        "if [ -x \"$HOME/.oah/bin/oah\" ]; then\n alias oah=false\nfi",
        "case $- in *i*) alias oah=false ;; esac",
        "if [ -n \"$HOME\" ]; then function foo oah { :; }; fi",
        "alias oah=false\nPROMPT=\"line1\nline2\"",
        "echo \"hello \\\" # \"; alias oah=false",
        "alias oah=false\nPROMPT='unterminated",
        "autoload -Uz oah",
        "hash oah=/bin/false",
    ] {
        fs::write(&rc, program).unwrap();
        assert_eq!(f.status(), conflict, "{program}");
        assert_eq!(f.install(), conflict, "{program}");
        assert_eq!(fs::read_to_string(&rc).unwrap(), program);
        assert!(!f.home.join(".local").try_exists().unwrap());
        assert!(!f.home.join(".zprofile").try_exists().unwrap());
    }
}

#[test]
fn aliases_and_uncertain_options_follow_file_order() {
    let f = Fixture::new("/bin/zsh");
    let env = f.home.join(".zshenv");
    let rc = f.home.join(".zshrc");
    fs::write(&env, "alias ll='ls -l'\n").unwrap();
    fs::write(&rc, "ll() { ls; }").unwrap();
    assert_eq!(f.install(), at(&f.ctx(), State::NeedsShellSetup, &f.dest()));
    assert!(!f.home.join(".local").exists());
    fs::write(
        &env,
        "if [ -n \"$OTHER\" ]; then\n echo hi\n setopt no_rcs\nfi",
    )
    .unwrap();
    fs::write(&rc, "alias oah=false").unwrap();
    assert_eq!(f.install(), at(&f.ctx(), State::Conflict, &rc));
    assert!(!f.home.join(".local").exists());
}

#[test]
fn final_lookup_includes_a_later_manual_restore() {
    let f = native_fixture("/bin/zsh");
    let installed = f.install();
    let profile = f.home.join(".zprofile");
    let rc = f.home.join(".zshrc");
    fs::write(&rc, "export PATH=/usr/bin:/bin\n").unwrap();
    assert_eq!(f.status(), at(&f.ctx(), State::NeedsShellSetup, &f.link()));
    fs::write(
        f.home.join(".zlogin"),
        "export PATH=\"$HOME/.local/bin:$PATH\"\nsetopt AUTO_CD",
    )
    .unwrap();
    assert_eq!(f.status(), installed);
    f.login("/bin/zsh");
    fs::remove_file(&profile).unwrap();
    assert_eq!(f.install(), installed);
    assert!(!profile.exists());
    f.login("/bin/zsh");
}

#[test]
fn declarations_shadow_the_link_at_their_own_startup_file() {
    for site in ALL {
        for declaration in [
            r#"function oah { "$HOME/previous" "$@"; }"#,
            r#"oah () { "$HOME/previous" "$@"; }"#,
            r#"alias   oah='"$HOME/previous"'"#,
        ] {
            site.check(declaration, State::Conflict);
        }
    }
}

#[test]
fn return_only_prevents_the_stanza_in_the_same_file_before_it() {
    for site in ALL {
        let expected = match site {
            ZBefore | BashBefore => State::NeedsShellSetup,
            Env | ZAfter | BashAfter | Rc | Login => State::Installed,
        };
        for program in [
            "if [ -n \"$HOME\" ]; then return; fi",
            "[ -n \"$HOME\" ] && { return; }",
            "case \"$HOME\" in *) return ;; esac",
            "[ -n \"$OAH_NEVER_SET\" ] || return 0",
            "return 0\nPATH=/bin",
        ] {
            site.check(program, expected);
        }
    }
}

#[test]
fn interactive_guards_and_path_effects_follow_startup_order() {
    for site in ALL {
        for guard in [
            "[[ $- != *i* ]] && return",
            "case $- in\n  *i*) ;;\n  *) return;;\nesac",
        ] {
            site.check(guard, State::Installed);
        }
        let expected = match site {
            Env | ZBefore | BashBefore => State::Installed,
            ZAfter | BashAfter | Rc | Login => State::NeedsShellSetup,
        };
        site.check("export PATH=/usr/bin:/bin", expected);
    }
}

#[test]
fn options_and_unknown_programs_cannot_prove_activation() {
    for option in [
        "setopt no_rcs",
        "setopt NORCS",
        "unsetopt RCS",
        "set +o rcs",
    ] {
        Env.check(option, State::NeedsShellSetup);
    }
    for site in [ZBefore, BashBefore, Rc] {
        for snippet in [
            "eval 'PATH=/bin'",
            "if [ -n \"$OAH_NEVER_SET\" ]; then\n  exec /bin/zsh\nfi",
            "reset_path() { PATH=/bin; }\nreset_path",
            "export HOME=\"$HOME/subdir\"",
        ] {
            site.check(snippet, State::NeedsShellSetup);
        }
    }
}

#[test]
fn local_return_does_not_hide_a_later_file_or_expose_dead_commands() {
    let f = native_fixture("/bin/zsh");
    fs::write(f.home.join(".zshenv"), "return\nsetopt no_rcs\n").unwrap();
    fs::write(f.home.join(".zshrc"), "return\nalias oah=false\n").unwrap();
    assert_eq!(f.install().state, State::Installed);
    f.login("/bin/zsh");
    let last = f.home.join(".zlogin");
    fs::write(&last, "alias oah=false\n").unwrap();
    assert_eq!(f.status(), at(&f.ctx(), State::Conflict, &last));
    assert_eq!(f.install(), f.status());
    assert!(!f.login_output("/bin/zsh").status.success());
}

#[test]
fn symlinked_secondary_profiles_are_outside_the_no_follow_boundary() {
    let f = native_fixture("/bin/zsh");
    let target = f.home.join("dotfile");
    fs::write(&target, "# benign\n").unwrap();
    let rc = f.home.join(".zshrc");
    symlink(&target, &rc).unwrap();
    assert_eq!(f.install().state, State::NeedsShellSetup);
    assert_eq!(f.status().state, State::NeedsShellSetup);
    assert!(!f.home.join(".zprofile").exists());
    assert_eq!(fs::read_link(rc).unwrap(), target);
    assert_eq!(fs::read(target).unwrap(), b"# benign\n");
}

#[test]
fn an_existing_stanza_requires_a_reachable_command_and_an_unshadowed_lookup() {
    for (shell, name) in [("/bin/zsh", ".zprofile"), ("/bin/bash", ".bash_profile")] {
        let f = native_fixture(shell);
        let path = f.home.join(name);
        assert_eq!(f.install().state, State::Installed);
        f.login(shell);
        let block = fs::read_to_string(&path).unwrap();
        let link = fs::symlink_metadata(f.link()).unwrap().ino();
        for text in [
            format!("if [ -n \"$HOME\" ]; then return; fi\n{block}"),
            format!("[ -n \"$HOME\" ] && {{ return; }}\n{block}"),
            format!("case \"$HOME\" in *) return ;; esac\n{block}"),
            format!("{block}if [ -n \"$HOME\" ]; then PATH=/bin; fi\n"),
            format!("{block}eval 'PATH=/bin'\n"),
        ] {
            fs::write(&path, &text).unwrap();
            assert!(!f.login_output(shell).status.success());
            assert_eq!(f.status().state, State::NeedsShellSetup);
            assert_eq!(f.install(), f.status());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        let launcher = f.home.join("legacy/oah");
        fs::create_dir(launcher.parent().unwrap()).unwrap();
        let old = b"#!/bin/sh\necho 'python oah 0.4.0'\n";
        fs::write(&launcher, old).unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
        let text = format!("{block}export PATH=\"$HOME/legacy:$PATH\"\n");
        fs::write(&path, &text).unwrap();
        assert_eq!(f.status(), at(&f.ctx(), State::Conflict, &path));
        assert_eq!(f.install(), f.status());
        assert_eq!(
            f.login_output(shell).stdout,
            format!("{}\npython oah 0.4.0\n", launcher.display()).as_bytes()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), text);
        assert_eq!(fs::symlink_metadata(f.link()).unwrap().ino(), link);
        assert_eq!(fs::read(launcher).unwrap(), old);
    }
}

#[test]
fn rcs_skips_subsequent_files_but_keeps_the_current_stanza() {
    let f = native_fixture("/bin/zsh");
    let selected = f.home.join(".zprofile");
    fs::write(&selected, "setopt NO_RCS\n").unwrap();
    fs::write(f.home.join(".zshrc"), "alias oah=false\n").unwrap();
    assert_eq!(f.install().state, State::Installed);
    f.login("/bin/zsh");
    let saved = fs::read(&selected).unwrap();
    fs::write(f.home.join(".zshenv"), "unsetopt rcs\n").unwrap();
    assert_eq!(f.status().state, State::NeedsShellSetup);
    assert_eq!(f.install(), f.status());
    assert!(!f.login_output("/bin/zsh").status.success());
    assert_eq!(fs::read(selected).unwrap(), saved);
}

fn check_equivalent_bin(f: &Fixture, segment: &str) {
    let profile = f.home.join(".zprofile");
    let original = format!("export PATH=\"$HOME/{segment}:$PATH\"\n");
    fs::write(&profile, &original).unwrap();
    assert_eq!(f.status(), state(State::NotInstalled));
    let installed = f.install();
    assert_eq!(installed, at(&f.ctx(), State::Installed, &f.link()));
    let bytes = fs::read(&profile).unwrap();
    assert!(bytes.starts_with(original.as_bytes()));
    let profile_inode = fs::metadata(&profile).unwrap().ino();
    let link_inode = fs::symlink_metadata(f.link()).unwrap().ino();

    let status = f.status();
    let repeated = f.install();
    assert_eq!(fs::read(&profile).unwrap(), bytes);
    assert_eq!(fs::metadata(&profile).unwrap().ino(), profile_inode);
    assert_eq!(fs::symlink_metadata(f.link()).unwrap().ino(), link_inode);
    assert_eq!(fs::read_link(f.link()).unwrap(), f.dest());

    let resolved = f.home.join(segment).join("oah");
    assert_eq!(fs::canonicalize(&resolved).unwrap(), f.dest());
    let output = f.login_output("/bin/zsh");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        format!("{}\noah {}\n", resolved.display(), crate::VERSION).as_bytes()
    );
    assert_eq!(
        (status, repeated),
        (installed.clone(), installed),
        "{segment}"
    );
}

#[test]
fn equivalent_bin_symlink_keeps_registration_installed() {
    let f = native_fixture("/bin/zsh");
    symlink(".local/bin", f.home.join("bin")).unwrap();
    check_equivalent_bin(&f, "bin");
}

#[test]
fn equivalent_bin_parent_component_keeps_registration_installed() {
    let f = native_fixture("/bin/zsh");
    fs::create_dir(f.home.join("sub")).unwrap();
    check_equivalent_bin(&f, "sub/../.local/bin");
}
