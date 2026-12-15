use oah_core::toolupdate::{self, Settings};
use oah_core::{app::doctor_tool_report, paths::Env};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

const ORACLE: &str = r#"
import datetime as dt, json, pathlib, sys
sys.path.insert(0, sys.argv.pop(1))
from oah.toolupdate import records

cases = json.load(sys.stdin)
out = []
for case in cases:
    root = pathlib.Path(case['root'])
    (root / '.oah').mkdir(parents=True, exist_ok=True)
    (root / '.oah' / 'config.toml').write_text(case['config'], encoding='utf-8')
    try:
        settings = records.read_settings(root)
        moment = dt.datetime.fromisoformat(case['now'].replace('Z', '+00:00'))
        out.append({'settings': {'after_finish': settings.after_finish, 'interval_hours': repr(settings.interval_hours),
            'timeout_seconds': repr(settings.timeout_seconds), 'explicit': settings.explicit},
            'due': [records.due(row, settings, moment) for row in case['records']], 'error': None})
    except records.ConfigError as error:
        out.append({'settings': None, 'due': [], 'error': {'code': error.code, 'message': str(error)}})
print(json.dumps(out, allow_nan=True))
"#;

fn oracle(cases: &[Value]) -> Vec<Value> {
    let python =
        std::env::var_os("OAH_TOOLUPDATE_ORACLE_PYTHON").unwrap_or_else(|| "python3".into());
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pin = "a02ace8a61a86562eced2d32a093739584f47150";
    let source = std::env::var_os("OAH_TOOLUPDATE_ORACLE_SOURCE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| repo.clone());
    let resolved = Command::new("git")
        .arg("-C")
        .arg(&source)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(
        resolved.status.success(),
        "pinned oracle source is not a Git checkout"
    );
    assert_eq!(
        String::from_utf8_lossy(&resolved.stdout).trim(),
        pin,
        "oracle source must be pinned at {pin}"
    );
    let python_source = source.join("src");
    let mut child = Command::new(python)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &source)
        .env("USERPROFILE", &source)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-I", "-S", "-X", "utf8", "-B", "-c", ORACLE])
        .arg(&python_source)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start pinned toolupdate Python oracle");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(cases).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn rust_result(root: &std::path::Path, config: &str, now: &str, rows: &[Value]) -> Value {
    fs::create_dir_all(root.join(".oah")).unwrap();
    fs::write(root.join(".oah/config.toml"), config).unwrap();
    match toolupdate::read_settings(root) {
        Ok(settings) => json!({
            "settings": {"after_finish": settings.after_finish, "interval_hours": python_float(settings.interval_hours),
                "timeout_seconds": python_float(settings.timeout_seconds), "explicit": settings.explicit},
            "due": rows.iter().map(|record| toolupdate::due(Some(record), &settings, now)).collect::<Vec<_>>(),
            "error": null
        }),
        Err(error) => {
            json!({"settings": null, "due": [], "error": {"code": error.code(), "message": error.to_string()}})
        }
    }
}

fn python_float(value: f64) -> String {
    let text = format!("{value:e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let (sign, mantissa) = mantissa
        .strip_prefix('-')
        .map_or(("", mantissa), |value| ("-", value));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let point = exponent + 1;
    if -4 < point && point <= 16 {
        let zeros = |count: i64| "0".repeat(usize::try_from(count).unwrap_or(0));
        let count = i64::try_from(digits.len()).unwrap_or(i64::MAX);
        if point <= 0 {
            format!("{sign}0.{}{digits}", zeros(-point))
        } else if point >= count {
            format!("{sign}{digits}{}.0", zeros(point - count))
        } else {
            let split = usize::try_from(point).unwrap_or(0);
            format!("{sign}{}.{}", &digits[..split], &digits[split..])
        }
    } else {
        let (first, rest) = digits.split_at(1);
        let mantissa = if rest.is_empty() {
            first.into()
        } else {
            format!("{first}.{rest}")
        };
        format!(
            "{sign}{mantissa}e{}{abs:02}",
            if exponent < 0 { "-" } else { "+" },
            abs = exponent.abs()
        )
    }
}

#[test]
#[ignore = "requires pinned 1.7.14 source via OAH_TOOLUPDATE_ORACLE_SOURCE"]
fn settings_and_due_match_pinned_python_at_boundaries_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let now = "2026-12-16T12:00:00.000001Z";
    let records = vec![
        json!({"last_started": "2026-12-15T12:00:00.000001Z"}),
        json!({"last_started": "2026-12-15T12:00:00.000000Z"}),
        json!({"last_started": "2026-12-16T12:00:00.000002+00:00"}),
        json!({"last_started": "2026-12-16T11:59:59.999999-00:00"}),
        json!({}),
        json!({"last_started": "not a date"}),
    ];
    let cases = [
        ("", ""),
        (
            "[updates]\nafter_finish = false\n",
            "[updates]\nafter_finish = false\n",
        ),
        (
            "[updates]\nafter_finish = true\ninterval_hours = 1\ntimeout_seconds = 86400\n",
            "[updates]\nafter_finish = true\ninterval_hours = 1\ntimeout_seconds = 86400\n",
        ),
        (
            "[updates]\nafter_finish = true\ninterval_hours = 0.0000000006944444444444445\n",
            "[updates]\nafter_finish = true\ninterval_hours = 0.0000000006944444444444445\n",
        ),
        (
            "[updates]\ninterval_hours = 0\n",
            "[updates]\ninterval_hours = 0\n",
        ),
        (
            "[updates]\ntimeout_seconds = 86401\n",
            "[updates]\ntimeout_seconds = 86401\n",
        ),
        (
            "[updates]\ntimeout_seconds = -1e-8\n",
            "[updates]\ntimeout_seconds = -1e-8\n",
        ),
        (
            "[updates]\ntimeout_seconds = nan\n",
            "[updates]\ntimeout_seconds = nan\n",
        ),
        (
            "[updates]\ntimeout_seconds = inf\n",
            "[updates]\ntimeout_seconds = inf\n",
        ),
        (
            "[updates]\ntimeout_seconds = 1e21\n",
            "[updates]\ntimeout_seconds = 1e21\n",
        ),
        (
            "[updates]\nafter_finish = 1\n",
            "[updates]\nafter_finish = 1\n",
        ),
    ];
    let oracle_cases: Vec<_> = cases.iter().enumerate().map(|(i, (config, _))| json!({
        "root": dir.path().join(format!("case-{i}")), "config": config, "now": now, "records": records
    })).collect();
    let expected = oracle(&oracle_cases);
    for (i, (config, _)) in cases.iter().enumerate() {
        let got = rust_result(&dir.path().join(format!("case-{i}")), config, now, &records);
        assert_eq!(got, expected[i], "case {i}: {config:?}");
    }
}

#[test]
fn missing_settings_file_uses_defaults_and_explicit_false_is_off() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".oah")).unwrap();
    let settings = toolupdate::read_settings(dir.path()).unwrap();
    assert_eq!(
        settings,
        Settings {
            after_finish: false,
            interval_hours: 24.0,
            timeout_seconds: 600.0,
            explicit: false
        }
    );
    fs::write(
        dir.path().join(".oah/config.toml"),
        "[updates]\nafter_finish = false\n",
    )
    .unwrap();
    let settings = toolupdate::read_settings(dir.path()).unwrap();
    assert_eq!(
        settings,
        Settings {
            after_finish: false,
            interval_hours: 24.0,
            timeout_seconds: 600.0,
            explicit: true
        }
    );
}

#[test]
fn doctor_keeps_update_off_and_invalid_state_notice_contract() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("home");
    fs::create_dir_all(root.join(".oah")).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(root.join(".oah/config.toml"), "[updates]\n").unwrap();
    let git = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(git.status.success());
    let env = Env::new(&root)
        .unwrap()
        .with("PATH", std::env::var_os("PATH").unwrap_or_default())
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("GIT_CONFIG_GLOBAL", dir.path().join("gitconfig"));
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    let notices = report["update_notices"].as_array().unwrap();
    assert_eq!(notices[0]["code"], "OAH_UPDATE_OFF");
    assert_eq!(
        notices[0]["message"],
        "tool updates are off: .oah/config.toml has no after_finish under [updates]. Set it to true to keep Claude Code, Codex and Claude Code plugins up to date after your work finishes (oah update then runs a pass now), or to false to keep them off and stop this notice"
    );

    fs::write(
        root.join(".oah/config.toml"),
        "[updates]\nafter_finish = false\n",
    )
    .unwrap();
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    assert!(report.get("update_notices").is_none());

    let updates = home.join(".oah/updates");
    fs::create_dir_all(&updates).unwrap();
    fs::write(updates.join("state.json"), b"not json").unwrap();
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    let notices = report["update_notices"].as_array().unwrap();
    assert!(!notices.iter().any(|item| item["code"] == "OAH_UPDATE_OFF"));
    assert!(
        notices
            .iter()
            .any(|item| item["code"] == "OAH_UPDATE_STATE_UNAVAILABLE")
    );
    assert!(notices.iter().any(|item| {
        item["message"]
            .as_str()
            .is_some_and(|message| message.contains("is not valid UTF-8 JSON"))
    }));
    fs::write(updates.join("state.json"), b"{").unwrap();
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    assert!(
        report["update_notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("is not valid UTF-8 JSON"))
            })
    );
    fs::write(updates.join("state.json"), [0xff]).unwrap();
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    assert!(
        report["update_notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("is not valid UTF-8 JSON"))
            })
    );
    fs::write(
        updates.join("state.json"),
        br#"{"version":2,"last_started":"2026-01-01T00:00:00Z","last_finished":null,"trigger":"manual","outcome":null,"components":{},"models_refresh":[]}"#,
    )
    .unwrap();
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    assert!(
        report["update_notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("is not a version-1 record"))
            })
    );
    fs::write(
        updates.join("state.json"),
        br#"{"version":1,"last_started":"invalid","last_finished":null,"trigger":"manual","outcome":null,"components":{},"models_refresh":[]}"#,
    )
    .unwrap();
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    assert!(
        report["update_notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("holds no valid start time or trigger"))
            })
    );
    fs::write(
        updates.join("state.json"),
        br#"{"version":1,"last_started":"2026-01-01T00:00:00Z","last_finished":null,"trigger":"manual","outcome":null,"components":{"z":{}},"models_refresh":[]}"#,
    )
    .unwrap();
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    assert!(
        report["update_notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("names an unknown component"))
            })
    );
}

#[test]
fn doctor_state_notice_uses_native_path_components() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("home");
    fs::create_dir_all(root.join(".oah")).unwrap();
    fs::create_dir_all(home.join(".oah").join("updates")).unwrap();
    fs::write(root.join(".oah/config.toml"), "[updates]\n").unwrap();
    let git = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(git.status.success());
    let env = Env::new(&root)
        .unwrap()
        .with("PATH", std::env::var_os("PATH").unwrap_or_default())
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("GIT_CONFIG_GLOBAL", dir.path().join("gitconfig"));
    let state_path = home.join(".oah").join("updates").join("state.json");
    fs::write(&state_path, b"not json").unwrap();
    let (report, _) = doctor_tool_report(&env, true);
    let report: Value = serde_json::from_str(&report).unwrap();
    let notice = report["update_notices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|notice| notice["code"] == "OAH_UPDATE_STATE_UNAVAILABLE")
        .unwrap();
    let expected = format!(
        "OAH_UPDATE_STATE_UNAVAILABLE: {} is not valid UTF-8 JSON; oah trusts none of it and checks every tool again; delete it and run oah update to write a fresh record",
        state_path.display()
    );
    assert_eq!(notice["message"], expected);
}
