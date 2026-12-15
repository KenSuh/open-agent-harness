use oah_core::paths::Env;
use oah_core::toolupdate::probes::{Cli, Tool, listed_commands, lists_flag, user_plugins};
use oah_core::toolupdate::steps::Context;
use oah_core::toolupdate::{Component, decode_run};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const CHECKED_AT: &str = "2026-12-01T12:00:00+00:00";
const DEADLINE_MS: u64 = 1_500;
const CASES: &[(&str, &str, &str, &str, &str)] = &[
    ("current", "current", "current", "current", "current"),
    ("npm-current", "current", "current", "current", "current"),
    ("changed", "updated", "current", "updated", "updated"),
    (
        "missing-claude",
        "unsupported",
        "current",
        "unsupported",
        "unsupported",
    ),
    (
        "missing-codex",
        "current",
        "unsupported",
        "current",
        "current",
    ),
    (
        "bad-path",
        "unverified",
        "unverified",
        "unverified",
        "unverified",
    ),
    (
        "broken-codex",
        "current",
        "unverified",
        "current",
        "current",
    ),
    (
        "unsupported",
        "unsupported",
        "current",
        "current",
        "current",
    ),
    (
        "help-exit",
        "unverified",
        "current",
        "unverified",
        "unverified",
    ),
    ("help-timeout", "failed", "current", "failed", "failed"),
    (
        "unclean-help",
        "unverified",
        "current",
        "unverified",
        "unverified",
    ),
    (
        "missing-flag",
        "current",
        "current",
        "current",
        "unsupported",
    ),
    ("version-timeout", "failed", "current", "current", "current"),
    ("after-timeout", "failed", "current", "current", "current"),
    ("update-timeout", "failed", "current", "current", "current"),
    (
        "unclean-update",
        "unverified",
        "current",
        "current",
        "current",
    ),
    (
        "unknown-version",
        "unverified",
        "current",
        "current",
        "current",
    ),
    (
        "no-current-proof",
        "unverified",
        "current",
        "current",
        "current",
    ),
    (
        "market-missing",
        "current",
        "current",
        "unverified",
        "current",
    ),
    (
        "market-no-proof",
        "current",
        "current",
        "unverified",
        "current",
    ),
    ("market-exit", "current", "current", "unverified", "current"),
    (
        "empty-inventory",
        "current",
        "current",
        "current",
        "unsupported",
    ),
    (
        "bad-inventory",
        "current",
        "current",
        "current",
        "unverified",
    ),
    (
        "inventory-exit",
        "current",
        "current",
        "current",
        "unverified",
    ),
    (
        "inventory-timeout",
        "current",
        "current",
        "current",
        "failed",
    ),
    ("membership", "current", "current", "current", "unverified"),
    (
        "confirmation",
        "current",
        "current",
        "current",
        "needs-confirmation",
    ),
    ("plugin-timeout", "current", "current", "current", "failed"),
    (
        "plugin-unclean",
        "current",
        "current",
        "current",
        "unverified",
    ),
    (
        "plugin-refresh-failed",
        "current",
        "current",
        "current",
        "unverified",
    ),
];

const FIXTURE: &str = r###"
use std::{env, fs, io::Write, path::PathBuf, process, thread, time::Duration};

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let exe = PathBuf::from(env::args_os().next().unwrap());
    let tool = exe.file_stem().unwrap().to_str().unwrap();
    let case = env::var("FIXTURE_CASE").unwrap();
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    assert_eq!(env::current_dir().unwrap().canonicalize().unwrap(), root.join("work").canonicalize().unwrap());
    assert_eq!(PathBuf::from(env::var_os("HOME").unwrap()), root.join("home"));
    assert!(env::var_os("OAH_TOOLUPDATE_ORACLE_SOURCE").is_none());
    let mut log = fs::OpenOptions::new().create(true).append(true).open(root.join("trace")).unwrap();
    writeln!(log, "{tool} {}", args.join(" ")).unwrap();
    let updated = root.join("cli-updated").is_file();
    let plugin_updated = root.join("plugins-updated").is_file();
    let timeout = || thread::sleep(Duration::from_secs(20));
    let corrupt = || std::io::stderr().write_all(&[0xff]).unwrap();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--version"] if tool == "codex" => println!("codex-cli 0.166.0"),
        ["--version"] => {
            if case == "version-timeout" || case == "after-timeout" && updated { timeout(); }
            match (case.as_str(), updated) {
                ("unknown-version", false) => println!("unrecognized version"),
                ("changed" | "unclean-update", true) => println!("2.1.320-alpha+build.2 (Claude Code)"),
                _ => println!("2.1.316 (Claude Code)"),
            }
        }
        ["--help"] if tool == "codex" => print!("Commands:\r\n  exec\r\n  update   Update Codex\r\n"),
        ["--help"] => {
            if case == "help-timeout" { timeout(); }
            if case == "help-exit" { process::exit(2); }
            if case == "unclean-help" { corrupt(); }
            if case == "unsupported" {
                print!("Commands:\r\n  plugin|plugins\r\n      update     description\r\n");
            } else {
                print!("Commands:\r\n  plugin|plugins\r\n  update|upgrade    Update\r\n");
            }
        }
        ["update"] if tool == "codex" => {
            if case == "npm-current" { println!("up to date, audited 1 package"); }
            else { eprintln!("Warning: the latest version is already installed"); }
        }
        ["update"] => {
            if case == "update-timeout" { timeout(); }
            fs::write(root.join("cli-updated"), "").unwrap();
            if case == "unclean-update" { corrupt(); }
            if case == "changed" { process::exit(7); }
            if case != "no-current-proof" { println!("Claude Code is up to date!"); }
        }
        ["plugin", "--help"] => print!("Commands:\n  list\n  marketplace\n  update\n"),
        ["plugin", "marketplace", "--help"] => print!("Subcommands:\n  update\n"),
        ["plugin", "list", "--help"] => print!("Options:\n  -j, --json\n"),
        ["plugin", "update", "--help"] => {
            print!("Options:\n      --json\n");
            if case == "missing-flag" { println!("          --scope in a description"); }
            else { println!("  --scope <scope>"); }
        }
        ["plugin", "marketplace", "update"] => {
            if case == "changed" { fs::write(root.join("clone/.git/refs/heads/main"), "b".repeat(40)).unwrap(); }
            if case == "market-exit" { process::exit(4); }
            if case != "market-no-proof" { println!("All marketplaces are already up to date."); }
        }
        ["plugin", "list", "--json"] => {
            if case == "inventory-timeout" && plugin_updated { timeout(); }
            if case == "inventory-exit" && plugin_updated { process::exit(3); }
            if case == "empty-inventory" {
                println!(r#"[{{"id":"inline@inline","scope":"user","version":"1.0"}}]"#);
            } else {
                let a = match (case.as_str(), plugin_updated) {
                    ("bad-inventory", _) => "unknown",
                    ("changed" | "confirmation" | "plugin-unclean", true) => "2.0",
                    _ => "1.0",
                };
                let z = if case == "membership" && plugin_updated { "new@m" } else { "z@m" };
                println!(r#"{{"installed":[{{"id":"{z}","scope":"user","version":"1.0"}},{{"scope":"managed"}},{{"id":"a@m","scope":"user","version":"{a}"}}]}}"#);
            }
        }
        ["plugin", "update", id @ ("a@m" | "z@m"), "--scope", "user", "--json"] => {
            if case == "plugin-timeout" && *id == "z@m" { timeout(); }
            fs::write(root.join("plugins-updated"), "").unwrap();
            if case == "plugin-unclean" && *id == "a@m" { corrupt(); }
            if case == "confirmation" && *id == "z@m" {
                println!(r#"{{"command":"update","outcome":"failed","failureCode":"entry_helper_unconfirmed"}}"#);
                process::exit(3);
            }
            let failed = case == "plugin-refresh-failed" && *id == "z@m";
            println!(r#"checking inventory"#);
            println!(r#"{{"command":"update","outcome":"ok","updateOutcome":"up_to_date","refreshFailed":{failed}}}"#);
            println!(r#"{{"command":"some-other-result"}}"#);
        }
        _ => panic!("unexpected invocation for {tool}: {args:?}"),
    }
}
"###;

fn compile_fixture(directory: &Path) -> PathBuf {
    let source = directory.join("fake_tool.rs");
    let binary = directory.join(format!("fake_tool{}", std::env::consts::EXE_SUFFIX));
    fs::write(&source, FIXTURE).unwrap();
    let output = Command::new(option_env!("RUSTC").unwrap_or("rustc"))
        .args([
            OsStr::new("--edition=2024"),
            source.as_os_str(),
            OsStr::new("-o"),
            binary.as_os_str(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    binary
}

fn install(root: &Path, binary: &Path, case: &str) -> Env {
    for path in [
        "bin",
        "clone/.git/refs/heads",
        "home/.claude/plugins",
        "home/.codex",
        "work",
    ] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    for tool in ["claude", "codex"] {
        let destination = root
            .join("bin")
            .join(format!("{tool}{}", std::env::consts::EXE_SUFFIX));
        if case == format!("missing-{tool}") {
            continue;
        }
        if tool == "codex" && case == "broken-codex" {
            fs::write(
                &destination,
                "synthetic file without a native executable header",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&destination, fs::Permissions::from_mode(0o755)).unwrap();
            }
        } else {
            fs::hard_link(binary, &destination)
                .or_else(|_| fs::copy(binary, &destination).map(|_| ()))
                .unwrap();
        }
    }
    fs::write(root.join("clone/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        root.join("clone/.git/packed-refs"),
        format!("# packed refs\n{} refs/heads/main\n", "a".repeat(40)),
    )
    .unwrap();
    if case == "market-missing" {
        fs::write(root.join("clone/.git/HEAD"), "ref: refs/../HEAD").unwrap();
    }
    fs::write(
        root.join("home/.claude/plugins/known_marketplaces.json"),
        format!(
            "\u{feff}{}",
            json!({
                "sample": {"installLocation": root.join("clone")}
            })
        ),
    )
    .unwrap();
    fs::write(
        root.join("home/.codex/config.toml"),
        "\u{feff}[plugins.\"a@m\"]\nenabled = false\n",
    )
    .unwrap();
    let env = Env::new(root)
        .unwrap()
        .with(
            "PATH",
            root.join(if case == "bad-path" { "gone" } else { "bin" }),
        )
        .with("HOME", root.join("home"))
        .with("USERPROFILE", root.join("home"))
        .with("FIXTURE_ROOT", root)
        .with("FIXTURE_CASE", case);
    #[cfg(windows)]
    let env = match std::env::var_os("SystemRoot") {
        Some(system_root) => env.with("SystemRoot", system_root),
        None => env,
    };
    env
}

fn run_native(root: &Path, env: &Env) -> Value {
    let home = root.join("home");
    let cwd = root.join("work");
    let mut context = Context::new(
        env,
        &home,
        &cwd,
        CHECKED_AT,
        Duration::from_millis(DEADLINE_MS),
    );
    let mut components = serde_json::Map::new();
    let mut collect = |component: Component| {
        components.insert(
            component.name,
            json!({
                "status": component.status, "checked_at": component.checked_at,
                "before": component.before, "after": component.after,
                "settled_version": component.settled_version, "next_step": component.next_step,
            }),
        );
    };
    collect(context.cli_update(Tool::Claude));
    collect(context.cli_update(Tool::Codex));
    collect(context.claude_marketplaces());
    context.claude_plugins().into_iter().for_each(&mut collect);
    let complete = components.values().all(|entry| {
        matches!(
            entry["status"].as_str(),
            Some("current" | "updated" | "unsupported")
        )
    });
    let record = json!({
        "version": 1, "started": CHECKED_AT, "finished": CHECKED_AT, "trigger": "manual",
        "components": components, "models_refresh": [],
        "outcome": if complete { "complete" } else { "needs-attention" },
    });
    decode_run(&serde_json::to_vec(&record).unwrap()).expect("valid native component records");
    let missing = context.missing("codex");
    json!({
        "components": components,
        "trace": fs::read_to_string(root.join("trace")).unwrap_or_default().lines().collect::<Vec<_>>(),
        "codex_plugins": oah_core::toolupdate::probes::codex_plugins_installed(&home.join(".codex")),
        "missing": {"status": missing.status, "next_step": missing.next_step},
    })
}

fn run_oracle(source: &Path, root: &Path, env: &Env) -> Value {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/toolupdate_probes_oracle.py");
    let python =
        std::env::var_os("OAH_TOOLUPDATE_ORACLE_PYTHON").unwrap_or_else(|| "python3".into());
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|directory| directory.join(&python))
        .find(|path| path.is_absolute() && path.is_file())
        .expect("absolute oracle Python interpreter");
    let output = Command::new(python)
        .env_clear()
        .envs(env.vars())
        .current_dir(root)
        .args(["-I", "-S", "-B"])
        .arg(script)
        .arg(source)
        .arg(CHECKED_AT)
        .arg(DEADLINE_MS.to_string())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn steps_use_only_isolated_fixture_commands_and_match_reference_when_requested() {
    let temp = tempfile::tempdir().unwrap();
    let executable = compile_fixture(temp.path());
    let source = std::env::var_os("OAH_TOOLUPDATE_ORACLE_SOURCE").map(PathBuf::from);
    for &(case, claude, codex, marketplaces, plugins) in CASES {
        let root = temp.path().join(case);
        let env = install(&root, &executable, case);
        let actual = run_native(&root, &env);
        let components = &actual["components"];
        for (name, status) in [
            ("claude", claude),
            ("codex", codex),
            ("claude-marketplaces", marketplaces),
            ("claude-plugins", plugins),
        ] {
            assert_eq!(
                components[name]["status"], status,
                "{case}: {name}: {}",
                components[name]
            );
        }
        match case {
            "changed" => assert_eq!(
                components["claude"]["settled_version"],
                "2.1.320-alpha+build.2"
            ),
            "missing-flag" | "empty-inventory" | "bad-inventory" => {
                assert!(components.get("claude-plugin:a@m").is_none());
            }
            "confirmation" => {
                assert_eq!(components["claude-plugin:a@m"]["status"], "updated");
                assert_eq!(
                    components["claude-plugin:z@m"]["status"],
                    "needs-confirmation"
                );
                assert_eq!(
                    components["claude-plugins"]["next_step"],
                    "run: claude plugin update z@m"
                );
            }
            "plugin-timeout" => {
                assert_eq!(components["claude-plugin:z@m"]["status"], "failed");
                assert!(
                    components["claude-plugins"]["next_step"]
                        .as_str()
                        .unwrap()
                        .contains("claude plugin update z@m")
                );
            }
            _ => {}
        }
        assert_eq!(actual["codex_plugins"], true);
        assert_eq!(actual["missing"]["status"], "unverified");
        let trace = actual["trace"].as_array().unwrap();
        assert!(
            trace.iter().filter(|line| *line == "claude --help").count() <= 1,
            "{case}: duplicate help"
        );
        if case == "current" {
            assert_eq!(
                actual["trace"],
                json!([
                    "claude --version",
                    "claude --help",
                    "claude update",
                    "claude --version",
                    "codex --version",
                    "codex --help",
                    "codex update",
                    "codex --version",
                    "claude plugin --help",
                    "claude plugin marketplace --help",
                    "claude plugin marketplace update",
                    "claude plugin list --help",
                    "claude plugin update --help",
                    "claude plugin list --json",
                    "claude plugin update a@m --scope user --json",
                    "claude plugin update z@m --scope user --json",
                    "claude plugin list --json",
                ])
            );
        }
        if let Some(source) = &source {
            let oracle_root = temp.path().join("oracle").join(case);
            let oracle_env = install(&oracle_root, &executable, case);
            assert_eq!(
                actual,
                run_oracle(source, &oracle_root, &oracle_env),
                "{case}"
            );
        }
    }
}

#[test]
fn parsing_and_unrunnable_resolution_preserve_unknowns() {
    let names = listed_commands(
        "Commands:\r\n  run|r Run\r\n       update description\r\n  other Run\r\n\r\n  prose\r",
    );
    assert_eq!(names, ["run", "r", "other"].into_iter().collect());
    assert!(lists_flag("  -j, --json  JSON", "--json"));
    assert!(!lists_flag("        --json in a description", "--json"));
    assert!(!lists_flag("  --jsonvalue", "--json"));
    assert_eq!(
        user_plugins(r#"[{"scope":"user","id":"a@m","version":"unknown"}]"#).unwrap()["a@m"],
        None
    );
    assert!(user_plugins(r#"[{"scope":"user","id":"a@m"},{"scope":"user","id":"a@m"}]"#).is_none());
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let env = Env::new(temp.path()).unwrap().with("PATH", &bin);
    let candidate = bin.join(if cfg!(windows) {
        "ClAuDe.cMd"
    } else {
        "claude"
    });
    fs::write(candidate, "").unwrap();
    let cli = Cli::resolve(Tool::Claude, &env, temp.path(), Duration::from_secs(1));
    assert_eq!(
        cli.resolution().state,
        oah_core::toolupdate::verdict::EvidenceState::Unknown
    );
}
