use super::*;

const ROOT: &str = ".oah/designs/acme/booking";

#[test]
fn committed_history_batches_both_groups_and_keeps_the_pinned_records() {
    let repo = Repo::new();
    add_booking(&repo);
    let orphan = repo.blob(b"\xff\x00\nouch\r\n");
    let mut index = Vec::new();
    for n in 100..=1124 {
        write!(
            &mut index,
            "100644 {orphan}\t{ROOT}/revisions/r{n}/revision.json\0\
             100644 {orphan}\t{ROOT}/acceptances/a{n}.json\0"
        )
        .unwrap();
    }
    write!(
        &mut index,
        "100644 {orphan}\t{ROOT}/revisions/r2/part.md\0\
         100644 {orphan}\t{ROOT}/acceptances/a1.json/part.md\0"
    )
    .unwrap();
    repo.git(&["update-index", "-z", "--index-info"], &index);
    let pinned = repo.commit();
    repo.point(AUTHORITY, &pinned);
    let mut env = Env::from_process().unwrap();
    env.set("GIT_DIR", repo.path().join("unrelated"));
    #[cfg(unix)]
    let (_wrapper, calls) = count_git(&mut env);
    let reader = GitRefReader::open(&env, repo.path(), AUTHORITY).unwrap();

    let original = repo.git(&["rev-parse", &format!("{pinned}:{R3}")], &[]);
    repo.git(&["replace", &original, &orphan], &[]);
    repo.stage(R3, "100644", &orphan);
    let moved = repo.commit();
    repo.point(AUTHORITY, &moved);

    let project = load_project(&reader, "acme").unwrap();
    let design = load_design(&reader, &project, "booking").unwrap();
    assert_eq!(reader.commit(), pinned);
    assert_eq!(
        design
            .chain()
            .iter()
            .map(|r| r.revision.to_string())
            .collect::<Vec<_>>(),
        ["10", "3", "1"]
    );
    assert_eq!(
        design
            .acceptances()
            .iter()
            .map(|a| a.sequence.to_string())
            .collect::<Vec<_>>(),
        ["2", "7"]
    );
    let expected_orphans: Vec<_> = [format!("{ROOT}/revisions/r2")]
        .into_iter()
        .chain((100..=1124).map(|n| format!("{ROOT}/revisions/r{n}")))
        .chain([format!("{ROOT}/acceptances/a1.json")])
        .chain((100..=1124).map(|n| format!("{ROOT}/acceptances/a{n}.json")))
        .collect();
    assert_eq!(design.orphans, expected_orphans);
    #[cfg(unix)]
    {
        let invocations = fs::read_to_string(calls).unwrap().lines().count();
        println!("Git invocations across 1,029 revisions and 1,028 acceptances: {invocations}");
        assert!(
            invocations <= 15,
            "expected at most 15 Git invocations, got {invocations}"
        );
    }
}

#[test]
fn history_budget_rejects_the_first_over_budget_payload_across_groups() {
    let repo = Repo::new();
    add_booking(&repo);
    let [exact, oversized] = large_blobs(&repo);
    let over_budget = format!("{ROOT}/acceptances/a100.json");
    repo.stage(
        format!("{ROOT}/revisions/r100/revision.json"),
        "100644",
        &exact,
    );
    repo.stage(&over_budget, "100644", &exact);
    repo.stage(
        format!("{ROOT}/acceptances/a101.json"),
        "100644",
        &oversized,
    );
    repo.point(AUTHORITY, &repo.commit());

    let error = design_error(history_error(&repo, AUTHORITY));
    assert_eq!(error.kind, DesignErrorKind::Limit);
    assert_eq!(error.path, over_budget);
    assert_eq!(
        error.problem,
        "design history exceeds the 64 MiB read budget"
    );
}

#[cfg(unix)]
fn count_git(env: &mut Env) -> (tempfile::TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let wrapper = tempfile::tempdir().unwrap();
    let program = wrapper.path().join("git");
    let calls = wrapper.path().join("calls");
    fs::write(
        &program,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$OAH_TEST_GIT_CALLS"
exec "$OAH_TEST_REAL_GIT" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let real = oah_core::registry::host_git(env).unwrap();
    env.set("PATH", std::env::join_paths([wrapper.path()]).unwrap());
    env.set("OAH_TEST_REAL_GIT", real);
    env.set("OAH_TEST_GIT_CALLS", &calls);
    (wrapper, calls)
}
