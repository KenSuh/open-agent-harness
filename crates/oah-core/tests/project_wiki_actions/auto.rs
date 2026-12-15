use super::{Fixture, TODAY, app, code, populate_agent, tree, write};
use oah_core::config::AgentId;
use oah_core::dto::{
    AgentIdDto, AgentsProbeReq, WikiImportJevAvailability, WikiImportJevResult, WikiImportReply,
    WikiImportReq, WikiImportRunReq,
};
use oah_core::tasks::{CancelToken, NoProgress, Progress, ProgressSink};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const FAKE_AGENT: &str = r#"#!/bin/sh
case "$*" in
    "--help") printf '%s\n' '--print --restricted --safe-mode --settings --tools --strict-mcp-config --mcp-config --disallowed-tools --disable-slash-commands --no-chrome --no-session-persistence --output-format'; exit 0 ;;
    "--version") printf '%s\n' '2.1.332 (Claude Code)'; exit 0 ;;
    "auth status") printf '%s\n' '{"loggedIn":true}'; exit 0 ;;
esac
[ "${USER:-}" = "oah-wiki-user" ] || exit 21
for flag in --restricted --safe-mode --strict-mcp-config --disable-slash-commands --no-chrome --no-session-persistence; do
    case " $* " in *" $flag "*) ;; *) exit 21;; esac
done
case "$*" in *'--settings {"disableAllHooks":true}'*'--tools  --strict-mcp-config --mcp-config {"mcpServers":{}} --disallowed-tools mcp__*'*) ;; *) exit 21;; esac
IFS= read -r instructions
IFS= read -r input || :
id=$(printf '%s' "$input" | /usr/bin/cut -d '"' -f 4)
count=$(printf '%s' "$input" | /usr/bin/grep -o '"id":[0-9][0-9]*' | /usr/bin/wc -l)
if [ "$count" -gt 12 ] || [ "$count" -lt 1 ] || [ -z "$id" ]; then exit 21; fi
state=${0%/*}
printf '%s\n' "$id" >> "$state/calls"
if [ -f "$state/reject" ]; then
    printf '{"is_error":false,"result":"invalid answer"}\n'
    exit 0
fi
case "$input" in *'"path":"documents/doc-012.md"'*)
    if [ ! -f "$state/retried" ]; then
        : > "$state/retried"
        printf '{"is_error":false,"result":"invalid answer"}\n'
        exit 0
    fi ;;
esac
printf '{"is_error":false,"result":"{\\"source_id\\":\\"%s\\",\\"rows\\":[' "$id"
i=0
while [ "$i" -lt "$count" ]; do
    if [ "$i" != 0 ]; then printf ','; fi
    printf '{\\"id\\":%d,\\"topic\\":\\"Networking\\",\\"summary\\":\\"Maps verified routes.\\",\\"tags\\":[\\"design\\"]}' "$i"
    i=$((i+1))
done
printf ']}"}\n'
"#;

const FAKE_JEV: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then
    printf '%s\n' 'oah-project-tools @VERSION@'
    exit 0
fi
if [ "$1" != "jev" ] || [ "$3" != "--root" ]; then exit 21; fi
printf '{"schema":1,"version":"@VERSION@","tool":"jev","action":"%s","root":"%s","result":{"ok":true,' "$2" "$4"
case "$2" in
    wiki-status) printf '"status":"ready","supported":[]}}\n' ;;
    wiki-judge)
        input=$(/bin/cat)
        case "$input" in *'"approved":true'*'"excerpt":'*'"topic":'*) ;; *) exit 21;; esac
        case "$input" in *'/documents/'*|*'doc-000.md'*) exit 21;; esac
        count=$(printf '%s' "$input" | /usr/bin/grep -o '"excerpt":' | /usr/bin/wc -l)
        printf '"status":"used","supported":['
        i=0
        while [ "$i" -lt "$count" ]; do
            if [ "$i" != 0 ]; then printf ','; fi
            printf 'true'
            i=$((i+1))
        done
        printf ']}}\n'
        ;;
    *) exit 21;;
esac
"#;

fn executable(path: &Path, data: &str) {
    write(
        path.parent().unwrap(),
        path.file_name().unwrap().to_str().unwrap(),
        data.as_bytes(),
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct ProgressLog<'a> {
    events: Mutex<Vec<Progress>>,
    cancel_prompt: Option<&'a CancelToken>,
}

impl ProgressSink for ProgressLog<'_> {
    fn progress(&self, event: Progress) {
        if event.phase == "wiki-agent"
            && event.done > 0
            && let Some(token) = self.cancel_prompt
        {
            token.cancel();
        }
        self.events.lock().unwrap().push(event);
    }
}

#[test]
fn automatic_import_runs_the_entire_selection_and_reports_real_progress() {
    let fixture = Fixture::with_env(
        |project| {
            for (file, data) in oah_core::project_tools::wiki::standard_files(TODAY).unwrap() {
                write(project, &format!("docs/wiki/{file}"), &data);
            }
            write(
                project,
                "docs/wiki/networking.md",
                b"# Authored networking notes\n",
            );
            write(project, "docs/wiki/renamed.md", b"# An existing note\n");
            write(project, "docs/wiki/nested/notes.md", b"# A nested note\n");
            for i in 0..102 {
                write(
                    project,
                    &format!("documents/doc-{i:03}.md"),
                    b"# Route\n\nMaps verified routes.\n",
                );
            }
            for path in [
                "tests/fixtures/prompts/sample.txt",
                "pkg/parser/testdata/case.md",
                "src/test/resources/sample.txt",
                "spec/fixtures/example.md",
                "fixtures/example.md",
                "cypress/fixtures/example.md",
                "e2e/fixtures/example.md",
                "tests/data/example.txt",
                "dist/output.md",
                "out/export.txt",
                "docs/_build/text/index.txt",
                "coverage/notes.md",
                "generated/api.md",
            ] {
                write(project, path, b"fixture or generated output");
            }
        },
        |root, env| {
            let bin = root.join("agents");
            executable(&bin.join("claude"), FAKE_AGENT);
            env.set("USER", "oah-wiki-user");
            let search =
                std::env::join_paths([bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")])
                    .unwrap();
            env.set("PATH", search);
        },
    );
    populate_agent(&fixture);
    let runner = fixture
        .project
        .parent()
        .unwrap()
        .join("sidecar/oah-project-tools");
    executable(&runner, &FAKE_JEV.replace("@VERSION@", oah_core::VERSION));
    let cancel = CancelToken::new();
    let ctx = fixture.session.ctx(&cancel, &NoProgress);
    app::agents_probe(
        &ctx,
        AgentsProbeReq {
            agents: Some(vec![AgentIdDto(AgentId::Claude)]),
            sign_in: true,
            focus: false,
            opencode_details: None,
            capability_checks: None,
        },
    )
    .unwrap();
    let agent_dir = fixture.project.parent().unwrap().join("agents");
    let agent_bin = agent_dir.join("claude");
    let calls = || {
        fs::read_to_string(agent_dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let insufficient_help = FAKE_AGENT.replace("--safe-mode --settings", "--settings");
    executable(&agent_bin, &insufficient_help);
    let unsupported = app::project_wiki_import_with_runner(
        &ctx,
        fixture.req(WikiImportReq::Options),
        runner.clone(),
    )
    .unwrap();
    assert!(
        matches!(unsupported.reply, WikiImportReply::Options { agents, .. } if agents.is_empty())
    );
    executable(&agent_bin, FAKE_AGENT);
    let WikiImportReply::Options { agents, jev } = app::project_wiki_import_with_runner(
        &ctx,
        fixture.req(WikiImportReq::Options),
        runner.clone(),
    )
    .unwrap()
    .reply
    else {
        panic!("expected options")
    };
    assert_eq!(jev, WikiImportJevAvailability::Ready);
    assert_eq!(
        agents.iter().map(|row| row.id.0).collect::<Vec<_>>(),
        [AgentId::Claude]
    );
    let WikiImportReply::Scan {
        paths, truncated, ..
    } = app::project_wiki_import(&ctx, fixture.req(WikiImportReq::Scan { folder: None }))
        .unwrap()
        .reply
    else {
        panic!("expected discovered paths")
    };
    assert!(!truncated);
    let expected: Vec<_> = (0..102)
        .map(|i| format!("documents/doc-{i:03}.md"))
        .collect();
    assert_eq!(paths, expected);
    let nested = app::project_wiki_import(
        &ctx,
        fixture.req(WikiImportReq::Scan {
            folder: Some("docs".to_owned()),
        }),
    )
    .unwrap();
    assert!(
        matches!(nested.reply, WikiImportReply::Scan { paths, truncated: false, .. } if paths.is_empty())
    );
    let request = || {
        fixture.req(WikiImportRunReq {
            folder: Some("documents".to_owned()),
            paths: paths.clone(),
            agent: AgentIdDto(AgentId::Claude),
            jev: WikiImportJevAvailability::Ready,
            approved: true,
        })
    };
    let initial = tree(&fixture.project);
    for (id, approved) in [(AgentId::Codex, true), (AgentId::Claude, false)] {
        let mut refused = request();
        refused.input.agent = AgentIdDto(id);
        refused.input.approved = approved;
        assert_eq!(
            code(app::run_project_wiki_import(&ctx, refused, runner.clone())),
            "OAH_WIKI_IMPORT_INVALID"
        );
    }
    assert_eq!(calls(), 0);
    let mut reimport = request();
    reimport.input.folder = None;
    reimport
        .input
        .paths
        .push("docs/wiki/nested/notes.md".to_owned());
    assert_eq!(
        code(app::run_project_wiki_import(&ctx, reimport, runner.clone())),
        "OAH_WIKI_IMPORT_INVALID"
    );
    assert_eq!(tree(&fixture.project), initial);
    let stop = ProgressLog {
        events: Mutex::default(),
        cancel_prompt: Some(&cancel),
    };
    let cancelled =
        app::run_project_wiki_import_native(&fixture.session.ctx(&cancel, &stop), request());
    assert_eq!(code(cancelled), "OAH_TASK_CANCELLED");
    assert_eq!(tree(&fixture.project), initial);
    let progress = ProgressLog {
        events: Mutex::default(),
        cancel_prompt: None,
    };
    let live = CancelToken::new();
    let ctx = fixture.session.ctx(&live, &progress);
    let before_retry = calls();
    let result = app::run_project_wiki_import(&ctx, request(), runner.clone()).unwrap();
    assert_eq!(calls() - before_retry, 10);
    assert_eq!(result.documents, 102);
    assert_eq!(result.notes.len(), 102);
    assert_eq!(result.saved, result.notes);
    assert!(result.reused.is_empty());
    assert_eq!(result.jev, WikiImportJevResult::Used);
    assert!(result.changed);
    for phase in ["wiki-read", "wiki-agent", "wiki-jev", "wiki-write"] {
        assert!(
            progress
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|step| { step.phase == phase && step.done == 102 && step.total == Some(102) })
        );
    }
    let created = tree(&fixture.project);
    let note = String::from_utf8_lossy(&created[&result.notes[0]]);
    assert!(note.contains("networking") && note.contains("Maps verified routes."));
    assert!(note.contains("../..") && note.contains("[[networking]]"));
    assert_eq!(
        created["docs/wiki/networking.md"],
        initial["docs/wiki/networking.md"]
    );
    for source in &paths {
        assert_eq!(created[source], initial[source]);
    }
    fixture.write(&result.notes[0], note.replace('\n', "\r\n").as_bytes());
    let created = tree(&fixture.project);
    let again = app::run_project_wiki_import(&ctx, request(), runner.clone()).unwrap();
    assert_eq!(again.notes, result.notes);
    assert!(again.saved.is_empty());
    assert_eq!(again.reused, result.notes);
    assert!(!again.changed);
    assert_eq!(tree(&fixture.project), created);
    // A mixed run: one note went missing, so it is published again while the rest are reused unwritten.
    fs::remove_file(fixture.project.join(&result.notes[2])).unwrap();
    let mixed = app::run_project_wiki_import(&ctx, request(), runner.clone()).unwrap();
    assert_eq!(mixed.notes, result.notes);
    assert_eq!(mixed.saved, [result.notes[2].clone()]);
    let mut kept = result.notes.clone();
    kept.remove(2);
    assert_eq!(mixed.reused, kept);
    assert!(mixed.changed);
    assert_eq!(tree(&fixture.project), created);
    let mut without_jev = request();
    without_jev.input.jev = WikiImportJevAvailability::Off;
    let without_jev = app::run_project_wiki_import(&ctx, without_jev, runner.clone()).unwrap();
    assert_eq!(without_jev.jev, WikiImportJevResult::Off);
    assert!(!without_jev.changed);
    fs::write(agent_dir.join("reject"), b"").unwrap();
    let before_invalid = calls();
    assert_eq!(
        code(app::run_project_wiki_import(
            &ctx,
            request(),
            runner.clone()
        )),
        "OAH_WIKI_IMPORT_INVALID"
    );
    assert_eq!(calls() - before_invalid, 2);
    assert_eq!(tree(&fixture.project), created);
    fs::remove_file(agent_dir.join("reject")).unwrap();
    fixture.write(&result.notes[0], b"# Edited by the developer\n");
    fixture.write(&result.notes[1], b"# Edited by the developer too\n");
    let edited = tree(&fixture.project);
    let before_conflict = calls();
    let error = app::run_project_wiki_import(&ctx, request(), runner).unwrap_err();
    let blocked = error.to_dto(ctx.env);
    assert_eq!(blocked.code, "OAH_WIKI_PLAN_BLOCKED");
    assert!(blocked.message.contains(&result.notes[0]));
    assert!(blocked.message.contains(&result.notes[1]));
    assert_eq!(calls(), before_conflict);
    assert_eq!(tree(&fixture.project), edited);
}

#[test]
fn codex_is_selectable_and_imports_through_an_isolated_headless_run() {
    const CODEX_FIXTURE: &str = r#"#!/bin/sh
case "$*" in
    "--version") printf '%s\n' 'codex-cli 0.150.0'; exit 0 ;;
    "login status") printf '%s\n' 'Logged in using ChatGPT'; exit 0 ;;
    "exec --help") printf '%s\n' '--ignore-user-config --ignore-rules --ephemeral --skip-git-repo-check --sandbox --disable --json'; exit 0 ;;
esac
for feature in shell_tool unified_exec apps plugins image_generation view_image browser_use browser_use_external browser_use_full_cdp_access computer_use in_app_browser in_app_local_automation hooks tool_suggest skill_mcp_dependency_install code_mode_host remote_plugin multi_agent multi_agent_v2; do
    case " $* " in *" --disable $feature "*) ;; *) exit 21;; esac
done
case "$*" in
    *" features list") exit 0 ;;
esac
for flags in '--sandbox read-only' '--ignore-user-config' '--ignore-rules' 'web_search="disabled"' 'approval_policy="never"' 'mcp_servers={}'; do
    case "$*" in *"$flags"*) ;; *) exit 21;; esac
done
[ "${USER:-}" = "oah-wiki-user" ] && [ -z "${ANTHROPIC_API_KEY:-}" ] || exit 21
IFS= read -r instructions
IFS= read -r data || :
id=$(printf '%s' "$data" | /usr/bin/cut -d '"' -f 4)
[ -n "$id" ] || exit 22
printf '{"type":"item.completed","item":{"type":"agent_message","text":"{\\"source_id\\":\\"%s\\",\\"rows\\":[{\\"id\\":0,\\"topic\\":\\"Routing\\",\\"summary\\":\\"Maps routes.\\",\\"tags\\":[\\"design\\"]}]}"}}\n' "$id"
printf '{"type":"turn.completed"}\n'
"#;
    let fixture = Fixture::with_env(
        |project| {
            for (file, data) in oah_core::project_tools::wiki::standard_files(TODAY).unwrap() {
                write(project, &format!("docs/wiki/{file}"), &data);
            }
            write(
                project,
                "documents/routing.md",
                b"# Routing\nMaps verified routes.\n",
            );
        },
        |root, env| {
            let bin = root.join("agents");
            executable(&bin.join("codex"), CODEX_FIXTURE);
            env.set(
                "PATH",
                std::env::join_paths([bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")])
                    .unwrap(),
            );
            env.set("USER", "oah-wiki-user");
            env.set("ANTHROPIC_API_KEY", "fictional-claude-test-value");
        },
    );
    let token = CancelToken::new();
    let ctx = fixture.session.ctx(&token, &NoProgress);
    app::agents_probe(
        &ctx,
        AgentsProbeReq {
            agents: Some(vec![AgentIdDto(AgentId::Codex)]),
            sign_in: true,
            focus: false,
            opencode_details: None,
            capability_checks: None,
        },
    )
    .unwrap();
    let runner = fixture
        .project
        .parent()
        .unwrap()
        .join("sidecar/oah-project-tools");
    let agent = fixture.project.parent().unwrap().join("agents/codex");
    executable(
        &agent,
        &CODEX_FIXTURE.replace("features list\") exit 0", "features list\") exit 1"),
    );
    let unsupported = app::project_wiki_import_with_runner(
        &ctx,
        fixture.req(WikiImportReq::Options {}),
        runner.clone(),
    )
    .unwrap();
    assert!(
        matches!(unsupported.reply, WikiImportReply::Options { agents, .. } if agents.is_empty())
    );
    executable(&agent, CODEX_FIXTURE);
    assert!(!runner.exists());
    let options = app::project_wiki_import(&ctx, fixture.req(WikiImportReq::Options {})).unwrap();
    assert!(
        matches!(options.reply, WikiImportReply::Options { agents, jev: WikiImportJevAvailability::Off } if agents.iter().any(|agent| agent.id.0 == AgentId::Codex))
    );
    let selected = "documents/routing.md";
    let original = fs::read(fixture.project.join(selected)).unwrap();
    let reply = app::run_project_wiki_import_native(
        &ctx,
        fixture.req(WikiImportRunReq {
            folder: None,
            paths: vec![selected.to_owned()],
            agent: AgentIdDto(AgentId::Codex),
            jev: WikiImportJevAvailability::Ready,
            approved: true,
        }),
    )
    .unwrap();
    assert_eq!(reply.jev, WikiImportJevResult::Unavailable);
    assert_eq!(reply.saved.len(), 1);
    assert_eq!(fs::read(fixture.project.join(selected)).unwrap(), original);
}
