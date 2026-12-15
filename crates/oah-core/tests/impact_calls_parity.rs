use oah_core::impact_calls::{Output, Request, run};
use oah_core::paths::Env;
use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGET: &str = "src/format.ts";

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        fixture.git(&["init", "-q", "--template="]);
        fixture
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(name);
            }
        }
        let result = command
            .current_dir(self.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args([
                "-c",
                "user.name=Impact Fixture",
                "-c",
                "user.email=impact@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().into()
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
        let path = self.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn commit(&self) -> String {
        self.git(&["add", "-f", "--all"]);
        self.git(&["commit", "-qm", "synthetic TypeScript inputs"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn env(&self, dir: &str) -> Env {
        let mut env = Env::new(self.path().join(dir)).unwrap();
        for key in [
            "PATH",
            "PATHEXT",
            "SystemRoot",
            "WINDIR",
            "TMPDIR",
            "TEMP",
            "TMP",
        ] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        env.with("NODE_OPTIONS", "--not-a-real-node-option")
    }
}

fn oracle(env: &Env, arguments: &[&OsStr], json: bool, native: &Output) {
    let Some(python) = std::env::var_os("OAH_IMPACT_CALLS_ORACLE_PYTHON") else {
        return;
    };
    let source = std::env::var_os("OAH_IMPACT_CALLS_ORACLE_SOURCE")
        .expect("set OAH_IMPACT_CALLS_ORACLE_SOURCE to the pinned src directory");
    let mut command = Command::new(python);
    command.current_dir(env.cwd()).env_clear().envs(env.vars());
    command
        .env("PYTHONPATH", source)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    let baseline = command
        .args(["-m", "oah", "impact"])
        .args(arguments)
        .output()
        .unwrap();
    let stdout = String::from_utf8(baseline.stdout)
        .unwrap()
        .replace("\r\n", "\n");
    let stderr = String::from_utf8(baseline.stderr)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(
        Some(i32::from(native.exit_code)),
        baseline.status.code(),
        "{arguments:?}: {stdout}\n{stderr}"
    );
    assert_eq!(native.stderr, stderr, "{arguments:?}");
    if json && stdout.starts_with('{') {
        let parse = |value: &str| serde_json::from_str::<Value>(value).unwrap();
        assert_eq!(parse(&native.stdout), parse(&stdout), "{arguments:?}");
    } else {
        assert_eq!(native.stdout, stdout, "{arguments:?}");
    }
}

fn compare(env: &Env, request: &Request<'_>, json: bool) -> Output {
    let mut args = request.targets.to_vec();
    args.extend([OsStr::new("--call-sites"), OsStr::new(request.name)]);
    for (flag, value) in [
        ("--ref", request.revision),
        ("--changed-since", request.changed_since),
        ("--task", request.task),
    ] {
        if let Some(value) = value {
            args.extend([OsStr::new(flag), OsStr::new(value)]);
        }
    }
    for flag in request.kinds {
        args.extend([OsStr::new("--kind"), OsStr::new(flag)]);
    }
    for (on, flag) in [
        (json, "--json"),
        (request.strong_only, "--strong-only"),
        (request.no_refresh, "--no-refresh"),
        (request.offline, "--offline"),
        (request.no_rerank, "--no-rerank"),
    ] {
        if on {
            args.push(OsStr::new(flag));
        }
    }
    let top = request.top.map(|top| top.to_string());
    if let Some(top) = &top {
        args.extend([OsStr::new("--top"), OsStr::new(top)]);
    }
    if let Some(module) = request.typescript {
        args.extend([OsStr::new("--typescript"), module.as_os_str()]);
    }
    let native = run(env, request, json);
    oracle(env, &args, json, &native);
    native
}

fn json(output: &Output, expected_exit: u8, state: &str) -> Value {
    assert_eq!(output.exit_code, expected_exit, "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let value: Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(value["state"], state);
    value
}

#[test]
fn synthetic_commits_match_the_call_site_contract() {
    let fixture = Fixture::new();
    fixture.write(TARGET, "export function format() {}\n");
    fixture.write(
        "src/ambiguity.ts",
        "export function format() {}\nfunction other() { function format() {} }\n",
    );
    fixture.write(
        "src/barrel.ts",
        "export { format as render } from './format';\n",
    );
    fixture.write(
        "src/usé.ts",
        format!(
            "import {{ render }} from './barrel';\n/* 🧭 */ render();\n{}",
            "render();\n".repeat(42)
        ),
    );
    let pinned = fixture.commit();
    fixture.write(
        "src/usé.ts",
        "import './missing';\nimport { render } from './barrel';\nrender();\n",
    );
    fixture.write(
        "node_modules/example/index.ts",
        "export const ignored = true;",
    );
    fixture.write("invalid.ts", [0xff]);
    fixture.write("oversize.ts", vec![b' '; (4 << 20) + 1]);
    let current = fixture.commit();
    fixture.write(
        "src/usé.ts",
        "import { render } from './barrel';\nrender(); render();\n",
    );
    fixture.write("src/missing.ts", "export function not_tracked() {}\n");

    let env = fixture.env("");
    let typescript = std::env::var_os("OAH_IMPACT_CALLS_TYPESCRIPT").map(PathBuf::from);
    let targets = [OsStr::new(TARGET)];
    let mut request = Request {
        targets: &targets,
        name: "format",
        revision: Some(&pinned),
        typescript: typescript.as_deref(),
        ..Request::default()
    };
    let probe = run(&env, &request, true);
    if probe.exit_code == 69 && std::env::var_os("OAH_REQUIRE_NODE_TESTS").is_none() {
        assert!(probe.stdout.contains("install Node.js"), "{probe:?}");
        eprintln!("TypeScript fixture checks require external Node and TypeScript");
        return;
    }
    let default = json(&compare(&env, &request, true), 0, "ok");
    assert_eq!(default["commit"], pinned);
    assert_eq!(default["total_calls"], 43);
    assert_eq!(default["shown_calls"], 40);
    assert_eq!(default["calls"][0]["path"], "src/usé.ts");
    assert_eq!(default["calls"][0]["column"], 10);
    assert_eq!(default["calls_are_lower_bound"], false);

    request.top = Some(2);
    let limited = json(&compare(&env, &request, true), 0, "ok");
    assert_eq!(limited["shown_calls"], 2);
    assert_eq!(limited["truncated"], true);
    let text = compare(&env, &request, false);
    assert!(text.stdout.contains("41 more calls (--top 0 to show all)"));

    request.top = Some(0);
    let all = json(&compare(&env, &request, true), 0, "ok");
    assert_eq!(all["shown_calls"], 43);
    assert_eq!(all["truncated"], false);
    let subfolder = [OsStr::new("./folder/../format.ts")];
    request.targets = &subfolder;
    assert_eq!(
        json(&compare(&fixture.env("src"), &request, true), 0, "ok")["path"],
        TARGET
    );

    let ambiguous = [OsStr::new("src/ambiguity.ts")];
    request.targets = &ambiguous;
    let data = json(&compare(&env, &request, true), 1, "ambiguous");
    assert_eq!(data["definitions"].as_array().unwrap().len(), 2);
    assert!(data.get("total_calls").is_none());
    assert!(
        compare(&env, &request, false)
            .stdout
            .contains("several implementations")
    );

    request.targets = &targets;
    request.name = "absent";
    let data = json(&compare(&env, &request, true), 1, "not-found");
    assert!(data.get("total_files").is_none());
    request.name = "format";
    request.revision = None;
    let data = json(&compare(&env, &request, true), 1, "incomplete");
    assert_eq!(data["commit"], current);
    assert_eq!(data["total_calls"], 1);
    assert_eq!(data["calls_are_lower_bound"], true);
    for reason in ["snapshot-limit", "non-utf8-source", "unresolved-module"] {
        assert!(
            data["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["reason"] == reason),
            "{data}"
        );
    }
    assert!(
        compare(&env, &request, false)
            .stderr
            .contains("analysis diagnostics")
    );

    request.revision = Some("not-a-local-revision");
    let invalid = json(&compare(&env, &request, true), 1, "invalid");
    assert_eq!(invalid["code"], "OAH_IMPACT_BAD_REF");

    request.revision = None;
    let no_file = [OsStr::new("src/missing.ts")];
    request.targets = &no_file;
    json(&compare(&env, &request, true), 1, "not-found");
    assert!(!fixture.path().join(".git/oah/impact").exists());
}

#[test]
fn argument_refusals_and_environment_outcomes_match() {
    let fixture = Fixture::new();
    fixture.write(TARGET, "export function format() {}\n");
    fixture.write("tools/typescript.js", "");
    fixture.commit();
    let env = fixture.env("");
    let targets = [OsStr::new(TARGET)];
    let mut request = Request {
        targets: &targets,
        name: "format",
        ..Request::default()
    };

    for usage in [
        Request {
            targets: &[],
            name: "format",
            ..Request::default()
        },
        Request {
            targets: &[OsStr::new(TARGET), OsStr::new("extra.ts")],
            name: "format",
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: " \u{1c}",
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: "format",
            top: Some(-1),
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: "format",
            strong_only: true,
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: "format",
            no_refresh: true,
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: "format",
            offline: true,
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: "format",
            no_rerank: true,
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: "format",
            changed_since: Some("HEAD"),
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: "format",
            task: Some("task"),
            ..Request::default()
        },
        Request {
            targets: &targets,
            name: "format",
            kinds: &["test"],
            ..Request::default()
        },
    ] {
        let output = compare(&env, &usage, true);
        assert_eq!(output.exit_code, 1);
        assert!(output.stderr.starts_with("OAH_IMPACT_CALL_USAGE:"));
        assert!(output.stdout.is_empty());
    }

    for bad_path in [
        "../out.ts",
        "types.d.ts",
        "node_modules/other.ts",
        "src/format.js",
    ] {
        let bad = [OsStr::new(bad_path)];
        let bad = Request {
            targets: &bad,
            name: "format",
            ..Request::default()
        };
        assert_eq!(
            json(&compare(&env, &bad, true), 1, "invalid")["code"],
            "OAH_IMPACT_CALL_PATH"
        );
    }
    let missing_git = env.clone().with("PATH", "");
    let output = compare(&missing_git, &request, true);
    assert_eq!(
        json(&output, 69, "unavailable")["code"],
        "OAH_IMPACT_CALL_GIT_MISSING"
    );

    let local = fixture.path().join("tools/typescript.js");
    request.typescript = Some(&local);
    let output = compare(&env, &request, true);
    assert_eq!(
        json(&output, 69, "unavailable")["code"],
        "OAH_IMPACT_CALL_RUNTIME"
    );
    request.typescript = Some(Path::new("tools/typescript.js"));
    let output = compare(&env, &request, false);
    assert_eq!(output.exit_code, 69);
    assert!(output.stderr.starts_with("OAH_IMPACT_CALL_RUNTIME:"));

    request.typescript = None;
    let directories: Vec<_> = std::env::split_paths(env.var("PATH").unwrap()).collect();
    let git_name = if cfg!(windows) { "git.exe" } else { "git" };
    let git = directories
        .iter()
        .find(|dir| dir.is_absolute() && dir.join(git_name).is_file())
        .unwrap();
    let isolated = tempfile::tempdir().unwrap();
    let only_git: OsString = if cfg!(unix) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(git.join(git_name), isolated.path().join(git_name)).unwrap();
        isolated.path().as_os_str().into()
    } else {
        assert!(
            !git.join("node.exe").exists(),
            "use a stock Git for Windows directory separate from Node"
        );
        git.as_os_str().into()
    };
    let without_node = env.with("PATH", only_git);
    let output = compare(&without_node, &request, true);
    assert_eq!(
        json(&output, 69, "unavailable")["code"],
        "OAH_IMPACT_CALL_RUNTIME"
    );
}
