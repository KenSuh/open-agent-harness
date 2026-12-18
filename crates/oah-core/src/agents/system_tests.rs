// 실제 확인 통로 시험: 설정한 명령이 PATH 찾기를 어떻게 대신하는지와, 가짜 실행 파일의 종료 코드·출력·시간 초과가 그대로 옮겨지는지 본다.
use super::Configured;
#[cfg(unix)]
use super::SystemProbe;
use crate::agents::capability::Os;
use crate::agents::probe::{Probe, Resolution, Resolved, RunError, RunOutput};
use crate::paths::Env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Answers lookups from a list and records every name asked.
struct Stub {
    env: Env,
    answers: Vec<(&'static str, Resolution)>,
    asked: Mutex<Vec<String>>,
}

impl Stub {
    fn new(answers: Vec<(&'static str, Resolution)>) -> Stub {
        Stub {
            env: Env::new(std::env::temp_dir().join("invocation")).unwrap(),
            answers,
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Probe for Stub {
    fn env(&self) -> &Env {
        &self.env
    }

    fn os(&self) -> Os {
        Os::Macos
    }

    fn resolve_in(&self, command: &str, folder: &Path) -> Resolution {
        self.asked
            .lock()
            .unwrap()
            .push(format!("{command} in {}", folder.display()));
        Resolution::Missing
    }

    fn resolve(&self, command: &str) -> Resolution {
        self.asked.lock().unwrap().push(command.to_string());
        let answer = self.answers.iter().find(|(name, _)| *name == command);
        answer.map_or(Resolution::Missing, |(_, resolution)| resolution.clone())
    }

    fn run(&self, _: &Resolved, _: &[&str], _: Duration) -> Result<RunOutput, RunError> {
        Err(RunError::Launch(String::from("the stub runs nothing")))
    }

    fn run_with_input(
        &self,
        program: &Resolved,
        args: &[&str],
        input: &[u8],
        _deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        let mut parts: Vec<String> = program
            .argv
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        parts.extend(args.iter().map(|a| a.to_string()));
        self.asked.lock().unwrap().push(format!(
            "input:{}|{}",
            parts.join(" "),
            String::from_utf8_lossy(input)
        ));
        Ok(RunOutput {
            exit: Some(0),
            stdout: String::from("forwarded"),
            stderr: String::new(),
        })
    }

    fn exists(&self, _: &Path) -> bool {
        false
    }
}

fn program(path: &str, extra: &[&str]) -> Resolution {
    let mut argv = vec![OsString::from(path)];
    argv.extend(extra.iter().map(OsString::from));
    Resolution::Found(Resolved {
        argv,
        source: PathBuf::from(path),
    })
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

#[test]
fn other_commands_reach_the_inner_probe_unchanged() {
    let stub = Stub::new(vec![("codex", program("/bin/codex", &[]))]);
    let command = strings(&["/opt/claude"]);
    let probe = Configured {
        inner: &stub,
        name: "claude",
        command: &command,
    };
    assert_eq!(probe.resolve("codex"), program("/bin/codex", &[]));
    assert_eq!(stub.asked(), ["codex"]);
}

#[test]
fn a_missing_configured_command_does_not_probe_the_default_install_locations() {
    let stub = Stub::new(vec![]);
    let command = strings(&["private-codex"]);
    let probe = Configured {
        inner: &stub,
        name: "codex",
        command: &command,
    };
    assert_eq!(probe.resolve("codex"), Resolution::Missing);
    assert_eq!(
        probe.resolve_in("codex", stub.env().cwd()),
        Resolution::Missing
    );
    assert_eq!(stub.asked(), ["private-codex"]);
}

#[test]
fn a_bare_configured_name_is_looked_up_and_keeps_its_arguments() {
    let stub = Stub::new(vec![("node", program("/bin/node", &[]))]);
    let command = strings(&["node", "/opt/agent/cli.js"]);
    let probe = Configured {
        inner: &stub,
        name: "claude",
        command: &command,
    };
    assert_eq!(
        probe.resolve("claude"),
        program("/bin/node", &["/opt/agent/cli.js"])
    );
    assert_eq!(stub.asked(), ["node"]);
}

#[test]
fn a_configured_path_is_used_as_written_from_the_invocation_folder() {
    let stub = Stub::new(vec![("claude", program("/bin/claude", &[]))]);
    let command = strings(&["tools/claude", "--flag"]);
    let probe = Configured {
        inner: &stub,
        name: "claude",
        command: &command,
    };
    let expected = stub.env.cwd().join("tools/claude");
    let Resolution::Found(found) = probe.resolve("claude") else {
        panic!("a configured path must resolve to itself");
    };
    assert_eq!(
        found.argv,
        [expected.clone().into_os_string(), OsString::from("--flag")]
    );
    assert_eq!(found.source, expected);
    assert!(
        stub.asked().is_empty(),
        "a configured path is never looked up"
    );
}

#[test]
fn a_configured_batch_file_is_refused_on_every_system() {
    let stub = Stub::new(Vec::new());
    let command = strings(&["tools\\Agent.CMD"]);
    let probe = Configured {
        inner: &stub,
        name: "codex",
        command: &command,
    };
    let expected = Resolution::UnsupportedShim {
        path: stub.env.cwd().join("tools\\Agent.CMD"),
        reason: String::from("batch files are never launched directly"),
    };
    assert_eq!(probe.resolve("codex"), expected);
}

#[test]
fn a_configured_name_missing_from_path_is_missing() {
    let stub = Stub::new(Vec::new());
    let command = strings(&["node", "cli.js"]);
    let probe = Configured {
        inner: &stub,
        name: "gemini",
        command: &command,
    };
    assert_eq!(probe.resolve("gemini"), Resolution::Missing);
}

#[test]
fn configured_forwards_run_with_input_preserving_resolved_argv_and_stdin() {
    let stub = Stub::new(vec![("node", program("/bin/node", &[]))]);
    let command = strings(&["node", "/opt/copilot/cli.js"]);
    let probe = Configured {
        inner: &stub,
        name: "copilot",
        command: &command,
    };
    let Resolution::Found(resolved) = probe.resolve("copilot") else {
        panic!("expected resolved configured wrapper");
    };
    let out = probe
        .run_with_input(
            &resolved,
            &["--headless", "--stdio"],
            b"Content-Length: 2\r\n\r\n{}",
            Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(out.stdout, "forwarded");
    assert_eq!(
        stub.asked(),
        [
            "node",
            "input:/bin/node /opt/copilot/cli.js --headless --stdio|Content-Length: 2\r\n\r\n{}"
        ]
    );
}

#[cfg(unix)]
mod system {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A synthetic program in a fresh folder that prints its arguments and a line on stderr, then runs `tail`.
    fn fake(tail: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fake-agent");
        let script = format!("#!/bin/sh\nprintf '%s|' \"$@\"\necho on-stderr >&2\n{tail}\n");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, path)
    }

    fn env() -> Env {
        Env::new(std::env::temp_dir())
            .unwrap()
            .with("PATH", "/usr/bin:/bin")
    }

    fn resolved(path: &Path, fixed: &[&str]) -> Resolved {
        let mut argv = vec![path.as_os_str().to_os_string()];
        argv.extend(fixed.iter().map(OsString::from));
        Resolved {
            argv,
            source: path.to_path_buf(),
        }
    }

    #[test]
    fn the_resolved_arguments_come_before_the_run_arguments() {
        let (_dir, path) = fake("exit 3");
        let env = env();
        let output = SystemProbe::new(&env)
            .run(
                &resolved(&path, &["fixed one"]),
                &["--version"],
                Duration::from_secs(10),
            )
            .unwrap();
        assert_eq!(output.exit, Some(3));
        assert_eq!(output.stdout, "fixed one|--version|");
        assert_eq!(output.stderr, "on-stderr\n");
        let debug = format!("{output:?}");
        assert!(
            !debug.contains("fixed one") && !debug.contains("on-stderr"),
            "{debug}"
        );
    }

    #[test]
    fn a_run_past_its_deadline_is_timed_out() {
        let (_dir, path) = fake("exec sleep 5");
        let env = env();
        let result =
            SystemProbe::new(&env).run(&resolved(&path, &[]), &[], Duration::from_millis(200));
        assert_eq!(result, Err(RunError::TimedOut));
    }

    #[test]
    fn a_timed_out_installer_stops_its_child_processes() {
        let (dir, path) =
            fake("(printf started > \"$1\"; /bin/sleep 3; printf leaked > \"$2\") & wait");
        let started = dir.path().join("started");
        let leaked = dir.path().join("leaked");
        let args = [started.to_str().unwrap(), leaked.to_str().unwrap()];
        let answer = SystemProbe::new(&env()).run_installer(
            &resolved(&path, &[]),
            &args,
            Duration::from_secs(2),
        );
        assert_eq!(answer, Err(RunError::TimedOut));
        assert!(started.exists());
        std::thread::sleep(Duration::from_millis(1250));
        assert!(!leaked.exists());
    }

    #[test]
    fn installer_output_is_discarded_without_stopping_the_installation() {
        let (_dir, path) = fake(
            "/bin/dd if=/dev/zero bs=4096 count=128 2>/dev/null &&
             /bin/dd if=/dev/zero bs=4096 count=128 >&2 2>/dev/null &&
             exit 7",
        );
        let result = SystemProbe::new(&env())
            .run_installer(&resolved(&path, &[]), &[], Duration::from_secs(15))
            .unwrap();
        assert_eq!(result.exit, Some(7));
        assert!(result.stdout.is_empty());
        assert!(result.stderr.is_empty());
    }

    #[test]
    fn a_program_that_cannot_start_is_a_launch_failure() {
        let (dir, _) = fake("exit 0");
        let env = env();
        let probe = SystemProbe::new(&env);
        let missing = resolved(&dir.path().join("absent"), &[]);
        assert!(matches!(
            probe.run(&missing, &[], Duration::from_secs(1)),
            Err(RunError::Launch(_))
        ));
        let empty = Resolved {
            argv: Vec::new(),
            source: dir.path().to_path_buf(),
        };
        let refused = Err(RunError::Launch(String::from("there is no program to run")));
        assert_eq!(probe.run(&empty, &[], Duration::from_secs(1)), refused);
    }

    #[test]
    fn has_app_bundle_rejects_symlinks_and_empty_or_unrelated_bundles() {
        let dir = tempfile::tempdir().unwrap();
        let env = env();
        let probe = SystemProbe::new(&env);

        // Empty file is never a valid app bundle.
        let empty = dir.path().join("cursor-agent");
        std::fs::write(&empty, b"").unwrap();
        assert!(!probe.has_app_bundle(&empty));

        // Symlink to another directory is never accepted as an app bundle.
        let target = dir.path().join("Unrelated.app");
        std::fs::create_dir_all(target.join("Contents/MacOS")).unwrap();
        std::fs::write(
            target.join("Contents/Info.plist"),
            "<plist><dict><key>CFBundleName</key><string>Cursor</string></dict></plist>",
        )
        .unwrap();
        std::fs::write(target.join("Contents/MacOS/Cursor"), b"bin").unwrap();
        let link = dir.path().join("Cursor.app");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(!probe.has_app_bundle(&link));

        #[cfg(target_os = "macos")]
        {
            // Real directory without Info.plist / binary is rejected.
            let bare = dir.path().join("Bare.app");
            std::fs::create_dir_all(&bare).unwrap();
            assert!(!probe.has_app_bundle(&bare));

            // Real directory with non-Cursor Info.plist is rejected.
            let foreign = dir.path().join("Foreign.app");
            std::fs::create_dir_all(foreign.join("Contents/MacOS")).unwrap();
            std::fs::write(
                foreign.join("Contents/Info.plist"),
                "<plist><dict><key>CFBundleName</key><string>OtherApp</string></dict></plist>",
            )
            .unwrap();
            std::fs::write(foreign.join("Contents/MacOS/Cursor"), b"bin").unwrap();
            assert!(!probe.has_app_bundle(&foreign));

            // Real directory with Cursor Info.plist and non-empty binary is accepted.
            assert!(probe.has_app_bundle(&target));
        }
    }
}
