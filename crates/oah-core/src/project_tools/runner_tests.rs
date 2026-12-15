// 프로젝트 도구 실행기 어댑터 시험: 답 검증은 프로세스 없이, 인자·환경·없는 도구·다른 판·출력 상한·마감·취소는 가짜 도구 스크립트로 확인한다.
//! Tests of the project-tools adapter: the answer checks without a process, the rest against a stand-in tool.

use super::*;
use serde_json::{Value, json};

#[cfg(windows)]
#[test]
fn bundled_windows_tools_use_and_clean_the_explicit_root_and_refuse_a_shared_ancestor() {
    use std::process::Command;

    let system = std::env::var_os("SystemRoot").unwrap();
    let powershell = Path::new(&system).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let git = crate::paths::find_git(&Env::from_process().unwrap()).unwrap();
    let fixture = tempfile::tempdir_in(std::env::var_os("USERPROFILE").unwrap()).unwrap();
    let clean = fixture.path().join("Owned Scratch");
    let shared = fixture.path().join("Shared");
    let refused = shared.join("Owned Scratch");
    fs::create_dir(&clean).unwrap();
    fs::create_dir_all(&refused).unwrap();

    let setup = Command::new(&powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
                $ErrorActionPreference = 'Stop'
                $user = [Security.Principal.WindowsIdentity]::GetCurrent().User
                foreach ($folder in @($env:OWNED, $env:SHARED, $env:REFUSED)) {
                    $acl = New-Object Security.AccessControl.DirectorySecurity
                    $acl.SetOwner($user)
                    $acl.SetAccessRuleProtection($true, $false)
                    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
                        $user, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))
                    if ($folder -eq $env:SHARED) {
                        $everyone = [Security.Principal.SecurityIdentifier]::new('S-1-1-0')
                        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
                            $everyone, 'Modify', 'None', 'None', 'Allow'))
                    }
                    Set-Acl -LiteralPath $folder -AclObject $acl
                }
            "#,
        ])
        .env("OWNED", &clean)
        .env("SHARED", &shared)
        .env("REFUSED", &refused)
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");

    let marker = fixture.path().join("started");
    let child = r#"
        $ErrorActionPreference = 'Stop'
        function Invoke-Git($arguments) {
            $info = [Diagnostics.ProcessStartInfo]::new($env:OAH_TEST_GIT, $arguments)
            $info.UseShellExecute = $false
            $info.RedirectStandardOutput = $true
            $info.RedirectStandardError = $true
            $git = [Diagnostics.Process]::Start($info)
            $output = $git.StandardOutput.ReadToEnd().Trim()
            $errorText = $git.StandardError.ReadToEnd().Trim()
            $git.WaitForExit()
            if ($git.ExitCode -ne 0) { throw "Git exited $($git.ExitCode): $errorText" }
            $git.Dispose()
            return $output
        }
        [IO.File]::WriteAllText('started', 'yes')
        if ($env:TEMP -ne $env:TMP -or $env:OAH_SCRATCH_DIR) { exit 3 }
        [Console]::WriteLine($env:TEMP)
        [Console]::WriteLine((Invoke-Git '--version'))
        [void](Invoke-Git ('init --bare --quiet --template= "{0}/payload/repo.git"' -f $env:TEMP))
        $bare = Invoke-Git ('-C "{0}/payload/repo.git" rev-parse --is-bare-repository' -f $env:TMP)
        if ($bare -ne 'true') { exit 4 }
    "#;
    let args = ["-NoProfile", "-NonInteractive", "-Command", child].map(OsStr::new);
    let start = |selected: &Path| {
        let env = Env::new(fixture.path())
            .unwrap()
            .with("SystemRoot", &system)
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("GIT_CONFIG_GLOBAL", fixture.path().join("empty-gitconfig"))
            .with("TEMP", fixture.path())
            .with("TMP", fixture.path())
            .with(OVERRIDE, selected);
        let mut vars = tool_env(&env, fixture.path(), false);
        vars.push(("OAH_TEST_GIT".into(), git.as_os_str().to_owned()));
        run_bundled(
            &TreeRun {
                program: &powershell,
                args: &args,
                env: &vars,
                cwd: fixture.path(),
                deadline: Duration::from_secs(15),
                stdout_limit: 4096,
                stderr_limit: STDERR_LIMIT,
                grace: STOP_GRACE,
            },
            &CancelToken::new(),
            &[],
        )
    };
    let Ok(output) = start(&clean) else {
        panic!("the verified scratch fixture must allow the tool to run");
    };
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{}: {stdout:?}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let mut lines = stdout.lines();
    let used = Path::new(lines.next().unwrap());
    let expected_parent = clean.canonicalize().unwrap();
    let expected_parent = expected_parent
        .to_str()
        .unwrap()
        .strip_prefix(r"\\?\")
        .unwrap();
    assert_eq!(used.parent(), Some(Path::new(expected_parent)), "{used:?}");
    assert!(
        lines.next().unwrap().starts_with("git version "),
        "{stdout:?}"
    );
    assert_eq!(fs::read_dir(&clean).unwrap().count(), 0);
    fs::remove_file(&marker).unwrap();

    let blocked = start(&refused).unwrap_err();
    assert_eq!(
        RunnerError::from_run(blocked, false).code(),
        "OAH_SCRATCH_UNSAFE"
    );
    assert!(!marker.exists());
    assert_eq!(fs::read_dir(&refused).unwrap().count(), 0);
}

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// An exit status with `code`, as a finished tool would have.
fn exit(code: i32) -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::from_raw(code << 8)
    }
    #[cfg(windows)]
    {
        std::os::windows::process::ExitStatusExt::from_raw(code as u32)
    }
}

/// A complete answer about `root`, with every field the tool prints, free text and absolute paths included.
fn answer(action: &str, root: &Path) -> Value {
    json!({
        "schema": 1, "tool": "impact", "action": action, "ok": true, "state": "fresh",
        "reason": "", "performed": "none", "changed": 0,
        "root": root, "branch": "main", "head": HEAD,
        "store": {"path": root.join("private-store-path"), "source": "git-common-dir"},
        "map": {
            "commit": HEAD, "updated_at": "2026-11-28T00:00:00Z", "manifest": "m", "tool": "t", "result": "r",
            "dirty": 1, "untracked": 2, "includes_uncommitted": true, "files": 9, "excluded_paths": ["a/b.bin"],
            "excluded_total": 1, "sql_unparsed": 0, "warnings": ["a warning text"],
        },
        "graph": {
            "state": "absent", "detail": "graph detail text", "file": "graphify-out/graph.json",
            "commit": null, "nodes": 0, "edges": 0,
        },
        "runner": {"name": "oah-project-tools", "version": crate::VERSION, "frozen": true},
        "git": {"path": "/private-git-path/git", "version": "2.50.1"},
        "error": null, "warnings": ["another warning text"],
    })
}

fn finished(code: i32, stdout: impl Into<Vec<u8>>) -> Output {
    Output {
        status: exit(code),
        stdout: stdout.into(),
        stderr: Vec::new(),
    }
}

fn printed(code: i32, document: &Value) -> Output {
    finished(code, format!("{document}\n"))
}

#[test]
fn a_complete_answer_becomes_checked_values() {
    let dir = tempfile::tempdir().unwrap();
    let mut document = answer("refresh", dir.path());
    document["performed"] = json!("refreshed");
    document["changed"] = json!(7);
    let reply = read_answer(ImpactAction::Refresh, dir.path(), &printed(0, &document)).unwrap();
    assert_eq!(
        reply,
        ImpactReply {
            action: ImpactAction::Refresh,
            state: MapState::Fresh,
            performed: Performed::Refreshed,
            changed: 7,
            head: Some(HEAD.to_string()),
            branch: Some(String::from("main")),
            map: Some(MapSummary {
                commit: HEAD.to_string(),
                updated_at: Some("2026-11-28T00:00:00Z".to_string()),
                files: Some(9),
                dirty: 1,
                untracked: 2,
                includes_uncommitted: true,
                excluded_total: 1,
                sql_unparsed: 0,
            }),
            graph: Some(GraphSummary {
                state: GraphState::Absent,
                nodes: 0,
                edges: 0,
            }),
            refusal: None,
        }
    );
}

#[test]
fn a_fresh_answer_without_display_metadata_can_still_be_reused() {
    let dir = tempfile::tempdir().unwrap();
    let mut document = answer("status", dir.path());
    let map = document["map"].as_object_mut().unwrap();
    map.remove("updated_at");
    map.remove("files");
    let reply = read_answer(ImpactAction::Status, dir.path(), &printed(0, &document)).unwrap();
    assert_eq!(reply.state, MapState::Fresh);
    let map = reply.map.unwrap();
    assert_eq!((map.updated_at, map.files), (None, None));
}

#[test]
fn a_status_before_the_first_commit_has_no_head_map_or_graph() {
    let dir = tempfile::tempdir().unwrap();
    let mut document = answer("status", dir.path());
    for name in ["head", "branch", "map", "graph"] {
        document[name] = Value::Null;
    }
    document["state"] = json!("no_commit");
    let reply = read_answer(ImpactAction::Status, dir.path(), &printed(0, &document)).unwrap();
    assert_eq!(reply.state, MapState::NoCommit);
    assert_eq!(
        (reply.head, reply.branch, reply.map, reply.graph),
        (None, None, None, None)
    );
}

#[test]
fn a_refusal_is_an_answer_that_carries_the_code_and_none_of_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut document = answer("refresh", dir.path());
    document["ok"] = json!(false);
    document["state"] = json!("unavailable");
    document["reason"] = json!("git 2.20 at /private-git-path/git is too old");
    document["error"] = json!({
        "code": "OAH_PROJECT_TOOLS_GIT_UNSUPPORTED",
        "message": "git 2.20 at /private-git-path/git is too old",
    });
    let reply = read_answer(ImpactAction::Refresh, dir.path(), &printed(69, &document)).unwrap();
    assert_eq!(
        reply.refusal.as_deref(),
        Some("OAH_PROJECT_TOOLS_GIT_UNSUPPORTED")
    );
    assert_eq!(reply.state, MapState::Unavailable);
    let shown = format!("{reply:?}");
    for hidden in [
        "private",
        "too old",
        "warning text",
        "detail text",
        "graphify-out",
    ] {
        assert!(!shown.contains(hidden), "{hidden} in {shown}");
    }
}

#[test]
fn an_answer_that_cannot_be_used_is_refused_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let root = dir.path();
    let status = |change: &dyn Fn(&mut Value)| {
        let mut document = answer("status", root);
        change(&mut document);
        document
    };
    let refusal = |change: &dyn Fn(&mut Value)| {
        status(&|document| {
            document["ok"] = json!(false);
            document["error"] = json!({"code": "OAH_IMPACT_NO_COMMIT", "message": "m"});
            change(document);
        })
    };
    let whole = answer("status", root).to_string();
    let cases: Vec<(&str, Output, RunnerError)> = vec![
        (
            "not JSON",
            finished(0, "oah-project-tools: no answer\n"),
            ReplyProblem::Malformed.into(),
        ),
        ("nothing", finished(0, ""), ReplyProblem::Malformed.into()),
        (
            "two answers",
            finished(0, format!("{whole}\n{whole}\n")),
            ReplyProblem::Malformed.into(),
        ),
        (
            "text after the answer",
            finished(0, format!("{whole}\ndone\n")),
            ReplyProblem::Malformed.into(),
        ),
        (
            "a list",
            finished(0, format!("[{whole}]")),
            ReplyProblem::Malformed.into(),
        ),
        (
            "no schema",
            printed(0, &status(&|d| d["schema"] = Value::Null)),
            ReplyProblem::Schema.into(),
        ),
        (
            "another schema",
            printed(0, &status(&|d| d["schema"] = json!(2))),
            ReplyProblem::Schema.into(),
        ),
        (
            "another tool",
            printed(0, &status(&|d| d["tool"] = json!("jev"))),
            ReplyProblem::Request.into(),
        ),
        (
            "no tool",
            printed(0, &status(&|d| d["tool"] = Value::Null)),
            ReplyProblem::Request.into(),
        ),
        (
            "another action",
            printed(0, &status(&|d| d["action"] = json!("refresh"))),
            ReplyProblem::Request.into(),
        ),
        (
            "another version",
            printed(0, &status(&|d| d["runner"]["version"] = json!("0.0.1"))),
            ReplyProblem::Runner.into(),
        ),
        (
            "another program",
            printed(0, &status(&|d| d["runner"]["name"] = json!("oah"))),
            ReplyProblem::Runner.into(),
        ),
        (
            "another folder",
            printed(0, &status(&|d| d["root"] = json!(other.path()))),
            ReplyProblem::Root.into(),
        ),
        (
            "a folder that is not there",
            printed(0, &status(&|d| d["root"] = json!(root.join("gone")))),
            ReplyProblem::Root.into(),
        ),
        (
            "success that is not ok",
            printed(0, &refusal(&|_| {})),
            ReplyProblem::Outcome.into(),
        ),
        (
            "success with an error",
            printed(
                0,
                &status(&|d| d["error"] = json!({"code": "OAH_X", "message": ""})),
            ),
            ReplyProblem::Outcome.into(),
        ),
        (
            "a refusal that is ok",
            printed(69, &status(&|_| {})),
            ReplyProblem::Outcome.into(),
        ),
        (
            "a refusal without a reason",
            printed(69, &refusal(&|d| d["error"] = Value::Null)),
            ReplyProblem::Outcome.into(),
        ),
        (
            "a refusal whose code is text",
            printed(
                69,
                &refusal(&|d| d["error"]["code"] = json!("git failed in /private")),
            ),
            ReplyProblem::Outcome.into(),
        ),
        (
            "a status that built a map",
            printed(0, &status(&|d| d["performed"] = json!("built"))),
            ReplyProblem::Value.into(),
        ),
        (
            "a status that changed files",
            printed(0, &status(&|d| d["changed"] = json!(3))),
            ReplyProblem::Value.into(),
        ),
        (
            "a short head",
            printed(0, &status(&|d| d["head"] = json!("0123abc"))),
            ReplyProblem::Value.into(),
        ),
        (
            "a map commit that is no id",
            printed(
                0,
                &status(&|d| d["map"]["commit"] = json!(HEAD.to_uppercase())),
            ),
            ReplyProblem::Value.into(),
        ),
        (
            "a branch with a control character",
            printed(0, &status(&|d| d["branch"] = json!("main\u{1b}[31m"))),
            ReplyProblem::Value.into(),
        ),
        (
            "an unknown state",
            printed(0, &status(&|d| d["state"] = json!("ephemeral"))),
            ReplyProblem::Malformed.into(),
        ),
        (
            "a negative count",
            printed(0, &status(&|d| d["changed"] = json!(-1))),
            ReplyProblem::Malformed.into(),
        ),
        (
            "no runner",
            printed(0, &status(&|d| d["runner"] = Value::Null)),
            ReplyProblem::Malformed.into(),
        ),
        (
            "a usage error",
            printed(1, &status(&|_| {})),
            RunnerError::Failed(Failure::Exit(Some(1))),
        ),
        (
            "an internal error",
            printed(70, &status(&|_| {})),
            RunnerError::Failed(Failure::Exit(Some(70))),
        ),
    ];
    for (name, output, expected) in cases {
        let found = read_answer(ImpactAction::Status, root, &output);
        assert_eq!(found, Err(expected), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn the_answered_root_may_be_the_folder_behind_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let real = fs::canonicalize(dir.path()).unwrap().join("real");
    fs::create_dir(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let reply = read_answer(
        ImpactAction::Status,
        &link,
        &printed(0, &answer("status", &real)),
    );
    assert_eq!(reply.map(|reply| reply.state), Ok(MapState::Fresh));
}

#[cfg(windows)]
#[test]
fn the_answered_root_may_differ_in_letter_case() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Project");
    fs::create_dir(&root).unwrap();
    let shouted = PathBuf::from(root.to_str().unwrap().to_uppercase());
    let reply = read_answer(
        ImpactAction::Status,
        &root,
        &printed(0, &answer("status", &shouted)),
    );
    assert_eq!(reply.map(|reply| reply.state), Ok(MapState::Fresh));
}

#[test]
fn only_absolute_path_entries_outside_the_project_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let outside = dir.path().join("tools");
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::create_dir(&outside).unwrap();
    let given = std::env::join_paths([
        root.join("bin"),
        PathBuf::from("relative"),
        outside.clone(),
        fs::canonicalize(&root).unwrap().join("bin"),
        dir.path().join("missing"),
    ])
    .unwrap();
    let kept = path_outside(&given, &root).unwrap();
    let kept: Vec<PathBuf> = std::env::split_paths(&kept).collect();
    assert_eq!(kept, [outside, dir.path().join("missing")]);
    let only_inside = std::env::join_paths([root.join("bin")]).unwrap();
    assert_eq!(path_outside(&only_inside, &root), None);
}

#[test]
fn every_error_has_its_own_code_and_a_message_without_a_path() {
    let errors = [
        RunnerError::Unavailable,
        RunnerError::Version,
        RunnerError::Request,
        RunnerError::Cancelled {
            may_have_changed: true,
        },
        RunnerError::TimedOut {
            may_have_changed: true,
        },
        RunnerError::Output,
        RunnerError::Failed(Failure::Exit(Some(70))),
        RunnerError::Reply(ReplyProblem::Root),
    ];
    let codes: std::collections::BTreeSet<&str> = errors.iter().map(Coded::code).collect();
    assert_eq!(codes.len(), errors.len());
    for error in errors {
        assert!(is_code(error.code()), "{error:?}");
        let message = error.message();
        assert!(!message.contains(['/', '\\']), "{message}");
        assert_eq!(
            error.is_cancelled(),
            matches!(error, RunnerError::Cancelled { .. })
        );
    }
    for stopped in [
        RunnerError::Cancelled {
            may_have_changed: true,
        },
        RunnerError::TimedOut {
            may_have_changed: true,
        },
    ] {
        let message = stopped.message();
        assert!(message.contains("Check the status again"), "{message}");
        assert!(!message.contains("Impact Map"), "{message}");
    }
    let unchanged = RunnerError::Cancelled {
        may_have_changed: false,
    }
    .message();
    assert!(
        unchanged.contains("before they changed anything"),
        "{unchanged}"
    );
}

#[cfg(unix)]
mod with_a_tool {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use std::time::Instant;

    /// The steps a call reported.
    #[derive(Default)]
    struct Steps(Mutex<Vec<(&'static str, u32, Option<u32>)>>);

    impl ProgressSink for Steps {
        fn progress(&self, progress: Progress) {
            let step = (progress.phase, progress.done, progress.total);
            self.0.lock().unwrap().push(step);
        }
    }

    /// `action` behind the line that answers `--version` like this build's tool.
    fn versioned(action: &str) -> String {
        format!(
            "if [ \"$1\" = --version ]; then echo 'oah-project-tools {}'; exit 0; fi\n{action}",
            crate::VERSION
        )
    }

    /// Waits until the new script `program` can be started. A process another test thread forked while the file
    /// was being written can hold it open for writing for a moment, and starting it then fails as "text file busy".
    fn settle(program: &Path) {
        while let Err(error) = std::process::Command::new(program).arg("--settle").status() {
            assert_eq!(error.kind(), io::ErrorKind::ExecutableFileBusy, "{error}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A stand-in tool in its own folder, a project folder, and the session environment of a call.
    struct Stand {
        dir: tempfile::TempDir,
        tools: ProjectTools,
        root: PathBuf,
        env: Env,
    }

    impl Stand {
        /// `body` is the stand-in's shell text; `$here` is its folder. It names every program by absolute path,
        /// because it does not always get a `PATH`.
        fn new(body: &str) -> Stand {
            let dir = tempfile::tempdir().unwrap();
            let bin = fs::canonicalize(dir.path()).unwrap().join("bin");
            let root = dir.path().join("project");
            fs::create_dir(&bin).unwrap();
            fs::create_dir(&root).unwrap();
            let program = bin.join(SIDECAR_NAME);
            let script = format!(
                "#!/bin/sh\nif [ \"$1\" = --settle ]; then exit 0; fi\nhere=${{0%/*}}\n{body}\n"
            );
            fs::write(&program, script).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            settle(&program);
            let env = Env::new(dir.path()).unwrap();
            Stand {
                tools: ProjectTools::new(program),
                dir,
                root,
                env,
            }
        }

        /// A stand-in that prints `answer.json` and ends with `code`.
        fn answering(code: i32, document: &Value) -> Stand {
            let action = format!("/bin/cat \"$here/answer.json\"\nexit {code}");
            let stand = Stand::new(&versioned(&action));
            stand.answer(document);
            stand
        }

        fn answer(&self, document: &Value) {
            fs::write(self.bin("answer.json"), format!("{document}\n")).unwrap();
        }

        /// A file beside the stand-in.
        fn bin(&self, name: &str) -> PathBuf {
            self.tools.program.with_file_name(name)
        }

        /// The same stand-in with `deadline` for an action; the version check keeps a long one.
        fn within(mut self, deadline: Duration) -> Stand {
            self.tools.deadlines = Deadlines {
                version: Duration::from_secs(60),
                status: deadline,
                refresh: deadline,
            };
            self
        }

        fn call(
            &self,
            action: ImpactAction,
            cancel: &CancelToken,
        ) -> Result<ImpactReply, RunnerError> {
            let request = ImpactRequest {
                action,
                root: &self.root,
                git: None,
            };
            self.tools
                .impact_in(&self.env, cancel, &crate::tasks::NoProgress, &request)
        }
    }

    #[test]
    fn database_graph_reads_evidence_and_distinguishes_stored_map_states() {
        let stand = Stand::new(&versioned(
            "[ \"$1:$2:$3\" = impact:database-graph:--root ] && [ \"$#\" -eq 4 ] || exit 1\n/bin/cat \"$here/answer.json\"",
        ));
        let session = crate::app::Session::new(stand.env.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &crate::tasks::NoProgress);
        let mut document = answer("database-graph", &stand.root);
        for state in ["missing", "not_a_repository", "no_commit"] {
            document["state"] = json!(state);
            document["database_graph"] = Value::Null;
            stand.answer(&document);
            let graph = stand.tools.database_graph(&ctx, &stand.root).unwrap();
            assert_eq!(graph.state, WindowGraphState::Missing, "{state}");
            assert!(graph.nodes.is_empty() && graph.edges.is_empty(), "{state}");
        }
        document["state"] = json!("fresh");
        document["database_graph"] = json!({
            "state": "empty", "nodes": [], "edges": [], "truncated": false, "unparsed_files": 2
        });
        stand.answer(&document);
        let graph = stand.tools.database_graph(&ctx, &stand.root).unwrap();
        assert_eq!(
            (graph.state, graph.unparsed_files),
            (WindowGraphState::Empty, Some(2))
        );

        document["database_graph"]["nodes"] = json!([
            {"id": "db_view:items", "label": "items", "kind": "view", "group": "public"},
            {"id": "db_table:item", "label": "item", "kind": "table", "group": "public"}
        ]);
        document["database_graph"]["edges"] = json!([
            {"source": "db_view:items", "target": "db_table:item", "relation": "view-source",
             "path": "db/항목.sql", "line": 9}
        ]);
        for (map, graph, expected) in [
            ("fresh", "ready", WindowGraphState::Ready),
            ("stale", "stale", WindowGraphState::Stale),
        ] {
            document["state"] = json!(map);
            document["database_graph"]["state"] = json!(graph);
            stand.answer(&document);
            let graph = stand.tools.database_graph(&ctx, &stand.root).unwrap();
            assert_eq!(graph.state, expected);
            assert_eq!(graph.nodes.len(), 2);
            let [edge] = graph.edges.as_slice() else {
                panic!("expected one directed edge")
            };
            assert_eq!(
                (
                    edge.source.as_str(),
                    edge.target.as_str(),
                    edge.path.as_deref(),
                    edge.line
                ),
                (
                    "db_view:items",
                    "db_table:item",
                    Some("db/항목.sql"),
                    Some(9)
                )
            );
        }
    }

    #[test]
    fn database_graph_distinguishes_tool_refusals_from_a_missing_executable() {
        let stand = Stand::new(&versioned("/bin/cat \"$here/answer.json\"\nexit 69"));
        let session = crate::app::Session::new(stand.env.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &crate::tasks::NoProgress);
        let mut document = answer("database-graph", &stand.root);
        document["ok"] = json!(false);
        document["state"] = json!("unavailable");
        for code in [
            "OAH_GIT_MISSING",
            "OAH_PROJECT_TOOLS_GIT_UNSUPPORTED",
            "OAH_PROJECT_TOOLS_GIT_LAYOUT",
            "OAH_PROJECT_TOOLS_UNSAFE_CONFIG",
            "OAH_PROJECT_TOOLS_UNSAFE_STORE",
            "OAH_PROJECT_TOOLS_IO",
        ] {
            document["error"] = json!({"code": code, "message": "/private/sidecar/diagnostic"});
            stand.answer(&document);
            let refused = stand.tools.database_graph(&ctx, &stand.root).unwrap_err();
            assert_eq!(refused.code(), code);
            assert!(!refused.message().contains("/private/sidecar/diagnostic"));
        }
        let missing = ProjectTools::new(stand.bin("oah-project-tools-not-installed"));
        assert_eq!(
            missing.database_graph(&ctx, &stand.root).unwrap_err(),
            RunnerError::Unavailable
        );
    }

    #[test]
    fn database_graph_refuses_malformed_mismatched_and_oversize_answers() {
        let stand = Stand::new(&versioned("/bin/cat \"$here/answer.json\""));
        let session = crate::app::Session::new(stand.env.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &crate::tasks::NoProgress);
        let mut document = answer("database-graph", &stand.root);
        let node = json!({"id": "db_table:t", "label": "t", "kind": "table", "group": "public"});
        let edge =
            json!({"source": "db_table:t", "target": "db_table:t", "relation": "foreign-key"});
        for (data, problem) in [
            (Value::Null, ReplyProblem::Malformed),
            (
                json!({"state": "stale", "nodes": [], "edges": [], "truncated": false}),
                ReplyProblem::Value,
            ),
            (
                json!({"state": "ready", "nodes": vec![node.clone(); NODE_LIMIT + 1], "edges": [], "truncated": true}),
                ReplyProblem::Value,
            ),
            (
                json!({"state": "ready", "nodes": [node], "edges": vec![edge; EDGE_LIMIT + 1], "truncated": true}),
                ReplyProblem::Value,
            ),
        ] {
            document["database_graph"] = data;
            stand.answer(&document);
            assert_eq!(
                stand.tools.database_graph(&ctx, &stand.root).unwrap_err(),
                problem.into()
            );
        }
        fs::write(
            stand.bin("answer.json"),
            vec![b' '; DATABASE_ANSWER_LIMIT + 1],
        )
        .unwrap();
        assert_eq!(
            stand.tools.database_graph(&ctx, &stand.root).unwrap_err(),
            RunnerError::Output
        );
    }

    #[test]
    fn jev_prepare_passes_the_selection_and_refuses_invalid_scopes_before_start() {
        use crate::app::Session;
        use crate::dto::JevInput;

        let stand = Stand::new(&versioned(
            "/bin/cat > \"$here/input\"\n/bin/cat \"$here/answer.json\"",
        ));
        stand.answer(&json!({
            "schema": 1, "version": crate::VERSION, "tool": "jev", "action": "prepare",
            "root": stand.root, "result": {"ok": true, "status": "ready"},
        }));
        let session = Session::new(Env::new(stand.dir.path()).unwrap());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &crate::tasks::NoProgress);
        let prepare = |payload| {
            let request: JevInput = serde_json::from_value(payload).unwrap();
            stand.tools.jev(&ctx, &stand.root, &request)
        };
        let input = stand.bin("input");

        assert!(
            serde_json::from_value::<JevInput>(json!({"kind":"prepare","scopes":null})).is_err()
        );
        for invalid in [
            json!([]),
            json!(["impact", "impact"]),
            json!(["impact", "skills", "difficulty", "model", "impact"]),
        ] {
            assert!(matches!(
                prepare(json!({"kind":"prepare","scopes":invalid})),
                Err(RunnerError::Request)
            ));
            assert!(!input.exists());
        }
        assert!(
            prepare(json!({"kind":"prepare","scopes":["impact","difficulty"]}))
                .unwrap()
                .ok
        );
        assert_eq!(
            fs::read(&input).unwrap(),
            br#"{"scopes":["impact","difficulty"]}"#
        );
        assert!(prepare(json!({"kind":"prepare"})).unwrap().ok);
        assert!(fs::read(&input).unwrap().is_empty());
    }

    /// Cancels once `file` exists, which the stand-in writes when it is running.
    fn cancel_once(file: PathBuf, cancel: &CancelToken) -> std::thread::JoinHandle<()> {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(60);
            while !file.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            cancel.cancel();
        })
    }

    #[test]
    fn a_missing_tool_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let tools = ProjectTools::new(dir.path().join(SIDECAR_NAME));
        let request = ImpactRequest {
            action: ImpactAction::Status,
            root: dir.path(),
            git: None,
        };
        let env = Env::new(dir.path()).unwrap();
        let steps = Steps::default();
        let found = tools.impact_in(&env, &CancelToken::new(), &steps, &request);
        assert_eq!(found, Err(RunnerError::Unavailable));
        assert!(steps.0.lock().unwrap().is_empty());
        assert!(!tools.installed());
    }

    #[test]
    fn a_program_that_is_not_the_installed_tool_is_never_started() {
        let stand = Stand::new("echo ran > \"$here/ran\"");
        assert!(stand.tools.installed());
        let renamed = stand.bin("another-name");
        fs::copy(&stand.tools.program, &renamed).unwrap();
        let folder = stand.dir.path().join("folder").join(SIDECAR_NAME);
        fs::create_dir_all(&folder).unwrap();
        for program in [
            PathBuf::from("/bin/sh"),
            PathBuf::from(SIDECAR_NAME),
            PathBuf::from("bin").join(SIDECAR_NAME),
            renamed,
            folder,
        ] {
            let tools = ProjectTools::new(&program);
            assert!(!tools.installed(), "{}", program.display());
            let request = ImpactRequest {
                action: ImpactAction::Refresh,
                root: &stand.root,
                git: None,
            };
            let found = tools.impact_in(
                &stand.env,
                &CancelToken::new(),
                &crate::tasks::NoProgress,
                &request,
            );
            assert_eq!(
                found,
                Err(RunnerError::Unavailable),
                "{}",
                program.display()
            );
        }
        assert!(!stand.bin("ran").exists());
    }

    #[test]
    fn a_relative_root_or_git_is_refused_before_anything_starts() {
        let stand = Stand::new("echo ran > \"$here/ran\"");
        let requests = [
            (Path::new("project"), None),
            (stand.root.as_path(), Some(Path::new("git"))),
        ];
        for (root, git) in requests {
            let request = ImpactRequest {
                action: ImpactAction::Refresh,
                root,
                git,
            };
            let found = stand.tools.impact_in(
                &stand.env,
                &CancelToken::new(),
                &crate::tasks::NoProgress,
                &request,
            );
            assert_eq!(found, Err(RunnerError::Request));
        }
        assert!(!stand.bin("ran").exists());
    }

    #[test]
    fn a_tool_of_another_version_runs_no_action() {
        let exact = format!("echo 'oah-project-tools {}'", crate::VERSION);
        for printed in [
            String::from("echo 'oah-project-tools 0.0.1'; exit 0"),
            format!("echo 'oah {}'; exit 0", crate::VERSION),
            format!("{exact}; echo more; exit 0"),
            format!("{exact}; exit 3"),
            String::from("exit 0"),
        ] {
            let stand = Stand::new(&format!(
                "if [ \"$1\" = --version ]; then {printed}; fi\necho ran > \"$here/ran\""
            ));
            let found = stand.call(ImpactAction::Refresh, &CancelToken::new());
            assert_eq!(found, Err(RunnerError::Version), "{printed}");
            assert!(!stand.bin("ran").exists(), "{printed}");
        }
    }

    #[test]
    fn a_tool_that_cannot_be_started_or_is_killed_is_a_failure() {
        let stand = Stand::new(&versioned("kill -9 $$"));
        let found = stand.call(ImpactAction::Status, &CancelToken::new());
        assert_eq!(found, Err(RunnerError::Failed(Failure::Exit(None))));
        fs::set_permissions(&stand.tools.program, fs::Permissions::from_mode(0o644)).unwrap();
        let found = stand.call(ImpactAction::Status, &CancelToken::new());
        assert_eq!(
            found,
            Err(RunnerError::Failed(Failure::Io(
                io::ErrorKind::PermissionDenied
            )))
        );
    }

    /// What the stand-in of the next two tests saw: its arguments, its environment and its folder.
    const RECORD: &str = "printf '%s\\n' \"$@\" > \"$here/args\"\n/usr/bin/env > \"$here/env\"\npwd -P > \"$here/cwd\"\n/bin/cat \"$here/answer.json\"";

    /// The variables the stand-in saw, without the ones a shell adds for itself.
    fn seen(stand: &Stand) -> Vec<(String, String)> {
        let mut seen: Vec<(String, String)> = fs::read_to_string(stand.bin("env"))
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once('='))
            .filter(|(name, _)| !["PWD", "OLDPWD", "SHLVL", "_"].contains(name))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        seen.sort();
        seen
    }

    fn session(stand: &mut Stand) {
        let path = std::env::join_paths([
            stand.root.join("bin"),
            PathBuf::from("relative"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ])
        .unwrap();
        stand.env.set("PATH", path);
        stand.env.set("HOME", "/sample-home");
        stand.env.set("TMPDIR", "/sample-tmp");
        stand.env.set("GIT_CONFIG_GLOBAL", "/sample-home/gitconfig");
        stand.env.set("XDG_CONFIG_HOME", "");
        stand.env.set("OAH_STATE_DIR", "state");
        for hidden in [
            "GIT_DIR",
            "GIT_EXEC_PATH",
            "GIT_SSH_COMMAND",
            "PYTHONPATH",
            "PYTHONHOME",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "_MEIPASS2",
            "_PYI_ARCHIVE_FILE",
            "LANG",
            "LC_ALL",
            "OAH_HOME",
            "SAMPLE_API_KEY",
            "SSH_AUTH_SOCK",
        ] {
            stand.env.set(hidden, "hidden");
        }
    }

    #[test]
    fn the_tool_gets_fixed_arguments_the_allowed_environment_and_its_own_folder() {
        let mut stand = Stand::new(&versioned(RECORD));
        stand.answer(&answer("refresh", &stand.root));
        session(&mut stand);
        stand
            .call(ImpactAction::Refresh, &CancelToken::new())
            .unwrap();

        let args = fs::read_to_string(stand.bin("args")).unwrap();
        assert_eq!(
            args,
            format!("impact\nrefresh\n--root\n{}\n", stand.root.display())
        );
        let state = stand.dir.path().join("state").display().to_string();
        let expected = [
            ("GIT_CONFIG_GLOBAL", "/sample-home/gitconfig"),
            ("HOME", "/sample-home"),
            ("OAH_STATE_DIR", state.as_str()),
            ("PATH", "/usr/bin:/bin"),
            ("TMPDIR", "/sample-tmp"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()));
        assert_eq!(seen(&stand), expected);
        let cwd = fs::read_to_string(stand.bin("cwd")).unwrap();
        assert_eq!(Path::new(cwd.trim_end()), stand.bin("x").parent().unwrap());
    }

    #[test]
    fn a_trusted_git_is_passed_on_and_then_the_tool_gets_no_path() {
        let mut stand = Stand::new(&versioned(RECORD));
        stand.answer(&answer("status", &stand.root));
        session(&mut stand);
        let request = ImpactRequest {
            action: ImpactAction::Status,
            root: &stand.root,
            git: Some(Path::new("/sample-git/git")),
        };
        stand
            .tools
            .impact_in(
                &stand.env,
                &CancelToken::new(),
                &crate::tasks::NoProgress,
                &request,
            )
            .unwrap();
        let args = fs::read_to_string(stand.bin("args")).unwrap();
        let root = stand.root.display();
        assert_eq!(
            args,
            format!("impact\nstatus\n--root\n{root}\n--git\n/sample-git/git\n")
        );
        assert!(seen(&stand).iter().all(|(name, _)| name != "PATH"));
    }

    #[test]
    fn a_status_answer_comes_back_checked_with_its_progress() {
        let dir = tempfile::tempdir().unwrap();
        let stand = Stand::answering(0, &answer("status", dir.path()));
        stand.answer(&answer("status", &stand.root));
        let request = ImpactRequest {
            action: ImpactAction::Status,
            root: &stand.root,
            git: None,
        };
        let steps = Steps::default();
        let reply = stand
            .tools
            .impact_in(&stand.env, &CancelToken::new(), &steps, &request)
            .unwrap();
        assert_eq!(
            (reply.state, reply.performed, reply.refusal),
            (MapState::Fresh, Performed::None, None)
        );
        assert_eq!(reply.head.as_deref(), Some(HEAD));
        let phase = "impact-status";
        assert_eq!(
            *steps.0.lock().unwrap(),
            [
                (phase, 0, Some(2)),
                (phase, 1, Some(2)),
                (phase, 2, Some(2))
            ]
        );
    }

    #[test]
    fn a_copy_staged_under_a_platform_name_is_the_tool_too() {
        let stand = Stand::answering(0, &json!(null));
        stand.answer(&answer("status", &stand.root));
        let staged = stand.bin("oah-project-tools-macos");
        fs::copy(&stand.tools.program, &staged).unwrap();
        settle(&staged);
        let request = ImpactRequest {
            action: ImpactAction::Status,
            root: &stand.root,
            git: None,
        };
        let reply = ProjectTools::new(staged).impact_in(
            &stand.env,
            &CancelToken::new(),
            &crate::tasks::NoProgress,
            &request,
        );
        assert_eq!(reply.map(|reply| reply.state), Ok(MapState::Fresh));
    }

    #[test]
    fn a_refusal_of_the_tool_comes_back_as_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let stand = Stand::answering(69, &answer("refresh", dir.path()));
        let mut document = answer("refresh", &stand.root);
        document["ok"] = json!(false);
        document["state"] = json!("not_a_repository");
        document["error"] = json!({"code": "OAH_NOT_A_REPO", "message": "a text with /a/path"});
        stand.answer(&document);
        let reply = stand
            .call(ImpactAction::Refresh, &CancelToken::new())
            .unwrap();
        assert_eq!(reply.refusal.as_deref(), Some("OAH_NOT_A_REPO"));
        assert_eq!(reply.state, MapState::NotARepository);
    }

    #[test]
    fn every_status_asks_the_tool_again() {
        let stand = Stand::new(&versioned(
            "echo asked >> \"$here/asked\"\n/bin/cat \"$here/answer.json\"",
        ));
        let mut document = answer("status", &stand.root);
        document["state"] = json!("stale");
        stand.answer(&document);
        let first = stand
            .call(ImpactAction::Status, &CancelToken::new())
            .unwrap();
        document["state"] = json!("fresh");
        stand.answer(&document);
        let second = stand
            .call(ImpactAction::Status, &CancelToken::new())
            .unwrap();
        assert_eq!(
            (first.state, second.state),
            (MapState::Stale, MapState::Fresh)
        );
        assert_eq!(
            fs::read_to_string(stand.bin("asked")).unwrap(),
            "asked\nasked\n"
        );
    }

    #[test]
    fn output_past_a_cap_stops_the_tool() {
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        for stream in ["", " >&2"] {
            let stand = Stand::new(&versioned(&format!(
                "while :; do echo {line}{stream}; done"
            )));
            let started = Instant::now();
            let found = stand.call(ImpactAction::Status, &CancelToken::new());
            assert_eq!(found, Err(RunnerError::Output), "{stream}");
            assert!(started.elapsed() < Duration::from_secs(60));
        }
    }

    #[test]
    fn a_run_past_its_deadline_is_stopped_and_only_a_refresh_may_have_saved() {
        let stand = Stand::new(&versioned("/bin/sleep 30")).within(Duration::from_millis(300));
        for (action, may_have_changed) in
            [(ImpactAction::Refresh, true), (ImpactAction::Status, false)]
        {
            let started = Instant::now();
            let found = stand.call(action, &CancelToken::new());
            assert_eq!(found, Err(RunnerError::TimedOut { may_have_changed }));
            assert!(started.elapsed() < Duration::from_secs(25));
        }
    }

    #[test]
    fn a_cancelled_refresh_is_stopped_and_may_have_saved() {
        let stand = Stand::new(&versioned("echo ready > \"$here/ready\"\n/bin/sleep 30"));
        let cancel = CancelToken::new();
        let canceller = cancel_once(stand.bin("ready"), &cancel);
        let started = Instant::now();
        let found = stand.call(ImpactAction::Refresh, &cancel);
        canceller.join().unwrap();
        assert_eq!(
            found,
            Err(RunnerError::Cancelled {
                may_have_changed: true
            })
        );
        assert!(found.unwrap_err().is_cancelled());
        assert!(started.elapsed() < Duration::from_secs(25));
    }

    #[test]
    fn a_cancellation_during_the_version_check_changed_nothing() {
        let stand = Stand::new(
            "if [ \"$1\" = --version ]; then echo ready > \"$here/ready\"; /bin/sleep 30; fi\necho ran > \"$here/ran\"",
        );
        let cancel = CancelToken::new();
        let canceller = cancel_once(stand.bin("ready"), &cancel);
        let found = stand.call(ImpactAction::Refresh, &cancel);
        canceller.join().unwrap();
        assert_eq!(
            found,
            Err(RunnerError::Cancelled {
                may_have_changed: false
            })
        );
        assert!(!stand.bin("ran").exists());
    }

    #[test]
    fn a_cancellation_before_the_start_runs_nothing() {
        let stand = Stand::new(&format!("echo ran >> \"$here/ran\"\n{}", versioned("")));
        let cancel = CancelToken::new();
        cancel.cancel();
        let found = stand.call(ImpactAction::Refresh, &cancel);
        assert_eq!(
            found,
            Err(RunnerError::Cancelled {
                may_have_changed: false
            })
        );
        assert!(!stand.bin("ran").exists());
    }
}

fn query_answer(root: &Path) -> Value {
    let mut document = answer("query", root);
    document["query"] = json!({
        "target": "src/app.py", "kind": "file", "known": true, "refusal": null, "file_kind": "code",
        "total": 2, "matched": 2, "offset": 0, "page": 50, "group": null,
        "counts": {"pin": 1, "exec": 0, "link": 0, "mention": 1},
        "layers": {"gates": 1, "lexical": 1},
        "rows": [
            {"id": "pin|gates|GATES.md|3", "binding": "pin", "layer": "gates", "kind": "gate", "source": "GATES.md",
             "line": 3, "detail": "G1 check", "score": 0, "entity": null},
            {"id": "mention|lexical|문서/안내.md|1", "binding": "mention", "layer": "lexical", "kind": "doc",
             "source": "문서/안내.md", "line": 1, "detail": "stem", "score": 1, "entity": "db_table:orders"},
        ],
        "coverage": {"map": "fresh", "map_reason": null, "graph": "absent", "gates": "available", "gate_count": 1, "db": "unavailable",
                     "history": 3, "ambiguous": [{"name": "app", "files": 40}], "ambiguous_total": 1,
                     "excluded_total": 0, "sql_unparsed": 0, "complete": false},
        "map_id": format!("sha256:{}", "ab".repeat(32)),
    });
    document
}

fn query_request(root: &Path) -> QueryRequest<'_> {
    QueryRequest {
        root,
        git: None,
        target: "src/app.py",
        offset: 0,
        group: None,
    }
}

#[test]
fn a_query_page_becomes_checked_rows_and_bad_values_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let document = query_answer(dir.path());
    let output = printed(0, &document);
    let page = read_query(&output, &query_request(dir.path()), false)
        .unwrap()
        .unwrap();
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.rows[1].source, "문서/안내.md");
    assert_eq!(page.coverage.gates, QueryLayerState::Available);
    // The base answer of a query is checked like a status: read only, this action, this folder.
    assert!(read_answer(ImpactAction::Query, dir.path(), &output).is_ok());

    assert_eq!(page.map_id, Some(format!("sha256:{}", "ab".repeat(32))));
    let broken: [(&str, Value); 11] = [
        ("/map_id", json!("sha256:XYZ")),
        ("/map_id", json!("abab")),
        ("/rows/0/source", json!("/etc/passwd")),
        ("/rows/0/source", json!("../outside.py")),
        ("/rows/0/source", json!("C:/x.py")),
        ("/rows/0/detail", json!("bad\u{0007}text")),
        ("/rows/1/id", json!("pin|gates|GATES.md|3")),
        ("/rows/0/entity", json!("orders")),
        ("/offset", json!(50)),
        ("/total", json!(5)),
        ("/refusal", json!("not a code")),
    ];
    for (pointer, value) in broken {
        let mut wrong = document.clone();
        *wrong["query"].pointer_mut(pointer).unwrap() = value;
        assert!(
            matches!(
                read_query(&printed(0, &wrong), &query_request(dir.path()), false),
                Err(RunnerError::Reply(ReplyProblem::Value))
            ),
            "{pointer}"
        );
    }
    let mut asked_other_group = query_request(dir.path());
    asked_other_group.group = Some(QueryGroup::Possible);
    assert!(read_query(&output, &asked_other_group, false).is_err());

    // A refusal carries no page; an answer without one when nothing was refused is malformed.
    let mut refused = document.clone();
    refused["query"] = Value::Null;
    assert_eq!(
        read_query(&printed(69, &refused), &query_request(dir.path()), true).unwrap(),
        None
    );
    assert!(read_query(&printed(0, &refused), &query_request(dir.path()), false).is_err());

    // A query that reports a change is not a query.
    let mut changed = document;
    changed["performed"] = json!("refreshed");
    assert!(matches!(
        read_answer(ImpactAction::Query, dir.path(), &printed(0, &changed)),
        Err(RunnerError::Reply(ReplyProblem::Value))
    ));
}
