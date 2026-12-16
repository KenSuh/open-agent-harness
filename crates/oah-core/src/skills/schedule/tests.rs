use super::*;
use crate::paths::canonical_folder;
use serde_json::Value;
use std::path::PathBuf;

fn fixtures() -> Value {
    serde_json::from_str(include_str!("fixtures.json")).unwrap()
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap()
}

#[test]
fn definitions_and_quoting_match_the_pinned_release_with_native_argv() {
    let fixtures = fixtures();
    for plan in fixtures["plans"].as_array().unwrap() {
        let purpose = match string(&plan["purpose"]) {
            "skills" => Purpose::Skills,
            "sources" => Purpose::Sources,
            _ => unreachable!(),
        };
        let argv = plan["argv"].as_array().unwrap();
        let [command, subcommand, flag] = purpose.spec().args;
        assert_eq!(argv[1..], [command, subcommand, flag]);
        let entry = Entry {
            purpose,
            name: string(&plan["name"]).into(),
            plist: plan["plist"].as_str().map(PathBuf::from),
            project_root: string(&plan["project_root"]).into(),
            log_path: string(&plan["log_path"]).into(),
            argv: [
                string(&argv[0]).into(),
                command.into(),
                subcommand.into(),
                flag.into(),
            ],
        };
        let definition = if plan["platform"] == "darwin" {
            entry.launchd_plist()
        } else {
            entry.task_xml(string(&fixtures["start"])).into_bytes()
        };
        assert_eq!(entry.describe(), string(&plan["describe"]));
        assert_eq!(
            Fingerprint::of(&definition).to_hex(),
            string(&plan["sha256"])
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_id_respects_the_resolved_path_spelling_from_1714() {
    let canonical = PathBuf::from(r"\\?\C:\Root\Project");
    assert_eq!(
        windows_entry_id_path(Path::new(r"C:\Root\Project"), canonical.clone()),
        Path::new(r"C:\Root\Project")
    );
    assert_eq!(
        windows_entry_id_path(&canonical, canonical.clone()),
        canonical
    );
    assert_eq!(
        windows_entry_id_path(
            Path::new(r"\\server\share\project"),
            r"\\?\UNC\server\share\project".into()
        ),
        Path::new(r"\\server\share\project")
    );
}

#[test]
fn windows_backend_replays_the_pinned_call_sequence_in_private_scratch() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_folder(temp.path()).unwrap();
    let project = root.join("project 한 & more");
    fs::create_dir(&project).unwrap();
    let state = root.join("state");
    let executable = root.join("tools & more").join("oah.exe");
    let env = Env::new(&root)
        .unwrap()
        .with("HOME", &root)
        .with("USERPROFILE", &root)
        .with("LOCALAPPDATA", &root)
        .with("XDG_CACHE_HOME", &root);
    let entry = Entry::plan(
        Purpose::Skills,
        Platform::Windows,
        &project,
        &root,
        &state,
        &executable,
    )
    .unwrap();
    let source = Entry::plan(
        Purpose::Sources,
        Platform::Windows,
        &project,
        &root,
        &state,
        &executable,
    )
    .unwrap();
    let project_id = Fingerprint::of(project.to_str().unwrap().as_bytes()).to_hex();
    assert_eq!(
        entry.name(),
        format!("oah-skills-update-{}", &project_id[..10])
    );
    assert_eq!(
        source.name(),
        format!("oah-sources-check-{}", &project_id[..10])
    );
    assert_eq!(
        source.log_path,
        state.join("sources").join("scheduled-check.log")
    );
    assert!(!state.exists());

    let mut calls = Vec::new();
    let mut captured_xml = Vec::new();
    let mut registered = false;
    let mut run = |tool: &str, args: &[&OsStr]| {
        assert_eq!(tool, "schtasks");
        let operation = args[0].to_str().unwrap();
        if operation == "/Create" {
            let xml_path = Path::new(args[4]);
            assert!(xml_path.starts_with(&root));
            let bytes = fs::read(xml_path).unwrap();
            assert_eq!(bytes[..2], [0xff, 0xfe]);
            let xml = String::from_utf16(
                &bytes[2..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            assert!(xml.contains(&format!(
                "<Command>{}</Command>",
                escape(executable.to_str().unwrap())
            )));
            assert!(xml.contains("<Arguments>skills update --scheduled</Arguments>"));
            assert!(xml.contains(&format!(
                "<WorkingDirectory>{}</WorkingDirectory>",
                escape(project.to_str().unwrap())
            )));
            assert!(xml.contains("T10:00:00</StartBoundary>"));
            captured_xml.push(xml_path.to_owned());
            registered = true;
        }
        let mut argv = vec![tool.to_owned()];
        argv.extend(args.iter().enumerate().map(|(index, arg)| {
            if index == 2 {
                "$NAME".to_owned()
            } else if operation == "/Create" && index == 4 {
                "$XML".to_owned()
            } else {
                arg.to_str().unwrap().to_owned()
            }
        }));
        assert_eq!(args[2], entry.name());
        calls.push(argv);
        let success = registered;
        if operation == "/Delete" {
            registered = false;
        }
        Ok(ToolOutput {
            success,
            detail: String::new(),
        })
    };

    assert!(!entry.installed_with(&mut run).unwrap());
    assert!(!entry.remove_with(&mut run).unwrap());
    entry.install_with(&env, &mut run).unwrap();
    entry.install_with(&env, &mut run).unwrap();
    assert!(entry.installed_with(&mut run).unwrap());
    assert!(entry.remove_with(&mut run).unwrap());
    assert!(!entry.installed_with(&mut run).unwrap());
    assert_eq!(
        serde_json::to_value(calls).unwrap(),
        fixtures()["windows_calls"]
    );
    assert!(captured_xml.iter().all(|path| !path.exists()));
    assert!(state.join("toolkit").is_dir());

    let mut failure = |_: &str, args: &[&OsStr]| {
        Ok(ToolOutput {
            success: args[0] == "/Query",
            detail: " denied ".into(),
        })
    };
    let failed_delete = entry.remove_with(&mut failure).unwrap_err();
    assert_eq!(
        failed_delete.to_string(),
        "OAH_SCHEDULE_FAILED: schtasks /Delete failed: denied; check the OS scheduler permissions and retry"
    );
    let failed_create = entry.install_with(&env, &mut failure).unwrap_err();
    assert_eq!(
        failed_create.to_string(),
        "OAH_SCHEDULE_FAILED: schtasks /Create failed: denied; check the OS scheduler permissions and retry"
    );
}
