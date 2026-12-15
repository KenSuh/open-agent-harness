use super::*;
use oah_core::design_records::{
    DesignFreshness, DesignReadDiagnostic, DesignReadError, DesignRecord, DesignSource,
    ProjectRecord, WorktreeReader, resolve_project,
};
use serde_json::{Value, json};
use std::process::Command;

const PROJECT: &str = ".oah/designs/acme/project.json";
const POINTER: &str = ".oah/designs/acme/booking/design.json";
const SOURCE_REF: &str = "refs/heads/정본";
const TASK_REF: &str = "refs/heads/task";

fn booking() -> BTreeMap<String, Value> {
    serde_json::from_str(include_str!("booking.json")).unwrap()
}

fn write_record(root: &Path, path: &str, record: &Value) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec_pretty(record).unwrap()).unwrap();
}

fn earlier_pointer(records: &BTreeMap<String, Value>) -> Value {
    let mut pointer = records[POINTER].clone();
    pointer["accepted"] = Value::Null;
    pointer["current"] = json!({
        "revision": 1,
        "digest": records[R1]["digest"],
        "manifest": records[R3]["parent"]["manifest"],
    });
    pointer
}

#[test]
fn authority_worktree_reads_uncommitted_project_and_design() {
    let repo = Repo::new();
    repo.git(&["symbolic-ref", "HEAD", SOURCE_REF], &[]);
    for (path, record) in booking() {
        repo.write_worktree_file(&path, &serde_json::to_vec(&record).unwrap());
    }

    let before = snapshot(repo.path());
    let tree = WorktreeReader::new(repo.path(), None).unwrap();
    let project = resolve_project(&Env::from_process().unwrap(), &tree, "acme").unwrap();
    assert!(matches!(project.source(), DesignSource::Worktree(_)));
    assert_eq!(project.freshness(), DesignFreshness::Current);
    assert_eq!(project.project().authority, SOURCE_REF);
    assert!(project.diagnostics().is_empty());
    let design = project.resolve_design("booking").unwrap();
    assert_eq!(design.record.chain().len(), 3);
    assert_eq!(design.freshness, DesignFreshness::Current);
    assert!(design.local_unchanged().unwrap());
    assert_unchanged(repo.path(), &before);
}

#[test]
fn discovery_keeps_the_listed_commit_when_authority_moves() {
    let repo = Repo::new();
    add_booking(&repo);
    let current = repo.commit();
    repo.file(
        POINTER,
        &serde_json::to_vec(&earlier_pointer(&booking())).unwrap(),
    );
    let earlier = repo.commit();
    repo.point(SOURCE_REF, &current);
    repo.git(&["symbolic-ref", "HEAD", TASK_REF], &[]);
    repo.git(&["replace", &current, &earlier], &[]);

    let mut env = Env::from_process().unwrap();
    env.set("GIT_DIR", repo.path().join("unrelated"));
    env.set("GIT_TRACE", repo.path().join("trace"));
    env.set("GIT_CONFIG_COUNT", "1");
    env.set("GIT_CONFIG_KEY_0", "trace2.eventTarget");
    env.set("GIT_CONFIG_VALUE_0", repo.path().join("trace-event"));

    let before = snapshot(repo.path());
    let worktree = WorktreeReader::new(repo.path(), None).unwrap();
    let project = resolve_project(&env, &worktree, "acme").unwrap();
    assert_eq!(source_commit(project.source()), Some(current.as_str()));
    assert_unchanged(repo.path(), &before);

    repo.point(SOURCE_REF, &earlier);
    let before = snapshot(repo.path());
    let fresh_project = resolve_project(&env, &worktree, "acme").unwrap();
    let old = project.resolve_design("booking").unwrap();
    let fresh = fresh_project.resolve_design("booking").unwrap();
    assert_eq!(source_commit(old.source), Some(current.as_str()));
    assert_eq!(old.record.current().revision.to_string(), "10");
    assert_eq!(source_commit(fresh.source), Some(earlier.as_str()));
    assert_eq!(fresh.record.current().revision.to_string(), "1");
    assert!(old.local_unchanged().unwrap());
    assert_unchanged(repo.path(), &before);
}

#[test]
fn local_evidence_includes_missing_and_corrupt_pointers_and_exact_project_bytes() {
    let repo = Repo::new();
    add_booking(&repo);
    repo.point(SOURCE_REF, &repo.commit());
    repo.git(&["symbolic-ref", "HEAD", TASK_REF], &[]);
    let records = booking();
    let env = Env::from_process().unwrap();
    let before = snapshot(repo.path());
    let worktree = WorktreeReader::new(repo.path(), None).unwrap();
    let project = resolve_project(&env, &worktree, "acme").unwrap();
    let design = project.resolve_design("booking").unwrap();
    assert!(design.local_unchanged().unwrap());
    assert_unchanged(repo.path(), &before);
    write_record(repo.path(), POINTER, &json!({ "version": 99 }));
    let before = snapshot(repo.path());
    assert!(!design.local_unchanged().unwrap());
    assert_unchanged(repo.path(), &before);

    write_record(repo.path(), PROJECT, &records[PROJECT]);
    let before = snapshot(repo.path());
    let project = resolve_project(&env, &worktree, "acme").unwrap();
    let design = project.resolve_design("booking").unwrap();
    assert!(design.local_record().is_none());
    assert!(design.local_unchanged().unwrap());
    assert_unchanged(repo.path(), &before);
    write_record(repo.path(), POINTER, &records[POINTER]);
    let before = snapshot(repo.path());
    assert!(!design.local_unchanged().unwrap());
    assert_unchanged(repo.path(), &before);

    for (path, record) in &records {
        write_record(repo.path(), path, record);
    }
    let before = snapshot(repo.path());
    let project = resolve_project(&env, &worktree, "acme").unwrap();
    let design = project.resolve_design("booking").unwrap();
    assert_eq!(design.freshness, DesignFreshness::Current);
    assert!(design.local_record().is_some());
    assert!(design.local_unchanged().unwrap());
    assert_unchanged(repo.path(), &before);
    repo.write_worktree_file(PROJECT, &serde_json::to_vec(&records[PROJECT]).unwrap());
    let before = snapshot(repo.path());
    assert!(!design.local_unchanged().unwrap());
    assert_unchanged(repo.path(), &before);
}

#[test]
fn branch_limit_refuses_an_incomplete_catalog_but_keeps_the_authority_worktree() {
    let repo = Repo::new();
    add_booking(&repo);
    let commit = repo.commit();
    repo.point(SOURCE_REF, &commit);
    let mut refs = String::new();
    for index in 0..256 {
        use std::fmt::Write;
        writeln!(refs, "create refs/heads/fixture-{index:03} {commit}").unwrap();
    }
    repo.git(&["update-ref", "--stdin"], refs.as_bytes());
    let env = Env::from_process().unwrap();
    let worktree = WorktreeReader::new(repo.path(), None).unwrap();
    let before = snapshot(repo.path());
    let error = resolve_project(&env, &worktree, "acme").unwrap_err();
    assert_eq!(error.code(), "OAH_DESIGN_FRESHNESS_UNKNOWN");
    assert!(error.message().contains("more than 256 local branches"));
    assert_unchanged(repo.path(), &before);

    repo.git(&["symbolic-ref", "HEAD", SOURCE_REF], &[]);
    write_record(repo.path(), PROJECT, &booking()[PROJECT]);
    let before = snapshot(repo.path());
    let project = resolve_project(&env, &worktree, "acme").unwrap();
    assert!(matches!(project.source(), DesignSource::Worktree(_)));
    assert_unchanged(repo.path(), &before);
}

fn source_commit(source: DesignSource<'_>) -> Option<&str> {
    match source {
        DesignSource::Authority(reader) => Some(reader.commit()),
        DesignSource::Worktree(_) => None,
    }
}

fn project_record(project: Option<&ProjectRecord>) -> Value {
    project.map_or(Value::Null, |record| {
        json!([record.id, record.uid, record.title, record.authority])
    })
}

fn design_record(record: Option<&DesignRecord<'_>>) -> Value {
    record.map_or(Value::Null, |record| {
        json!([
            record.current().revision.to_string(),
            record.current().digest,
            record.status(),
            record
                .chain()
                .iter()
                .map(|r| r.revision.to_string())
                .collect::<Vec<_>>(),
            record
                .acceptances()
                .iter()
                .map(|a| a.sequence.to_string())
                .collect::<Vec<_>>(),
        ])
    })
}

fn selection(
    project: &ProjectRecord,
    local: Option<&ProjectRecord>,
    source: DesignSource<'_>,
    freshness: DesignFreshness,
    diagnostics: &[DesignReadDiagnostic],
) -> Value {
    json!({
        "project": project_record(Some(project)),
        "local_project": project_record(local),
        "source": source.as_str(),
        "commit": source_commit(source),
        "freshness": freshness.as_str(),
        "diagnostics": diagnostics.iter().map(|item| json!({
            "code": item.code, "message": item.message, "level": item.level, "path": null,
        })).collect::<Vec<_>>(),
    })
}

fn error(error: DesignReadError) -> Value {
    json!({ "error": [error.code(), error.exit_code(), error.message()] })
}

fn native(root: &Path, project: &str, design: &str) -> Value {
    let tree = WorktreeReader::new(root, None).unwrap();
    let project = match resolve_project(&Env::from_process().unwrap(), &tree, project) {
        Ok(project) => project,
        Err(failure) => return error(failure),
    };
    let design = match project.resolve_design(design) {
        Ok(design) => {
            let mut selected = selection(
                design.record.project,
                design.local_project(),
                design.source,
                design.freshness,
                &design.diagnostics,
            );
            selected["record"] = design_record(Some(&design.record));
            selected["local"] = design_record(design.local_record());
            selected["unchanged"] = json!(design.local_unchanged().unwrap());
            selected
        }
        Err(failure) => error(failure),
    };
    json!({
        "project": selection(project.project(), project.local_project(), project.source(), project.freshness(), project.diagnostics()),
        "design": design,
    })
}

fn replay(repo: &Repo, root: &Path, case: &str, project: &str, design: &str) {
    println!("Checking {case}");
    let before = snapshot(repo.path());
    let actual = native(root, project, design);
    assert_unchanged(repo.path(), &before);

    let oracle = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/design_records_replay/design_resolution_oracle.py");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B"])
        .arg(oracle)
        .arg(std::env::var_os("OAH_DESIGN_REFERENCE").expect("pinned 1.7.14 checkout"))
        .arg(root)
        .args([project, design])
        .output()
        .expect("run the released Design store");
    assert!(
        output.status.success(),
        "{case}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(actual, released, "{case}");
    assert_unchanged(repo.path(), &before);
    println!("{case} matched the release and both readers left the repository unchanged");
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE pointing at public 1.7.14"]
fn replay_source_resolution_against_release() {
    let repo = Repo::new();
    add_booking(&repo);
    let committed = repo.commit();
    repo.point(SOURCE_REF, &committed);
    let root = repo.path();
    let linked = root.join("linked-worktree");
    repo.git(
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "task",
            linked.to_str().unwrap(),
            &committed,
        ],
        &[],
    );
    repo.git(&["symbolic-ref", "HEAD", SOURCE_REF], &[]);
    let records = booking();

    replay(
        &repo,
        root,
        "registration absent on its own authority worktree",
        "acme",
        "booking",
    );
    for (path, record) in &records {
        write_record(root, path, record);
    }
    let mut local = records[PROJECT].clone();
    local["title"] = json!("An uncommitted local title");
    write_record(root, PROJECT, &local);
    replay(
        &repo,
        root,
        "authority worktree takes uncommitted metadata",
        "acme",
        "booking",
    );
    replay(
        &repo,
        root,
        "authority worktree missing design",
        "acme",
        "absent",
    );
    write_record(root, POINTER, &json!({ "version": 99 }));
    replay(
        &repo,
        root,
        "authority worktree corrupt design",
        "acme",
        "booking",
    );

    write_record(&linked, POINTER, &records[POINTER]);
    write_record(&linked, PROJECT, &local);
    replay(
        &repo,
        &linked,
        "other worktree current despite different bytes",
        "acme",
        "booking",
    );
    let mut unaccepted = records[POINTER].clone();
    unaccepted["accepted"] = Value::Null;
    write_record(&linked, POINTER, &unaccepted);
    replay(
        &repo,
        &linked,
        "same revision behind when its acceptance differs",
        "acme",
        "booking",
    );
    write_record(&linked, POINTER, &earlier_pointer(&records));
    replay(&repo, &linked, "other worktree behind", "acme", "booking");
    repo.git(
        &[
            "-C",
            linked.to_str().unwrap(),
            "update-ref",
            "--no-deref",
            "HEAD",
            &committed,
        ],
        &[],
    );
    replay(&repo, &linked, "detached HEAD behind", "acme", "booking");
    repo.git(
        &[
            "-C",
            linked.to_str().unwrap(),
            "symbolic-ref",
            "HEAD",
            TASK_REF,
        ],
        &[],
    );
    write_record(&linked, POINTER, &json!({ "version": 99 }));
    replay(
        &repo,
        &linked,
        "corrupt local design behind",
        "acme",
        "booking",
    );
    write_record(&linked, POINTER, &records[POINTER]);
    write_record(&linked, PROJECT, &json!({ "version": 99 }));
    replay(
        &repo,
        &linked,
        "corrupt local registration refuses fallback",
        "acme",
        "booking",
    );
    fs::remove_file(linked.join(PROJECT)).unwrap();
    replay(
        &repo,
        &linked,
        "unique committed authority without local registration",
        "acme",
        "booking",
    );
    replay(
        &repo,
        &linked,
        "no committed or local registration",
        "empty",
        "booking",
    );
    replay(
        &repo,
        &linked,
        "design absent with no local registration",
        "acme",
        "absent",
    );

    let mut alternate = records[PROJECT].clone();
    alternate["authority"] = json!("refs/heads/alternate");
    repo.file(PROJECT, &serde_json::to_vec(&alternate).unwrap());
    let alternate_commit = repo.commit();
    repo.point("refs/tags/alternate", &alternate_commit);
    repo.point("refs/remotes/origin/alternate", &alternate_commit);
    replay(
        &repo,
        &linked,
        "tags and remote-tracking refs are ignored",
        "acme",
        "booking",
    );
    repo.point("refs/heads/alternate", &alternate_commit);
    replay(
        &repo,
        &linked,
        "ambiguous committed authority in ref order",
        "acme",
        "booking",
    );
    repo.git(&["update-ref", "-d", "refs/heads/alternate"], &[]);
    repo.point(SOURCE_REF, &alternate_commit);
    write_record(&linked, PROJECT, &local);
    replay(
        &repo,
        &linked,
        "committed registration names another authority",
        "acme",
        "booking",
    );

    let mut unrelated_uid = records[PROJECT].clone();
    unrelated_uid["uid"] = json!("11111111111111111111111111111111");
    repo.file(PROJECT, &serde_json::to_vec(&unrelated_uid).unwrap());
    repo.point(SOURCE_REF, &repo.commit());
    replay(
        &repo,
        &linked,
        "committed project has another UID",
        "acme",
        "booking",
    );

    repo.git(&["update-ref", "-d", SOURCE_REF], &[]);
    replay(
        &repo,
        &linked,
        "committed branch absent with legitimate local records",
        "acme",
        "booking",
    );
    repo.file(PROJECT, &serde_json::to_vec(&records[PROJECT]).unwrap());
    repo.git(&["update-index", "--force-remove", "--", POINTER], &[]);
    repo.point(SOURCE_REF, &repo.commit());
    replay(
        &repo,
        &linked,
        "committed design absent with legitimate local records",
        "acme",
        "booking",
    );
    repo.file(POINTER, b"{}");
    repo.point(SOURCE_REF, &repo.commit());
    replay(
        &repo,
        &linked,
        "committed design corrupt with legitimate local records",
        "acme",
        "booking",
    );
    fs::remove_file(linked.join(PROJECT)).unwrap();
    replay(
        &repo,
        &linked,
        "committed design corrupt without local registration",
        "acme",
        "booking",
    );

    repo.file(PROJECT, b"{}");
    repo.point(SOURCE_REF, &repo.commit());
    replay(
        &repo,
        &linked,
        "only committed registration is corrupt",
        "acme",
        "booking",
    );
    let link = repo.blob(b"elsewhere");
    repo.stage(PROJECT, "120000", &link);
    repo.point(SOURCE_REF, &repo.commit());
    replay(
        &repo,
        &linked,
        "committed registration has nonregular mode",
        "acme",
        "booking",
    );

    repo.file(PROJECT, &serde_json::to_vec(&records[PROJECT]).unwrap());
    let missing_blob = repo.blob(b"missing registration object");
    repo.stage(".oah/designs/broken/project.json", "100644", &missing_blob);
    repo.point(SOURCE_REF, &repo.commit());
    fs::remove_file(root.join(format!(
        ".git/objects/{}/{}",
        &missing_blob[..2],
        &missing_blob[2..]
    )))
    .unwrap();
    replay(
        &repo,
        &linked,
        "incomplete catalog cannot attest a unique authority",
        "acme",
        "booking",
    );
}
