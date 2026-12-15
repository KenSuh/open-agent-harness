use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const RELEASED: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const DESIGN: &[&str] = &[
    "recommend",
    "--kind",
    "design",
    "--intensity",
    "low",
    "--reasoning",
    "low",
    "--risk",
    "normal",
];

struct Fixture {
    root: tempfile::TempDir,
    cwd: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("outside-repo");
        fs::create_dir(&cwd).unwrap();
        fs::create_dir(root.path().join("home")).unwrap();
        Self { root, cwd }
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = Command::new(program);
        let home = self.root.path().join("home");
        cmd.env_clear()
            .current_dir(&self.cwd)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("OAH_HOME", self.root.path().join("unused-oah-home"))
            .env("OAH_STATE_DIR", self.root.path().join("unused-state"))
            .env("PATH", self.root.path().join("no-tools"))
            .env("GIT_CEILING_DIRECTORIES", self.root.path());
        for key in ["SYSTEMROOT", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd
    }

    fn native(&self, args: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_oah"))
            .env(
                "OPEN_AGENT_HARNESS_PYTHON",
                self.root.path().join("missing-python"),
            )
            .args(args)
            .output()
            .unwrap()
    }

    fn assert_untouched(&self) {
        assert_eq!(fs::read_dir(&self.cwd).unwrap().count(), 0);
        assert_eq!(
            fs::read_dir(self.root.path().join("home")).unwrap().count(),
            0
        );
        let mut entries: Vec<_> = fs::read_dir(self.root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        entries.sort();
        assert_eq!(entries, ["home", "outside-repo"]);
    }
}

#[test]
fn shows_design_rule_and_effective_tier_without_python_or_state() {
    let fixture = Fixture::new();
    let mut args = DESIGN.to_vec();
    args.push("--json");
    let out = fixture.native(&args);
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({
            "tier": "max", "score": 3, "base": "medium",
            "reasons": ["base medium: score 3 >= 3", "floor high: kind design"],
            "axes": {"kind": "design", "intensity": "low", "reasoning": "low", "risk": "normal"},
            "rule_tier": "high", "tier_source": "rules",
            "jev": {"status": "unused(no-request)", "tier": null, "confidence": null, "truncated": false},
            "reason": "design unjudged: unused(no-request)", "task": null
        })
    );
    for args in [["recommend", "--help"], ["help", "recommend"]] {
        let help = fixture.native(&args);
        assert!(help.status.success(), "{help:?}");
        assert!(help.stderr.is_empty());
        let stdout = String::from_utf8(help.stdout).unwrap();
        assert!(stdout.contains("usage: oah recommend"), "{stdout}");
        assert!(
            stdout.contains("--request-file, --engine and --stage require native adapters"),
            "{stdout}"
        );
    }
    fixture.assert_untouched();
}

#[test]
fn refuses_each_unavailable_adapter_before_using_the_request() {
    let fixture = Fixture::new();
    for (kind, flags, expected) in [
        (
            "design",
            &[
                "--request-file",
                "missing.txt",
                "--task",
                "test",
                "--scope",
                "x",
                "--scope",
                "y",
            ][..],
            "--request-file",
        ),
        (
            "packet",
            &["--request-file=missing.txt", "--task=test"][..],
            "--request-file",
        ),
        ("design", &["--engine=codex"][..], "--engine"),
        ("design", &["--stage", "review"][..], "--stage"),
        (
            "design",
            &[
                "--en",
                "codex",
                "--sta",
                "initial",
                "--request-f",
                "missing",
                "--task",
                "test",
            ][..],
            "--request-file, --engine, --stage",
        ),
    ] {
        let mut args = DESIGN.to_vec();
        args[2] = kind;
        args.push("--json");
        args.extend_from_slice(flags);
        let out = fixture.native(&args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.starts_with(&format!(
                "OAH_RECOMMEND_UNSUPPORTED: native support for {expected} is unavailable"
            )),
            "{stderr}"
        );
    }
    let bare_request = fixture.native(&[
        "recommend",
        "--kind",
        "design",
        "--request-file",
        "missing.txt",
        "--task",
        "test",
    ]);
    assert_eq!(bare_request.status.code(), Some(1));
    assert!(
        bare_request
            .stderr
            .starts_with(b"OAH_RECOMMEND_UNSUPPORTED: native support for --request-file")
    );
    fixture.assert_untouched();
}

const ORACLE: &str = r#"
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from itertools import product
import json
import os
from pathlib import Path
import sys

sys.path.insert(0, str(Path(sys.argv[1]).resolve() / 'src'))
os.environ['PATH'] = str(Path.cwd() / 'no-tools')
from oah import cli, routing

def run(args):
    stdout, stderr = StringIO(), StringIO()
    with redirect_stdout(stdout), redirect_stderr(stderr):
        try:
            status = cli.main(['recommend', *args])
        except SystemExit as exc:
            status = exc.code
    return [args, status, stdout.getvalue(), stderr.getvalue()]

axes = ['--kind', '--intensity', '--reasoning', '--risk']
for values in product(routing.KIND_SCORES, routing.INTENSITY_SCORES,
                      routing.REASONING_SCORES, routing.RISK_SCORES):
    args = [arg for pair in zip(axes, values) for arg in pair]
    print(json.dumps(run([*args, '--json'])))

for kind in ['quick', 'packet', 'design', 'security']:
    print(json.dumps(run([f'--ki={kind}', '--in', 'high', '--reas=xhigh', '--ri', 'normal'])))
print(json.dumps(run(['--kind', 'quick', '--kind=docs', '--intensity=low',
                      '--reasoning=low', '--risk=normal', '--json', '--json'])))

for args in [
    [], ['--kind', 'quick', '--json'], ['--task', 'demo'], ['--scope', 'src'],
    ['--kind', 'QUICK'], ['--intensity', 'maximum'], ['--reasoning'],
    ['--risk', '-9'], ['--risk', 'caf\u00e9\u00a0'], ['--r', 'high'],
    ['--bogus', 'extra', '--bogus2'], ['--'], ['--json=1'],
    ['--kind=nope', '--kind=quick'], ['--engine', 'other'], ['--stage', 'fix'],
    ['--request-file', 'missing'], ['--kind', 'design', '--request-file', 'missing'],
    ['--kind', 'packet', '--request-file', 'missing', '--task', '../bad'],
]:
    print(json.dumps(run(args)))
"#;

fn inspect_oracle(oracle: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(oracle)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_WORKER_TIER_ORACLE"]
fn matches_pinned_public_cli_for_every_axis_combination() {
    let oracle = std::env::var_os("OAH_WORKER_TIER_ORACLE").expect("released Python checkout path");
    let oracle = Path::new(&oracle).canonicalize().unwrap();
    assert_eq!(
        inspect_oracle(&oracle, &["rev-parse", "HEAD"]).trim(),
        RELEASED
    );
    let tracked = inspect_oracle(
        &oracle,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--",
            "src/oah",
        ],
    );
    assert!(
        tracked.is_empty(),
        "oracle sources differ from {RELEASED}:\n{tracked}"
    );

    let fixture = Fixture::new();
    let oracle_out = fixture
        .command("python3.14")
        .env("PATH", std::env::var_os("PATH").unwrap())
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .output()
        .unwrap();
    assert!(
        oracle_out.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle_out.stderr)
    );
    assert!(oracle_out.stderr.is_empty(), "{oracle_out:?}");
    fixture.assert_untouched();

    let mut matrix = 0;
    let mut text = 0;
    let mut errors = 0;
    for row in std::str::from_utf8(&oracle_out.stdout).unwrap().lines() {
        let (args, status, stdout, stderr): (Vec<String>, i32, String, String) =
            serde_json::from_str(row).unwrap();
        let mut command = vec!["recommend"];
        command.extend(args.iter().map(String::as_str));
        let native = fixture.native(&command);
        assert_eq!(native.status.code(), Some(status), "{command:?}");
        let normalize = |stream: Vec<u8>| String::from_utf8(stream).unwrap().replace("\r\n", "\n");
        assert_eq!(normalize(native.stderr), stderr, "{command:?}");
        assert_eq!(normalize(native.stdout), stdout, "{command:?}");
        match (status, args.last().map(String::as_str)) {
            (0, Some("--json")) if args.len() == 9 => {
                assert!(serde_json::from_str::<Value>(&stdout).unwrap().is_object());
                matrix += 1;
            }
            (0, _) => text += 1,
            (2, _) => errors += 1,
            _ => panic!("unexpected oracle exit for {command:?}"),
        }
    }
    assert_eq!((matrix, text, errors), (1_040, 5, 19));
    fixture.assert_untouched();
    println!(
        "recommend matched {matrix}/1040 JSON, {text} representative successes, and {errors} usage errors at {RELEASED}; isolated cwd, home and state untouched"
    );
}
