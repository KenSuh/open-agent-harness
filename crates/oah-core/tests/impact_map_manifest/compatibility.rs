use super::*;

fn git_observation(repo: &Repo) -> [Vec<u8>; 2] {
    [
        success(repo.run_git(["--no-optional-locks", "ls-files", "-s", "-z"])),
        success(repo.run_git([
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            "--ignore-submodules=all",
        ])),
    ]
}

fn commit_normalized_crlf(repo: &Repo, name: &str) {
    put(&repo.root, name, b"one\r\ntwo\r\n");
    repo.git(["-c", "core.autocrlf=true", "add", name]);
    repo.git([
        "-c",
        "core.autocrlf=true",
        "commit",
        "-qm",
        "LF index contents",
    ]);
    set_modified(&repo.root.join(name), std::time::UNIX_EPOCH);
}

#[test]
fn diff_driver_attributes_preserve_the_index_listing_and_porcelain_status() {
    let mut repo = Repo::new("sha1").unwrap();
    repo.env.set("GIT_ATTR_NOSYSTEM", "1");
    put(&repo.root, "draft.doc", b"first\n");
    repo.git(["add", "draft.doc"]);
    repo.git(["commit", "-qm", "document"]);
    put(&repo.root, "draft.doc", b"modified\n");
    put(&repo.root, "next.pdf", b"staged\0data");
    repo.git(["add", "next.pdf"]);
    put(&repo.root, "notes.c++", b"untracked\n");
    let before = git_observation(&repo);

    put(
        &repo.root,
        ".git/info/attributes",
        b"*.doc diff=astextplain\r\n*.pdf diff=astextplain\r\n*.c++ diff=cpp\r\n",
    );
    let diff = success(repo.run_git(["check-attr", "diff", "--", "draft.doc"]));
    assert_eq!(
        std::str::from_utf8(&diff).unwrap().trim_end(),
        "draft.doc: diff: astextplain"
    );
    assert_eq!(git_observation(&repo), before);
}

#[test]
#[ignore = "requires the pinned 1.7.14 oracle"]
fn stock_line_endings_match_the_release_through_the_status_profile() {
    let mut repo = Repo::new("sha1").unwrap();
    let checkout = PathBuf::from(std::env::var_os("OAH_IMPACT_ORACLE").unwrap());
    commit_normalized_crlf(&repo, "tracked.txt");
    let disabled = repo.snapshot(&repo.root, None);
    assert_eq!(
        disabled["manifest"]["dirty"]["tracked.txt"],
        key(b"one\r\ntwo\r\n")
    );

    let profile = b"[core]\n autocrlf = true\n symlinks = false\n";
    let mut stock = profile.to_vec();
    stock.extend_from_slice(b" fscache = true\n[diff \"astextplain\"]\n textconv = astextplain\n");
    put(repo.env.cwd(), "stock.gitconfig", &stock);
    repo.env
        .set("GIT_CONFIG_SYSTEM", repo.env.cwd().join("stock.gitconfig"));
    repo.env.remove("GIT_CONFIG_NOSYSTEM");
    let released = oracle(&repo, &checkout, &repo.root, None, false);

    put(repo.env.cwd(), "projected.gitconfig", profile);
    repo.env.set(
        "GIT_CONFIG_GLOBAL",
        repo.env.cwd().join("projected.gitconfig"),
    );
    repo.env.remove("GIT_CONFIG_SYSTEM");
    repo.env.set("GIT_CONFIG_NOSYSTEM", "1");
    let projected = repo.snapshot(&repo.root, None);
    assert_eq!(projected, released);
    assert_eq!(projected["manifest"]["dirty"], json!({}));
    assert_eq!(
        projected["manifest"]["index"],
        disabled["manifest"]["index"]
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn clean_status_is_empty_and_objects_are_checked() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let mut repo = Repo::new("sha1").unwrap();
    let bin = repo.env.cwd().join("installed-bin");
    put(
        &bin,
        "git",
        br#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = status ]; then
        out="$("/usr/bin/dirname" "$0")/status"
        /usr/bin/git "$@" > "$out" || exit $?
        exec /bin/cat "$out"
    fi
done
exec /usr/bin/git "$@"
"#,
    );
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    repo.env.set(
        "PATH",
        std::env::join_paths([bin.clone(), PathBuf::from("/usr/bin")]).unwrap(),
    );
    let index = repo.root.join(".git/index");
    let before = (
        fs::read(&index).unwrap(),
        index.metadata().unwrap().modified().unwrap(),
    );
    repo.snapshot(&repo.root, None);
    assert_eq!(fs::metadata(bin.join("status")).unwrap().len(), 0);
    assert_eq!(
        before,
        (
            fs::read(&index).unwrap(),
            index.metadata().unwrap().modified().unwrap()
        )
    );
    assert!(!repo.root.join(".git/index.lock").exists());
    let oid = String::from_utf8(success(repo.run_git(["rev-parse", "HEAD:tracked.txt"]))).unwrap();
    let path = repo
        .root
        .join(".git/objects")
        .join(&oid[..2])
        .join(oid[2..].trim());
    let outside = repo.env.cwd().join("outside");
    fs::rename(&path, &outside).unwrap();
    symlink(&outside, &path).unwrap();
    let (session, id) = repo.open(&repo.root, None);
    assert_eq!(
        capture(&session.ctx(&CancelToken::new(), &NoProgress), &id, LEGACY).unwrap_err(),
        Error::UnsafePath
    );
}

fn fresh(repo: &Repo, root: &Path, case: &str) -> Value {
    let checkout = PathBuf::from(std::env::var_os("OAH_IMPACT_ORACLE").unwrap());
    let state = repo.env.cwd().join("saved state");
    put(&state, "keep", b"");
    let expected = oracle(repo, &checkout, root, Some(&state), true);
    let (session, id) = repo.open(root, Some(&state));
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let saved = impact_map_store::read(&session, &id).unwrap();
    let result = compare(&ctx, &id, LEGACY).unwrap();
    assert_eq!(result.saved.path, saved.path);
    assert_eq!(
        serde_json::to_value(result.current).unwrap(),
        expected,
        "{case}"
    );
    assert_eq!(result.decision, Decision::Fresh, "{case}");
    eprintln!("matched fresh {case}");
    expected
}

#[test]
#[ignore = "requires the pinned 1.7.14 writer"]
fn caller_exclusions_and_local_precedence() {
    let mut repo = Repo::new("sha1").unwrap();
    let home = repo.env.cwd().join("home");
    repo.env.remove("GIT_CONFIG_GLOBAL");
    put(
        &home,
        ".config/git/ignore",
        b"**/.claude/settings.local.json\n",
    );
    put(&repo.root, ".claude/settings.local.json", b"{}");
    put(&repo.root, "visible.txt", b"keep");
    let default = fresh(&repo, &repo.root, "default user ignore");
    assert_eq!(
        default["manifest"]["untracked"],
        json!({"visible.txt":key(b"keep")})
    );

    let xdg = repo.env.cwd().join("custom xdg");
    repo.env.set("XDG_CONFIG_HOME", &xdg);
    put(&xdg, "git/ignore", b"visible.txt\n");
    fresh(&repo, &repo.root, "XDG ignore");
    put(&xdg, "git/config", b"[core]\n excludesFile = ~/other\n");
    put(&home, "other", b"*.json\n");
    fresh(&repo, &repo.root, "XDG config");
    put(&home, ".gitconfig", b"[core]\n excludesFile = ~/user ignore\n[filter \"fixture\"]\n clean = exit 42\n required = true\n");
    put(&home, "user ignore", b"*.txt\n!visible.txt\n");
    put(&repo.root, ".gitattributes", b"*.txt filter=fixture\n");
    put(&repo.root, "tracked.txt", b"changed\n");
    put(&repo.root, "hidden.txt", b"hidden");
    let custom = fresh(
        &repo,
        &repo.root,
        "home config overrides XDG, filter disabled",
    );
    assert!(custom["inputs"].get("hidden.txt").is_none());
    assert!(custom["inputs"].get("visible.txt").is_some());
    repo.env.set("GIT_CONFIG_GLOBAL", xdg.join("git/config"));
    fresh(
        &repo,
        &repo.root,
        "explicit caller config replaces home config",
    );
    repo.env.remove("GIT_CONFIG_GLOBAL");
    repo.git(["config", "core.excludesFile", NULL]);
    assert!(
        fresh(&repo, &repo.root, "local null override")["inputs"]
            .get("hidden.txt")
            .is_some()
    );
}

#[test]
fn refuses_unsupported_caller_settings_and_bad_config_parent() {
    let mut repo = Repo::new("sha1").unwrap();
    let home = repo.env.cwd().join("home");
    repo.env.remove("GIT_CONFIG_GLOBAL");
    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    for config in [
        "[include]\n path = other\n",
        "[core]\n attributesFile = ~/attrs\n",
        "[core]\n excludesFile = relative\n",
    ] {
        put(&home, ".gitconfig", config.as_bytes());
        assert_eq!(
            compare(&ctx, &id, LEGACY).unwrap_err(),
            Error::UnsafeGitConfig
        );
    }
    fs::remove_file(home.join(".gitconfig")).unwrap();
    put(&home, ".config/git/attributes", b"*.txt text\n");
    assert_eq!(
        compare(&ctx, &id, LEGACY).unwrap_err(),
        Error::UnsafeGitConfig
    );
    fs::remove_file(home.join(".config/git/attributes")).unwrap();
    put(&repo.root, ".oah", b"file");
    assert_eq!(capture(&ctx, &id, LEGACY).unwrap_err(), Error::Config);
    fs::remove_file(repo.root.join(".oah")).unwrap();
    repo.env.remove("GIT_CONFIG_NOSYSTEM");
    repo.env.set("GIT_CONFIG_SYSTEM", home.join("system.conf"));
    let (session, id) = repo.open(&repo.root, None);
    assert_eq!(
        compare(&session.ctx(&cancel, &NoProgress), &id, LEGACY).unwrap_err(),
        Error::UnsafeGitConfig
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires the pinned 1.7.14 writer"]
fn local_git_names_and_relative_worktrees() {
    let repo = Repo::new("sha1").unwrap();
    repo.git(["checkout", "-qb", "feature/aux"]);
    put(&repo.root, "con/aux.py", b"clean");
    repo.git(["add", "."]);
    repo.git(["commit", "-qm", "macOS names"]);
    fresh(&repo, &repo.root, "loose ref and clean tracked basename");
    repo.git(["pack-refs", "--all"]);
    put(&repo.root, "con/aux.py", b"dirty");
    put(&repo.root, "a|b", b"untracked");
    put(&repo.root, ".oah/tasks/nul/GATES.md", b"ledger");
    fresh(
        &repo,
        &repo.root,
        "packed ref and local dirty, untracked and ledger names",
    );
    for name in [
        "aux",
        "con",
        "nul",
        "com1",
        "lpt1.d",
        "a|b",
        "x<y",
        "q\"r",
        "zw\u{200d}j",
        "Aux.backup",
        "plain-name",
    ] {
        let path = repo.env.cwd().join(name);
        repo.git(["worktree", "add", "--detach", path.to_str().unwrap()]);
        fresh(&repo, &path, name);
    }
    let path = repo.env.cwd().join("relative");
    let help = repo.run_git(["worktree", "add", "-h"]);
    if [help.stdout, help.stderr]
        .concat()
        .windows(14)
        .any(|w| w == b"relative-paths")
    {
        repo.git([
            "worktree",
            "add",
            "--relative-paths",
            "--detach",
            path.to_str().unwrap(),
        ]);
        fresh(&repo, &path, "relative worktree");
        fresh(&repo, &repo.root, "main with relative worktrees");
    }
}

#[test]
#[ignore = "requires the pinned 1.7.14 writer"]
fn literal_ledger_components() {
    let repo = Repo::new("sha1").unwrap();
    let tasks = repo.root.join(".oah/tasks");
    fs::create_dir(repo.root.join(".oah")).unwrap();

    let missing = fresh(&repo, &repo.root, "missing literal ledger component");
    assert_eq!(missing["manifest"]["ledgers"], json!({}));

    put(&repo.root, ".oah/tasks", b"a plain file");
    let file = fresh(&repo, &repo.root, "plain file at literal ledger component");
    assert_eq!(file["manifest"]["ledgers"], json!({}));
    fs::remove_file(&tasks).unwrap();

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::symlink;

        for (target, case) in [
            ("../tracked.txt", "file link at literal ledger component"),
            ("missing", "dangling link at literal ledger component"),
        ] {
            symlink(target, &tasks).unwrap();
            let linked = fresh(&repo, &repo.root, case);
            assert_eq!(linked["manifest"]["ledgers"], json!({}));
            fs::remove_file(&tasks).unwrap();
        }
    }

    put(&repo.root, ".oah/tasks/a/GATES.md", b"ledger");
    let folder = fresh(&repo, &repo.root, "directory at literal ledger component");
    assert_eq!(
        folder["manifest"]["ledgers"],
        json!({".oah/tasks/a/GATES.md": key(b"ledger")})
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires the pinned 1.7.14 writer"]
fn wildcard_unused_links() {
    use std::os::unix::fs::symlink;
    let repo = Repo::new("sha1").unwrap();
    put(&repo.root, ".oah/tasks/a/GATES.md", b"ledger");
    let tasks = repo.root.join(".oah/tasks");
    symlink(repo.root.join("tracked.txt"), tasks.join("notes.md")).unwrap();
    symlink("missing", tasks.join("dangling")).unwrap();
    fresh(&repo, &repo.root, "unused wildcard links");
    symlink("a", tasks.join("directory")).unwrap();
    let (session, id) = repo.open(&repo.root, None);
    assert_eq!(
        capture(&session.ctx(&CancelToken::new(), &NoProgress), &id, LEGACY).unwrap_err(),
        Error::UnsafePath
    );
}

#[test]
#[ignore = "requires the pinned 1.7.14 writer"]
fn refreshed_index_blobs_and_unmerged_entries() {
    use std::io::Write;
    use std::process::Stdio;
    for format in ["sha1", "sha256"] {
        let Some(mut repo) = Repo::new(format) else {
            continue;
        };
        put(&repo.root, "crlf.txt", b"crlf\r\n");
        repo.git(["add", "."]);
        repo.git(["commit", "-qm", "raw CRLF"]);
        repo.env.remove("GIT_CONFIG_GLOBAL");
        put(
            repo.env.cwd(),
            "home/.gitconfig",
            b"[core]\n autocrlf = true\n",
        );
        set_modified(&repo.root.join("crlf.txt"), std::time::UNIX_EPOCH);
        let user = fresh(&repo, &repo.root, "user autocrlf with CRLF index blob");
        assert_eq!(user["manifest"]["dirty"], json!({}));
        repo.git(["config", "core.autocrlf", "true"]);
        put(&repo.root, "crlf.txt", b"crlf\r\n");
        fresh(&repo, &repo.root, "local autocrlf with CRLF index blob");
        repo.git(["config", "core.autocrlf", "false"]);
        put(&repo.root, ".gitattributes", b"*.txt text=auto\n");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        std::os::unix::fs::symlink("tracked.txt", repo.root.join("clean-link")).unwrap();
        repo.git(["add", ".gitattributes"]);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        repo.git(["add", "clean-link"]);
        repo.git(["commit", "-qm", "text and link"]);
        put(&repo.root, "crlf.txt", b"crlf\r\n");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            fs::remove_file(repo.root.join("clean-link")).unwrap();
            std::os::unix::fs::symlink("tracked.txt", repo.root.join("clean-link")).unwrap();
        }
        set_modified(
            &repo.root.join(".git/index"),
            repo.root
                .join("crlf.txt")
                .metadata()
                .unwrap()
                .modified()
                .unwrap(),
        );
        let clean = fresh(&repo, &repo.root, "refreshed clean link and text=auto");
        assert_eq!(clean["manifest"]["dirty"], json!({}));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert_eq!(clean["manifest"]["excluded_paths"], json!(["clean-link"]));
        let oid =
            String::from_utf8(success(repo.run_git(["rev-parse", "HEAD:tracked.txt"]))).unwrap();
        let mut child = Command::new("git")
            .env_clear()
            .envs(repo.env.vars())
            .current_dir(&repo.root)
            .args(["update-index", "--index-info"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for stage in 1..=3 {
            writeln!(stdin, "100644 {} {stage}\tconflict.txt", oid.trim()).unwrap();
        }
        drop(stdin);
        assert!(child.wait().unwrap().success());
        put(&repo.root, "conflict.txt", b"unmerged\n");
        let current = fresh(&repo, &repo.root, "unmerged stages");
        assert_eq!(
            current["manifest"]["dirty"]["conflict.txt"],
            key(b"unmerged\n")
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_in_tree_state_mixed_prefix_and_null_device() {
    let mut repo = Repo::new("sha1").unwrap();
    repo.env.set("GIT_CONFIG_GLOBAL", "NUL");
    let state = repo.root.join("state");
    put(&state, "ignore", b"state");
    put(&repo.root, "state sibling/keep", b"keep");
    let verbatim = fs::canonicalize(&state).unwrap();
    let current = repo.snapshot(&repo.root, Some(&verbatim));
    assert_eq!(
        current["manifest"]["untracked"],
        json!({"state sibling/keep": key(b"keep")})
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires stock Git for Windows and the pinned 1.7.14 oracle"]
fn windows_stock_system_layers_match_the_pinned_release() {
    let mut repo = Repo::new("sha1").unwrap();
    repo.env.remove("GIT_CONFIG_GLOBAL");
    if let Some(data) = std::env::var_os("ProgramData") {
        repo.env.set("ProgramData", data);
    }
    let version = success(repo.run_git(["--version"]));
    assert!(String::from_utf8_lossy(&version).contains(".windows."));
    let checkout = PathBuf::from(std::env::var_os("OAH_IMPACT_ORACLE").unwrap());

    commit_normalized_crlf(&repo, "draft.doc");
    put(&repo.root, "untracked.pdf", b"ordinary PDF fixture");

    let admin_inputs = || {
        ["HEAD", "config", "index"].map(|name| {
            let path = repo.root.join(".git").join(name);
            (
                fs::read(&path).unwrap(),
                path.metadata().unwrap().modified().unwrap(),
            )
        })
    };
    let before = admin_inputs();
    let attrs_path = success(repo.run_git(["var", "GIT_ATTR_SYSTEM"]));
    let attrs_path = std::str::from_utf8(&attrs_path).unwrap().trim_end();
    let attr = success(repo.run_git(["check-attr", "diff", "--", "draft.doc"]));
    let attr = std::str::from_utf8(&attr).unwrap().trim_end();
    assert!(Path::new(attrs_path).is_file());
    assert_eq!(attr, "draft.doc: diff: astextplain");
    let with_attributes = git_observation(&repo);
    repo.env.set("GIT_ATTR_NOSYSTEM", "1");
    assert_eq!(git_observation(&repo), with_attributes);
    repo.env.remove("GIT_ATTR_NOSYSTEM");

    let without_config = repo.snapshot(&repo.root, None);
    assert_eq!(
        without_config,
        oracle(&repo, &checkout, &repo.root, None, false)
    );
    assert_eq!(
        without_config["manifest"]["dirty"]["draft.doc"],
        key(b"one\r\ntwo\r\n")
    );
    eprintln!("stock system attributes matched with system config disabled: {attrs_path}");

    repo.env.remove("GIT_CONFIG_NOSYSTEM");
    let setting = success(repo.run_git([
        "config",
        "--system",
        "--show-origin",
        "--get",
        "core.autocrlf",
    ]));
    let setting = std::str::from_utf8(&setting).unwrap().trim_end();
    let (_, value) = setting.rsplit_once('\t').unwrap();
    let with_config = repo.snapshot(&repo.root, None);
    assert_eq!(
        with_config,
        oracle(&repo, &checkout, &repo.root, None, false)
    );
    assert_eq!(
        with_config["manifest"]["index"],
        without_config["manifest"]["index"]
    );
    match value {
        "true" | "input" => assert!(with_config["manifest"]["dirty"].get("draft.doc").is_none()),
        "false" => assert_eq!(with_config, without_config),
        _ => panic!("unexpected stock core.autocrlf: {setting}"),
    }
    assert_eq!(admin_inputs(), before);
    assert!(!repo.root.join(".git/index.lock").exists());
    assert!(!repo.root.join(".git/oah").exists());
    eprintln!("stock system config matched in the Desktop environment: core.autocrlf {setting}");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn user_files_are_bounded_and_never_followed() {
    use std::os::unix::fs::symlink;
    let mut repo = Repo::new("sha1").unwrap();
    let home = repo.env.cwd().join("home");
    let config = home.join(".gitconfig");
    repo.env.set("GIT_CONFIG_GLOBAL", &config);
    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    symlink(repo.root.join("tracked.txt"), &config).unwrap();
    assert_eq!(
        capture(&ctx, &id, LEGACY).unwrap_err(),
        Error::UnsafeGitConfig
    );
    fs::remove_file(&config).unwrap();
    put(&home, ".gitconfig", b"[core]\n excludesFile = ~/ignore\n");
    symlink(repo.root.join("tracked.txt"), home.join("ignore")).unwrap();
    assert_eq!(
        capture(&ctx, &id, LEGACY).unwrap_err(),
        Error::UnsafeGitConfig
    );
    fs::remove_file(home.join("ignore")).unwrap();
    put(&home, "ignore", &vec![b' '; (1 << 20) + 1]);
    assert_eq!(capture(&ctx, &id, LEGACY).unwrap_err(), Error::Limit);
    put(
        &home,
        ".gitconfig",
        format!(
            "[core]\n excludesFile = {}/tracked.txt\n",
            repo.root.display()
        )
        .as_bytes(),
    );
    assert_eq!(
        capture(&ctx, &id, LEGACY).unwrap_err(),
        Error::UnsafeGitConfig
    );
}
