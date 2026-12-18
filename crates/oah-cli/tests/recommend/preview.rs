use super::{DESIGN, RELEASED, inspect_oracle};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const QUICK: &[&str] = &[
    "recommend",
    "--kind",
    "quick",
    "--intensity",
    "low",
    "--reasoning",
    "low",
    "--risk",
    "low",
];
const AXES: &[&str] = &[
    "recommend",
    "--kind",
    "implementation",
    "--intensity",
    "low",
    "--reasoning",
    "low",
    "--risk",
    "low",
];
const CLAUDE: &str = r#"#!/bin/sh
if [ "$1" = prefix ]; then shift; fi
case "$1" in
--version) printf '%s\n' '2.1.316 (Claude Code)' ;;
--help) printf "%s\n" "--model MODEL use 'opus', 'sonnet', 'haiku', or 'fable'" "--effort LEVEL (low, medium, high, xhigh, max)" ;;
auth) if [ "$2" = status ]; then printf '{"loggedIn":true}\n'; else printf 'unexpected claude auth call\n' > "$HOME/unexpected"; exit 91; fi ;;
*) printf 'unexpected claude call\n' > "$HOME/unexpected"; exit 91 ;;
esac
"#;

const CODEX: &str = r#"#!/bin/sh
case "$1" in
--version) printf '%s\n' "codex-cli ${FAKE_CODEX_VERSION:-0.163.0}" ;;
login) if [ "$2" = status ]; then printf 'Logged in\n'; else printf 'unexpected codex login call\n' > "$HOME/unexpected"; exit 91; fi ;;
*) printf 'unexpected codex call\n' > "$HOME/unexpected"; exit 91 ;;
esac
"#;

const ORACLE: &str = r#"
from pathlib import Path
import sys
sys.path.insert(0, str(Path(sys.argv[1]) / 'src'))
from oah.cli import main
raise SystemExit(main(sys.argv[2:]))
"#;

struct Project {
    temp: tempfile::TempDir,
    cwd: PathBuf,
}

impl Project {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for path in [
            "bin",
            "home",
            "home/.codex",
            "outside",
            "repo",
            "repo/.oah",
            "scratch",
        ] {
            fs::create_dir(root.join(path)).unwrap();
        }
        let alias_scratch = root.join(if cfg!(target_os = "macos") {
            "home/Library/Caches/oah/scratch"
        } else {
            "home/.cache/oah/scratch"
        });
        fs::create_dir_all(&alias_scratch).unwrap();
        fs::set_permissions(alias_scratch, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(root.join("scratch"), fs::Permissions::from_mode(0o700)).unwrap();
        symlink("/usr/bin/git", root.join("bin/git")).unwrap();
        let cwd = root.join("repo");
        let project = Self { temp, cwd };
        let initialized = project
            .command("/usr/bin/git")
            .args(["init", "-q"])
            .output()
            .unwrap();
        assert!(initialized.status.success(), "{initialized:?}");
        project.executable("bin/codex", CODEX);
        project.executable("bin/claude", CLAUDE);
        project.cache(&[
            ("gpt-6-luna", true),
            ("gpt-6.1-terra", true),
            ("gpt-6.1-sol", true),
            ("gpt-6-astra", true),
        ]);
        project
    }

    fn write(&self, relative: &str, contents: impl AsRef<[u8]>) {
        let path = self.temp.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn executable(&self, relative: &str, contents: &str) {
        self.write(relative, contents);
        fs::set_permissions(
            self.temp.path().join(relative),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }

    fn config(&self, config: &str) {
        self.write("repo/.oah/config.toml", config);
    }

    fn cache(&self, rows: &[(&str, bool)]) {
        let models: Vec<_> = rows.iter().map(|(name, listed)| json!({
            "slug": name, "visibility": if *listed { "list" } else { "hide" },
            "available": true, "marked_dead": false,
            "supported_reasoning_levels": ["low", {"effort": "medium"}, "high", "xhigh", "max"]
        })).collect();
        self.write(
            "home/.codex/models_cache.json",
            serde_json::to_vec(&json!({"models": models})).unwrap(),
        );
    }

    fn claude_catalog(&self, stamp: &str, version: &str, names: &[&str], efforts: &[&str]) {
        let models: Vec<_> = names
            .iter()
            .map(|name| {
                json!({
                    "name": name,
                    "listed": true,
                    "available": true,
                    "marked_dead": false,
                    "efforts": efforts
                })
            })
            .collect();
        self.write(
            "state/models/catalog.json",
            serde_json::to_vec(&json!({"claude": {
                "checked_at": stamp, "cli_version": version, "models": models
            }}))
            .unwrap(),
        );
    }

    fn catalog(&self, stamp: &str, version: &str, names: &[&str]) {
        let models: Vec<_> = names
            .iter()
            .map(|name| {
                json!({
                    "name": name, "listed": true, "available": true, "marked_dead": false,
                    "efforts": ["low", "medium", "high", "xhigh", "max"]
                })
            })
            .collect();
        self.write(
            "state/models/catalog.json",
            serde_json::to_vec(&json!({"codex": {
                "checked_at": stamp, "cli_version": version, "models": models
            }}))
            .unwrap(),
        );
    }

    fn command(&self, program: impl AsRef<Path>) -> Command {
        let root = self.temp.path();
        let mut command = Command::new(program.as_ref());
        command
            .env_clear()
            .current_dir(&self.cwd)
            .env("HOME", root.join("home"))
            .env("USERPROFILE", root.join("home"))
            .env("PATH", root.join("bin"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CEILING_DIRECTORIES", root)
            .env("OAH_HOME", root.join("unused-oah-home"))
            .env("OAH_STATE_DIR", root.join("state"))
            .env("OAH_SCRATCH_DIR", root.join("scratch"))
            .env("TMPDIR", root.join("scratch"))
            .env("OPEN_AGENT_HARNESS_PYTHON", root.join("missing-python"));
        command
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
        fn visit(path: &Path, result: &mut BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>) {
            let metadata = path.symlink_metadata().unwrap();
            let bytes = if metadata.is_symlink() {
                Some(
                    fs::read_link(path)
                        .unwrap()
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec(),
                )
            } else if metadata.is_file() {
                Some(fs::read(path).unwrap())
            } else {
                None
            };
            result.insert(path.to_owned(), (metadata.permissions().mode(), bytes));
            if metadata.is_dir() {
                for entry in fs::read_dir(path).unwrap() {
                    visit(&entry.unwrap().path(), result);
                }
            }
        }
        let mut result = BTreeMap::new();
        visit(self.temp.path(), &mut result);
        result
    }
}

fn run(
    project: &Project,
    axes: &[&str],
    flags: &[&str],
    oracle: Option<(&Path, &Path)>,
) -> (Output, Output) {
    let before = project.snapshot();
    let invoke = |json: bool| {
        let run = |mut command: Command| {
            command.args(axes).args(flags);
            if json {
                command.arg("--json");
            }
            command.output().unwrap()
        };
        let native = run(project.command(env!("CARGO_BIN_EXE_oah")));
        assert_eq!(
            project.snapshot(),
            before,
            "native mutated fixture: {flags:?}"
        );
        if let Some((python, released)) = oracle {
            let mut command = project.command(python);
            command.args(["-I", "-S", "-B", "-c", ORACLE]).arg(released);
            let released = run(command);
            assert_eq!(
                project.snapshot(),
                before,
                "released CLI mutated fixture: {flags:?}"
            );
            let expected = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
            assert_eq!(
                native.status.code(),
                released.status.code(),
                "{flags:?}: {native:?} vs {released:?}"
            );
            assert_eq!(
                expected(&native.stderr),
                expected(&released.stderr),
                "{flags:?}"
            );
            if json && native.status.success() {
                assert_eq!(
                    serde_json::from_slice::<Value>(&native.stdout).unwrap(),
                    serde_json::from_slice::<Value>(&released.stdout).unwrap(),
                    "{flags:?}",
                );
            } else {
                assert_eq!(
                    expected(&native.stdout),
                    expected(&released.stdout),
                    "{flags:?}"
                );
            }
        }
        native
    };
    (invoke(true), invoke(false))
}

fn cases(oracle: Option<(&Path, &Path)>) {
    let project = Project::new();
    let check = |axes: &[&str], flags: &[&str], expected: &str| {
        let (json, text) = run(&project, axes, flags, oracle);
        let stdout = String::from_utf8(json.stdout).unwrap();
        let stderr = String::from_utf8(json.stderr).unwrap();
        if expected.starts_with("OAH_") {
            assert_eq!(json.status.code(), Some(1), "{stdout} {stderr}");
            assert!(stdout.is_empty(), "{stdout}");
            assert!(stderr.starts_with(expected), "{stderr}");
            assert_eq!(text.status.code(), Some(1), "{text:?}");
        } else {
            assert!(json.status.success(), "{stdout} {stderr}");
            assert!(text.status.success(), "{text:?}");
            let row: Value = serde_json::from_str(&stdout).unwrap();
            let text_out = String::from_utf8(text.stdout).unwrap();
            assert_eq!(row["model"]["model"], expected, "{row}");
            // L1R-C3/C6/C7: single constrained router decision must agree across model, router, and text.
            assert_eq!(row["router"]["status"], "selected", "{row}");
            assert_eq!(
                row["router"]["selected"]["model_id"], row["model"]["model"],
                "router.selected.model_id must match model.model: {row}"
            );
            assert_eq!(
                row["router"]["selected"]["agent"], row["model"]["engine"],
                "router.selected.agent must match model.engine: {row}"
            );
            assert_eq!(
                row["router"]["selected"]["effort"], row["model"]["effort"],
                "router.selected.effort must match model.effort: {row}"
            );
            assert_eq!(
                row["model"]["router"]["selected"], row["router"]["selected"],
                "model.router.selected must match top-level router.selected: {row}"
            );
            let expected_line = format!(
                "engine={} stage={} tier={} model={} effort={}",
                row["model"]["engine"].as_str().unwrap(),
                row["model"]["stage"].as_str().unwrap_or("-"),
                row["model"]["tier"].as_str().unwrap(),
                row["model"]["model"].as_str().unwrap(),
                row["model"]["effort"].as_str().unwrap(),
            );
            assert!(
                text_out.contains(&expected_line),
                "text output must agree with JSON model/router selection ({expected_line}):\n{text_out}"
            );
            return row;
        }
        Value::Null
    };
    let codex = ["--engine", "codex"];
    let claude = ["--engine", "claude"];
    let review = ["--stage", "review"];
    let initial = ["--stage", "initial"];

    assert_eq!(
        check(QUICK, &codex, "gpt-6-luna")["model"]["stage"],
        Value::Null
    );
    let lifted = check(QUICK, &review, "gpt-6.1-terra");
    assert_eq!(lifted["tier"], "low");
    assert_eq!(lifted["model"]["tier"], "medium");
    assert_eq!(lifted["model"]["floor_tier"], "medium");
    assert_eq!(lifted["model"]["floor_checked"], true);
    assert_eq!(lifted["model"]["score_source"], "Epoch AI");
    assert!(
        lifted["model"]["score_credit"]
            .as_str()
            .unwrap()
            .contains("Epoch AI")
    );
    assert_eq!(check(DESIGN, &codex, "gpt-6.1-sol")["tier"], "max");
    project.claude_catalog(
        "2099-01-01T00:00:00Z",
        "2.1.316",
        &["opus", "sonnet", "haiku", "fable"],
        &["low", "medium", "high", "xhigh", "max"],
    );
    check(QUICK, &initial, "haiku");
    project.config("[engines.claude]\ncommand = [\"../bin/claude\", \"prefix\"]\n");
    check(QUICK, &claude, "haiku");
    project.config("");
    // Without persisted availability/liveness metadata, live Claude --help + --bare alias refresh
    // must fail closed rather than inventing available=true/marked_dead=false.
    fs::remove_file(project.temp.path().join("state/models/catalog.json")).unwrap();
    project.executable("bin/claude", r#"#!/bin/sh
case "$1" in
--version) printf '%s\n' '2.1.316 (Claude Code)' ;;
--help) printf "%s\n" "--model MODEL use 'opus' or 'sonnet'" "--effort LEVEL (low, medium, high, xhigh, max)" ;;
auth) if [ "$2" = status ]; then printf '{"loggedIn":true}\n'; else exit 91; fi ;;
--bare)
    case "$5" in
    haiku) printf 'Not logged in\n'; exit 1 ;;
    *) printf '[claude-code:unrecognized_model]\n' >&2; exit 1 ;;
    esac ;;
*) printf 'unexpected claude call\n' > "$HOME/unexpected"; exit 91 ;;
esac
"#);
    check(QUICK, &claude, "haiku");
    project.executable("bin/claude", CLAUDE);
    project.claude_catalog(
        "2099-01-01T00:00:00Z",
        "2.1.316",
        &["opus", "sonnet", "haiku", "fable"],
        &["low", "medium", "high", "xhigh", "max"],
    );
    let aa_path = "state/models/benchmarks-aa.json";
    project.write(
        aa_path,
        serde_json::to_vec(&json!({
            "schema": 1,
            "source": "Artificial Analysis",
            "date": "2026-12-01",
            "credit": "Artificial Analysis, https://artificialanalysis.ai/",
            "url": "https://artificialanalysis.ai/",
            "source_url": "https://artificialanalysis.ai/api/v2/data/llms/models",
            "fetched_at": "2026-12-01T00:00:00Z",
            "min_tasks": 1,
            "scores": {
                "gpt-6-luna": {"Coding Index": 0.1},
                "gpt-6.1-terra": {"Coding Index": 0.4},
                "gpt-6.1-sol": {"Coding Index": 0.7},
                "gpt-6-astra": {"Coding Index": 0.9},
            }
        }))
        .unwrap(),
    );
    let stored_score = check(QUICK, &codex, "gpt-6-luna");
    assert_eq!(stored_score["model"]["score_source"], "Artificial Analysis");
    assert_eq!(stored_score["model"]["score_date"], "2026-12-01");
    project.config("[models]\nfetch_scores = false\n");
    assert_eq!(
        check(QUICK, &codex, "gpt-6-luna")["model"]["score_source"],
        "Epoch AI"
    );
    fs::remove_file(project.temp.path().join(aa_path)).unwrap();

    project.config("[stages]\ninitial = 'codex'\ncorrection = 'claude'\nbuild = 'opencode'\n[sections]\norder = ['build', 'fix']\n");
    check(QUICK, &initial, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:");
    check(
        QUICK,
        &["--engine", "codex", "--stage", "initial"],
        "gpt-6-luna",
    );
    check(QUICK, &review, "OAH_STAGE_UNKNOWN:");
    check(
        QUICK,
        &["--engine", "codex", "--stage", "review"],
        "OAH_STAGE_UNKNOWN:",
    );
    project.config("[stages]\nreview = 'disabled'\n");
    check(QUICK, &review, "OAH_CONFIG_INVALID:");
    project.config("[engines.codex]\ncommand = ['missing-codex']\n");
    check(QUICK, &codex, "OAH_ENGINE_MISSING:");
    project.config("[engines.claude]\ncommand = ['missing-claude']\n");
    check(QUICK, &claude, "OAH_ENGINE_MISSING:");

    project.config("[engines.codex.tiers.medium]\nmodel = 'gpt-6-luna'\n");
    check(AXES, &review, "OAH_MODEL_BELOW_FLOOR:");
    project.config("[engines.codex]\nallowed_models = ['gpt-6-luna']\n");
    check(AXES, &review, "OAH_MODEL_BELOW_FLOOR:");
    project.config("[engines.claude.tiers.medium]\nmodel = 'claude-opus-4-8'\n");
    check(
        AXES,
        &["--engine", "claude", "--stage", "review"],
        "OAH_MODEL_BELOW_FLOOR:",
    );
    project.config("[engines.claude.tiers.medium]\nmodel = 'claude-opus-5-5'\n");
    let full_claude = check(
        AXES,
        &["--engine", "claude", "--stage", "review"],
        "claude-opus-5-5",
    );
    assert_eq!(full_claude["model"]["family"], "opus");
    project.config("[engines.codex.tier_pools]\nmedium = ['gpt-6.1-sol', 'gpt-6.1-terra']\n");
    assert_eq!(
        check(AXES, &review, "gpt-6.1-sol")["model"]["source"],
        "pool"
    );
    project.config("[engines.codex]\nquality_order = ['gpt-6.1-sol', 'gpt-6.1-terra']\n");
    assert_eq!(
        check(AXES, &review, "gpt-6.1-terra")["model"]["source"],
        "quality_order"
    );
    project.config("[engines.codex.effort_caps]\n'unknown-model' = 'low'\n");
    check(AXES, &codex, "OAH_CONFIG_INVALID:");
    project.config("[engines.codex.tiers.max]\nmodel = 'gpt-6-astra'\n[engines.codex.effort_caps]\n'gpt-6-astra' = 'high'\n");
    assert_eq!(
        check(DESIGN, &codex, "gpt-6-astra")["model"]["effort"],
        "high"
    );

    project.catalog("2099-01-01T00:00:00Z", "0.162.0", &["gpt-6.1-terra"]);
    project.cache(&[
        ("gpt-6-luna", true),
        ("gpt-6.1-sol", true),
        ("gpt-6.1-terra", false),
    ]);
    project.config("");
    check(AXES, &review, "gpt-6.1-sol");
    project.config("[engines.codex.tiers.medium]\nmodel = 'gpt-6.1-terra'\n");
    check(AXES, &review, "gpt-6.1-terra");
    project.config("[engines.codex.tiers.medium]\nmodel = 'unlisted-pin'\n");
    check(AXES, &review, "OAH_MODEL_NOT_LISTED:");
    project.catalog("2000-01-01T00:00:00Z", "0.163.0", &["gpt-6.1-terra"]);
    project.config("");
    check(AXES, &review, "gpt-6.1-sol");
    project.catalog("2099-01-01T00:00:00Z", "0.163.0", &["gpt-6.1-terra"]);
    check(AXES, &review, "gpt-6.1-terra");
    project.catalog("2000-01-01T00:00:00Z", "0.163.0", &["gpt-6.1-terra"]);
    project.write("home/.codex/models_cache.json", "not JSON");
    check(AXES, &review, "gpt-6.1-terra");
    // Unlisted pin without catalog capability/effort evidence must fail closed even on stale catalog.
    project.config("[engines.codex.tiers.medium]\nmodel = 'unlisted-pin'\n");
    check(AXES, &review, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:");
    project.write("state/models/benchmarks-epoch.json", "not JSON");
    check(AXES, &review, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:");
    project.config("");
    check(AXES, &review, "gpt-6.1-terra");
    project.write("state/models/catalog.json", "{broken");
    check(AXES, &review, "OAH_STATE_CORRUPT:");
    let catalog = project.temp.path().join("state/models/catalog.json");
    fs::remove_file(&catalog).unwrap();
    fs::create_dir(&catalog).unwrap();
    check(AXES, &review, "OAH_STATE_IO:");

    let outside = Project {
        cwd: project.temp.path().join("outside"),
        ..project
    };
    let (json, _) = run(&outside, QUICK, &codex, oracle);
    assert_eq!(json.status.code(), Some(1));
    assert!(json.stderr.starts_with(b"OAH_NOT_A_REPO:"), "{json:?}");
    println!("matched preview fixtures in JSON and text without state, project or home mutations");
}

#[test]
fn model_previews_are_native_and_read_only() {
    cases(None);
}

#[test]
fn high_difficulty_previews_cap_effort_at_high() {
    let project = Project::new();
    project.cache(&[
        ("gpt-6-luna", true),
        ("gpt-6.1-sol", true),
        ("gpt-6.1-terra", true),
        ("gpt-6-astra", true),
    ]);
    project.claude_catalog(
        "2099-01-01T00:00:00Z",
        "2.1.316",
        &["opus", "sonnet", "haiku", "fable"],
        &["low", "medium", "high", "xhigh", "max"],
    );
    project.config("");

    let scenarios: &[(&[&str], &[&str])] = &[
        (
            &[
                "recommend",
                "--kind",
                "implementation",
                "--intensity",
                "max",
                "--reasoning",
                "max",
                "--risk",
                "critical",
            ],
            &["--engine", "codex", "--stage", "initial"],
        ),
        (
            &[
                "recommend",
                "--kind",
                "review",
                "--intensity",
                "max",
                "--reasoning",
                "max",
                "--risk",
                "critical",
            ],
            &["--engine", "codex", "--stage", "review"],
        ),
        (
            &[
                "recommend",
                "--kind",
                "implementation",
                "--intensity",
                "max",
                "--reasoning",
                "max",
                "--risk",
                "critical",
            ],
            &["--engine", "claude", "--stage", "initial"],
        ),
        (
            &[
                "recommend",
                "--kind",
                "review",
                "--intensity",
                "high",
                "--reasoning",
                "xhigh",
                "--risk",
                "high",
            ],
            &["--engine", "codex", "--stage", "review"],
        ),
        (
            &[
                "recommend",
                "--kind",
                "implementation",
                "--intensity",
                "high",
                "--reasoning",
                "high",
                "--risk",
                "high",
            ],
            &["--engine", "claude", "--stage", "initial"],
        ),
    ];

    for (axes, extra) in scenarios {
        let (json, _) = run(&project, axes, extra, None);
        assert_eq!(
            json.status.code(),
            Some(0),
            "expected success for {axes:?} {extra:?}: {}",
            String::from_utf8_lossy(&json.stderr)
        );
        let payload: Value = serde_json::from_slice(&json.stdout).unwrap();
        let effort = payload["model"]["effort"].as_str().unwrap();
        assert_eq!(
            effort, "high",
            "auto effort must be capped at high for {axes:?} {extra:?}, got {effort}"
        );
        if extra.contains(&"review") {
            assert_eq!(
                payload["model"]["floor_checked"],
                json!(true),
                "review preview at capped high effort must remain floor_checked"
            );
        }
    }
}

#[test]
fn legacy_claude_max_effort_clamps_on_high_only_model() {
    let project = Project::new();
    let claude_high_only = CLAUDE.replace("(low, medium, high, xhigh, max)", "(low, medium, high)");
    project.executable("bin/claude", &claude_high_only);
    project.claude_catalog(
        "2099-01-01T00:00:00Z",
        "2.1.316",
        &["opus", "sonnet", "haiku", "fable"],
        &["low", "medium", "high"],
    );
    project.config("[engines.claude.tiers.max]\neffort = \"max\"\n");

    let axes = &[
        "recommend",
        "--kind",
        "implementation",
        "--intensity",
        "max",
        "--reasoning",
        "max",
        "--risk",
        "critical",
    ];
    let (json, _) = run(
        &project,
        axes,
        &["--engine", "claude", "--stage", "initial"],
        None,
    );
    assert_eq!(
        json.status.code(),
        Some(0),
        "legacy claude max=max config must clamp on high-only model: {}",
        String::from_utf8_lossy(&json.stderr)
    );
    let payload: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(payload["model"]["effort"], json!("high"));
}

#[test]
fn all_eight_engines_accepted_and_signed_out_or_unknown_accounts_fail_closed() {
    let project = Project::new();
    // 1. All 8 engines (+ agy alias) are accepted by CLI parser (never exit code 2),
    //    and unverified / missing / unknown agents fail closed with OAH_ROUTER_NO_ELIGIBLE_CANDIDATE.
    for engine in [
        "gemini",
        "grok",
        "cursor",
        "copilot",
        "opencode",
        "antigravity",
        "agy",
    ] {
        let (json_out, _) = run(&project, QUICK, &["--engine", engine], None);
        assert_eq!(
            json_out.status.code(),
            Some(1),
            "engine={engine} should fail closed with rc 1, got {json_out:?}"
        );
        let stderr = String::from_utf8_lossy(&json_out.stderr);
        assert!(
            stderr.starts_with("OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:"),
            "engine={engine} expected OAH_ROUTER_NO_ELIGIBLE_CANDIDATE, got: {stderr}"
        );
    }

    // 2. Signed-out Codex fails closed (empty verified signed-in pool for codex).
    project.executable(
        "bin/codex",
        r#"#!/bin/sh
case "$1" in
--version) printf '%s\n' "codex-cli 0.178.0" ;;
login) printf 'Not logged in\n'; exit 1 ;;
*) exit 91 ;;
esac
"#,
    );
    let (signed_out, _) = run(&project, QUICK, &["--engine", "codex"], None);
    assert_eq!(signed_out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&signed_out.stderr)
            .starts_with("OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:")
    );

    // 3. Verified signed-in Antigravity (via --engine antigravity and alias --engine agy)
    //    routes through all 3 stages against catalog.json!
    project.executable(
        "bin/agy",
        r#"#!/bin/sh
if [ "$1" = login ] && [ "$2" = --help ]; then
    printf '  --status  show status\n'
    exit 0
fi
if [ "$1" = login ] && [ "$2" = --status ]; then
    printf 'Signed in\n'
    exit 0
fi
exit 91
"#,
    );
    project.write(
        "state/models/catalog.json",
        serde_json::to_vec(&json!({
            "antigravity": {
                "models": [
                    {
                        "name": "gemini-4-neon-high",
                        "listed": true,
                        "available": true,
                        "marked_dead": false,
                        "efforts": ["low", "medium", "high"],
                        "supports_tools": true,
                        "context_window": 1000000,
                        "max_output_tokens": 65536
                    }
                ]
            }
        }))
        .unwrap(),
    );
    for engine in ["antigravity", "agy"] {
        let (ok_out, _) = run(&project, QUICK, &["--engine", engine], None);
        assert!(
            ok_out.status.success(),
            "engine={engine} failed: {}",
            String::from_utf8_lossy(&ok_out.stderr)
        );
        let payload: Value = serde_json::from_slice(&ok_out.stdout).unwrap();
        assert_eq!(payload["model"]["engine"], "antigravity");
        assert_eq!(payload["model"]["model"], "gemini-4-neon-high");
        assert_eq!(payload["model"]["source"], "local-router");
        assert_eq!(payload["router"]["status"], "selected");
        assert_eq!(payload["router"]["selected"]["agent"], "antigravity");
        assert_eq!(
            payload["router"]["selected"]["model_id"],
            "gemini-4-neon-high"
        );
    }
}

#[test]
fn review_floor_refuses_all_below_floor_pool_and_marks_unscored_pool_unchecked() {
    let project = Project::new();
    // 1. All-below-floor pool (sole gpt-6-luna, NO allowed_models restriction): MUST refuse with OAH_MODEL_BELOW_FLOOR!
    project.cache(&[("gpt-6-luna", true)]);
    project.config("");
    let (below_json, below_text) = run(&project, AXES, &["--stage", "review"], None);
    assert_eq!(
        below_json.status.code(),
        Some(1),
        "all-below-floor pool must refuse review: stdout={} stderr={}",
        String::from_utf8_lossy(&below_json.stdout),
        String::from_utf8_lossy(&below_json.stderr)
    );
    assert!(
        String::from_utf8_lossy(&below_json.stderr).starts_with("OAH_MODEL_BELOW_FLOOR:"),
        "expected OAH_MODEL_BELOW_FLOOR, got: {}",
        String::from_utf8_lossy(&below_json.stderr)
    );
    assert_eq!(below_text.status.code(), Some(1));

    // Same sole model with explicit allowed_models produces the identical refusal.
    project.config("[engines.codex]\nallowed_models = ['gpt-6-luna']\n");
    let (explicit_json, _) = run(&project, AXES, &["--stage", "review"], None);
    assert_eq!(explicit_json.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&explicit_json.stderr).starts_with("OAH_MODEL_BELOW_FLOOR:"),
        "got: {}",
        String::from_utf8_lossy(&explicit_json.stderr)
    );

    // 2. Pool without comparable scores: succeeds ONLY with floor_checked=false and OAH_MODEL_FLOOR_UNCHECKED warning!
    project.cache(&[("custom-unscored-model", true)]);
    project.config("");
    let (unscored_json, unscored_text) = run(&project, AXES, &["--stage", "review"], None);
    assert!(
        unscored_json.status.success(),
        "unscored pool failed: {}",
        String::from_utf8_lossy(&unscored_json.stderr)
    );
    assert!(unscored_text.status.success());
    let payload: Value = serde_json::from_slice(&unscored_json.stdout).unwrap();
    assert_eq!(payload["model"]["model"], "custom-unscored-model");
    assert_eq!(payload["model"]["floor_checked"], false);
    assert_eq!(payload["model"]["score_source"], Value::Null);
    assert!(
        String::from_utf8_lossy(&unscored_json.stderr).contains("OAH_MODEL_FLOOR_UNCHECKED:"),
        "expected OAH_MODEL_FLOOR_UNCHECKED warning, got: {}",
        String::from_utf8_lossy(&unscored_json.stderr)
    );
}

#[test]
fn packet_request_with_stage_uses_single_constrained_decision_and_validates_config() {
    let project = Project::new();
    project.write(
        "repo/ask.txt",
        "Review the lock ordering and router invariants.",
    );
    project.catalog("2000-01-01T00:00:00Z", "0.163.0", &["gpt-6.1-terra"]);
    project.write("home/.codex/models_cache.json", "not JSON");

    // 1. Stale unlisted pin with packet request + --stage review must refuse (never split model vs router.selected!).
    project.config("[engines.codex.tiers.medium]\nmodel = 'unlisted-pin'\n[engines.codex.tiers.high]\nmodel = 'unlisted-pin'\n");
    let invoke = |json_flag: bool| {
        let mut cmd = project.command(env!("CARGO_BIN_EXE_oah"));
        cmd.args([
            "recommend",
            "--kind",
            "packet",
            "--task",
            "t1",
            "--request-file",
            "ask.txt",
            "--stage",
            "review",
        ]);
        if json_flag {
            cmd.arg("--json");
        }
        cmd.output().unwrap()
    };
    let refused = invoke(true);
    assert_eq!(
        refused.status.code(),
        Some(1),
        "unlisted pin with packet request must fail closed: stdout={} stderr={}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).starts_with("OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:"),
        "got: {}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // 2. Malformed effort_caps = 0 and tier effort = 'bogus' refuse cleanly in both packet and engine preview!
    for bad_cfg in [
        "[engines.codex.effort_caps]\n'gpt-6.1-terra' = 0\n",
        "[engines.codex.tiers.medium]\neffort = 'bogus'\n",
    ] {
        project.config(bad_cfg);
        let bad_packet = invoke(true);
        assert_eq!(bad_packet.status.code(), Some(1), "cfg={bad_cfg}");
        assert!(
            String::from_utf8_lossy(&bad_packet.stderr).contains("OAH_CONFIG_INVALID:"),
            "cfg={bad_cfg} stderr={}",
            String::from_utf8_lossy(&bad_packet.stderr)
        );
    }

    // 3. Valid catalog model produces ONE constrained decision with exact agreement in JSON and text!
    project.config("");
    let ok_json = invoke(true);
    let ok_text = invoke(false);
    assert!(
        ok_json.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_json.stderr)
    );
    assert!(ok_text.status.success());
    let payload: Value = serde_json::from_slice(&ok_json.stdout).unwrap();
    assert_eq!(payload["model"]["engine"], "codex");
    assert_eq!(payload["model"]["model"], "gpt-6.1-terra");
    assert_eq!(payload["router"]["status"], "selected");
    assert_eq!(payload["router"]["selected"]["agent"], "codex");
    assert_eq!(payload["router"]["selected"]["model_id"], "gpt-6.1-terra");
    assert_eq!(
        payload["router"]["selected"]["effort"],
        payload["model"]["effort"]
    );
    let text_out = String::from_utf8_lossy(&ok_text.stdout);
    assert!(text_out.contains("OAH_RECOMMEND_MODEL engine=codex stage=review"));
    assert!(text_out.contains("model=gpt-6.1-terra"));
}

#[test]
fn partial_aa_cache_credits_epoch_for_antigravity_fallback_model() {
    let project = Project::new();
    project.executable(
        "bin/agy",
        r#"#!/bin/sh
if [ "$1" = login ] && [ "$2" = --help ]; then
    printf '  --status  show status\n'
    exit 0
fi
if [ "$1" = login ] && [ "$2" = --status ]; then
    printf 'Signed in\n'
    exit 0
fi
exit 91
"#,
    );
    // AA cache contains ONLY gpt-6.1-sol; Antigravity catalog lists ONLY gpt-6.1-terra.
    project.write(
        "state/models/benchmarks-aa.json",
        serde_json::to_vec(&json!({
            "schema": 1,
            "source": "Artificial Analysis",
            "date": "2026-12-18",
            "credit": "Artificial Analysis, https://artificialanalysis.ai/",
            "url": "https://artificialanalysis.ai/",
            "source_url": "https://artificialanalysis.ai/api/v2/data/llms/models",
            "fetched_at": "2026-12-18T00:00:00Z",
            "min_tasks": 1,
            "scores": {
                "gpt-6.1-sol": {"Coding Index": 0.90}
            }
        }))
        .unwrap(),
    );
    project.write(
        "state/models/catalog.json",
        serde_json::to_vec(&json!({
            "antigravity": {
                "models": [
                    {
                        "name": "gpt-6.1-terra",
                        "listed": true,
                        "available": true,
                        "marked_dead": false,
                        "efforts": ["low", "medium", "high"]
                    }
                ]
            }
        }))
        .unwrap(),
    );

    let (ok_json, _) = run(&project, QUICK, &["--engine", "antigravity"], None);
    assert!(
        ok_json.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_json.stderr)
    );
    let payload: Value = serde_json::from_slice(&ok_json.stdout).unwrap();
    assert_eq!(payload["model"]["model"], "gpt-6.1-terra");
    assert_eq!(payload["model"]["score_source"], "Epoch AI");
    assert!(
        payload["model"]["score_credit"]
            .as_str()
            .unwrap()
            .contains("Epoch AI"),
        "fallback model must credit Epoch AI, not Artificial Analysis: {payload}"
    );

    // L1R-C5: Codex catalog with `gpt-6-sol` and `gpt-6.1-sol` under partial AA cache covering
    // only `gpt-6.1-sol` must credit Epoch AI identically across `allowed_models`, explicit
    // `tiers.low.model` pin, and `tier_pools.low` (while pinning `gpt-6.1-sol` credits AA).
    project.catalog(
        "2099-01-01T00:00:00Z",
        "0.163.0",
        &["gpt-6-sol", "gpt-6.1-sol"],
    );
    for (label, cfg) in [
        (
            "allowed_models",
            "[engines.codex]\nallowed_models = ['gpt-6-sol']\n",
        ),
        (
            "tier_pin",
            "[engines.codex.tiers.low]\nmodel = 'gpt-6-sol'\n",
        ),
        (
            "tier_pool",
            "[engines.codex.tier_pools]\nlow = ['gpt-6-sol']\n",
        ),
    ] {
        project.config(cfg);
        let (out, _) = run(&project, QUICK, &["--engine", "codex"], None);
        assert!(
            out.status.success(),
            "{label} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let body: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(body["model"]["model"], "gpt-6-sol", "{label}: {body}");
        assert_eq!(
            body["model"]["score_source"], "Epoch AI",
            "{label} must credit Epoch AI for fallback model: {body}"
        );
        assert!(
            body["model"]["score_credit"]
                .as_str()
                .unwrap()
                .contains("Epoch AI"),
            "{label}: {body}"
        );
    }

    project.config("[engines.codex.tiers.low]\nmodel = 'gpt-6.1-sol'\n");
    let (aa_pin, _) = run(&project, QUICK, &["--engine", "codex"], None);
    assert!(
        aa_pin.status.success(),
        "{}",
        String::from_utf8_lossy(&aa_pin.stderr)
    );
    let aa_body: Value = serde_json::from_slice(&aa_pin.stdout).unwrap();
    assert_eq!(aa_body["model"]["model"], "gpt-6.1-sol");
    assert_eq!(aa_body["model"]["score_source"], "Artificial Analysis");
}

#[test]
fn live_refresh_missing_or_malformed_liveness_fails_closed() {
    let project = Project::new();
    project.config("");

    // 1. Realistic Codex models_cache.json (no available/marked_dead keys) attributes liveness to live listing,
    //    and `oah models --refresh` followed by `oah recommend` succeeds with exit 0.
    project.write(
        "home/.codex/models_cache.json",
        serde_json::to_vec(&json!({
            "models": [{
                "slug": "gpt-6.1-terra",
                "visibility": "list",
                "supported_reasoning_levels": ["low", "medium", "high"]
            }]
        }))
        .unwrap(),
    );
    let (missing_out, _) = run(&project, AXES, &["--stage", "review"], None);
    assert_eq!(
        missing_out.status.code(),
        Some(0),
        "realistic Codex models_cache.json must succeed: stdout={} stderr={}",
        String::from_utf8_lossy(&missing_out.stdout),
        String::from_utf8_lossy(&missing_out.stderr)
    );
    let missing_json: Value = serde_json::from_slice(&missing_out.stdout).unwrap();
    assert_eq!(missing_json["model"]["model"], "gpt-6.1-terra");

    let refresh_out = project
        .command(env!("CARGO_BIN_EXE_oah"))
        .args(["models", "--refresh"])
        .output()
        .unwrap();
    assert_eq!(
        refresh_out.status.code(),
        Some(0),
        "oah models --refresh must succeed: stdout={} stderr={}",
        String::from_utf8_lossy(&refresh_out.stdout),
        String::from_utf8_lossy(&refresh_out.stderr)
    );
    let (after_refresh_out, _) = run(&project, AXES, &["--stage", "review"], None);
    assert_eq!(
        after_refresh_out.status.code(),
        Some(0),
        "oah recommend after models --refresh must succeed: stdout={} stderr={}",
        String::from_utf8_lossy(&after_refresh_out.stdout),
        String::from_utf8_lossy(&after_refresh_out.stderr)
    );
    let after_refresh_json: Value = serde_json::from_slice(&after_refresh_out.stdout).unwrap();
    assert_eq!(after_refresh_json["model"]["model"], "gpt-6.1-terra");

    // 2. Malformed non-boolean available/marked_dead in Codex models_cache.json fails closed.
    let _ = std::fs::remove_file(project.temp.path().join("state/models/catalog.json"));
    project.write(
        "home/.codex/models_cache.json",
        r#"{"models":[{"slug":"gpt-6.1-terra","visibility":"list","supported_reasoning_levels":["low","medium","high"],"available":"unknown","marked_dead":"true"}]}"#,
    );
    let (malformed_out, _) = run(&project, AXES, &["--stage", "review"], None);
    assert_eq!(
        malformed_out.status.code(),
        Some(1),
        "malformed liveness must fail closed: stdout={} stderr={}",
        String::from_utf8_lossy(&malformed_out.stdout),
        String::from_utf8_lossy(&malformed_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&malformed_out.stderr)
            .starts_with("OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:")
    );

    // 3. Claude live --help refresh attributes liveness to live listing and succeeds.
    let (claude_out, _) = run(&project, QUICK, &["--engine", "claude"], None);
    assert_eq!(claude_out.status.code(), Some(0));
    let claude_json: Value = serde_json::from_slice(&claude_out.stdout).unwrap();
    assert_eq!(claude_json["model"]["model"], "haiku");

    // 4. Positive control: explicit boolean evidence in models_cache.json succeeds.
    project.cache(&[("gpt-6.1-terra", true)]);
    let (ok_out, _) = run(&project, AXES, &["--stage", "review"], None);
    assert!(
        ok_out.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let payload: Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(payload["model"]["model"], "gpt-6.1-terra");
}

#[test]
fn cli_enforces_opencode_provider_isolation_negative_exit0_status_and_strict_efforts_schema() {
    let project = Project::new();
    // 1. Codex returning exit 0 with negative, conflicting, empty, or unknown status must fail closed!
    for status in [
        "Not logged in",
        "Authenticated: false",
        "Not currently logged in",
        r#"{"loggedIn":true,"authenticated":false}"#,
        r#"{"loggedIn":false}"#,
        "Status unknown",
        "{}",
    ] {
        project.executable(
            "bin/codex",
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n--version) printf '%s\\n' \"codex-cli 0.178.0\" ;;\nlogin) printf '%s\\n' '{status}'; exit 0 ;;\n*) exit 91 ;;\nesac\n"
            ),
        );
        let (codex_out, _) = run(&project, QUICK, &["--engine", "codex"], None);
        assert_eq!(
            codex_out.status.code(),
            Some(1),
            "codex status={status:?} must fail closed: stdout={} stderr={}",
            String::from_utf8_lossy(&codex_out.stdout),
            String::from_utf8_lossy(&codex_out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&codex_out.stderr)
                .starts_with("OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:"),
            "codex status={status:?} stderr={}",
            String::from_utf8_lossy(&codex_out.stderr)
        );
    }

    // Codex affirmative status on stderr alone (when stdout is empty) succeeds.
    project.executable(
        "bin/codex",
        "#!/bin/sh\ncase \"$1\" in\n--version) printf '%s\\n' \"codex-cli 0.178.0\" ;;\nlogin) printf 'Logged in using ChatGPT\\n' >&2; exit 0 ;;\n*) exit 91 ;;\nesac\n",
    );
    let (codex_stderr_ok, _) = run(&project, QUICK, &["--engine", "codex"], None);
    assert!(
        codex_stderr_ok.status.success(),
        "codex stderr affirmative status must succeed: {}",
        String::from_utf8_lossy(&codex_stderr_ok.stderr)
    );

    // 1b. Antigravity exit-0 negative JSON, conflicting flags, empty object, or unknown status must fail closed!
    project.write(
        "state/models/catalog.json",
        serde_json::to_vec(&json!({
            "antigravity": {
                "models": [{
                    "name": "gpt-6.1-terra",
                    "listed": true,
                    "available": true,
                    "marked_dead": false,
                    "efforts": ["low", "medium", "high"]
                }]
            }
        }))
        .unwrap(),
    );
    for status in [
        "Not logged in",
        "Authenticated: false",
        "Not currently logged in",
        r#"{"loggedIn":true,"authenticated":false}"#,
        r#"{"loggedIn":false}"#,
        "Status unknown",
        "{}",
    ] {
        project.executable(
            "bin/agy",
            &format!(
                "#!/bin/sh\ncase \"$2\" in\n--help) printf '  --status  show status\\n' ;;\n--status) printf '%s\\n' '{status}'; exit 0 ;;\n*) exit 91 ;;\nesac\n"
            ),
        );
        let (agy_out, _) = run(&project, QUICK, &["--engine", "agy"], None);
        assert_eq!(
            agy_out.status.code(),
            Some(1),
            "agy status={status:?} must fail closed: stdout={} stderr={}",
            String::from_utf8_lossy(&agy_out.stdout),
            String::from_utf8_lossy(&agy_out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&agy_out.stderr)
                .starts_with("OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:"),
            "agy status={status:?} stderr={}",
            String::from_utf8_lossy(&agy_out.stderr)
        );
    }
    project.executable(
        "bin/agy",
        "#!/bin/sh\ncase \"$2\" in\n--help) printf '  --status  show status\\n' ;;\n--status) printf 'Logged in\\n'; exit 0 ;;\n*) exit 91 ;;\nesac\n",
    );
    let (agy_ok, _) = run(&project, QUICK, &["--engine", "agy"], None);
    assert!(
        agy_ok.status.success(),
        "agy affirmative Logged in must succeed: {}",
        String::from_utf8_lossy(&agy_ok.stderr)
    );

    // 2. OpenCode connected ONLY to provider-a must refuse provider-b/model and accept provider-a/model!
    project.executable(
        "bin/opencode",
        r#"#!/bin/sh
case "$1" in
--version) printf '%s\n' "opencode 2.6.1" ;;
auth) printf '%s\n' '[{"id":"provider-a","connections":[{"type":"credential"}]}]' ;;
*) exit 91 ;;
esac
"#,
    );
    project.write(
        "state/models/catalog.json",
        serde_json::to_vec(&json!({
            "opencode": {
                "models": [
                    {
                        "name": "provider-b/model",
                        "listed": true,
                        "available": true,
                        "marked_dead": false,
                        "efforts": ["low", "medium", "high"]
                    }
                ]
            }
        }))
        .unwrap(),
    );
    let (oc_refused, _) = run(&project, QUICK, &["--engine", "opencode"], None);
    assert_eq!(oc_refused.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&oc_refused.stderr)
            .starts_with("OAH_ROUTER_NO_ELIGIBLE_CANDIDATE:")
    );

    project.write(
        "state/models/catalog.json",
        serde_json::to_vec(&json!({
            "opencode": {
                "models": [
                    {
                        "name": "provider-b/model",
                        "listed": true,
                        "available": true,
                        "marked_dead": false,
                        "efforts": ["low", "medium", "high"]
                    },
                    {
                        "name": "provider-a/model",
                        "listed": true,
                        "available": true,
                        "marked_dead": false,
                        "efforts": ["low", "medium", "high"]
                    }
                ]
            }
        }))
        .unwrap(),
    );
    let (oc_ok, _) = run(&project, QUICK, &["--engine", "opencode"], None);
    assert!(
        oc_ok.status.success(),
        "{}",
        String::from_utf8_lossy(&oc_ok.stderr)
    );
    let payload: Value = serde_json::from_slice(&oc_ok.stdout).unwrap();
    assert_eq!(payload["model"]["model"], "provider-a/model");
    assert_eq!(
        payload["router"]["selected"]["model_id"],
        "provider-a/model"
    );

    // 3. Malformed efforts schema `{"medium": false}` in catalog.json must fail closed with OAH_STATE_CORRUPT!
    project.write(
        "state/models/catalog.json",
        serde_json::to_vec(&json!({
            "opencode": {
                "models": [
                    {
                        "name": "provider-a/model",
                        "listed": true,
                        "available": true,
                        "marked_dead": false,
                        "efforts": {"medium": false}
                    }
                ]
            }
        }))
        .unwrap(),
    );
    let (bad_efforts, _) = run(&project, QUICK, &["--engine", "opencode"], None);
    assert_eq!(bad_efforts.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_efforts.stderr).starts_with("OAH_STATE_CORRUPT:"),
        "malformed efforts object must fail with OAH_STATE_CORRUPT: {}",
        String::from_utf8_lossy(&bad_efforts.stderr)
    );
}

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_WORKER_TIER_ORACLE"]
fn previews_match_the_released_cli() {
    let released = PathBuf::from(std::env::var_os("OAH_WORKER_TIER_ORACLE").unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        inspect_oracle(&released, &["rev-parse", "HEAD"]).trim(),
        RELEASED
    );
    assert!(
        inspect_oracle(
            &released,
            &[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--",
                "src/oah"
            ]
        )
        .is_empty()
    );
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("python3.14"))
        .find(|path| path.is_file())
        .expect("installed CPython 3.14");
    cases(Some((&python, &released)));
}
