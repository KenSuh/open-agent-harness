// oah skills review 시험: 실제 oah 를 돌려 요청 전에 끝나는 사용법 오류·지원하지 않는 출처를 보고, 환경의 토큰이 출력과 상태에 남지 않음을 확인한다.
//! `oah skills review` through the built binary, for what ends before any request: usage errors, a source the
//! review does not accept, and a token in the environment that never reaches the output or the state. Reviews
//! over a recording transport run in the command's unit tests.

use std::path::Path;
use std::process::{Command, Output};
use std::{env, fs};

const OAH_BIN: &str = env!("CARGO_BIN_EXE_oah");
const CREDENTIAL: &str = "not-a-real-credential";

fn oah(home: &Path, args: &[&str]) -> Output {
    oah_from(home, home, args)
}

fn oah_from(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    oah_command(home, cwd, args).output().expect("run oah")
}

fn oah_command(home: &Path, cwd: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(OAH_BIN);
    command
        .env_clear()
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("OAH_HOME", home.join("oah"))
        .env("GITHUB_TOKEN", CREDENTIAL)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", home.parent().unwrap())
        .current_dir(cwd)
        .args(args);
    for name in ["PATH", "SYSTEMROOT"] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn bundled_install_refuses_out_of_scope_arguments() {
    let dir = tempfile::tempdir().unwrap();
    for (args, code, diagnostic) in [
        (&["tdd", "--project"][..], 1, "OAH_SKILLS_SOURCE_REQUIRED"),
        (&["tdd"][..], 1, "OAH_SKILLS_SOURCE_REQUIRED"),
        (
            &["mattpocock-skills", "--global"][..],
            1,
            "OAH_SKILLS_NOT_BUNDLED",
        ),
        (&["../tdd", "--global"][..], 1, "OAH_SKILLS_NOT_BUNDLED"),
        (&["--global"][..], 2, "<NAME>"),
        (&["--global", "--all"][..], 2, "--all"),
        (&["tdd", "code-review", "--global"][..], 2, "code-review"),
        (&["tdd", "--global", "--project"][..], 2, "--project"),
        (
            &["tdd", "--global", "--target", "gemini"][..],
            2,
            "possible values: claude, codex, both",
        ),
    ] {
        let mut command = vec!["skills", "install", "--starter"];
        command.extend_from_slice(args);
        let out = oah(dir.path(), &command);
        assert_eq!(out.status.code(), Some(code), "{args:?}");
        assert!(
            text(&out.stderr).contains(diagnostic),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert!(out.stdout.is_empty());
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn bundled_install_runs_without_tools_or_project_and_preserves_existing_content() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let home = base.join("user");
    let cwd = base.join("work");
    let empty_path = base.join("empty-path");
    for path in [&home, &cwd, &empty_path] {
        fs::create_dir(path).unwrap();
    }
    let run = |args: &[&str]| {
        let mut command = vec!["skills", "install", "tdd"];
        command.extend_from_slice(args);
        oah_command(&home, &cwd, &command)
            .env("PATH", &empty_path)
            .output()
            .unwrap()
    };
    let planned = run(&["--starter", "--user", "--dry-run"]);
    let claude = home.join(".claude/skills/tdd");
    let codex = home.join(".agents/skills/tdd");
    assert_eq!(planned.status.code(), Some(0), "{}", text(&planned.stderr));
    let stdout = text(&planned.stdout);
    assert!(stdout.contains(&format!("{} [claude, user]", claude.display())));
    assert!(stdout.contains(&format!("{} [codex, user]", codex.display())));
    assert!(stdout.ends_with("OAH_SKILLS_DRY_RUN nothing was written\n"));
    let refused = run(&["--global", "--target", "codex"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(text(&refused.stderr).starts_with("OAH_SKILLS_CONSENT_REQUIRED:"));
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0);

    let installed = run(&["--global", "--target", "codex", "--yes"]);
    assert_eq!(
        installed.status.code(),
        Some(0),
        "{}",
        text(&installed.stderr)
    );
    assert!(
        text(&installed.stdout).ends_with(&format!("OAH_SKILL_INSTALLED {}\n", codex.display()))
    );
    for (path, content) in [
        (
            "SKILL.md",
            include_bytes!("../../../skills/mattpocock-skills/engineering/tdd/SKILL.md").as_slice(),
        ),
        (
            "tests.md",
            include_bytes!("../../../skills/mattpocock-skills/engineering/tdd/tests.md").as_slice(),
        ),
        (
            "mocking.md",
            include_bytes!("../../../skills/mattpocock-skills/engineering/tdd/mocking.md")
                .as_slice(),
        ),
        (
            "agents/openai.yaml",
            include_bytes!("../../../skills/mattpocock-skills/engineering/tdd/agents/openai.yaml")
                .as_slice(),
        ),
        (
            "LICENSE",
            include_bytes!("../../../skills/mattpocock-skills/LICENSE").as_slice(),
        ),
    ] {
        assert_eq!(fs::read(codex.join(path)).unwrap(), content);
    }
    let list = oah_command(&home, &cwd, &["skills", "list", "--global", "--json"])
        .env("PATH", &empty_path)
        .output()
        .unwrap();
    assert_eq!(list.status.code(), Some(0), "{}", text(&list.stderr));
    let inventory: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(inventory[0]["name"], "tdd");
    assert_eq!(inventory[0]["scope"], "user");
    assert_eq!(inventory[0]["engine"], "codex");
    assert_eq!(inventory.as_array().unwrap().len(), 1);

    let project = base.join("project");
    fs::create_dir(&project).unwrap();
    fs::create_dir(project.join(".git")).unwrap();
    let project_list = oah_command(
        &home,
        &project,
        &["skills", "list", "--installed", "--json"],
    )
    .env("PATH", &empty_path)
    .output()
    .unwrap();
    assert_eq!(project_list.status.code(), Some(69));
    assert!(text(&project_list.stdout).contains("OAH_GIT_MISSING"));

    let skill = codex.join("SKILL.md");
    fs::write(&skill, "Keep my changes\n").unwrap();
    for flags in [&["--global", "--dry-run"][..], &["--global", "--yes"][..]] {
        let conflict = run(flags);
        assert_eq!(conflict.status.code(), Some(1));
        assert!(text(&conflict.stderr).starts_with("OAH_SKILL_DESTINATION_OCCUPIED:"));
        assert!(
            text(&conflict.stderr)
                .replace('\\', "/")
                .contains(".agents/skills/tdd")
        );
        assert!(conflict.stdout.is_empty());
        assert_eq!(fs::read(&skill).unwrap(), b"Keep my changes\n");
        assert!(!claude.exists());
    }
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), 0);
    assert!(!home.join("oah").exists());
}

#[test]
fn a_missing_option_or_subcommand_is_a_usage_error() {
    let home = tempfile::tempdir().expect("home");
    let executable = Path::new(OAH_BIN)
        .file_name()
        .expect("oah executable basename")
        .to_string_lossy();
    let usage = format!("Usage: {executable} skills ");
    for args in [
        &["skills"][..],
        &["skills", "check-update"],
        &["skills", "install-reviewed", "--agent", "claude"],
        &["skills", "install-reviewed", "review-id"],
        &["skills", "install-reviewed", "review-id", "--user"],
        &[
            "skills",
            "install-reviewed",
            "review-id",
            "--agent",
            "claude",
            "--global",
        ],
    ] {
        let out = oah(home.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let stderr = text(&out.stderr);
        assert!(
            stderr.lines().any(|line| line.starts_with(&usage)),
            "{args:?}: {stderr}"
        );
    }
    for (args, diagnostic) in [
        (
            &["skills", "review", "--path", "skills/tidy"][..],
            "one of the arguments --hit --seed --github --update --links",
        ),
        (
            &["skills", "review", "--github"][..],
            "argument --github: expected one argument",
        ),
        (
            &[
                "skills",
                "review",
                "--github",
                "acme/skills",
                "--path",
                "skills/tidy",
                "--ref",
                "main",
            ][..],
            "unrecognized arguments: --ref main",
        ),
    ] {
        let out = oah(home.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
        assert!(text(&out.stderr).contains(diagnostic));
    }
    let unknown_agent = oah(
        home.path(),
        &[
            "skills",
            "install-reviewed",
            "review-id",
            "--agent",
            "gemini",
        ],
    );
    assert_eq!(unknown_agent.status.code(), Some(2));
    assert!(unknown_agent.stdout.is_empty());
    assert!(text(&unknown_agent.stderr).contains("possible values: claude, codex"));
    assert!(!home.path().join("oah").exists());
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn toolkit_update_help_and_validation_run_without_python_or_git() {
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        oah_command(home.path(), home.path(), args)
            .env(
                "OPEN_AGENT_HARNESS_PYTHON",
                home.path().join("missing-python"),
            )
            .env("PATH", home.path())
            .output()
            .unwrap()
    };
    let help = run(&["help", "skills", "update"]);
    assert!(help.status.success());
    for option in [
        "--check",
        "--project",
        "--global",
        "--scheduled",
        "--vendored",
    ] {
        assert!(text(&help.stdout).contains(option));
    }
    let invalid = run(&["skills", "update", "--scheduled", "--check"]);
    assert_eq!(invalid.status.code(), Some(1));
    assert!(text(&invalid.stderr).contains("OAH_SKILLS_USAGE"));
    let check = run(&["skills", "update", "--check"]);
    assert_eq!(check.status.code(), Some(69));
    assert!(text(&check.stderr).contains("OAH_GIT_MISSING"));
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn update_reviewed_requires_both_ids_and_a_supported_agent_in_either_scope() {
    let home = tempfile::tempdir().unwrap();
    let options = [
        ["--agent", "codex"],
        ["--installed-review-id", "installed"],
        ["--review-id", "new"],
    ];
    let args = ["skills", "update-reviewed"];
    for omitted in 0..options.len() {
        let mut command = Vec::from(args);
        for (index, pair) in options.iter().enumerate() {
            if omitted != index {
                command.extend(pair);
            }
        }
        assert_eq!(oah(home.path(), &command).status.code(), Some(2));
        command.push("--user");
        assert_eq!(oah(home.path(), &command).status.code(), Some(2));
    }
    let mut full = Vec::from(args);
    full.extend(options.into_iter().flatten());
    let mut unsupported = full.clone();
    unsupported.push("--global");
    assert_eq!(oah(home.path(), &unsupported).status.code(), Some(2));
    full[3] = "gemini";
    let refused = oah(home.path(), &full);
    assert_eq!(refused.status.code(), Some(2));
    assert!(text(&refused.stderr).contains("possible values: claude, codex"));
    full.push("--user");
    let refused = oah(home.path(), &full);
    assert_eq!(refused.status.code(), Some(2));
    assert!(text(&refused.stderr).contains("possible values: claude, codex"));
    assert!(!home.path().join("oah").exists());
}

#[test]
fn check_update_refuses_a_local_copy_without_creating_state() {
    let home = tempfile::tempdir().expect("home");
    let folder = home.path().join(".agents/skills/local");
    let skill = folder.join("SKILL.md");
    fs::create_dir_all(folder).unwrap();
    fs::write(&skill, "Local skill\n").unwrap();

    let list = oah(home.path(), &["skills", "list", "--installed", "--json"]);
    assert_eq!(list.status.code(), Some(0));
    let inventory: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    let location = inventory[0]["location"].as_str().unwrap();
    let out = oah(home.path(), &["skills", "check-update", location]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        text(&out.stderr),
        "OAH_SKILL_RECEIPT_INVALID: The original skill acquisition could not be verified.\n"
    );
    assert_eq!(fs::read_to_string(skill).unwrap(), "Local skill\n");
    assert!(!home.path().join("oah").exists());
}

#[test]
fn a_source_the_review_does_not_accept_is_refused_before_any_request() {
    let home = tempfile::tempdir().expect("home");
    let repo = home.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let mut git = Command::new("git");
    git.env_clear()
        .env("HOME", home.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.path().join("no-config"));
    for key in ["PATH", "SYSTEMROOT"] {
        if let Some(value) = env::var_os(key) {
            git.env(key, value);
        }
    }
    let git = git
        .current_dir(&repo)
        .args(["init", "-q", "--template="])
        .status()
        .unwrap();
    assert!(git.success());
    let out = oah(
        home.path(),
        &[
            "skills",
            "review",
            "--github",
            "not a repository",
            "--path",
            "skills/tidy",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(69));
    assert!(text(&out.stderr).starts_with("OAH_NOT_A_REPO: "));
    assert!(out.stdout.is_empty());

    let out = oah_from(
        home.path(),
        &repo,
        &[
            "skills",
            "review",
            "--github",
            "not a repository",
            "--path",
            "skills/tidy",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(text(&out.stderr).starts_with("OAH_SKILL_SOURCE_UNSUPPORTED: "));
    assert!(!text(&out.stderr).contains(CREDENTIAL));

    let out = oah_from(
        home.path(),
        &repo,
        &["skills", "review", "--github", "acme/skills"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).starts_with("OAH_SKILLS_USAGE: --github needs --path"));

    let out = oah_from(
        home.path(),
        &repo,
        &[
            "skills",
            "review",
            "--github",
            "acme/skills",
            "--path",
            "../up",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        text(&out.stderr).starts_with("OAH_SKILL_SOURCE_UNSUPPORTED: "),
        "{}",
        text(&out.stderr)
    );
    assert!(
        !home.path().join("oah").exists(),
        "a refusal writes no state"
    );
    assert!(!repo.join(".git/oah").exists());
    for output in [text(&out.stdout), text(&out.stderr)] {
        assert!(!output.contains(CREDENTIAL));
    }
}

#[test]
fn help_names_the_review_options() {
    let home = tempfile::tempdir().expect("home");
    let out = oah(home.path(), &["skills", "review", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = text(&out.stdout);
    assert!(
        help.contains("--github OWNER/REPO")
            && help.contains("--path PATH")
            && help.contains("--hit QUERY_ID:N")
            && help.contains("--seed ID")
            && help.contains("--update REVIEW_ID")
            && help.contains("--links P/D")
            && help.contains("--json"),
        "{help}"
    );
}

#[test]
fn public_list_and_help_bypass_source_compatibility() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("project");
    fs::create_dir(&cwd).unwrap();
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&cwd)
        .env("HOME", root.path())
        .env("USERPROFILE", root.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.path().join("no-gitconfig"))
        .env("GIT_TEMPLATE_DIR", root.path().join("no-templates"))
        .output()
        .unwrap();
    assert!(git.status.success(), "{}", text(&git.stderr));
    let out = oah_command(root.path(), &cwd, &["skills", "list", "--json"])
        .env(
            "OPEN_AGENT_HARNESS_PYTHON",
            root.path().join("missing-python"),
        )
        .env("OAH_KIT_DIR", root.path().join("missing-kit"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = json["skills"].as_array().unwrap();
    for status in ["bundled", "linked", "mcp template (pinned)"] {
        assert!(rows.iter().any(|row| row["status"] == status));
    }
    assert!(!cwd.join(".git/oah").exists());
    let out = oah_command(root.path(), &cwd, &["skills", "candidates", "--json"])
        .env(
            "OPEN_AGENT_HARNESS_PYTHON",
            root.path().join("missing-python"),
        )
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout).lines().collect::<Vec<_>>(),
        ["{", "  \"candidates\": []", "}"]
    );
    assert!(!cwd.join(".git/oah").exists());
    let out = oah_command(
        root.path(),
        root.path(),
        &["skills", "candidates", "--design=invalid"],
    )
    .env("PATH", root.path())
    .env("OAH_WORKER", "1")
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(text(&out.stderr).starts_with("OAH_SKILLS_WORKER_REFUSED:"));
    for flag in ["--installed", "--user"] {
        let out = oah_command(root.path(), &cwd, &["skills", "list", flag, "--json"])
            .env(
                "OPEN_AGENT_HARNESS_PYTHON",
                root.path().join("missing-python"),
            )
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout).trim(), "[]");
    }
    for (args, expected) in [
        (
            &["skills", "--help"][..],
            "usage: oah skills [-h] <subcommand>",
        ),
        (
            &["skills", "list", "--help"][..],
            "usage: oah skills list [-h] [--json]",
        ),
        (
            &["skills", "install", "--help"][..],
            "usage: oah skills install [-h] [--all]",
        ),
        (
            &["skills", "candidates", "--help"][..],
            "usage: oah skills candidates [-h] [--design P/D]",
        ),
    ] {
        let out = oah_command(root.path(), root.path(), args)
            .env("PATH", root.path())
            .env(
                "OPEN_AGENT_HARNESS_PYTHON",
                root.path().join("missing-python"),
            )
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert!(text(&out.stdout).starts_with(expected));
    }
}

#[test]
fn list_reports_project_and_user_copies_from_a_plain_working_folder() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let cwd = home.join("project");
    let args = ["skills", "list", "--installed", "--json"];
    let catalog = cwd.join("skills/catalog-only");
    fs::create_dir_all(&catalog).unwrap();
    fs::write(catalog.join("SKILL.md"), b"catalog entry").unwrap();

    let empty = oah_from(&home, &cwd, &args);
    assert_eq!(empty.status.code(), Some(0), "{}", text(&empty.stderr));
    assert_eq!(text(&empty.stdout).trim(), "[]");

    for path in [
        cwd.join(".claude/skills/tidy"),
        home.join(".agents/skills/tidy"),
        home.join(".codex/skills/legacy"),
        home.join(".config/opencode/skills/open"),
        home.join(".gemini/config/skills/gravity"),
    ] {
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("SKILL.md"), [0xff]).unwrap();
    }

    let out = oah_from(&home, &cwd, &args);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let actual: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let path = |parts: &[&str]| parts.iter().collect::<std::path::PathBuf>();
    assert_eq!(
        actual,
        serde_json::json!([
            {"name": "tidy", "engine": "claude", "compatible_agents": ["opencode", "copilot", "cursor"], "scope": "project", "location": path(&["~", "project", ".claude", "skills", "tidy"])},
            {"name": "tidy", "engine": "codex", "compatible_agents": ["opencode", "gemini", "copilot", "cursor"], "scope": "user", "location": path(&["~", ".agents", "skills", "tidy"])},
            {"name": "legacy", "engine": "codex", "compatible_agents": ["cursor"], "scope": "user", "location": path(&["~", ".codex", "skills", "legacy"])},
            {"name": "open", "engine": "opencode", "scope": "user", "location": path(&["~", ".config", "opencode", "skills", "open"])},
            {"name": "gravity", "engine": "antigravity", "scope": "user", "location": path(&["~", ".gemini", "config", "skills", "gravity"])}
        ])
    );
    let out = oah_from(&home, &cwd, &["skills", "list", "--installed"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let summary = text(&out.stdout);
    assert_eq!(summary.lines().count(), 5);
    assert!(summary.contains("[also: opencode, copilot, cursor]"));
    assert!(summary.contains("open (opencode, user)"));
    assert!(summary.contains("gravity (antigravity, user)"));
    assert!(!home.join("oah").exists());
}

#[test]
fn list_reports_a_blocked_skill_root_as_an_error() {
    for file in [
        ".agents/skills",
        ".agents",
        ".claude/skills",
        ".claude",
        "project/.agents/skills",
        "project/.agents",
        "project/.claude/skills",
        "project/.claude",
    ] {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("project");
        fs::create_dir(&cwd).unwrap();
        let relative: std::path::PathBuf = file.split('/').collect();
        let blocked = home.path().join(&relative);
        fs::create_dir_all(blocked.parent().unwrap()).unwrap();
        fs::write(blocked, b"not a directory").unwrap();

        let out = oah_from(
            home.path(),
            &cwd,
            &["skills", "list", "--installed", "--json"],
        );

        assert_eq!(out.status.code(), Some(69), "{file}: {}", text(&out.stdout));
        let actual: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(actual["error"]["code"], "OAH_FILE_IO", "{file}");
        let message = actual["error"]["message"].as_str().unwrap();
        assert!(message.contains(relative.to_str().unwrap()), "{message}");
    }
}

#[test]
fn list_keeps_valid_skills_when_an_optional_path_is_a_file() {
    for file in [
        "project/.opencode",
        "project/.opencode/skills",
        ".codex/skills",
        ".cursor",
        ".cursor/skills",
        ".config",
    ] {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("project");
        fs::create_dir(&cwd).unwrap();
        for skill in [".agents/skills/keep", ".gemini/config/skills/seen"] {
            let folder = home.path().join(skill);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("SKILL.md"), b"# Skill").unwrap();
        }
        let blocked = home.path().join(file);
        fs::create_dir_all(blocked.parent().unwrap()).unwrap();
        fs::write(blocked, b"regular file").unwrap();

        let out = oah_from(
            home.path(),
            &cwd,
            &["skills", "list", "--installed", "--json"],
        );
        assert_eq!(out.status.code(), Some(0), "{file}: {}", text(&out.stdout));
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
        let names: Vec<_> = rows.iter().map(|row| row["name"].as_str()).collect();
        assert_eq!(names, [Some("keep"), Some("seen")], "{file}");
    }
}

#[cfg(any(unix, windows))]
#[test]
fn list_uses_only_user_scope_when_the_working_folder_resolves_to_home() {
    use oah_core::fsx::links::{NativeLinker, SystemLinker};

    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let alias = root.path().join("home-alias");
    for folder in [".claude", ".agents"] {
        let skill = home.join(folder).join("skills/tidy");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), [0xff]).unwrap();
    }
    SystemLinker.link(&home, &alias, &home).unwrap();

    for configured_home in [&home, &alias] {
        let out = oah_from(
            configured_home,
            &home,
            &["skills", "list", "--installed", "--json"],
        );
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let actual: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let path = |engine| Path::new("~").join(engine).join("skills").join("tidy");
        assert_eq!(
            actual,
            serde_json::json!([
                {"name": "tidy", "engine": "claude", "compatible_agents": ["opencode", "cursor"], "scope": "user", "location": path(".claude")},
                {"name": "tidy", "engine": "codex", "compatible_agents": ["opencode", "gemini", "copilot", "cursor"], "scope": "user", "location": path(".agents")},
            ])
        );
    }
    assert!(!home.join("oah").exists());
}

#[cfg(target_os = "macos")]
mod install_reviewed {
    use super::{OAH_BIN, oah_command, text};
    use oah_core::app::{self, Session};
    use oah_core::dto::{ReviewOutcomeDto, ReviewReq, ReviewSpecDto};
    use oah_core::net::RecordingTransport;
    use oah_core::paths::Env;
    use oah_core::registry::github::Recorded;
    use oah_core::review::Store;
    use oah_core::tasks::{CancelToken, NoProgress};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};
    use std::sync::Arc;
    use std::time::SystemTime;

    const REPO: &str = "acme/skills";
    const SOURCE: &str = "skills/tidy";
    const BODY: &str = "---\r\nname: tidy\r\ndescription: Tidies notes\r\n---\r\nShort notes.\r\n";
    const REVISED_BODY: &str =
        "---\nname: tidy\ndescription: Tidies notes\n---\nKeep notes short.\n";
    const SUPPORT: &str = "Reference notes.\r\n";
    const COMMIT_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const COMMIT_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const COMMIT_C: &str = "cccccccccccccccccccccccccccccccccccccccc";

    struct Project {
        dir: tempfile::TempDir,
        home: PathBuf,
        project: PathBuf,
        bin: PathBuf,
    }

    impl Project {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let [home, project, bin] = ["home", "project", "bin"].map(|name| root.join(name));
            for path in [&home, &project, &bin] {
                fs::create_dir(path).unwrap();
            }
            let git = bin.join("git");
            fs::write(
                &git,
                b"#!/bin/sh\necho 'fatal: not a git repository' >&2\nexit 128\n",
            )
            .unwrap();
            fs::set_permissions(git, fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                dir,
                home,
                project,
                bin,
            }
        }

        fn review(&self, commit: &str, body: &str, warned: bool) -> ReviewOutcomeDto {
            self.review_from(REPO, commit, body, warned, None)
        }

        fn review_from(
            &self,
            repo: &str,
            commit: &str,
            body: &str,
            warned: bool,
            project: Option<&Path>,
        ) -> ReviewOutcomeDto {
            let fixture: Value = serde_json::from_str(include_str!(
                "../../../conformance/v0.4.0/review/record-mit-reviewed/input.json"
            ))
            .unwrap();
            let mut recorded = Recorded::new(repo, commit)
                .file(
                    "LICENSE",
                    fixture["upstream"]["files"]["LICENSE"].as_str().unwrap(),
                )
                .file("skills/tidy/SKILL.md", body)
                .file("skills/tidy/notes/source.txt", SUPPORT);
            if warned {
                recorded = recorded.file("skills/tidy/scripts/note.sh", "# fixture only\n");
            }
            let transport = Arc::new(RecordingTransport::new());
            recorded.script(&transport);
            let mut env = Env::new(&self.project).unwrap();
            env.set("HOME", &self.home);
            env.set("OAH_HOME", self.home.join("oah"));
            env.set("PATH", &self.bin);
            let session = Session::with_transport(env, transport);
            let cancel = CancelToken::new();
            let ctx = session.ctx(&cancel, &NoProgress);
            if let Some(project) = project {
                app::project_open(&ctx, project).unwrap();
            }
            app::review(
                &ctx,
                ReviewReq {
                    spec: ReviewSpecDto {
                        repo: repo.into(),
                        path: SOURCE.into(),
                        reference: None,
                    },
                    scope: None,
                    search_name: None,
                },
            )
            .unwrap()
        }

        fn set_project_license(&self, license: &str) {
            let config = self.project.join(".oah");
            fs::create_dir_all(&config).unwrap();
            fs::write(
                config.join("config.toml"),
                format!("[skills.review]\nlicense_allow = ['{license}']\n"),
            )
            .unwrap();
        }

        fn run(&self, from: &Path, args: &[&str]) -> Output {
            oah_command(&self.home, from, args)
                .env("PATH", &self.bin)
                .output()
                .unwrap()
        }

        fn install(&self, from: &Path, id: &str, agent: &str, flags: &[&str]) -> Output {
            let mut args = vec!["skills", "install-reviewed", id, "--agent", agent, "--json"];
            args.extend(flags);
            self.run(from, &args)
        }

        fn update(&self, installed: &str, review: &str, agent: &str, flags: &[&str]) -> Output {
            let mut args = Vec::from(update_args(installed, review, agent));
            args.push("--json");
            args.extend(flags);
            self.run(&self.project, &args)
        }

        fn assert_refused(&self, from: &Path, id: &str, flags: &[&str], code: &str) -> Value {
            let before = tree(self.dir.path());
            let result = shown(self.install(from, id, "claude", flags), 1);
            assert_eq!(result["error"]["code"], code, "{result}");
            assert_eq!(tree(self.dir.path()), before, "{code} changed the fixture");
            result["error"].clone()
        }
    }

    fn update_args<'a>(installed: &'a str, review: &'a str, agent: &'a str) -> [&'a str; 8] {
        [
            "skills",
            "update-reviewed",
            "--agent",
            agent,
            "--installed-review-id",
            installed,
            "--review-id",
            review,
        ]
    }

    fn shown(output: Output, code: i32) -> Value {
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}\n{}",
            text(&output.stdout),
            text(&output.stderr)
        );
        assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn tree(path: &Path) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
        let meta = fs::metadata(path).unwrap();
        let bytes = meta.is_file().then(|| fs::read(path).unwrap());
        let mut children =
            BTreeMap::from([(path.to_path_buf(), (meta.modified().unwrap(), bytes))]);
        if meta.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                children.extend(tree(&child.unwrap().path()));
            }
        }
        children
    }

    #[test]
    fn install_binds_the_project_receipt_and_retry_adds_no_writes() {
        let fixture = Project::new();
        let old = fixture.review(COMMIT_A, BODY, false);
        let review = fixture.review(COMMIT_B, BODY, false).record;
        let home = tree(&fixture.home);
        fixture.assert_refused(
            &fixture.project,
            &review.id,
            &[],
            "OAH_SKILLS_CONSENT_REQUIRED",
        );

        for (agent, folder) in [("claude", ".claude"), ("codex", ".agents")] {
            let run = || fixture.install(&fixture.project, &review.id, agent, &["--yes"]);
            assert_eq!(
                shown(run(), 0),
                json!({"status": "installed", "review_id": review.id})
            );
            let destination = fixture.project.join(folder).join("skills/tidy");
            assert_eq!(
                fs::read(destination.join("SKILL.md")).unwrap(),
                BODY.as_bytes()
            );
            assert_eq!(
                fs::read(destination.join("notes/source.txt")).unwrap(),
                SUPPORT.as_bytes()
            );
            if agent == "claude" {
                assert!(!fixture.project.join(".agents").exists());
            }
            let inventory = shown(
                fixture.run(
                    &fixture.project,
                    &["skills", "list", "--installed", "--json"],
                ),
                0,
            );
            let row = inventory
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["engine"] == agent)
                .unwrap();
            assert_eq!(row["scope"], "project");
            assert_eq!(
                row["managed"],
                json!({"review_id": review.id, "snapshot_id": review.source.snapshot,
                "repo": REPO, "path": SOURCE})
            );

            let before = tree(fixture.dir.path());
            assert_eq!(
                shown(run(), 0),
                json!({"status": "unchanged", "review_id": review.id})
            );
            assert_eq!(tree(fixture.dir.path()), before);
        }
        fixture.assert_refused(
            &fixture.project,
            &old.record.id,
            &["--yes"],
            "OAH_SKILL_DESTINATION_OCCUPIED",
        );
        assert_eq!(tree(&fixture.home), home);
    }

    #[test]
    fn install_refuses_an_unmanaged_destination_and_physical_home() {
        let fixture = Project::new();
        let review = fixture.review(COMMIT_A, BODY, false).record;
        let occupied = fixture.project.join(".claude/skills/tidy");
        fs::create_dir_all(&occupied).unwrap();
        fs::write(occupied.join("SKILL.md"), BODY).unwrap();
        fixture.assert_refused(
            &fixture.project,
            &review.id,
            &["--yes"],
            "OAH_SKILL_DESTINATION_OCCUPIED",
        );
        fixture.assert_refused(
            &fixture.home,
            &review.id,
            &["--yes"],
            "OAH_SKILL_HOME_SCOPE",
        );
    }

    #[test]
    fn update_publishes_the_reviewed_bytes_and_repeats_without_writes() {
        check_reviewed_update(false);
    }

    #[test]
    fn user_update_uses_the_default_policy_and_repeats_without_writes() {
        check_reviewed_update(true);
    }

    fn check_reviewed_update(user: bool) {
        let fixture = Project::new();
        let installed = fixture.review(COMMIT_A, BODY, false).record.id;
        let reviewed = fixture.review(COMMIT_B, REVISED_BODY, true);
        assert_eq!(reviewed.gate.result, "warn");
        let new = reviewed.record.id;
        let (root, other) = if user {
            fixture.set_project_license("Apache-2.0");
            (&fixture.home, &fixture.project)
        } else {
            (&fixture.project, &fixture.home)
        };
        let untouched = tree(other);
        let scope: &[&str] = if user { &["--user"] } else { &[] };
        let yes = [scope, &["--yes"]].concat();
        let acknowledged = [scope, &["--acknowledge-warnings"]].concat();
        let approved = [scope, &["--yes", "--acknowledge-warnings"]].concat();
        for (agent, dir) in [("claude", ".claude"), ("codex", ".agents")] {
            shown(
                fixture.install(&fixture.project, &installed, agent, &yes),
                0,
            );
            let before = tree(fixture.dir.path());
            for (flags, code) in [
                (&yes, "OAH_SKILL_APPROVAL_REQUIRED"),
                (&acknowledged, "OAH_SKILLS_CONSENT_REQUIRED"),
            ] {
                let refusal = shown(fixture.update(&installed, &new, agent, flags), 1);
                assert_eq!(refusal["error"]["code"], code, "{refusal}");
                assert_eq!(tree(fixture.dir.path()), before);
            }
            assert_eq!(
                shown(fixture.update(&installed, &new, agent, &approved), 0),
                json!({"status": "updated", "review_id": new})
            );
            let destination = root.join(dir).join("skills/tidy");
            for (file, contents) in [
                ("SKILL.md", REVISED_BODY),
                ("notes/source.txt", SUPPORT),
                ("scripts/note.sh", "# fixture only\n"),
            ] {
                assert_eq!(
                    fs::read(destination.join(file)).unwrap(),
                    contents.as_bytes()
                );
            }
            let after = tree(fixture.dir.path());
            for expected in [&installed, &new] {
                assert_eq!(
                    shown(fixture.update(expected, &new, agent, &approved), 0),
                    json!({"status": "unchanged", "review_id": new})
                );
                assert_eq!(tree(fixture.dir.path()), after);
            }
        }
        assert_eq!(tree(other), untouched);
    }

    #[test]
    fn user_update_refuses_wrong_evidence_and_unmanaged_targets_without_writes() {
        let fixture = Project::new();
        let older = fixture.review(COMMIT_A, BODY, false).record.id;
        let installed = fixture.review(COMMIT_B, BODY, false).record.id;
        let new = fixture.review(COMMIT_C, REVISED_BODY, false).record;
        let foreign = fixture
            .review_from("elsewhere/skills", COMMIT_C, REVISED_BODY, false, None)
            .record;
        let blocked = fixture.review(
            COMMIT_C,
            &format!("{REVISED_BODY}\n<!-- oah fixture -->\n"),
            false,
        );
        assert_eq!(blocked.gate.result, "block");
        fixture.set_project_license("MIT");
        let project =
            fixture.review_from(REPO, COMMIT_C, REVISED_BODY, false, Some(&fixture.project));
        shown(
            fixture.install(&fixture.project, &installed, "claude", &["--user", "--yes"]),
            0,
        );
        let refuse = |expected: &str, review: &str, agent: &str, code: &str| {
            let before = tree(fixture.dir.path());
            let result = shown(
                fixture.update(
                    expected,
                    review,
                    agent,
                    &["--user", "--yes", "--acknowledge-warnings"],
                ),
                1,
            );
            assert_eq!(result["error"]["code"], code, "{result}");
            if matches!(
                code,
                "OAH_SKILL_REVIEW_MISSING"
                    | "OAH_SKILL_REVIEW_INVALID"
                    | "OAH_SKILL_INSTALL_BLOCKED"
            ) {
                assert_eq!(
                    result["error"]["hint"].as_str(),
                    oah_core::error::UserSkillError::LicensePolicy.hint()
                );
            }
            assert_eq!(
                tree(fixture.dir.path()),
                before,
                "{code} changed the fixture"
            );
        };
        refuse(&older, &new.id, "claude", "OAH_SKILL_REVISION_STALE");
        refuse("missing", &new.id, "claude", "OAH_SKILL_RECEIPT_INVALID");
        refuse(&installed, "missing", "claude", "OAH_SKILL_REVIEW_MISSING");
        refuse(
            &installed,
            &foreign.id,
            "claude",
            "OAH_SKILL_SOURCE_MISMATCH",
        );
        refuse(
            &installed,
            &blocked.record.id,
            "claude",
            "OAH_SKILL_INSTALL_BLOCKED",
        );
        refuse(
            &installed,
            &project.record.id,
            "claude",
            "OAH_SKILL_INSTALL_BLOCKED",
        );
        refuse(&installed, &new.id, "codex", "OAH_SKILL_REVISION_STALE");
        let unmanaged = fixture.home.join(".agents/skills/tidy");
        fs::create_dir_all(&unmanaged).unwrap();
        fs::write(unmanaged.join("SKILL.md"), BODY).unwrap();
        refuse(
            &installed,
            &new.id,
            "codex",
            "OAH_SKILL_DESTINATION_OCCUPIED",
        );

        let store = Store::new(&fixture.home.join("oah/state"));
        let snapshot = new.source.snapshot.strip_prefix("sha256:").unwrap();
        fs::remove_file(store.snapshots_dir().join(format!("{snapshot}.json"))).unwrap();
        refuse(&installed, &new.id, "claude", "OAH_SKILL_REVIEW_INVALID");
    }

    #[test]
    fn update_refuses_stale_and_foreign_reviews_unmanaged_destinations_and_blocks() {
        let fixture = Project::new();
        let older = fixture.review(COMMIT_A, BODY, false).record.id;
        let installed = fixture.review(COMMIT_B, BODY, false).record.id;
        let new = fixture.review(COMMIT_C, REVISED_BODY, false).record.id;
        let foreign = fixture
            .review_from("elsewhere/skills", COMMIT_C, REVISED_BODY, false, None)
            .record
            .id;
        let unmanaged = fixture.project.join(".agents/skills/tidy");
        fs::create_dir_all(&unmanaged).unwrap();
        fs::write(unmanaged.join("SKILL.md"), BODY).unwrap();
        shown(
            fixture.install(&fixture.project, &installed, "claude", &["--yes"]),
            0,
        );
        let approved = ["--yes", "--acknowledge-warnings"];
        let assert_refusal = |expected: &str, target: &str, agent: &str, code: &str| {
            let before = tree(fixture.dir.path());
            let refusal = shown(fixture.update(expected, target, agent, &approved), 1);
            assert_eq!(refusal["error"]["code"], code, "{refusal}");
            assert_eq!(tree(fixture.dir.path()), before);
        };
        assert_refusal(&older, &new, "claude", "OAH_SKILL_REVISION_STALE");
        assert_refusal(&installed, &foreign, "claude", "OAH_SKILL_SOURCE_MISMATCH");
        assert_refusal(&installed, &new, "codex", "OAH_SKILL_DESTINATION_OCCUPIED");
        let mut args = Vec::from(update_args(&installed, &new, "claude"));
        args.extend(["--json", "--yes"]);
        let before = tree(fixture.dir.path());
        let refusal = shown(fixture.run(&fixture.home, &args), 1);
        assert_eq!(refusal["error"]["code"], "OAH_SKILL_HOME_SCOPE");
        assert_eq!(tree(fixture.dir.path()), before);
        assert_eq!(
            shown(fixture.update(&installed, &new, "claude", &approved), 0)["status"],
            "updated"
        );
        assert_refusal(&older, &new, "claude", "OAH_SKILL_REVISION_STALE");
        fixture.set_project_license("Apache-2.0");
        assert_refusal(&new, &installed, "claude", "OAH_SKILL_INSTALL_BLOCKED");
    }

    #[test]
    fn update_refuses_an_edit_during_consent_and_accepts_a_fresh_confirmation() {
        check_update_consent(false);
    }

    #[test]
    fn user_update_rechecks_the_selected_skill_after_consent() {
        check_update_consent(true);
    }

    fn check_update_consent(user: bool) {
        let fixture = Project::new();
        let installed = fixture.review(COMMIT_A, BODY, false).record.id;
        let new = fixture.review(COMMIT_B, REVISED_BODY, false).record.id;
        let mut args = Vec::from(update_args(&installed, &new, "claude"));
        let (root, scope, flags) = if user {
            args.push("--user");
            (&fixture.home, "user", &["--yes", "--user"][..])
        } else {
            (&fixture.project, "project", &["--yes"][..])
        };
        shown(
            fixture.install(&fixture.project, &installed, "claude", flags),
            0,
        );
        let skill = root.join(".claude/skills/tidy/SKILL.md");
        let respond = |answer: &str, during_prompt: &dyn Fn(), code: i32, message: &str| {
            let mut child = Command::new("/usr/bin/script")
                .args(["-q", "/dev/null", OAH_BIN])
                .args(&args)
                .env_clear()
                .env("HOME", &fixture.home)
                .env("OAH_HOME", fixture.home.join("oah"))
                .env("PATH", &fixture.bin)
                .current_dir(&fixture.project)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap());
            let mut prompt = Vec::new();
            output.read_until(b']', &mut prompt).unwrap();
            let prompt = text(&prompt);
            assert!(
                prompt.contains(&format!(
                    ".claude/skills/tidy from review {installed} to {new}? [y/N]"
                )),
                "{prompt}"
            );
            if user {
                assert!(prompt.contains("~/.claude/skills/tidy"), "{prompt}");
            }
            during_prompt();
            let before = tree(fixture.dir.path());
            input.write_all(answer.as_bytes()).unwrap();
            let mut result = String::new();
            output.read_to_string(&mut result).unwrap();
            assert_eq!(child.wait().unwrap().code(), Some(code), "{result}");
            assert!(result.contains(message), "{result}");
            if code == 0 {
                assert!(
                    result.contains(&format!("{new} (claude, {scope})")),
                    "{result}"
                );
            } else {
                assert_eq!(tree(fixture.dir.path()), before);
            }
        };
        respond("n\n", &|| {}, 1, "OAH_SKILLS_DECLINED");
        respond(
            "y\n",
            &|| fs::write(&skill, "local notes\n").unwrap(),
            1,
            "OAH_SKILL_ACQUISITION_CHANGED",
        );
        assert_eq!(fs::read(&skill).unwrap(), b"local notes\n");
        fs::write(&skill, BODY).unwrap();
        if user {
            let replace_home = || {
                let saved = fixture.dir.path().join("original-home");
                fs::rename(&fixture.home, &saved).unwrap();
                fs::create_dir(&fixture.home).unwrap();
                fs::rename(saved.join("oah"), fixture.home.join("oah")).unwrap();
                shown(
                    fixture.install(&fixture.project, &installed, "claude", flags),
                    0,
                );
            };
            respond("y\n", &replace_home, 1, "OAH_SKILL_PATH_UNSAFE");
        }
        respond("y\n", &|| {}, 0, "OAH_SKILL_UPDATE updated");
        assert_eq!(fs::read(skill).unwrap(), REVISED_BODY.as_bytes());
    }

    #[test]
    fn install_refuses_missing_evidence_and_requires_separate_warning_acknowledgement() {
        let fixture = Project::new();
        let warned = fixture.review(COMMIT_A, BODY, true);
        assert_eq!(warned.gate.result, "warn");
        let id = &warned.record.id;
        let approve = &["--yes", "--acknowledge-warnings"];
        fixture.assert_refused(
            &fixture.project,
            id,
            &["--yes"],
            "OAH_SKILL_APPROVAL_REQUIRED",
        );
        fixture.assert_refused(
            &fixture.project,
            id,
            &["--acknowledge-warnings"],
            "OAH_SKILLS_CONSENT_REQUIRED",
        );
        fixture.set_project_license("Apache-2.0");
        fixture.assert_refused(&fixture.project, id, approve, "OAH_SKILL_INSTALL_BLOCKED");
        fs::remove_file(fixture.project.join(".oah/config.toml")).unwrap();

        let broken = fixture.review(COMMIT_B, BODY, false).record;
        let store = Store::new(&fixture.home.join("oah/state"));
        let snapshot = broken.source.snapshot.strip_prefix("sha256:").unwrap();
        fs::remove_file(store.snapshots_dir().join(format!("{snapshot}.json"))).unwrap();
        fixture.assert_refused(
            &fixture.project,
            &broken.id,
            approve,
            "OAH_SKILL_REVIEW_INVALID",
        );
        fixture.assert_refused(
            &fixture.project,
            "missing-review",
            approve,
            "OAH_SKILL_REVIEW_MISSING",
        );

        let result = shown(fixture.install(&fixture.project, id, "claude", approve), 0);
        assert_eq!(result, json!({"status": "installed", "review_id": id}));
        assert_eq!(
            fs::read(fixture.project.join(".claude/skills/tidy/scripts/note.sh")).unwrap(),
            b"# fixture only\n"
        );
    }

    #[test]
    fn user_install_uses_only_the_selected_home_folder_and_refuses_other_revisions() {
        let fixture = Project::new();
        let earlier = fixture.review(COMMIT_A, BODY, false).record;
        let later = fixture.review(COMMIT_B, REVISED_BODY, false).record;
        fixture.set_project_license("Apache-2.0");
        let project = tree(&fixture.project);
        let approved = ["--user", "--yes"];

        for (cwd, agent, folder, review, body, other) in [
            (&fixture.home, "claude", ".claude", &earlier, BODY, &later),
            (
                &fixture.project,
                "codex",
                ".agents",
                &later,
                REVISED_BODY,
                &earlier,
            ),
        ] {
            let run = || fixture.install(cwd, &review.id, agent, &approved);
            assert_eq!(
                shown(run(), 0),
                json!({"status": "installed", "review_id": review.id})
            );
            let destination = fixture.home.join(folder).join("skills/tidy");
            assert_eq!(
                fs::read(destination.join("SKILL.md")).unwrap(),
                body.as_bytes()
            );
            assert_eq!(
                fs::read(destination.join("notes/source.txt")).unwrap(),
                SUPPORT.as_bytes()
            );
            if agent == "claude" {
                assert!(!fixture.home.join(".agents").exists());
            }
            let inventory = shown(
                fixture.run(
                    &fixture.project,
                    &["skills", "list", "--installed", "--json"],
                ),
                0,
            );
            let row = inventory
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["engine"] == agent)
                .unwrap();
            assert_eq!(row["scope"], "user");
            assert_eq!(
                row["managed"],
                json!({"review_id": review.id, "snapshot_id": review.source.snapshot,
                "repo": REPO, "path": SOURCE})
            );

            let before = tree(fixture.dir.path());
            assert_eq!(
                shown(run(), 0),
                json!({"status": "unchanged", "review_id": review.id})
            );
            assert_eq!(tree(fixture.dir.path()), before, "repeat wrote files");
            let refusal = shown(fixture.install(cwd, &other.id, agent, &approved), 1);
            assert_eq!(
                refusal["error"]["code"], "OAH_SKILL_DESTINATION_OCCUPIED",
                "{refusal}"
            );
            assert_eq!(
                tree(fixture.dir.path()),
                before,
                "refused revision wrote files"
            );
        }
        assert_eq!(tree(&fixture.project), project);
    }

    #[test]
    fn user_install_refuses_an_unmanaged_destination() {
        let fixture = Project::new();
        let review = fixture.review(COMMIT_A, BODY, false).record;
        let occupied = fixture.home.join(".claude/skills/tidy");
        fs::create_dir_all(&occupied).unwrap();
        fs::write(occupied.join("SKILL.md"), "An unmanaged local skill.\n").unwrap();
        fixture.assert_refused(
            &fixture.project,
            &review.id,
            &["--user", "--yes"],
            "OAH_SKILL_DESTINATION_OCCUPIED",
        );
        assert!(!fixture.home.join(".oah/user-skills-v1").exists());
    }

    #[test]
    fn user_install_requires_consent_and_a_separate_warning_acknowledgement() {
        let fixture = Project::new();
        let review = fixture.review(COMMIT_A, BODY, true);
        assert_eq!(review.gate.result, "warn");
        let id = &review.record.id;
        let consent = fixture.assert_refused(
            &fixture.home,
            id,
            &["--user", "--acknowledge-warnings"],
            "OAH_SKILLS_CONSENT_REQUIRED",
        );
        assert!(
            consent["message"]
                .as_str()
                .unwrap()
                .contains("your home folder at ~/.claude/skills/tidy?")
        );
        fixture.assert_refused(
            &fixture.home,
            id,
            &["--user", "--yes"],
            "OAH_SKILL_APPROVAL_REQUIRED",
        );
        let approved = ["--user", "--yes", "--acknowledge-warnings"];
        assert_eq!(
            shown(fixture.install(&fixture.home, id, "claude", &approved), 0),
            json!({"status": "installed", "review_id": id})
        );
        assert_eq!(
            fs::read(fixture.home.join(".claude/skills/tidy/scripts/note.sh")).unwrap(),
            b"# fixture only\n"
        );
    }

    #[test]
    fn user_and_project_installs_each_enforce_their_review_policy() {
        let fixture = Project::new();
        let user = fixture.review(COMMIT_A, BODY, false).record;
        fixture.set_project_license("MIT");
        let project = fixture
            .review_from(REPO, COMMIT_A, BODY, false, Some(&fixture.project))
            .record;
        assert_ne!(user.id, project.id);
        let refusal = fixture.assert_refused(
            &fixture.project,
            &project.id,
            &["--user", "--yes"],
            "OAH_SKILL_INSTALL_BLOCKED",
        );
        assert!(
            refusal["message"]
                .as_str()
                .unwrap()
                .contains("your user skills, which follow OAH's default list")
        );
        fixture.assert_refused(
            &fixture.project,
            &user.id,
            &["--yes"],
            "OAH_SKILL_INSTALL_BLOCKED",
        );
        let home = tree(&fixture.home);
        assert_eq!(
            shown(
                fixture.install(&fixture.project, &project.id, "claude", &["--yes"]),
                0
            ),
            json!({"status": "installed", "review_id": project.id})
        );
        assert_eq!(tree(&fixture.home), home);
    }

    #[test]
    fn user_install_rechecks_the_destination_after_interactive_consent() {
        let fixture = Project::new();
        let review = fixture.review(COMMIT_A, BODY, false).record;
        let mut child = Command::new("/usr/bin/script")
            .args(["-q", "/dev/null", OAH_BIN])
            .args([
                "skills",
                "install-reviewed",
                &review.id,
                "--agent",
                "claude",
                "--user",
            ])
            .env_clear()
            .env("HOME", &fixture.home)
            .env("OAH_HOME", fixture.home.join("oah"))
            .env("PATH", &fixture.bin)
            .current_dir(&fixture.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut prompt = Vec::new();
        output.read_until(b']', &mut prompt).unwrap();
        assert!(text(&prompt).contains("your home folder at ~/.claude/skills/tidy? [y/N]"));

        symlink(&fixture.project, fixture.home.join(".claude")).unwrap();
        let before = tree(fixture.dir.path());
        input.write_all(b"y\n").unwrap();
        let mut refusal = String::new();
        output.read_to_string(&mut refusal).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(1), "{refusal}");
        assert!(refusal.contains("OAH_SKILL_PATH_UNSAFE"), "{refusal}");
        assert_eq!(tree(fixture.dir.path()), before);
    }
}
