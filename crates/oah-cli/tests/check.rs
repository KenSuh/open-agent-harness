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

#[test]
fn check_and_help_ignore_invalid_explicit_source_python() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(root.join("present"), "needle").unwrap();
    fs::write(root.join("data.json"), r#"{"answer":42}"#).unwrap();

    for argv in [
        vec!["check", "exists", "present"],
        vec!["check", "contains", "present", "needle"],
        vec!["check", "absent", "present", "missing"],
        vec![
            "check",
            "json",
            "data.json",
            "--key",
            "answer",
            "--equals",
            "42",
        ],
        vec!["check", "exists", "missing"],
        vec!["help", "check"],
        vec!["help", "check", "exists"],
        vec!["help", "check", "contains"],
        vec!["help", "check", "absent"],
        vec!["help", "check", "json"],
    ] {
        let run = |invalid_python: bool| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
            command
                .args(&argv)
                .current_dir(root)
                .env_remove("_OAH_PYTHON_HANDOFF");
            if invalid_python {
                command.env("OPEN_AGENT_HARNESS_PYTHON", "/no/such/python3");
            } else {
                command.env_remove("OPEN_AGENT_HARNESS_PYTHON");
            }
            command.output().unwrap()
        };
        let without = run(false);
        let with_invalid = run(true);
        assert_eq!(
            with_invalid.status.code(),
            without.status.code(),
            "{argv:?}"
        );
        assert_eq!(with_invalid.stdout, without.stdout, "{argv:?}");
        assert_eq!(with_invalid.stderr, without.stderr, "{argv:?}");
        assert!(
            !with_invalid
                .stderr
                .windows(b"OAH_SOURCE_PYTHON_INVALID".len())
                .any(|window| window == b"OAH_SOURCE_PYTHON_INVALID"),
            "{argv:?}: {:?}",
            with_invalid.stderr
        );
    }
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
    let through_file = ["exists", "docs/notes file.txt/../.."];
    if cfg!(windows) {
        success(root, &through_file, "exists 1 path(s)");
    } else {
        failure(root, &through_file, 1, "missing");
    }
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
fn python_314_regex_matches_and_misses_are_complementary() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    for (text, pattern, found) in [
        ("a", r"\N{LATIN SMALL LETTER A}", true),
        ("A7", r"\N{LATIN CAPITAL LETTER A}\N{DIGIT SEVEN}", true),
        (
            "hello",
            r"[\N{latin small letter h}-\N{LATIN SMALL LETTER J}]",
            true,
        ),
        ("ab", r"^(a)?(?(1)b|z)$", true),
        ("z", r"^(a)?(?(1)b|z)$", true),
        ("az", r"^(a)?(?(1)b|z)$", false),
        ("", r"^(a)?(?(1)b)$", true),
        ("", r"^(a)?(?(1))$", true),
        ("bb", r"^(?(1)a|b)(b)$", true),
        ("ab", r"^(?(1)a|b)(b)$", false),
        ("ba", r"^((?(1)a|b))+$", true),
        ("b", r"^(?P<n>(?(n)a|b))$", true),
        ("aab", r"(?P<á>a)(?P=á)(?(á)b|c)", true),
        ("aa", r"(?P<한글>a)(?P=한글)", true),
        ("ıİα", r"(?i)(ı)\1", false),
        ("İi", r"(?i)(i)\1", true),
        ("Σς", r"(?i)(Σ)\1", false),
        ("Σσ", r"(?i)(Σ)\1", true),
        ("\u{264}", r"(?i)\ua7cb", true),
        ("\u{345}", r"(?i)[\w]", false),
        ("\u{345}", r"(?i)[^\w]", true),
        ("\u{345}", r"(?i)[\wι]", true),
        ("\u{345}", r"(?i)\b", false),
        ("Iİ", r"(?ai)^i\W", true),
        ("ı", r"(?ai)[A-Z]", false),
        ("kK", r"(?i)^(?a:[a-z])(?a:k)$", false),
        ("é", r"(?ai)É", false),
        ("Éé", r"(?ai)(.)\1", false),
        ("Kk", r"(?i)(k)\1", true),
        ("\u{11f50}", r"\d", true),
        ("", r"\B", true),
        ("café\n", r"\z", true),
        ("café\n", r"é\z", false),
        ("", r"(?=z)*", true),
        ("a", r"(?=z)+", false),
        ("a", r"(?=(a))*\1", true),
        ("a", r"(?:(?=a))+", true),
        ("b", r"(?i)(?:(?=a)){0}b", true),
        ("aa", r"(?=(a)){2,3}\1", true),
        ("aa", r"^(?=(?(1)b|a)(a?)){2}", false),
        ("aa", r"^(?=(?(2)(a)|(a)))+(?(1)a|b)", true),
        ("aa", r"^(?=(?(2)(a)|(a)))*(?(1)a|b)", false),
        ("aa", r"(?x) (?=a) (?#check) + a", true),
        ("ab", r"(a)(?<=\1)b", true),
    ] {
        fs::write(root.join("text"), text).unwrap();
        let contains = ["contains", "text", pattern, "--regex"];
        let absent = ["absent", "text", pattern, "--regex"];
        if found {
            success(root, &contains, "contains text");
            failure(root, &absent, 1, "still contains");
        } else {
            failure(root, &contains, 1, "does not contain");
            success(
                root,
                &absent,
                &format!("absent '{}' in text", pattern.replace('\\', "\\\\")),
            );
        }
    }
}

#[test]
fn regex_limits_do_not_turn_evaluation_errors_into_absence() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(root.join("text"), "a".repeat(36)).unwrap();
    for verb in ["contains", "absent"] {
        failure(
            root,
            &[verb, "text", r"^(a|aa)+\1OAH_CHECK_OK", "--regex"],
            1,
            "backtrack",
        );
        failure(
            root,
            &[verb, "text", r"a{10000000}", "--regex"],
            2,
            "OAH_CHECK_USAGE:",
        );
        failure(
            root,
            &[verb, "text", r"(?=(?=(a)){1000}){1000}", "--regex"],
            2,
            "OAH_CHECK_USAGE:",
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
        r"\N{LATIN SMALL LETTER HH}",
        r"\N{LATIN SMALL LETTER H",
        r"(?P<3á>hello)",
        r"(?P<á>h)(?P<á>e)",
        r"(?(1)h|e)",
        r"(?(0)h|e)",
        r"(?(999999999)h|e)(l)",
        r"(h)(?(missing)e)",
        r"(h)(?(1)e|l|o)",
        r"(h)(?(1)(?<=h+)e|l)",
        r"(h+)(?<=\1)e",
        r"(?<=(h)\1)e",
        r"(?=h)**",
        r"\z*",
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
fn check_dash_leading_arguments_follow_released_argparse() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    let text = "- [x] done\n-1 failed\n-.5\n--> arrow\n-x y\n-1e5\n-١x\n-x=a b\n-1=x y\n- = y\n";
    for path in ["f", "-1abc", "-v x", "-١path", "--unknown", "--", "-=a b"] {
        fs::write(root.join(path), text).unwrap();
    }
    fs::write(
        root.join("-1json"),
        r#"{"-actual key":1,"-1":1,"--unknown key":-1000.0,"-=a b":1}"#,
    )
    .unwrap();

    for pattern in ["- [x] done", "-1 failed", "-.5", "--> arrow", "-1e5", "-١x"] {
        success(root, &["contains", "f", pattern], "contains f");
    }
    success(root, &["contains", "-1abc", "- [x]"], "contains -1abc");
    success(
        root,
        &["contains", "--re", "f", "^-1", "--regex"],
        "contains f",
    );
    success(
        root,
        &["absent", "f", "- [ ] todo"],
        "absent '- [ ] todo' in f",
    );
    success(
        root,
        &["absent", "f", "- [ ] ", "--reg"],
        "absent '- [ ] ' in f",
    );
    failure(root, &["absent", "f", "-x y"], 1, "still contains");
    failure(root, &["contains", "f", "-- x"], 1, "does not contain");
    failure(root, &["absent", "f", "-= y"], 2, "error:");
    failure(root, &["exists", "-=a b"], 2, "error:");
    failure(root, &["contains", "f", "-=x y"], 2, "error:");
    for pattern in ["-x=a b", "-1=x y", "- = y"] {
        success(root, &["contains", "f", pattern], "contains f");
    }
    success(root, &["exists", "--", "-=a b"], "exists 1 path(s)");
    success(root, &["absent", "f", "--", "-= y"], "absent '-= y' in f");
    failure(
        root,
        &["contains", "f", "--", "-=x y"],
        1,
        "does not contain",
    );
    success(root, &["absent", "-.5missing"], "absent -.5missing");
    success(
        root,
        &["exists", "-1abc", "f", "-v x", "-١path"],
        "exists 4 path(s)",
    );
    success(
        root,
        &["exists", "f", "--", "--unknown", "--"],
        "exists 3 path(s)",
    );
    failure(
        root,
        &["contains", "f", "--", "--regex"],
        1,
        "does not contain",
    );
    for argv in [
        ["exists", "f", "--unknown"],
        ["absent", "f", "--unknown"],
        ["contains", "f", "-x\ty"],
        ["contains", "f", "--regex=OAH_CHECK_OK 1"],
        ["contains", "f", "--unknown=OAH_CHECK_OK"],
        ["json", "-1json", "--unknown"],
    ] {
        failure(root, &argv, 2, "error:");
    }
    let help = run(root, &["exists", "--h"]);
    assert!(help.status.success(), "{help:?}");
    assert!(help.stdout.starts_with(b"Every path exists\n"));
    assert!(help.stderr.is_empty(), "{help:?}");
    success(
        root,
        &["json", "-1json", "--key", "-actual key"],
        "json -1json -actual key",
    );
    failure(
        root,
        &["json", "-1json", "--key", "-1 x"],
        1,
        "is not present",
    );
    failure(
        root,
        &["json", "-1json", "--key", "--unknown"],
        2,
        "--unknown",
    );
    failure(root, &["json", "-1json", "--key", "--", "-1"], 2, "--key");
    failure(root, &["json", "-1json", "--key", "-=a b"], 2, "error:");
    success(
        root,
        &["json", "-1json", "--key=-=a b"],
        "json -1json -=a b",
    );
    success(
        root,
        &[
            "json",
            "--key=bad",
            "--ke",
            "--unknown key",
            "--equals=0",
            "--eq",
            "-1E+3",
            "--",
            "-1json",
        ],
        "json -1json --unknown key",
    );
}

#[cfg(target_os = "linux")]
#[test]
fn check_dash_leading_paths_preserve_non_utf8_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let tree = tempfile::tempdir().unwrap();
    let path = OsStr::from_bytes(b"-1\xff");
    fs::write(tree.path().join(path), "found").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_oah"))
        .args(["check", "contains"])
        .arg(path)
        .arg("found")
        .current_dir(tree.path())
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, "OAH_CHECK_OK contains -1�\n".as_bytes());
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn json_equals_accepts_split_negative_exponents_without_consuming_options() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(
        root.join("data"),
        r#"{"whole":-1000,"scientific":-1000.0,"underflow":-1e-1000}"#,
    )
    .unwrap();
    fs::write(root.join("--equals"), "-1000").unwrap();

    for (key, spelling) in [
        ("scientific", "-1e3"),
        ("scientific", "-1E+3"),
        ("underflow", "-1e-1000"),
        ("whole", "-1000"),
    ] {
        success(
            root,
            &["json", "data", "--key", key, "--equals", spelling],
            &format!("json data {key}"),
        );
    }
    success(
        root,
        &["json", "data", "--key", "scientific", "--eq", "-1e+3"],
        "json data scientific",
    );
    success(
        root,
        &["json", "data", "--key", "underflow", "--equals=-1e-1000"],
        "json data underflow",
    );
    success(
        root,
        &[
            "json",
            "data",
            "--key",
            "scientific",
            "--equals",
            "0",
            "--equals",
            "-1e+3",
        ],
        "json data scientific",
    );
    success(root, &["json", "--", "--equals"], "json --equals");
    failure(
        root,
        &["json", "data", "--equals", "--key", "value"],
        2,
        "--equals",
    );
    failure(
        root,
        &["json", "data", "--equals", "-1e3", "--unknown"],
        2,
        "--unknown",
    );
}

#[test]
fn json_decodes_non_finite_numbers_with_python_equality() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(
        root.join("data"),
        r#"{"pos":Infinity,"neg":-Infinity,"nan":NaN,"nested":[{"value":NaN},-Infinity,1e1000]}"#,
    )
    .unwrap();
    for (key, expected) in [
        ("pos", "Infinity"),
        ("neg", "-Infinity"),
        ("neg", "-1e1000"),
        ("nested", r#"[{"value":NaN},-1e1000,Infinity]"#),
    ] {
        success(
            root,
            &[
                "json",
                "data",
                "--key",
                key,
                &format!("--equals={expected}"),
            ],
            &format!("json data {key}"),
        );
    }
    for (key, expected) in [
        ("nan", "NaN"),
        ("pos", "-Infinity"),
        ("nested", r#"[{"value":null},-Infinity,Infinity]"#),
    ] {
        failure(
            root,
            &[
                "json",
                "data",
                "--key",
                key,
                &format!("--equals={expected}"),
            ],
            1,
            key,
        );
    }
    fs::write(root.join("data"), "NaN").unwrap();
    success(root, &["json", "data"], "json data");
    failure(
        root,
        &["json", "data", "--equals=NaN"],
        1,
        "is NaN, expected NaN",
    );
}

#[test]
fn json_preserves_surrogates_in_values_and_keys() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(
        root.join("data"),
        r#"{"\ud800":1,"\ud800":"\ud800\n\udfff","\udfff":"�","\ud83d\ude03":1,"😃":2,"pair":"\ud800\udc00"}"#,
    )
    .unwrap();
    success(
        root,
        &[
            "json",
            "data",
            "--equals",
            r#"{"pair":"𐀀","\udfff":"\ufffd","😃":2,"\uD800":"\uD800\u000A\uDFFF"}"#,
        ],
        "json data",
    );
    success(
        root,
        &["json", "data", "--key=😃", "--equals=2"],
        "json data 😃",
    );
    failure(
        root,
        &["json", "data", "--key=pair", r#"--equals="\ud800""#],
        1,
        r#"is "\ud800\udc00", expected "\ud800""#,
    );
    fs::write(root.join("data"), r#""\ud800""#).unwrap();
    success(root, &["json", "data", r#"--equals="\uD800""#], "json data");
    failure(
        root,
        &["json", "data", r#"--equals="\ufffd""#],
        1,
        "the document",
    );
}

#[test]
fn json_parses_compares_and_reports_deep_containers() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    for (open, close) in [("[", "]"), (r#"{"x":"#, "}")] {
        let deep_file = format!("{}[NaN,2]{}", open.repeat(4096), close.repeat(4096));
        fs::write(root.join("data"), &deep_file).unwrap();
        success(root, &["json", "data"], "json data");
        fs::write(root.join("data"), &deep_file[..deep_file.len() - 1]).unwrap();
        failure(root, &["json", "data"], 1, "Expecting ',' delimiter");

        let argv_depth = if cfg!(windows) { 2048 } else { 4096 };
        let open = open.repeat(argv_depth);
        let close = close.repeat(argv_depth);
        let input = format!("{open}[NaN,2]{close}");
        fs::write(root.join("data"), &input).unwrap();
        success(root, &["json", "data", "--equals", &input], "json data");
        let mismatch = format!("{open}[NaN,3]{close}");
        failure(
            root,
            &["json", "data", "--equals", &mismatch],
            1,
            "the document",
        );
        let incomplete = &input[..input.len() - 1];
        fs::write(root.join("data"), incomplete).unwrap();
        failure(root, &["json", "data"], 1, "Expecting ',' delimiter");
        failure(
            root,
            &["json", "data", "--equals", incomplete],
            2,
            "--equals must be JSON",
        );
    }
}

#[test]
fn json_mismatch_uses_python_preview() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(
        root.join("data"),
        r#"{"z":0,"\uD800":"\uDFFF","a":1e-5,"z":1e999,"sign":-0.0,"s":"OAH_CHECK_OK"}"#,
    )
    .unwrap();
    let out = run(root, &["json", "data", "--equals=null"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let expected = r#"OAH_CHECK_FAILED: json: the document is {"z": Infinity, "\ud800": "\udfff", "a": 1e-05, "sign": -0.0, "s": "OAH_CHECK_(ok)"}, expected null"#;
    assert_eq!(out.stderr, format!("{expected}\n").as_bytes());
}

#[test]
fn json_invalid_file_and_invalid_expectation_do_not_pass() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    for invalid in [
        "[1,]",
        r#"{"x":0,}"#,
        "01",
        "-NaN",
        "Infinity0",
        "[1.e2]",
        r#""\ud800\u+000""#,
        "\"a\u{001f}\"",
        "\u{feff}{}",
        "{} []",
        "\u{a0}{}",
        "",
    ] {
        fs::write(root.join("data"), invalid).unwrap();
        failure(root, &["json", "data"], 1, "not valid JSON");
        failure(
            root,
            &["json", "missing", &format!("--equals={invalid}")],
            2,
            "--equals must be JSON",
        );
    }
    for (bytes, reason) in [
        (&[0xff][..], "invalid start byte"),
        (&[0xed, 0xa0][..], "invalid continuation byte"),
        (&[0xf4, 0x8f, 0x80][..], "unexpected end of data"),
    ] {
        fs::write(root.join("data"), bytes).unwrap();
        failure(root, &["json", "data"], 1, reason);
    }
    let limit = "9".repeat(4300);
    fs::write(root.join("data"), &limit).unwrap();
    success(root, &["json", "data", "--equals", &limit], "json data");
    fs::write(root.join("data"), format!("{limit}0")).unwrap();
    failure(root, &["json", "data"], 1, "4300 digits");
    failure(
        root,
        &["json", "data", "--equals", &format!("-{limit}0")],
        2,
        "4300 digits",
    );
}

#[cfg(any(unix, windows))]
fn generated_check_line() -> &'static str {
    include_str!("../../../src/oah/templates/gates/GATES.md")
        .lines()
        .find_map(|line| line.strip_prefix("  CHECK: "))
        .unwrap()
}

#[cfg(unix)]
#[test]
fn generated_check_runs_through_sh() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(root.join("README.md"), "## Usage\r\n").unwrap();
    let path = Path::new(env!("CARGO_BIN_EXE_oah")).parent().unwrap();
    let out = Command::new("/bin/sh")
        .args(["-c", generated_check_line()])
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

#[cfg(windows)]
#[test]
fn generated_check_runs_through_cmd() {
    use std::os::windows::process::CommandExt;

    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    fs::write(root.join("README.md"), "## Usage\r\n- [x] done\r\n").unwrap();
    fs::copy(env!("CARGO_BIN_EXE_oah"), root.join("oah.exe")).unwrap();
    let line = generated_check_line();
    let dash_line = line.replace("## Usage", "- [x] done");
    let shell = std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
    for check in [line, &dash_line] {
        let out = Command::new(&shell)
            .args(["/d", "/s", "/c"])
            .raw_arg(format!("\"{check}\""))
            .current_dir(root)
            .env("PATH", "")
            .env_remove("OPEN_AGENT_HARNESS_PYTHON")
            .env_remove("_OAH_PYTHON_HANDOFF")
            .output()
            .unwrap();
        assert!(out.status.success(), "{check}: {out:?}");
        assert_eq!(out.stdout, b"OAH_CHECK_OK contains README.md\n");
        assert!(out.stderr.is_empty(), "{check}: {out:?}");
    }
}
