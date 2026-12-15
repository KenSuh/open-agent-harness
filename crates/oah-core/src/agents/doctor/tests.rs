use super::*;
use crate::agents::{Os, Resolution, Resolved, RunError, RunOutput};
use crate::paths::Env;
use crate::proc::resolve::{Rule, resolve};
use std::fs;
use std::sync::Mutex;

struct Windows {
    env: Env,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Probe for Windows {
    fn env(&self) -> &Env {
        &self.env
    }

    fn os(&self) -> Os {
        Os::Windows
    }

    fn resolve(&self, command: &str) -> Resolution {
        resolve(&self.env, command, Rule::Windows)
    }

    fn resolve_in(&self, _: &str, _: &Path) -> Resolution {
        panic!("unexpected Desktop folder search")
    }

    fn run(
        &self,
        program: &Resolved,
        args: &[&str],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        assert_eq!(deadline, Duration::from_secs(10));
        let mut argv: Vec<_> = program
            .argv
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        argv.extend(args.iter().map(|s| s.to_string()));
        self.calls.lock().unwrap().push(argv);
        Ok(RunOutput {
            exit: Some(0),
            stdout: if args == ["--version"] {
                "codex-cli 0.163.0"
            } else {
                "private account"
            }
            .into(),
            stderr: String::new(),
        })
    }

    fn exists(&self, _: &Path) -> bool {
        panic!("unexpected bundle search")
    }
}

#[test]
fn windows_batch_is_refused_or_resolved_to_node_and_the_declared_script_before_both_runs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let probe = Windows {
        env: Env::new(root)
            .unwrap()
            .with("PATH", root)
            .with("PATHEXT", ".CMD;.EXE"),
        calls: Mutex::default(),
    };
    let shim = root.join("codex.cmd");
    fs::write(&shim, "must never execute").unwrap();
    let tool = catalog().into_iter().find(|t| t.name == "codex").unwrap();
    let check = || check_tool(&tool, &probe, Duration::from_secs(10), false);
    let refused = check();
    assert_eq!(refused.status, Status::UnsupportedShim);
    assert!(refused.note.contains("no installed npm package"));
    assert_eq!(refused.source.as_deref(), shim.to_str());
    let package = root.join("node_modules").join("@openai").join("codex");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("package.json"),
        r#"{"bin":{"codex":"codex.js"}}"#,
    )
    .unwrap();
    let script = package.join("codex.js");
    fs::write(&script, "").unwrap();
    assert_eq!(check().status, Status::UnsupportedShim);
    assert!(probe.calls.lock().unwrap().is_empty());
    let node = root.join("node.exe");
    fs::write(&node, "").unwrap();
    let row = check();
    assert_eq!(row.status, Status::Ok);
    assert_eq!(row.version.as_deref(), Some("codex-cli 0.163.0"));
    assert_eq!(row.source.as_deref(), shim.to_str());
    assert!(!row.note.contains("private account"));
    let (node, script) = (shown(&node), shown(&script));
    assert_eq!(
        probe.calls.into_inner().unwrap(),
        [
            vec![node.clone(), script.clone(), "--version".to_owned()],
            vec![node, script, "login".to_owned(), "status".to_owned()]
        ]
    );
}
