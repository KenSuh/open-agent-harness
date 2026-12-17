#![cfg(any(target_os = "macos", target_os = "linux", windows))]

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use num_traits::ToPrimitive;
use oah_core::error::Coded;
use oah_core::project_tools::impact_map_manifest::query_rows::{
    FoundIn, QueryOptions, QuerySettings, Row, ambiguous, cap, db_identity, merge_maps,
    normalize_entity, query, rerun_plan, row_json, select_scope,
};
use oah_core::project_tools::runner::{QueryBinding, QueryLayer};
use oah_core::tasks::CancelToken;
use serde_json::{Value, json};

fn fixture() -> Value {
    let worktree = json!({
        "files": {
            "src/widget.ts": "code", "lib/widget.ts": "code", "src/local.ts": "code",
            "test/run.py": "test", "db/01.sql": "migration", "db/02.sql": "migration",
            "wiki/Café.md": "doc", "src/other.ts": "code", "docs/notes.md": "doc"
        },
        "hits": {
            "src/widget.ts": [
                ["test/run.py", 5, "exec"], ["test/run.py", 8, "exec"], ["test/run.py", 8, "pin"],
                ["test/run.py", 9, "literal"], ["wiki/Café.md", 6, "wikilink"],
                ["wiki/Café.md", 10, "literal"], ["src/widget.ts", 1, "exec"]
            ],
            "widget.ts": [["docs/notes.md", 2, "pin"]],
            "widget": [["docs/notes.md", 4, "wikilink"]],
            "local.ts": [["test/run.py", 11, "exec"]],
            "local": [["docs/notes.md", 1, "pin"]],
            "gone.ts": [["docs/notes.md", 1, "wikilink"]]
        },
        "db": {
            "entities": {
                "db_table:widget": {
                    "name": "widget", "events": [["db/01.sql", 4, "create"], ["db/01.sql", 7, "alter"]],
                    "indexes": [["idx_é", "db/01.sql", 3]]
                },
                "db_routine:list_widgets": {
                    "name": "list_widgets", "events": [["db/02.sql", 1, "create"]], "indexes": []
                },
                "db_grant:reader": {
                    "name": "reader", "events": [["db/02.sql", 12, "grant"]], "indexes": []
                }
            },
            "links": [
                ["db_routine:list_widgets", "db_table:widget", "reads", "db/02.sql", 9],
                ["db_table:widget", "db_table:widget", "self", "db/01.sql", 6],
                ["db_grant:reader", "db_table:widget", "allows", "db/02.sql", null]
            ],
            "unparsed": []
        },
        "db_hits": {
            "widget": [["src/widget.ts", 6], ["src/widget.ts", 3], ["test/run.py", 2],
                       ["docs/notes.md", 5], ["db/02.sql", 9]],
            "list_widgets": [["src/local.ts", 2]]
        },
        "history": [
            ["a", ["src/other.ts"]], ["b", ["src/widget.ts", "test/run.py", "gone.ts"]],
            ["c", ["src/widget.ts", "test/run.py", "src/other.ts", "src/local.ts"]],
            ["d", ["src/widget.ts", "src/other.ts"]], ["e", ["src/widget.ts", "src/local.ts"]]
        ]
    });
    let mut branch = worktree.clone();
    branch["files"]
        .as_object_mut()
        .unwrap()
        .remove("lib/widget.ts");
    branch["files"]["branch-only.ts"] = json!("code");
    branch["hits"]["src/widget.ts"] = json!([
        ["test/run.py", 5, "exec"],
        ["test/run.py", 9, "pin"],
        ["branch-only.ts", 2, "literal"]
    ]);
    branch["db"]["entities"]["db_table:widget"]["events"][0][2] = json!("alter");
    branch["db_hits"]["widget"]
        .as_array_mut()
        .unwrap()
        .push(json!(["branch-only.ts", 4]));
    branch["history"] = json!([["x", ["src/widget.ts", "branch-only.ts"]]]);
    json!({
        "worktree": worktree,
        "branch": branch,
        "targets": ["src/widget.ts", "src/local.ts", "db/01.sql", "db/02.sql", "gone.ts",
                    "db_table: WIDGET ", "db_routine:LIST_WIDGETS", "db_grant:READER"],
        "gates": [
            {"ledger": "GATES.md", "gate_id": "G1", "check": "python src/widget.ts", "expect": ""},
            {"ledger": "GATES.md", "gate_id": "G2", "check": "rg token widget.ts", "expect": ""},
            {"ledger": "GATES.md", "gate_id": "G3", "check": "echo src/widget.ts", "expect": ""},
            {"ledger": "GATES.md", "gate_id": "G4", "check": "", "expect": "compare /tmp/src/widget.ts"},
            {"ledger": "GATES.md", "gate_id": "G5", "check": "python src/local.ts | grep ok", "expect": ""},
            {"ledger": "GATES.md", "gate_id": "G6", "check": "echo widget", "expect": ""}
        ],
        "graph": {
            "files": {"a": "src/widget.ts", "a2": "src/widget.ts", "b": "src/other.ts",
                      "c": "wiki/Café.md", "d": "missing", "e": ""},
            "edges": [["a", "b", "reads"], ["b", "a2", "reads"], ["b", "a", "imports"],
                      ["b", "a", ""], ["a", "c", ""], ["a", "d", "reads"], ["e", "a", "reads"],
                      ["a", "a2", "self"]]
        },
        "settings": {"min_needle": 3, "max_ambiguity": 1, "cochange_commits": 3,
                     "cochange_max_files": 3, "wiki_dirs": ["wiki/"], "db_globs": ["db/**/*.sql"]},
        "scopes": [[["SRC/", "wiki/Cafe\u{0301}.md"], ["doc", "code"]],
                   [["src/widget"], []], [[], ["test"]], [["repo"], ["absent"]]]
    })
}

fn observe(input: &Value) -> Value {
    let wiki_dirs: Vec<String> =
        serde_json::from_value(input["settings"]["wiki_dirs"].clone()).unwrap();
    let db_globs: Vec<String> =
        serde_json::from_value(input["settings"]["db_globs"].clone()).unwrap();
    let settings = QuerySettings {
        min_needle: 3,
        max_ambiguity: 1,
        cochange_commits: 3,
        cochange_max_files: 3,
        wiki_dirs: &wiki_dirs,
        db_globs: &db_globs,
    };
    let targets: Vec<String> = serde_json::from_value(input["targets"].clone()).unwrap();
    let gates = serde_json::from_value::<Vec<_>>(input["gates"].clone()).unwrap();
    let graph = serde_json::from_value(input["graph"].clone()).unwrap();
    let options = || QueryOptions {
        settings,
        gates: &gates,
        graph: Some(&graph),
    };
    let branch_options = || QueryOptions {
        settings,
        gates: &[],
        graph: None,
    };
    let worktree = &input["worktree"];
    let branch = &input["branch"];
    let cancel = CancelToken::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mine = query(worktree, &targets, options(), &cancel, deadline).unwrap();
    let theirs = query(branch, &targets, branch_options(), &cancel, deadline).unwrap();
    let merged = merge_maps(&mine, &theirs);
    let encode = |row: &Row| {
        let origin = merged
            .found
            .iter()
            .find_map(|(found, origin)| (row == *found).then_some(*origin));
        row_json(row, Some(origin.unwrap_or(FoundIn::Worktree))).unwrap()
    };
    let (shown, total, overflow) = cap(&mine, &1.into(), false);
    let (strong, strong_total, _) = cap(&mine, &0.into(), true);
    let (merged_shown, merged_total, merged_overflow) =
        cap(merged.ranked.iter().copied(), &30.into(), false);
    let plan = rerun_plan(&mine)
        .into_iter()
        .map(|item| {
            json!({
                "source": item.source, "line": item.line.and_then(ToPrimitive::to_u64),
                "binding": item.binding, "targets": item.targets
            })
        })
        .collect::<Vec<_>>();
    let scopes = input["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            let strings =
                |items: &Value| -> Vec<String> { serde_json::from_value(items.clone()).unwrap() };
            let scope = strings(&pair[0]);
            let kinds = strings(&pair[1]);
            select_scope(
                &scope.iter().map(String::as_str).collect::<Vec<_>>(),
                worktree["files"].as_object().unwrap(),
                &kinds.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    let absent = json!({"db": null, "files": {}, "hits": {}, "history": [], "db_hits": {}});
    let refusal = |data, target| {
        let error = query(data, &[target], options(), &cancel, deadline).unwrap_err();
        json!([error.code(), error.message()])
    };
    let zero = query(
        worktree,
        &["src/widget.ts"],
        QueryOptions {
            settings: QuerySettings {
                cochange_commits: 0,
                ..settings
            },
            ..options()
        },
        &cancel,
        deadline,
    )
    .unwrap();
    json!({
        "mine": mine.iter().map(|row| row_json(row, None).unwrap()).collect::<Vec<_>>(),
        "theirs": theirs.iter().map(|row| row_json(row, None).unwrap()).collect::<Vec<_>>(),
        "merged": merged.ranked.iter().map(|row| encode(row)).collect::<Vec<_>>(),
        "ambiguous": [ambiguous(worktree, &targets, settings, &cancel, deadline).unwrap(),
                      ambiguous(branch, &targets, settings, &cancel, deadline).unwrap()],
        "cap": [shown.iter().map(|row| row_json(row, None).unwrap()).collect::<Vec<_>>(), total, overflow],
        "strong": [strong.iter().map(|row| row_json(row, None).unwrap()).collect::<Vec<_>>(), strong_total, 0],
        "identity": [
            db_identity(worktree, "mine", &shown, None, None).unwrap(),
            db_identity(worktree, "mine", &merged_shown, Some(&merged.found), Some((branch, "theirs"))).unwrap(),
            db_identity(&absent, "mine", &merged_shown, Some(&merged.found), Some((branch, "theirs"))).unwrap(),
            db_identity(worktree, "mine", &merged_shown, Some(&merged.found), Some((&absent, "theirs"))).unwrap(),
            db_identity(&absent, "mine", &[], None, None).unwrap()
        ],
        "merged_cap": [merged_shown.iter().map(|row| encode(row)).collect::<Vec<_>>(), merged_total, merged_overflow],
        "plan": plan, "scope": scopes,
        "refusal": [refusal(worktree, "db_table:unknown"), refusal(&absent, "db_table:widget")],
        "normalize": (["db_table: WIDGET ", "db_routine:Σ", "db_grant: ", "db_table:", "DB_TABLE:widget"]
            .map(normalize_entity)),
        "zero_history": zero.iter().map(|row| row_json(row, None).unwrap()).collect::<Vec<_>>()
    })
}

#[test]
fn synthetic_maps_keep_strong_rows_and_report_provenance() {
    let actual = observe(&fixture());
    let strong = actual["strong"][1].as_u64().unwrap();
    assert!(strong > 1);
    assert_eq!(
        actual["cap"][0].as_array().unwrap().len() as u64,
        strong + 1
    );
    assert!(actual["cap"][2].as_u64().unwrap() > 0);
    assert_eq!(actual["ambiguous"][0].as_array().unwrap().len(), 2);
    assert!(actual["ambiguous"][1].as_array().unwrap().is_empty());
    for origin in ["worktree", "default-branch", "both"] {
        assert!(
            actual["merged"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["found_in"] == origin)
        );
    }
    assert!(
        actual["identity"][1]["merged_output"]
            .as_str()
            .is_some_and(|digest| digest.len() == 64)
    );
    assert_eq!(actual["refusal"][0][0], "OAH_IMPACT_UNKNOWN_ENTITY");
    assert_eq!(actual["refusal"][1][0], "OAH_IMPACT_DB_UNAVAILABLE");
}

#[test]
fn observes_cancellation_before_querying() {
    let input = fixture();
    let cancel = CancelToken::new();
    cancel.cancel();
    let options = QueryOptions {
        settings: QuerySettings {
            min_needle: 3,
            max_ambiguity: 1,
            cochange_commits: 3,
            cochange_max_files: 3,
            wiki_dirs: &[],
            db_globs: &[],
        },
        gates: &[],
        graph: None,
    };
    let error = query(
        &input["worktree"],
        &["src/widget.ts"],
        options,
        &cancel,
        Instant::now() + Duration::from_secs(10),
    )
    .unwrap_err();
    assert_eq!(error.code(), "OAH_TASK_CANCELLED");
}

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const ORACLE: &str = r#"
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
from subprocess import check_output
import sys
from tarfile import open as tar_open
from tempfile import TemporaryDirectory

assert sys.version_info[:2] == (3, 14)
raw = check_output(['git', '-c', 'core.autocrlf=false', '-c', 'core.eol=lf',
                    'archive', '--format=tar', sys.argv[1], 'src'])
x = json.loads(sys.stdin.buffer.read())
with TemporaryDirectory() as directory:
    with tar_open(fileobj=BytesIO(raw)) as tree:
        tree.extractall(directory, filter='data')
    source = Path(directory) / 'src'
    assert sha256((source / 'oah/impact/query.py').read_bytes()).hexdigest() == 'e7d72446f73bcf0a972f9bb43a8f1b599773c6213f5bf64d5eea4a823df522b8'
    sys.path.insert(0, str(source))
    from oah.impact import query as q, gatebind
    from oah.impact.errors import ImpactError
    worktree, branch, targets, settings = [x[k] for k in ('worktree', 'branch', 'targets', 'settings')]
    gates = [gatebind.GateRef(**gate) for gate in x['gates']]
    mine = q.query(worktree, targets, settings=settings, gates=gates, graph=x['graph'])
    theirs = q.query(branch, targets, settings=settings)
    merged, found = q.merge_maps(mine, theirs)
    shown, total, overflow = q.cap(mine, limit=1, strong_only=False)
    strong, strong_total, _ = q.cap(mine, limit=0, strong_only=True)
    merged_shown, merged_total, merged_overflow = q.cap(merged, limit=30, strong_only=False)
    absent = dict(db=None, files={}, hits={}, history=[], db_hits={})
    def refusal(data, target):
        try:
            q.query(data, [target], settings=settings)
        except ImpactError as error:
            return [error.code, str(error).split(': ', 1)[1]]
        raise AssertionError('expected entity refusal')
    def rows(values, origins=None):
        return [q.row_json(row, origins) for row in values]
    result = dict(
        mine=rows(mine), theirs=rows(theirs), merged=rows(merged, found),
        ambiguous=[q.ambiguous(m, targets, settings) for m in (worktree, branch)],
        cap=[rows(shown), total, overflow], strong=[rows(strong), strong_total, 0],
        identity=[q.db_identity(worktree, 'mine', shown),
                  q.db_identity(worktree, 'mine', merged_shown, found, default_branch=(branch, 'theirs')),
                  q.db_identity(absent, 'mine', merged_shown, found, default_branch=(branch, 'theirs')),
                  q.db_identity(worktree, 'mine', merged_shown, found, default_branch=(absent, 'theirs')),
                  q.db_identity(absent, 'mine', [])],
        merged_cap=[rows(merged_shown, found), merged_total, merged_overflow],
        plan=q.rerun_plan(mine), scope=[q.select_scope(scope, worktree['files'], kinds) for scope, kinds in x['scopes']],
        refusal=[refusal(worktree, 'db_table:unknown'), refusal(absent, 'db_table:widget')],
        normalize=[q.normalize_entity(s) for s in ['db_table: WIDGET ', 'db_routine:Σ', 'db_grant: ', 'db_table:', 'DB_TABLE:widget']],
        zero_history=rows(q.query(worktree, ['src/widget.ts'], settings=dict(settings, cochange_commits=0),
                                  gates=gates, graph=x['graph'])))
print(json.dumps(result))
"#;

#[test]
#[ignore = "requires CPython 3.14 and the pinned Git object"]
fn matches_pinned_v1_7_14_query() {
    let input = fixture();
    let python = std::env::var_os("OAH_IMPACT_PYTHON").unwrap_or_else(|| "python3.14".into());
    let mut child = Command::new(python)
        .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(["-I", "-S", "-B", "-c", ORACLE, PIN])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&input).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Value = serde_json::from_slice(&output.stdout).unwrap();
    let actual = observe(&input);
    for (operation, value) in expected.as_object().unwrap() {
        assert_eq!(actual[operation], *value, "{operation}");
    }
    let layers: Vec<QueryLayer> = actual["mine"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| serde_json::from_value(row["layer"].clone()).unwrap())
        .collect();
    for layer in [
        QueryLayer::Gates,
        QueryLayer::Lexical,
        QueryLayer::Db,
        QueryLayer::Wiki,
        QueryLayer::Graph,
        QueryLayer::Cochange,
    ] {
        assert!(layers.contains(&layer), "{layer:?}");
    }
    assert_eq!(actual["mine"][0]["binding"], json!(QueryBinding::Pin));
}
