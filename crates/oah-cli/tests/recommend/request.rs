use super::*;
use std::ffi::OsString;

impl Fixture {
    fn claude_fixture(&self) -> PathBuf {
        let source = self.root.path().join("claude-fixture.rs");
        let path = self.root.path().join(if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        });
        fs::write(
            &source,
            r#"fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--version") => println!("2.1.316 (Claude Code)"),
        Some("--help") => {
            println!("--model MODEL use 'opus', 'sonnet', 'haiku', or 'fable'");
            println!("--effort LEVEL (low, medium, high, xhigh, max)");
        }
        Some("auth") if std::env::args().nth(2).as_deref() == Some("status") => {
            println!("{{\"loggedIn\":true}}");
        }
        _ => std::process::exit(91),
    }
}"#,
        )
        .unwrap();
        let compiled = Command::new("rustc")
            .args([
                source.as_os_str(),
                std::ffi::OsStr::new("-o"),
                path.as_os_str(),
            ])
            .output()
            .unwrap();
        assert!(compiled.status.success(), "{compiled:?}");
        path
    }

    fn git_command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = self.command(program);
        #[cfg(unix)]
        {
            let bin = self.root.path().join("git-bin");
            if !bin.exists() {
                fs::create_dir_all(&bin).unwrap();
                let git_path = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                    .map(|dir| dir.join("git"))
                    .find(|p| p.is_file())
                    .unwrap_or_else(|| PathBuf::from("/usr/bin/git"));
                std::os::unix::fs::symlink(git_path, bin.join("git")).unwrap();
            }
            cmd.env("PATH", bin);
        }
        #[cfg(not(unix))]
        {
            cmd.env("PATH", std::env::var_os("PATH").unwrap());
        }
        cmd
    }

    fn repo() -> Self {
        let f = Self::new();
        let init = f
            .git_command("git")
            .args(["init", "--quiet"])
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        fs::create_dir(f.cwd.join(".oah")).unwrap();
        fs::write(f.cwd.join("ask.txt"), "Synthetic request fixture.").unwrap();
        f
    }

    fn request(&self, args: &[&str]) -> Output {
        self.git_command(env!("CARGO_BIN_EXE_oah"))
            .env(
                "OPEN_AGENT_HARNESS_PYTHON",
                self.root.path().join("missing-python"),
            )
            .args(args)
            .output()
            .unwrap()
    }

    fn configure(&self, input: &str) {
        fs::write(self.cwd.join(".oah/config.toml"), input).unwrap();
    }

    fn judgement(&self, kind: &str) -> PathBuf {
        self.root
            .path()
            .join("unused-state/difficulty/demo")
            .join(format!("{kind}.json"))
    }
}

fn args(kind: &str) -> Vec<&str> {
    vec![
        "recommend",
        "--kind",
        kind,
        "--task",
        "demo",
        "--request-file",
        "ask.txt",
    ]
}

#[test]
fn records_local_router_judgement_offline_with_exact_public_fields_and_preserves_preview() {
    let f = Fixture::repo();
    let claude = f.claude_fixture();
    let models_dir = f.root.path().join("unused-state/models");
    fs::create_dir_all(&models_dir).unwrap();
    let claude_models: Vec<_> = ["opus", "sonnet", "haiku", "fable"]
        .into_iter()
        .map(|name| {
            json!({
                "name": name,
                "listed": true,
                "available": true,
                "marked_dead": false,
                "efforts": ["low", "medium", "high", "xhigh", "max"]
            })
        })
        .collect();
    fs::write(
        models_dir.join("catalog.json"),
        serde_json::to_vec(&json!({
            "claude": {
                "checked_at": "2099-01-01T00:00:00Z",
                "cli_version": "2.1.316",
                "models": claude_models
            }
        }))
        .unwrap(),
    )
    .unwrap();
    f.configure(&format!(
        "[engines.claude]\ncommand = [{}]\n\n[rerank]\nenabled = true\nprovider = 'typesafe'\n",
        serde_json::to_string(claude.as_os_str().to_string_lossy().as_ref()).unwrap()
    ));
    let mut command = args("design");
    command.extend([
        "--scope",
        ".github\\workflows\\release.yml",
        "--risk",
        "normal",
        "--stage",
        "initial",
        "--json",
    ]);
    let result = f.request(&command);
    assert!(result.status.success(), "{result:?}");
    let out: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(out["tier"], "high");
    assert_eq!(out["tier_source"], "local-router");
    assert_eq!(out["rule_tier"], "high");
    assert_eq!(out["axes"]["risk"], "normal");
    assert_eq!(out["axes"]["reasoning"], "high");
    assert_eq!(
        out["jev"],
        json!({"status": "unused(disabled-local-router)", "tier": null, "confidence": null, "truncated": false})
    );
    assert_eq!(out["local_router"]["effort"], "high");
    assert_eq!(out["model"]["tier"], "high");
    assert_eq!(out["model"]["engine"], "claude");
    assert_eq!(out["model"]["effort"], "high");
    assert_eq!(out["router"]["status"], "selected");
    let record: Value = serde_json::from_slice(&fs::read(f.judgement("design")).unwrap()).unwrap();
    let mut fields: Vec<_> = record
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "at",
            "jev_confidence",
            "jev_status",
            "jev_tier",
            "kind",
            "local_router_effort",
            "local_router_raw_tier",
            "local_router_score",
            "local_router_shape",
            "local_router_tier",
            "oah_version",
            "rule_tier",
            "tier",
            "tier_source"
        ]
    );
    assert_eq!(
        (
            record["jev_status"].as_str(),
            record["tier"].as_str(),
            record["tier_source"].as_str()
        ),
        (
            Some("unused(disabled-local-router)"),
            Some("high"),
            Some("local-router")
        )
    );
    assert!(record["at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        fs::read_dir(f.judgement("design").parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    let mut state_entries: Vec<_> = fs::read_dir(f.root.path().join("unused-state"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    state_entries.sort();
    assert_eq!(state_entries, ["difficulty", "models"]);
    assert!(!f.root.path().join("unused-oah-home").exists());
}

#[test]
fn invalid_request_scope_and_threshold_refuse_without_a_judgement() {
    let f = Fixture::repo();
    let command = args("packet");
    let check = |extra: &[&str], code, begins: &str| {
        let mut command = command.clone();
        command.extend_from_slice(extra);
        let result = f.request(&command);
        assert_eq!(result.status.code(), Some(code), "{result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        let stderr = std::str::from_utf8(&result.stderr).unwrap();
        assert!(stderr.starts_with(begins), "{stderr}");
        assert!(!f.judgement("packet").exists());
    };
    check(&["--task", "../other"], 2, "OAH_RECOMMEND_USAGE:");
    check(&["--scope", "../outside"], 1, "OAH_SCOPE_INVALID:");
    check(&["--scope", "c:relative"], 1, "OAH_SCOPE_INVALID:");
    check(&["--scope", "src/file."], 1, "OAH_SCOPE_INVALID:");
    f.configure("[rerank]\ndifficulty_min_confidence = 1.1\n");
    check(&[], 1, "OAH_CONFIG_INVALID:");
    f.configure("");
    fs::write(f.cwd.join("ask.txt"), [b'a', 0xff]).unwrap();
    check(
        &[],
        1,
        "OAH_RECOMMEND_REQUEST_UNREADABLE: ask.txt is not UTF-8 (byte 1)",
    );
    fs::write(f.cwd.join("ask.txt"), vec![b'a'; 1024 * 1024 + 1]).unwrap();
    check(&[], 1, "OAH_RECOMMEND_REQUEST_TOO_LARGE:");
    assert!(!f.root.path().join("unused-state").exists());
    fs::write(f.cwd.join("ask.txt"), vec![b'a'; 1024 * 1024]).unwrap();
    let mut json_cmd = command.clone();
    json_cmd.push("--json");
    let output = f.request(&json_cmd);
    assert!(output.status.success(), "{output:?}");
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(out["jev"]["status"], "unused(disabled-local-router)");
    assert_eq!(out["tier_source"], "local-router");
    // L1R-C8: CLI entry point preserves full 1 MiB prompt length for LongContext classification!
    assert!(
        out["local_router"]["estimated_tokens"].as_u64().unwrap() >= 262_144,
        "1 MiB prompt lost token length in CLI: {out}"
    );
    assert_eq!(out["local_router"]["shape"], "long_context");
    assert_eq!(out["local_router"]["sample_truncated"], true);
    assert_eq!(out["tier"], "high");
    assert!(f.judgement("packet").is_file());
}

#[test]
fn cli_low_vs_high_complexity_identical_axes_and_no_quota_or_notices() {
    let f = Fixture::repo();
    let mut cmd = args("packet");
    cmd.push("--json");

    fs::write(f.cwd.join("ask.txt"), "Fix one typo in README.").unwrap();
    let low_out = f.request(&cmd);
    assert!(low_out.status.success(), "{low_out:?}");
    assert!(low_out.stderr.is_empty());
    let low: Value = serde_json::from_slice(&low_out.stdout).unwrap();

    fs::write(
        f.cwd.join("ask.txt"),
        "First analyze the deadlock and race condition in crates/oah-core/src/router/mod.rs, \
         prove formal lock invariants, evaluate architecture tradeoffs, debug the failing test, \
         and implement a fail-closed migration fix with cargo test.",
    )
    .unwrap();
    let high_out = f.request(&cmd);
    assert!(high_out.status.success(), "{high_out:?}");
    assert!(high_out.stderr.is_empty());
    let high: Value = serde_json::from_slice(&high_out.stdout).unwrap();

    assert_eq!(low["tier_source"], "local-router");
    assert_eq!(high["tier_source"], "local-router");
    assert_eq!(low["tier"], "medium");
    assert_eq!(high["tier"], "high");
    assert_eq!(low["jev"]["confidence"], Value::Null);
    assert_eq!(high["jev"]["confidence"], Value::Null);
    assert!(
        high["local_router"]["weighted_score"].as_f64().unwrap()
            > low["local_router"]["weighted_score"].as_f64().unwrap()
    );
    assert!(
        !f.root
            .path()
            .join("unused-state/rerank-circuit.json")
            .exists()
    );
}

#[cfg(unix)]
#[test]
fn refuses_linked_difficulty_storage() {
    let f = Fixture::repo();
    let outside = f.root.path().join("other");
    fs::create_dir(&outside).unwrap();
    fs::create_dir(f.root.path().join("unused-state")).unwrap();
    std::os::unix::fs::symlink(&outside, f.root.path().join("unused-state/difficulty")).unwrap();
    let output = f.request(&args("design"));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stderr.starts_with(b"OAH_RUN_PATH_UNSAFE:"));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

const REQUEST_ORACLE: &str = r#"
from pathlib import Path
from unittest.mock import patch
import sys
sys.path.insert(0, str(Path(sys.argv[1]) / 'src'))
from oah.cli import main
if sys.argv[2] == 'check-design-judged':
    from oah.packet_cli import _design_judged
    sys.exit(0 if _design_judged(Path(sys.argv[3]), 'demo') else 1)
with patch('oah.secrets.system_keychain', side_effect=AssertionError('device credentials')) as keys, \
     patch('oah.rerank.typesafe._post_json', side_effect=AssertionError('network')) as network:
    result = main(sys.argv[2:])
    keys.assert_not_called()
    network.assert_not_called()
    sys.exit(result)
"#;

#[test]
#[ignore = "requires the pinned released Python checkout via OAH_WORKER_TIER_ORACLE"]
fn request_outcomes_match_the_pinned_public_cli() {
    let oracle = PathBuf::from(std::env::var_os("OAH_WORKER_TIER_ORACLE").unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        inspect_oracle(&oracle, &["rev-parse", "HEAD"]).trim(),
        RELEASED
    );
    assert_eq!(
        inspect_oracle(&oracle, &["status", "--porcelain", "--", "src/oah"]).trim(),
        ""
    );
    let python =
        std::env::var_os("OAH_WORKER_TIER_PYTHON").unwrap_or_else(|| OsString::from("python3.14"));
    let cases: &[(&str, &str, &[&str])] = &[
        ("design", "", &["--json"]),
        (
            "packet",
            "",
            &[
                "--scope",
                "docs\\notes.md",
                "--scope",
                "docs/./NOTES.md",
                "--json",
            ],
        ),
        (
            "design",
            "[rerank]\nenabled = true\nprovider = 'typesafe'\n",
            &[
                "--scope",
                "db/migrations/new.sql",
                "--reasoning",
                "medium",
                "--risk",
                "normal",
                "--json",
            ],
        ),
        (
            "packet",
            "[rerank]\nenabled = true\nprovider = 'typesafe'\n",
            &["--scope", "repo"],
        ),
        (
            "packet",
            "[rerank]\nenabled = true\nprovider = 'typesafe'\n",
            &["--scope", "../outside"],
        ),
        (
            "design",
            "[rerank]\ndifficulty_min_confidence = 1.1\n",
            &["--json"],
        ),
    ];
    for (kind, config, extra) in cases {
        let native = Fixture::repo();
        let source = Fixture::repo();
        native.configure(config);
        source.configure(config);
        let mut command = args(kind);
        command.extend_from_slice(extra);
        let observed = native.request(&command);
        let expected = source
            .git_command(&python)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .args(["-c", REQUEST_ORACLE])
            .arg(&oracle)
            .args(&command)
            .output()
            .unwrap();
        assert_eq!(
            observed.status.code(),
            expected.status.code(),
            "{command:?}\n{observed:?}\n{expected:?}"
        );
        let normalize = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        assert_eq!(
            normalize(&observed.stderr),
            normalize(&expected.stderr),
            "{command:?}"
        );
        if observed.status.success() {
            if command.contains(&"--json") {
                let decode =
                    |output: &Output| serde_json::from_slice::<Value>(&output.stdout).unwrap();
                assert_eq!(decode(&observed), decode(&expected), "{command:?}");
            } else {
                assert_eq!(
                    normalize(&observed.stdout),
                    normalize(&expected.stdout),
                    "{command:?}"
                );
            }
            let record = |f: &Fixture| {
                let mut record: Value =
                    serde_json::from_slice(&fs::read(f.judgement(kind)).unwrap()).unwrap();
                let now = record.as_object_mut().unwrap().remove("at").unwrap();
                assert!(now.as_str().unwrap().ends_with('Z'));
                record
            };
            assert_eq!(record(&native), record(&source), "{command:?}");
            if *kind == "design" && config.is_empty() {
                let checked = source
                    .git_command(&python)
                    .env("PYTHONDONTWRITEBYTECODE", "1")
                    .args(["-c", REQUEST_ORACLE])
                    .arg(&oracle)
                    .arg("check-design-judged")
                    .arg(native.root.path().join("unused-state"))
                    .output()
                    .unwrap();
                assert!(checked.status.success(), "{checked:?}");
            }
        } else {
            assert!(observed.stdout.is_empty());
            assert!(!native.judgement(kind).exists());
        }
    }
}
