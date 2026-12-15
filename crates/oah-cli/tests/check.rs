use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(root: &Path, argv: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oah"))
        .args(["check"])
        .args(argv)
        .current_dir(root)
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .output()
        .unwrap()
}

fn success(root: &Path, argv: &[&str], detail: &str) {
    let out = run(root, argv);
    assert_eq!(out.status.code(), Some(0), "{argv:?}: {:?}", out);
    assert_eq!(
        out.stdout,
        format!("OAH_CHECK_OK {detail}\n").as_bytes(),
        "{argv:?}"
    );
    assert!(out.stderr.is_empty(), "{argv:?}: {:?}", out);
}

fn failure(root: &Path, argv: &[&str], code: i32, fragment: &str) {
    let out = run(root, argv);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(code), "{argv:?}: {stderr}");
    assert!(out.stdout.is_empty(), "{argv:?}: {:?}", out.stdout);
    assert!(stderr.contains(fragment), "{argv:?}: {stderr}");
    assert!(!stderr.contains("OAH_CHECK_OK"), "{argv:?}: {stderr}");
    if code == 1 {
        assert!(
            stderr.starts_with("OAH_CHECK_FAILED: "),
            "{argv:?}: {stderr}"
        );
    }
}

#[test]
fn paths_and_literals_preserve_success_lines_and_do_not_write() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::create_dir(root.join("docs")).unwrap();
    let bytes = "café line one\r\nline two\r\n".as_bytes();
    fs::write(root.join("docs/notes file.txt"), bytes).unwrap();
    fs::write(root.join("bad.txt"), b"\xff").unwrap();
    success(
        root,
        &["exists", "docs/", "./docs/notes file.txt", ""],
        "exists 3 path(s)",
    );
    success(
        root,
        &[
            "contains",
            "docs/notes file.txt",
            "café line one\r\nline two",
        ],
        "contains docs/notes file.txt",
    );
    success(
        root,
        &["absent", "docs/notes file.txt", "can't"],
        "absent \"can't\" in docs/notes file.txt",
    );
    success(root, &["absent", "missing", "--regex"], "absent missing");
    failure(
        root,
        &["exists", "missing", "also missing"],
        1,
        "missing, also missing",
    );
    failure(root, &["exists", "docs/notes file.txt/../.."], 1, "missing");
    failure(root, &["absent", "docs"], 1, "exists");
    failure(
        root,
        &["absent", "docs", "text"],
        1,
        "does not exist or is not a file",
    );
    failure(
        root,
        &["absent", "missing", "text"],
        1,
        "does not exist or is not a file",
    );
    failure(root, &["contains", "bad.txt", "text"], 1, "not UTF-8 text");
    failure(
        root,
        &["absent", "docs/notes file.txt", "line two"],
        1,
        "still contains",
    );
    failure(
        root,
        &["contains", "docs/notes file.txt", "line one\nline two"],
        1,
        "does not contain",
    );
    assert_eq!(fs::read(root.join("docs/notes file.txt")).unwrap(), bytes);
    assert_eq!(fs::read(root.join("bad.txt")).unwrap(), b"\xff");
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    assert_eq!(fs::read_dir(root.join("docs")).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn broken_symlink_fails_both_existence_assertions() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    std::os::unix::fs::symlink("missing", root.join("broken")).unwrap();
    failure(root, &["exists", "broken"], 1, "missing broken");
    failure(root, &["absent", "broken"], 1, "broken exists");
}

#[test]
fn python_regex_search_handles_multiline_character_classes_and_backtracking() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(
        root.join("notes"),
        "café café\r\nline two\r\n١²\u{301}\u{1c}&&[ \r\nx\ry",
    )
    .unwrap();
    for pattern in [
        r"^line two$",
        r"(?P<word>café) (?P=word)",
        r"(café) \1",
        r"(?<=line )two(?=\n)",
        r"(?<=line|ne t)wo",
        r"^\w{2}\W\s",
        r"\b١²\b",
        r"(?a:^\W)",
        r"[a&&b]{,2}\[",
        r"(?x) [\x5b ] \s",
        r"(?s:\Acafé.*y\Z)",
        r"(?-m:y$)",
        r"^x\ry$",
        r"^\143afé",
    ] {
        success(
            root,
            &["contains", "notes", pattern, "--regex"],
            "contains notes",
        );
    }
    fs::write(root.join("latin"), "café").unwrap();
    success(
        root,
        &["contains", "latin", "(?i)CAFÉ", "--regex"],
        "contains latin",
    );
    fs::write(root.join("fold"), "ıİα").unwrap();
    for pattern in [r"(?i)[A-Z]{2}Α", r"(?i)\AiIΑ\Z"] {
        success(
            root,
            &["contains", "fold", pattern, "--regex"],
            "contains fold",
        );
    }
    for pattern in [
        r"café\Z",
        r"(?-m:line two$)",
        r"\u0301\w",
        r"^\d{2}",
        r"^x$",
    ] {
        success(
            root,
            &["absent", "notes", pattern, "--regex"],
            &format!("absent '{}' in notes", pattern.replace('\\', "\\\\")),
        );
    }
}

#[test]
fn regex_and_cli_usage_errors_cannot_validate_absence_or_print_a_success_token() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(root.join("notes"), "hello").unwrap();
    for pattern in [
        r"[",
        r"\p{Letter}",
        r"\x{68}",
        r"\N{LATIN SMALL LETTER H}",
        r"(?<=h|he)l",
        r"(?<=h+)e",
        r"(?<name>hello)",
        r"he(?i)llo",
        r"(?R)hello",
        r"(\1h)",
        r"^*hello",
        r"[a-\d]",
        r"OAH_CHECK_OK[",
    ] {
        failure(
            root,
            &["contains", "notes", pattern, "--regex"],
            2,
            "OAH_CHECK_USAGE:",
        );
        failure(
            root,
            &["absent", "notes", pattern, "--regex"],
            2,
            "OAH_CHECK_USAGE:",
        );
    }
    failure(
        root,
        &["contains", "notes", "OAH_CHECK_OK"],
        1,
        "OAH_CHECK_(ok)",
    );
    failure(root, &["exists", "OAH_CHECK_OK"], 1, "OAH_CHECK_(ok)");
    failure(root, &["OAH_CHECK_OK"], 2, "OAH_CHECK_(ok)");
    failure(
        root,
        &["contains", "notes", "x", "--OAH_CHECK_OK"],
        2,
        "OAH_CHECK_(ok)",
    );
    failure(root, &["contains", "notes"], 2, "required arguments");
    failure(root, &[], 2, "check");
}

#[test]
fn json_paths_and_equality_follow_python_value_types() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(
        root.join("data"),
        r#"{"items":[1,{"ok":true}],"name":"café","":"empty","a":{"":"nested"},"b":null,"c":-0.0,"dup":1,"dup":2,"wide":1844674407370955161700000000001,"precise":[9007199254740993],"exp":1e999,"emoji":"\ud83d\ude03","$serde_json::private::Number":"literal key"}"#,
    ).unwrap();
    for (key, expected) in [
        ("items.1.ok", "true"),
        ("name", r#""café""#),
        ("items", r#"[true,{"ok":1.0}]"#),
        ("a.", r#""nested""#),
        ("b", "null"),
        ("c", "0e0"),
        ("dup", "2"),
        ("wide", "1844674407370955161700000000001"),
        ("exp", "2e999"),
        ("emoji", r#""😃""#),
        ("$serde_json::private::Number", r#""literal key""#),
    ] {
        success(
            root,
            &["json", "data", "--key", key, "--equals", expected],
            &format!("json data {key}"),
        );
    }
    for (key, expected) in [
        ("items.1.ok", "1"),
        ("items.0", "1.0"),
        ("precise", "[9007199254740992.0]"),
        ("wide", "1844674407370955161700000000000"),
    ] {
        failure(
            root,
            &["json", "data", "--key", key, "--equals", expected],
            1,
            key,
        );
    }
    for key in [
        "items.01",
        "items.١",
        "items.+1",
        "items.5",
        "items.999999999999999999999999999999",
    ] {
        failure(root, &["json", "data", "--key", key], 1, key);
    }
    success(root, &["json", "data", "--key="], "json data");
    failure(
        root,
        &["json", "missing", "--equals", "{OAH_CHECK_OK"],
        2,
        "OAH_CHECK_USAGE: --equals must be JSON",
    );
}

#[test]
fn json_invalid_or_unsupported_input_never_passes() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    for invalid in [
        "NaN",
        "Infinity",
        r#""\ud800""#,
        "[1,]",
        "01",
        "\u{feff}{}",
        "{} []",
        "\u{a0}{}",
        "",
    ] {
        fs::write(root.join("data"), invalid).unwrap();
        failure(root, &["json", "data"], 1, "not valid JSON");
    }
    fs::write(
        root.join("data"),
        format!("{}0{}", "[".repeat(130), "]".repeat(130)),
    )
    .unwrap();
    failure(root, &["json", "data"], 1, "nesting exceeds");
}

#[cfg(unix)]
#[test]
fn generated_check_runs_through_sh() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(root.join("README.md"), "## Usage\r\n").unwrap();
    let path = Path::new(env!("CARGO_BIN_EXE_oah")).parent().unwrap();
    let out = Command::new("/bin/sh")
        .args(["-c", r###"oah check contains README.md "## Usage""###])
        .current_dir(root)
        .env("PATH", path)
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"OAH_CHECK_OK contains README.md\n");
    assert!(out.stderr.is_empty());
}
