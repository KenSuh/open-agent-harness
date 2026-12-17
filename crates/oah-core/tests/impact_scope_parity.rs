use oah_core::impact_scope::{
    AmbiguousName, EMPTY, Gap, GateRef, Layer, fallback, fallback_needles, layers, likely_renames,
    lines, report,
};
use oah_core::paths::Env;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);
const NULL: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
const PYTHON: &str = r#"
import json, pathlib, sys
from oah.impact import scope
from oah.impact.errors import ImpactError
from oah.impact.gatebind import GateRef

case = json.load(sys.stdin)
operation = case.pop('operation')
if operation == 'report':
    layers = scope.layers(**case.pop('layers'))
    report = scope.report(layers, **case)
    answer = {'report': report, 'lines': scope.lines(report)}
elif operation == 'fallback':
    gates = [GateRef(*gate) for gate in case.pop('gates')]
    answer = scope.fallback(gates, **case)
elif operation == 'needles':
    answer = sorted(scope.fallback_needles(case['target']))
else:
    try:
        answer = scope.likely_renames(pathlib.Path.cwd(), **case)
    except ImpactError as error:
        answer = {'code': error.code}
print(json.dumps(answer, ensure_ascii=True))
"#;

fn local_env(command: &mut Command) -> &mut Command {
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", NULL)
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
}

fn pinned(root: &Path, case: Value, native: Value) {
    let Some(source) = std::env::var_os("OAH_IMPACT_SCOPE_ORACLE_SOURCE") else {
        return;
    };
    let python = std::env::var_os("OAH_IMPACT_SCOPE_ORACLE_PYTHON")
        .expect("set the pinned replay Python executable");
    let mut command = Command::new(python);
    let mut child = local_env(&mut command)
        .current_dir(root)
        .env("PYTHONPATH", source)
        .env("PYTHONUTF8", "1")
        .args(["-B", "-c", PYTHON])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(case.to_string().as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reference: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(native, reference, "{case}");
}

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        fixture.git(&["init", "-q", "--template=", "--object-format=sha1"]);
        fixture.write(".gitattributes", b"* -text\n");
        fixture
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = local_env(&mut Command::new("git"))
            .current_dir(self.root())
            .args([
                "-c",
                "user.name=Impact Fixture",
                "-c",
                "user.email=impact@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.eol=lf",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn write(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn commit(&self) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "-qm", "synthetic scope inputs"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn rename(&self, from: &str, to: &str) {
        let to = self.root().join(to);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::rename(self.root().join(from), to).unwrap();
    }

    fn renames(&self, since: &str, revision: Option<&str>) -> Value {
        let env = Env::from_process().unwrap();
        let native = serde_json::to_value(
            likely_renames(&env, self.root(), since, revision, TIMEOUT).unwrap(),
        )
        .unwrap();
        pinned(
            self.root(),
            json!({"operation": "renames", "since": since, "ref": revision, "timeout": 30}),
            native.clone(),
        );
        native
    }
}

#[test]
fn layer_status_summary_and_gap_order() {
    let scratch = tempfile::tempdir().unwrap();
    let ambiguous = AmbiguousName {
        target: "src/nœud.py".into(),
        name: "nœud".into(),
        via: "stem".into(),
        files: 7,
        limit: 4,
    };
    let cases = [
        (
            &["src/nœud.py"][..],
            "2 gates; details",
            true,
            "analysed",
            "fresh",
            1,
            false,
        ),
        (
            &["src/nœud.py"][..],
            "unavailable (no ledger)",
            true,
            "stale-unknown",
            "stale",
            9,
            true,
        ),
        (
            &["src/nœud.py"][..],
            "1 gate",
            false,
            "unavailable",
            "unavailable",
            0,
            true,
        ),
        (
            &["db_table:users"][..],
            "1 gate",
            true,
            "analysed",
            "fresh",
            1,
            false,
        ),
        (&[][..], "1 gate", true, "analysed", "fresh", 0, false),
    ];
    for (targets, gates, db, graph, branch, total, with_gaps) in cases {
        let skipped = if with_gaps {
            std::slice::from_ref(&ambiguous)
        } else {
            &[]
        };
        let gaps = if with_gaps {
            ["worktree", "default-branch"]
                .map(|map| Gap {
                    kind: "sql-unparsed".into(),
                    detail: format!("{map}: db/schema.sql:28"),
                    fields: [("map".into(), json!(map)), ("line".into(), json!(28))].into(),
                })
                .to_vec()
        } else {
            Vec::new()
        };
        let report = report(
            layers(
                targets,
                gates,
                db,
                Layer::new(graph, "graph evidence"),
                branch,
                "offline",
            ),
            skipped,
            &[],
            total,
            &gaps,
        );
        let rendered = lines(&report);
        assert_eq!(
            report.complete,
            graph == "analysed" && targets == ["src/nœud.py"]
        );
        assert_eq!(report.unanalysed.last().unwrap().kind, "dynamic");
        if total == 0 {
            assert_eq!(report.summary, EMPTY);
        }
        if with_gaps {
            assert_eq!(report.unanalysed[0].kind, "ambiguous-name");
            assert!(
                rendered
                    .iter()
                    .any(|line| line.contains("SQL regions needing manual review: 2"))
            );
            assert!(!rendered.iter().any(|line| line.contains("db/schema.sql")));
        }
        pinned(
            scratch.path(),
            json!({
                "operation": "report", "layers": {"targets": targets, "gate_status": gates,
                    "db_available": db, "graph_status": [graph, "graph evidence"], "branch_state": branch,
                    "branch_reason": "offline"},
                "ambiguous": skipped, "renames": [], "rows_found": total, "gaps": gaps,
            }),
            json!({"report": report, "lines": rendered}),
        );
    }
}

#[test]
fn fallback_matches_raw_text_ledger_wide_and_excludes_strong_labels() {
    let scratch = tempfile::tempdir().unwrap();
    let raw = [
        ["a/GATES.md", "G3", "companion", "ok"],
        [
            "a/GATES.md",
            "G2",
            "left intact",
            "module=plugin pack.entrée)",
        ],
        [
            "a/GATES.md",
            "G1",
            r#"sentinel "src\plugin pack\loader.py""#,
            "ok",
        ],
        ["b/GATES.md", "G1", "root launcher = alpha", "ok"],
        [
            "miss/GATES.md",
            "G1",
            "alpha2 my-src/plugin pack2/loader.py",
            "alphabet",
        ],
    ];
    let gates = raw.map(|[ledger, id, check, expect]| GateRef {
        ledger,
        id,
        check,
        expect,
    });
    let targets = [
        "src/plugin pack/entrée.py",
        "db_grant:usage",
        "alpha.py",
        "alpha.py",
    ];
    let checks = ["configured sentinel é", "configured sentinel é"];
    let strong = ["a/GATES.md#G1", "a/GATES.md#G2"];
    let plan = fallback(&gates, &targets, &strong, &checks);
    assert_eq!(
        plan.iter()
            .map(|item| item.source.as_str())
            .collect::<Vec<_>>(),
        [
            "a/GATES.md#G3",
            "b/GATES.md#G1",
            "[impact] fallback_checks",
            "[impact] fallback_checks"
        ]
    );
    assert_eq!(plan[0].targets, ["src/plugin pack/entrée.py"]);
    assert_eq!(plan[1].targets, ["alpha.py"]);
    assert_eq!(
        plan[2].targets,
        ["alpha.py", "db_grant:usage", "src/plugin pack/entrée.py"]
    );
    pinned(
        scratch.path(),
        json!({"operation": "fallback", "gates": raw, "targets": targets,
        "strong": [{"source": strong[0], "binding": "pin"}, {"source": strong[1], "binding": "exec"}], "checks": checks}),
        json!(plan),
    );
    assert!(fallback(&gates, &[], &strong, &checks).is_empty());
    for target in [
        "./src//a.py",
        "alpha.py",
        "src/.cache",
        "foo.",
        "...hidden",
        "//src/a.py",
        ".",
        "/",
        "a/..",
    ] {
        pinned(
            scratch.path(),
            json!({"operation": "needles", "target": target}),
            json!(fallback_needles(target)),
        );
    }
}

#[test]
fn exact_and_likely_renames_worktree_and_ref() {
    let fixture = Fixture::new();
    let likely: String = (1..40).map(|n| format!("unique-rust line {n}\n")).collect();
    fixture.write("old/règle.txt", "identical é\n");
    fixture.write("old/likely.txt", &likely);
    fixture.write("old/helper.py", "ORIGINAL\n");
    fixture.write("old/other.rs", "before\n");
    fixture.write("untracked-old.txt", "ABC\nDEF\n");
    let since = fixture.commit();
    fixture.rename("old/règle.txt", "new/règle.txt");
    fixture.rename("old/likely.txt", "new/plausible.txt");
    fixture.write("new/plausible.txt", likely + "edited line\n");
    fs::remove_file(fixture.root().join("old/helper.py")).unwrap();
    fs::remove_file(fixture.root().join("old/other.rs")).unwrap();
    fixture.write("new/other.rs", "after\n");
    let revision = fixture.commit();
    fixture.write("new/helper.py", "UNRELATED\n");
    fs::remove_file(fixture.root().join("untracked-old.txt")).unwrap();
    fixture.write("new/새.txt", "ABC\r\nDEF\r\nEDITED\r\n");
    let pinned_ref = fixture.renames(&since, Some(&revision));
    assert_eq!(pinned_ref.as_array().unwrap().len(), 3);
    assert_eq!(pinned_ref[0]["to"], "new/plausible.txt");
    assert!(pinned_ref[0]["similarity"].as_u64().unwrap() >= 50);
    assert_eq!(
        pinned_ref[1],
        json!({"from": "old/other.rs", "to": "new/other.rs", "similarity": null})
    );
    assert_eq!(pinned_ref[2]["similarity"], 100);
    let worktree = fixture.renames(&since, None);
    assert_eq!(worktree.as_array().unwrap().len(), 5);
    assert_eq!(
        worktree[0],
        json!({"from": "old/helper.py", "to": "new/helper.py", "similarity": null})
    );
    assert_eq!(
        worktree[4],
        json!({"from": "untracked-old.txt", "to": "new/새.txt", "similarity": 66})
    );

    let layer = layers(
        &["new/새.txt"],
        "1 gate",
        true,
        Layer::new("analysed", "fresh"),
        "fresh",
        "",
    );
    let renames = likely_renames(
        &Env::from_process().unwrap(),
        fixture.root(),
        &since,
        None,
        TIMEOUT,
    )
    .unwrap();
    let report = report(layer, &[], &renames, 5, &[]);
    assert!(!report.complete);
    pinned(
        fixture.root(),
        json!({"operation": "report", "layers": {"targets": ["new/새.txt"],
        "gate_status": "1 gate", "db_available": true, "graph_status": ["analysed", "fresh"],
        "branch_state": "fresh", "branch_reason": ""}, "ambiguous": [], "renames": worktree, "rows_found": 5}),
        json!({"report": report, "lines": lines(&report)}),
    );
}

#[test]
fn bounded_similarity_retains_normalized_large_matches_and_unchecked_gaps() {
    let fixture = Fixture::new();
    let old = "á repeated\n".repeat(30_000);
    fixture.write("old.txt", &old);
    let base = fixture.commit();
    fs::remove_file(fixture.root().join("old.txt")).unwrap();
    fixture.write("near.txt", format!("{old}changed\n"));
    fixture.write("unchanged.txt", old.replace('\n', "\r\n"));
    let observed = fixture.renames(&base, None);
    assert_eq!(observed[0]["kind"], "possible-rename-unchecked");
    assert!(
        observed[0]["detail"]
            .as_str()
            .unwrap()
            .contains("262144-byte")
    );
    assert_eq!(observed[1]["similarity"], 100);

    let oversized = fs::File::create(fixture.root().join("over-cap.txt")).unwrap();
    oversized.set_len(16 * 1024 * 1024 + 1).unwrap();
    let all = likely_renames(
        &Env::from_process().unwrap(),
        fixture.root(),
        &base,
        None,
        TIMEOUT,
    )
    .unwrap();
    let gap = serde_json::to_value(
        all.iter()
            .find(|rename| rename.to == "over-cap.txt")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(gap["kind"], "possible-rename-unchecked");
    assert!(
        gap["detail"]
            .as_str()
            .unwrap()
            .contains("16777216-byte content read limit")
    );
}

#[test]
fn non_blob_deleted_entry_and_git_failures() {
    let fixture = Fixture::new();
    fixture.commit();
    fixture.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        "160000,ffffffffffffffffffffffffffffffffffffffff,vendor/repo",
    ]);
    fixture.git(&["commit", "-qm", "missing gitlink object"]);
    let base = fixture.git(&["rev-parse", "HEAD"]);
    fixture.git(&["update-index", "--force-remove", "vendor/repo"]);
    fixture.write("notes.txt", "notes\n");
    let observed = fixture.renames(&base, None);
    assert_eq!(observed.as_array().unwrap().len(), 1);
    assert!(
        observed[0]["detail"]
            .as_str()
            .unwrap()
            .contains("deleted entry is not a blob")
    );
    assert_eq!(fixture.renames(&base, Some(&base)), json!([]));

    let env = Env::from_process().unwrap();
    let error =
        likely_renames(&env, fixture.root(), "--invalid-revision", None, TIMEOUT).unwrap_err();
    assert_eq!(error.code, "OAH_IMPACT_GIT_FAILED");
    pinned(
        fixture.root(),
        json!({"operation": "renames", "since": "a-missing-commit", "ref": null, "timeout": 30}),
        json!({"code": error.code}),
    );
    let missing_git = Env::new(fixture.root()).unwrap();
    let error = likely_renames(&missing_git, fixture.root(), &base, None, TIMEOUT).unwrap_err();
    assert_eq!(error.code, "OAH_IMPACT_GIT_FAILED");
    let error = likely_renames(&env, fixture.root(), &base, None, Duration::ZERO).unwrap_err();
    assert_eq!(error.code, "OAH_IMPACT_GIT_TIMEOUT");
}
