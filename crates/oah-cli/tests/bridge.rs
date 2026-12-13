use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn cli(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
    command
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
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

#[cfg(any(target_os = "macos", windows))]
#[test]
fn unverified_mcp_reports_the_project_commands_before_chrome_guidance() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    std::fs::write(
        folder.join("gemini-bridge.json"),
        json!({"enabled":true,"checkout":folder,"registered":null}).to_string(),
    )
    .unwrap();
    let mut mcp = cli(folder)
        .args(["bridge", "mcp", "--device"])
        .arg(folder)
        .env("OAH_UNATTENDED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    for (id, tool) in [(1, "bridge_status"), (2, "ask_gemini_planner")] {
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":tool,"arguments":{"question":"A safe example"}}})
        )
        .unwrap();
    }
    drop(stdin);
    let output = mcp.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|reply| serde_json::from_str(reply).unwrap())
        .collect();
    let status: Value =
        serde_json::from_str(replies[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(status["access"], "unverified");
    assert_eq!(status["interactive"], false);
    assert!(status["chrome"]["phase"].is_string());
    let guidance = status["guidance"].as_str().unwrap();
    assert!(guidance.contains("oah bridge workers allow"));
    assert!(guidance.contains("oah bridge run agy"));
    assert_eq!(replies[1]["result"]["isError"], true);
    assert!(
        replies[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(guidance)
    );
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn approved_worker_access_requires_live_launcher_and_project_permission() {
    use std::io::{BufRead, BufReader};

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("device");
    let project = temp.path().join("project");
    let unapproved = temp.path().join("other");
    let bin = temp.path().join("bin");
    for folder in [&home, &project, &unapproved, &bin] {
        std::fs::create_dir(folder).unwrap();
    }
    let source = temp.path().join("fixture.rs");
    std::fs::write(
        &source,
        r#"
        fn main() {
            if std::env::var_os("OAH_TEST_WORKER_WAIT").is_some() {
                println!("{}", std::process::id());
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            let value = |key| std::env::var_os(key).unwrap();
            let mut command = std::process::Command::new(value("OAH_TEST_WORKER_MCP"));
            command.current_dir(value("OAH_TEST_WORKER_CWD"));
            if std::env::args_os().any(|arg| arg == "Nested public fixture") {
                command.args(["bridge", "run", "codex", "--", "app-server"]);
            } else if std::env::args_os().any(|arg| arg == "Direct descendant fixture") {
                command = std::process::Command::new(value("OAH_TEST_WORKER_AGENT"));
                command.current_dir(value("OAH_TEST_WORKER_CWD")).arg("app-server");
            } else if std::env::args_os().any(|arg| arg == "Copied launcher fixture") {
                command = std::process::Command::new(value("OAH_TEST_WORKER_COPY"));
                command.current_dir(value("OAH_TEST_WORKER_CWD"))
                    .args(["bridge", "run", "codex", "--", "app-server"]);
            } else {
                command.args(["bridge", "mcp", "--device"]).arg(value("OAH_TEST_WORKER_DEVICE"));
            }
            let status = command.status().unwrap();
            std::process::exit(status.code().unwrap_or(1));
        }
    "#,
    )
    .unwrap();
    let agent = bin.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    let compiled = Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&agent)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let other_agent = bin.join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(&agent, &other_agent).unwrap();
    let copied_launcher = bin.join(format!("copy-oah{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_oah"), &copied_launcher).unwrap();
    let mut path = vec![bin];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(path).unwrap();
    let project = oah_core::paths::canonical_folder(&project).unwrap();
    let device = home.join("gemini-bridge.json");
    let write_grants = |allowed: bool, generation: u64| {
        let projects = if allowed {
            vec![json!({"Folder": project})]
        } else {
            Vec::new()
        };
        let contents = serde_json::to_vec(&json!({
            "enabled": true, "checkout": temp.path(), "registered": null,
            "generation": generation, "worker_projects": projects,
        }))
        .unwrap();
        oah_core::fsx::write_atomic(&device, &contents).unwrap();
    };
    write_grants(true, 1);

    let claude_args: &[&str] = &["--print", "Summarize a public design"];
    let run = |root: &Path, mcp_root: &Path, launch: Option<(&str, &[&str])>| {
        let mut command = cli(&home);
        command
            .current_dir(root)
            .env("PATH", &path)
            .env("ORCA_TERMINAL_HANDLE", "term_fixture")
            .env("OAH_UNATTENDED", "1")
            .env_remove("CLAUDE_CONFIG_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some((agent, args)) = launch {
            command
                .args(["bridge", "run", agent, "--"])
                .args(args)
                .env("OAH_TEST_WORKER_CWD", mcp_root)
                .env("OAH_TEST_WORKER_MCP", env!("CARGO_BIN_EXE_oah"))
                .env("OAH_TEST_WORKER_AGENT", &other_agent)
                .env("OAH_TEST_WORKER_COPY", &copied_launcher)
                .env("OAH_TEST_WORKER_DEVICE", &home);
        } else {
            command.args(["bridge", "mcp", "--device"]).arg(&home);
        }
        command.spawn().unwrap()
    };
    let call = |input: &mut std::process::ChildStdin,
                arguments: Value,
                output: &mut BufReader<std::process::ChildStdout>| {
        writeln!(
            input,
            "{}",
            json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params": arguments
            })
        )
        .unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    };
    let status = |input: &mut std::process::ChildStdin,
                  output: &mut BufReader<std::process::ChildStdout>| {
        let result = call(
            input,
            json!({"name":"bridge_status","arguments":{}}),
            output,
        );
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap()["access"].clone()
    };
    for (root, mcp_root, launch, expected) in [
        (&project, &project, None, "unverified"),
        (
            &unapproved,
            &unapproved,
            Some(("claude", claude_args)),
            "unverified",
        ),
        (
            &project,
            &unapproved,
            Some(("claude", claude_args)),
            "unverified",
        ),
        (
            &project,
            &project,
            Some(("codex", &["app-server", "--listen", "ws://127.0.0.1:4500"])),
            "unverified",
        ),
        (
            &project,
            &project,
            Some(("codex", &["exec-server", "--listen=ws://127.0.0.1:4500"])),
            "unverified",
        ),
        (
            &project,
            &project,
            Some(("codex", &["exec", "--json", "Summarize a public design"])),
            "worker",
        ),
        (
            &project,
            &project,
            Some(("claude", &["--print", "Nested public fixture"])),
            "unverified",
        ),
        (
            &project,
            &project,
            Some(("claude", &["--print", "Direct descendant fixture"])),
            "unverified",
        ),
        (
            &project,
            &project,
            Some(("claude", &["--print", "Copied launcher fixture"])),
            "unverified",
        ),
    ] {
        let mut other = run(root, mcp_root, launch);
        let mut input = other.stdin.take().unwrap();
        let mut output = BufReader::new(other.stdout.take().unwrap());
        assert_eq!(status(&mut input, &mut output), expected);
        drop(input);
        assert!(other.wait().unwrap().success());
    }

    let settings = home.join(".claude.json");
    std::fs::write(&settings, r#"{"remoteControlAtStartup":true}"#).unwrap();
    let mut remote = run(&project, &project, Some(("claude", claude_args)));
    let mut input = remote.stdin.take().unwrap();
    let mut output = BufReader::new(remote.stdout.take().unwrap());
    assert_eq!(status(&mut input, &mut output), "unverified");
    drop(input);
    assert!(remote.wait().unwrap().success());
    std::fs::remove_file(settings).unwrap();

    #[cfg(target_os = "macos")]
    {
        let mut launch = cli(&home)
            .current_dir(&project)
            .env("PATH", &path)
            .env("OAH_TEST_WORKER_WAIT", "1")
            .args(["bridge", "run", "claude", "--"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let receipt = home.join(format!("gemini-worker-{}.json", launch.id()));
        let mut child_pid = String::new();
        BufReader::new(launch.stdout.take().unwrap())
            .read_line(&mut child_pid)
            .unwrap();
        assert!(receipt.is_file());
        let exit = Command::new("/bin/kill")
            .args(["-TERM", &launch.id().to_string()])
            .status()
            .unwrap();
        assert!(exit.success());
        assert_eq!(launch.wait().unwrap().code(), Some(143));
        assert!(!receipt.exists());
        assert!(
            !Command::new("/bin/kill")
                .args(["-0", child_pid.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
    }

    let mut worker = run(&project, &project, Some(("claude", claude_args)));
    let mut input = worker.stdin.take().unwrap();
    let mut output = BufReader::new(worker.stdout.take().unwrap());
    assert_eq!(status(&mut input, &mut output), "worker");
    for (question, code) in [
        (
            "Read the example from /tmp/synthetic-example",
            "OAH_BRIDGE_SENSITIVE",
        ),
        (
            "Summarize alternatives for a public interface",
            "OAH_BRIDGE_CHROME",
        ),
    ] {
        let result = call(
            &mut input,
            json!({"name":"ask_gemini_planner","arguments":{"question":question}}),
            &mut output,
        );
        assert_eq!(result["isError"], true);
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(code)
        );
    }

    write_grants(false, 2);
    assert_eq!(status(&mut input, &mut output), "unverified");
    write_grants(true, 3);
    assert_eq!(status(&mut input, &mut output), "worker");
    let off = cli(&home).args(["bridge", "off"]).output().unwrap();
    assert!(off.status.success());
    assert_eq!(status(&mut input, &mut output), "unverified");
    drop(input);
    assert!(worker.wait().unwrap().success());
    assert!(
        !home
            .join(format!("gemini-worker-{}.json", worker.id()))
            .exists()
    );
}
