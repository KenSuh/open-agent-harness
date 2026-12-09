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
            let mut args = std::env::args_os().skip(1);
            let cwd = args.next().unwrap();
            if cwd == "--fixture-wait" {
                println!("{}", std::process::id());
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            let status = std::process::Command::new(args.next().unwrap())
                .current_dir(cwd)
                .args(args).status().unwrap();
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

    let run = |root: &Path, mcp_root: &Path, wrapped: bool| {
        let mut command = cli(&home);
        command
            .current_dir(root)
            .env("PATH", &path)
            .env("ORCA_TERMINAL_HANDLE", "term_fixture")
            .env("OAH_UNATTENDED", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if wrapped {
            command
                .args(["bridge", "run", "claude", "--"])
                .arg(mcp_root)
                .arg(env!("CARGO_BIN_EXE_oah"));
        }
        command
            .args(["bridge", "mcp", "--device"])
            .arg(&home)
            .spawn()
            .unwrap()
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
    for (root, mcp_root, wrapped) in [
        (&project, &project, false),
        (&unapproved, &unapproved, true),
        (&project, &unapproved, true),
    ] {
        let mut other = run(root, mcp_root, wrapped);
        let mut input = other.stdin.take().unwrap();
        let mut output = BufReader::new(other.stdout.take().unwrap());
        assert_eq!(status(&mut input, &mut output), "unverified");
        drop(input);
        assert!(other.wait().unwrap().success());
    }

    #[cfg(target_os = "macos")]
    {
        let mut launch = cli(&home)
            .current_dir(&project)
            .env("PATH", &path)
            .args(["bridge", "run", "claude", "--", "--fixture-wait"])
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

    let mut worker = run(&project, &project, true);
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
