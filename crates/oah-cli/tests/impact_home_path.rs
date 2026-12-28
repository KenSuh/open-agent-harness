use std::fs;
use std::process::Command;

#[test]
fn impact_file_and_changed_since_queries_work_for_repos_under_home_dir() {
    let dir = tempfile::tempdir().unwrap();
    let home = oah_core::paths::canonical_folder(dir.path()).unwrap();
    // Place the repository *inside* HOME so ProjectDto.root is shortened to `~/Projects/sample`.
    let repo = home.join("Projects").join("sample");
    let src = repo.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("alpha.ts"), b"export const alpha = 1;\n").unwrap();
    fs::write(
        src.join("consumer.ts"),
        b"import { alpha } from './alpha';\nconsole.log(alpha);\n",
    )
    .unwrap();

    let env_path = std::env::var_os("PATH").unwrap();
    let git_null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let command = |program: &str| {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", &env_path)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", git_null)
            .current_dir(&repo);
        #[cfg(windows)]
        {
            for key in ["SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "TEMP", "TMP"] {
                if let Some(val) = std::env::var_os(key) {
                    command.env(key, val);
                }
            }
        }
        command
    };

    assert!(
        command("git")
            .args(["init", "-q", "-b", "main"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        command("git")
            .args(["add", "."])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        command("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["commit", "-qm", "initial"])
            .status()
            .unwrap()
            .success()
    );

    // Second commit so `--changed-since HEAD~1` resolves cleanly.
    fs::write(src.join("alpha.ts"), b"export const alpha = 2;\n").unwrap();
    assert!(
        command("git")
            .args(["add", "src/alpha.ts"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        command("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["commit", "-qm", "update alpha"])
            .status()
            .unwrap()
            .success()
    );

    let oah = |args: &[&str]| {
        command(env!("CARGO_BIN_EXE_oah"))
            .args(args)
            .output()
            .unwrap()
    };

    let built = oah(&["impact", "build"]);
    let built_out = String::from_utf8_lossy(&built.stdout);
    let built_err = String::from_utf8_lossy(&built.stderr);
    assert!(
        built.status.success(),
        "impact build failed: stdout={built_out} stderr={built_err}"
    );

    // 1. Relative file target query
    let rel = oah(&["impact", "--no-rerank", "--offline", "src/alpha.ts"]);
    let rel_out = String::from_utf8_lossy(&rel.stdout);
    let rel_err = String::from_utf8_lossy(&rel.stderr);
    assert!(
        rel.status.success(),
        "relative target query failed: stdout={rel_out} stderr={rel_err}"
    );
    assert!(rel_out.contains("src/consumer.ts"), "{rel_out}");

    // 2. Absolute file target query
    let abs_path = src.join("alpha.ts");
    let abs_str = abs_path.to_str().unwrap();
    let abs = oah(&["impact", "--no-rerank", "--offline", abs_str]);
    let abs_out = String::from_utf8_lossy(&abs.stdout);
    let abs_err = String::from_utf8_lossy(&abs.stderr);
    assert!(
        abs.status.success(),
        "absolute target query failed: stdout={abs_out} stderr={abs_err}"
    );
    assert!(abs_out.contains("src/consumer.ts"), "{abs_out}");

    // 3. `--changed-since HEAD~1` query
    let since = oah(&[
        "impact",
        "--no-rerank",
        "--offline",
        "--changed-since",
        "HEAD~1",
    ]);
    let since_out = String::from_utf8_lossy(&since.stdout);
    let since_err = String::from_utf8_lossy(&since.stderr);
    assert!(
        since.status.success(),
        "--changed-since HEAD~1 failed: stdout={since_out} stderr={since_err}"
    );
    assert!(since_out.contains("src/consumer.ts"), "{since_out}");
}
