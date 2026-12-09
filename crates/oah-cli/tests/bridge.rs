use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn cli(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
    command
        .env("OAH_HOME", home)
        .env("HOME", home)
        .env("USERPROFILE", home);
    command
}

#[test]
fn default_status_and_existing_mcp_follow_the_off_switch() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let output = cli(folder)
        .args(["bridge", "status", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"enabled":false,"checkout":null})
    );
    assert!(!folder.join("gemini-bridge.json").exists());
    let off = cli(folder)
        .args(["bridge", "off", "--json"])
        .output()
        .unwrap();
    assert!(
        off.status.success(),
        "{}",
        String::from_utf8_lossy(&off.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&off.stdout).unwrap(),
        json!({"enabled":false,"checkout":null})
    );
    let mut mcp = cli(folder)
        .args(["bridge", "mcp", "--device"])
        .arg(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    for (id, method, params) in [
        (1, "initialize", json!({"protocolVersion":"2025-06-18"})),
        (2, "tools/list", json!({})),
        (
            3,
            "tools/call",
            json!({"name":"ask_gemini_planner","arguments":{"question":"A safe example"}}),
        ),
        (
            4,
            "tools/call",
            json!({"name":"ask_gemini_planner","arguments":{"question":"A safe example","files":[]}}),
        ),
    ] {
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
    }
    drop(stdin);
    let output = mcp.wait_with_output().unwrap();
    assert!(output.status.success());
    let rows: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(rows[1]["result"]["tools"].as_array().unwrap().len(), 2);
    let question = &rows[1]["result"]["tools"][1]["inputSchema"]["properties"]["question"];
    assert_eq!(question["minLength"], 3);
    assert_eq!(question["maxLength"], 8000);
    assert_eq!(rows[2]["result"]["isError"], true);
    assert!(
        rows[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("OAH_BRIDGE_OFF")
    );
    assert_eq!(rows[3]["result"]["isError"], true);
    assert!(
        rows[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Use only question text")
    );
}
