use std::io::Write;
use std::process::Stdio;
use std::time::Duration;

use oah_core::error::Coded;
use oah_core::project_tools::impact_map_manifest::{
    build_data, default_branch, live_query, query_rows, snapshot,
};
use oah_core::project_tools::impact_map_store::MAP_LIMIT;

use super::*;

struct Fixture {
    lane: Repo,
    writer: Repo,
    origin: PathBuf,
    state: PathBuf,
    revision: String,
}

impl Fixture {
    fn new() -> Self {
        let mut lane = Repo::new("sha1").unwrap();
        let mut writer = Repo::new("sha1").unwrap();
        for repo in [&mut lane, &mut writer] {
            repo.env.set("GIT_ALLOW_PROTOCOL", "file");
            put(&repo.root, "src/widget.ts", b"\n");
            put(&repo.root, "lib/widget.ts", b"\n");
            put(
                &repo.root,
                "db/shared.sql",
                b"CREATE TABLE shared_items (id int);\n",
            );
            put(&repo.root, "docs/common.md", b"src/ghost_name.ts\n");
            put(&repo.root, "src/gone.ts", b"\n");
        }
        put(&lane.root, "docs/revision.md", b"src/new_item.ts\n");
        put(&lane.root, "docs/primary.md", b"src/widget.ts\n");
        put(&writer.root, "third/widget.ts", b"\n");
        put(&writer.root, "docs/branch.md", b"src/ghost_name.ts\n");
        put(
            &writer.root,
            "db/branch.sql",
            b"CREATE TABLE branch_items (id int);\n",
        );
        put(
            &writer.root,
            "GATES.md",
            b"- [ ] G2: Branch gate\n  CHECK: python src/widget.ts\n",
        );
        for repo in [&lane, &writer] {
            repo.git(["add", "."]);
            repo.git(["commit", "-qm", "add source fixtures"]);
        }
        let revision = String::from_utf8(success(lane.run_git(["rev-parse", "HEAD"])))
            .unwrap()
            .trim()
            .to_owned();
        let origin = lane.env.cwd().join("synthetic origin.git");
        writer.git([
            OsStr::new("clone"),
            "--bare".as_ref(),
            "--quiet".as_ref(),
            ".".as_ref(),
            origin.as_os_str(),
        ]);
        let state = lane.env.cwd().join("live-query-state");
        Self {
            lane,
            writer,
            origin,
            state,
            revision,
        }
    }

    fn dirty_and_attach_origin(&self) {
        fs::remove_file(self.lane.root.join("src/gone.ts")).unwrap();
        put(&self.lane.root, "src/new_item.ts", b"\n");
        self.lane.git(["add", "src/new_item.ts"]);
        put(&self.lane.root, "src/unsaved_name.ts", b"\n");
        put(
            &self.lane.root,
            "untracked-caller.md",
            b"src/gone.ts\nsrc/new_item.ts\nsrc/unsaved_name.ts\n",
        );
        put(&self.lane.root, "ignored.txt", b"src/ghost_name.ts\n");
        self.lane
            .git(["remote", "add", "origin", "../synthetic origin.git"]);
    }
}

struct Compare<'a> {
    ctx: &'a oah_core::app::Ctx<'a>,
    id: &'a str,
    settings: Value,
    gates: Value,
    graph: Value,
}

impl Compare<'_> {
    fn case(
        &self,
        root: &Path,
        branch: &default_branch::DefaultBranch,
        (data, commit): (&Value, Option<&str>),
        targets: &[&str],
    ) -> (Value, Value) {
        let targets: Vec<_> = targets.iter().map(|target| (*target).to_owned()).collect();
        let gates = serde_json::from_value::<Vec<query_rows::GateRef>>(self.gates.clone()).unwrap();
        let graph = serde_json::from_value(self.graph.clone()).unwrap();
        let settings = query_rows::QuerySettings {
            min_needle: 3,
            max_ambiguity: 1,
            cochange_commits: 0,
            cochange_max_files: 40,
            wiki_dirs: &[],
            db_globs: &["db/**/*.sql".into()],
        };
        let result = live_query::query(
            self.ctx,
            self.id,
            branch,
            live_query::Request {
                data,
                commit,
                targets: &targets,
                options: query_rows::QueryOptions {
                    settings,
                    gates: &gates,
                    graph: Some(&graph),
                },
                git_timeout: Duration::from_secs(20),
            },
        );
        let actual = match result {
            Ok(report) => json!({
                "rows": report.rows.iter().map(|(row, origin)| query_rows::row_json(row, Some(*origin)).unwrap()).collect::<Vec<_>>(),
                "ambiguous": report.ambiguous,
                "warnings": report.live_warnings,
            }),
            Err(error) => json!({"error": [error.code(), error.message()]}),
        };
        let fixture = json!({
            "root": root, "data": data, "commit": commit, "targets": targets,
            "branch": {"data": branch.data(), "state": branch.state, "commit": branch.commit, "source": branch.source()},
            "settings": self.settings, "gates": self.gates, "graph": self.graph,
        });
        (actual, fixture)
    }
}

fn oracle(repo: &Repo, cases: Value) -> Value {
    let python = std::env::var_os("OAH_IMPACT_PYTHON").unwrap_or_else(|| "python3.14".into());
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut child = Command::new(python)
        .env_clear()
        .envs(repo.env.vars())
        .current_dir(manifest.join("../.."))
        .arg("-I")
        .arg("-S")
        .arg("-B")
        .arg(manifest.join("tests/impact_map_manifest/live_query_oracle.py"))
        .arg(PIN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&cases).unwrap())
        .unwrap();
    serde_json::from_slice(&success(child.wait_with_output().unwrap())).unwrap()
}

fn compare_cases(repo: &Repo, cases: &[(&str, &(Value, Value))]) {
    let input = json!(
        cases
            .iter()
            .map(|(_, (_, input))| input)
            .collect::<Vec<_>>()
    );
    let results = oracle(repo, input);
    for (index, (name, (actual, _))) in cases.iter().enumerate() {
        assert_eq!(*actual, results[index], "{name}");
    }
}

fn contains(report: &Value, target: &str, source: &str, layer: &str, origin: &str) -> bool {
    report["rows"].as_array().unwrap().iter().any(|row| {
        row["target"] == target
            && row["source"] == source
            && row["layer"] == layer
            && row["found_in"] == origin
    })
}

#[test]
fn live_query_rejects_a_source_over_the_content_limit() {
    let repo = Repo::new("sha1").unwrap();
    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let data = capture(&ctx, &id, LEGACY)
        .and_then(|current| build_data(&ctx, &id, &current, LEGACY, None))
        .map(Value::Object)
        .unwrap();
    assert!(data["files"]["tracked.txt"].is_string());
    fs::OpenOptions::new()
        .write(true)
        .open(repo.root.join("tracked.txt"))
        .unwrap()
        .set_len(MAP_LIMIT as u64 + 1)
        .unwrap();
    let targets = ["missing-target.ts".to_owned()];
    let settings = query_rows::QuerySettings {
        min_needle: 3,
        max_ambiguity: 1,
        cochange_commits: 0,
        cochange_max_files: 40,
        wiki_dirs: &[],
        db_globs: &[],
    };
    let result = default_branch::with_query(
        &ctx,
        &id,
        LEGACY,
        default_branch::Options {
            offline: true,
            no_refresh: false,
        },
        |branch| {
            live_query::query(
                &ctx,
                &id,
                branch,
                live_query::Request {
                    data: &data,
                    commit: None,
                    targets: &targets,
                    options: query_rows::QueryOptions {
                        settings,
                        gates: &[],
                        graph: None,
                    },
                    git_timeout: Duration::from_secs(20),
                },
            )
        },
    )
    .unwrap();
    assert!(matches!(
        result,
        Err(query_rows::QueryError::Core(Error::Limit))
    ));
    assert!(data["hits"].get("missing-target.ts").is_none());
}

#[test]
#[ignore = "requires CPython 3.14 and the pinned Git object"]
fn matches_pinned_live_and_merged_queries() {
    let fixture = Fixture::new();
    let (session, id) = fixture.lane.open(&fixture.lane.root, Some(&fixture.state));
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let revision = snapshot(&ctx, &id, &fixture.revision, LEGACY).unwrap();
    let compare = Compare {
        ctx: &ctx,
        id: &id,
        settings: json!({
            "min_needle": 3, "max_ambiguity": 1, "cochange_commits": 0, "cochange_max_files": 40,
            "wiki_dirs": [], "db_globs": ["db/**/*.sql"], "git_timeout": 20.0
        }),
        gates: json!([{
            "ledger": "GATES.md", "gate_id": "G1", "check": "python src/widget.ts",
            "expect": ""
        }]),
        graph: json!({
            "files": {"widget": "src/widget.ts", "doc": "docs/common.md"},
            "edges": [["widget", "doc", "references"]]
        }),
    };
    let targets = [
        "src/gone.ts",
        "src/new_item.ts",
        "src/unsaved_name.ts",
        "src/ghost_name.ts",
        "src/widget.ts",
        "db_table:shared_items",
        "db_table:branch_items",
    ];
    let case = |branch: &default_branch::DefaultBranch, data, commit, targets| {
        compare.case(&fixture.lane.root, branch, (data, commit), targets)
    };
    let offline = default_branch::Options {
        offline: true,
        no_refresh: false,
    };
    let (unavailable, unavailable_input) =
        default_branch::with_query(&ctx, &id, LEGACY, offline, |branch| {
            case(branch, &revision.data, None, &["db_table:branch_items"])
        })
        .unwrap();
    assert_eq!(unavailable["error"][0], "OAH_IMPACT_UNKNOWN_ENTITY");

    fixture.dirty_and_attach_origin();
    let current = capture(&ctx, &id, LEGACY).unwrap();
    let data = Value::Object(build_data(&ctx, &id, &current, LEGACY, None).unwrap());
    let status = success(fixture.lane.run_git(["status", "--porcelain=v1", "-z"]));
    let (fresh, pinned, unknown, no_db, mirror, branch_commit) = default_branch::with_query(
        &ctx,
        &id,
        LEGACY,
        default_branch::Options::default(),
        |branch| {
            assert_eq!(branch.state, default_branch::State::Fresh);
            assert!(
                !fixture
                    .lane
                    .run_git(["cat-file", "-e", branch.commit.as_deref().unwrap()])
                    .status
                    .success()
            );
            let mut no_db = data.clone();
            no_db["db"] = Value::Null;
            (
                case(branch, &data, None, &targets),
                case(branch, &revision.data, Some(&fixture.revision), &targets),
                case(branch, &data, None, &["db_table:missing_items"]),
                compare.case(
                    &fixture.lane.root,
                    branch,
                    (&no_db, None),
                    &["db_table:missing_items"],
                ),
                branch.source().unwrap().to_owned(),
                branch.commit.clone().unwrap(),
            )
        },
    )
    .unwrap();
    assert_eq!(unknown.0["error"][0], "OAH_IMPACT_UNKNOWN_ENTITY");
    assert_eq!(no_db.0["error"][0], "OAH_IMPACT_DB_UNAVAILABLE");
    assert!(contains(
        &fresh.0,
        "src/ghost_name.ts",
        "docs/common.md",
        "lexical",
        "both"
    ));
    assert!(contains(
        &fresh.0,
        "src/ghost_name.ts",
        "docs/branch.md",
        "lexical",
        "default-branch"
    ));
    assert!(contains(
        &fresh.0,
        "src/gone.ts",
        "untracked-caller.md",
        "lexical",
        "worktree"
    ));
    assert!(contains(
        &fresh.0,
        "src/new_item.ts",
        "untracked-caller.md",
        "lexical",
        "worktree"
    ));
    assert!(contains(
        &fresh.0,
        "src/unsaved_name.ts",
        "untracked-caller.md",
        "lexical",
        "worktree"
    ));
    assert!(!contains(
        &fresh.0,
        "src/ghost_name.ts",
        "ignored.txt",
        "lexical",
        "worktree"
    ));
    assert!(contains(
        &fresh.0,
        "db_table:branch_items",
        "db/branch.sql",
        "db",
        "default-branch"
    ));
    assert!(contains(
        &fresh.0,
        "src/widget.ts",
        "GATES.md#G1",
        "gates",
        "worktree"
    ));
    assert!(contains(
        &fresh.0,
        "src/widget.ts",
        "docs/common.md",
        "graph",
        "worktree"
    ));
    assert!(
        fresh.0["ambiguous"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["name"] == "widget.ts" && item["files"] == 2)
    );
    assert!(contains(
        &pinned.0,
        "src/new_item.ts",
        "docs/revision.md",
        "lexical",
        "worktree"
    ));
    assert!(!contains(
        &pinned.0,
        "src/new_item.ts",
        "untracked-caller.md",
        "lexical",
        "worktree"
    ));
    compare_cases(
        &fixture.writer,
        &[
            ("absent", &(unavailable, unavailable_input)),
            ("fresh", &fresh),
            ("revision", &pinned),
            ("unknown", &unknown),
            ("no-sql", &no_db),
        ],
    );

    fs::remove_dir_all(mirror).unwrap();
    let stale = default_branch::with_query(&ctx, &id, LEGACY, offline, |branch| {
        assert_eq!(branch.state, default_branch::State::Stale);
        assert!(branch.source().is_none());
        case(branch, &data, None, &targets)
    })
    .unwrap();
    assert_eq!(stale.0["warnings"].as_array().unwrap().len(), 1);
    assert!(!contains(
        &stale.0,
        "src/ghost_name.ts",
        "docs/branch.md",
        "lexical",
        "default-branch"
    ));
    assert!(contains(
        &stale.0,
        "db_table:branch_items",
        "db/branch.sql",
        "db",
        "default-branch"
    ));
    assert_eq!(
        success(fixture.lane.run_git(["status", "--porcelain=v1", "-z"])),
        status
    );
    assert_eq!(
        snapshot(&ctx, &id, &fixture.revision, LEGACY).unwrap(),
        revision
    );
    compare_cases(&fixture.writer, &[("missing-objects", &stale)]);

    fixture.lane.git([
        OsStr::new("fetch"),
        "--quiet".as_ref(),
        fixture.origin.as_os_str(),
        branch_commit.as_ref(),
    ]);
    let legacy_objects = default_branch::with_query(&ctx, &id, LEGACY, offline, |branch| {
        case(branch, &data, None, &targets)
    })
    .unwrap();
    assert_eq!(legacy_objects.0, fresh.0);
    compare_cases(&fixture.writer, &[("legacy-objects", &legacy_objects)]);
}
