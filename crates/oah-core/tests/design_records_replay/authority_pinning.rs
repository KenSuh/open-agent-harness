use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn branch_move_between_resolution_and_listing_keeps_both_on_the_original_commit() {
    let repo = Repo::new();
    let [initial, moved] = basic_records(&repo);
    let wrapper = tempfile::tempdir().unwrap();
    let program = wrapper.path().join("git");
    let calls = wrapper.path().join("resolves");
    fs::write(
        &program,
        r#"#!/bin/sh
for arg do
    if [ "$arg" = show-ref ]; then
        previous=$("$OAH_TEST_REAL_GIT" "$@") || exit $?
        "$OAH_TEST_REAL_GIT" update-ref refs/heads/authority "$OAH_TEST_MOVED" || exit $?
        printf '%s\n' "$previous" >> "$OAH_TEST_RESOLVES"
        printf '%s\n' "$previous"
        exit 0
    fi
done
exec "$OAH_TEST_REAL_GIT" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let mut env = Env::from_process().unwrap();
    let real = oah_core::registry::host_git(&env).unwrap();
    env.set("PATH", std::env::join_paths([wrapper.path()]).unwrap());
    env.set("OAH_TEST_REAL_GIT", real);
    env.set("OAH_TEST_MOVED", &moved);
    env.set("OAH_TEST_RESOLVES", &calls);

    let reader = GitRefReader::open(&env, repo.path(), AUTHORITY).unwrap();
    assert_eq!(reader.commit(), initial);
    assert_eq!(repo.git(&["rev-parse", AUTHORITY], &[]), moved);
    assert_eq!(reader.read(BINARY).unwrap().as_deref(), Some(OLD_BYTES));
    assert_eq!(reader.read(AFTER_MOVE).unwrap(), None);
    assert_eq!(fs::read_to_string(calls).unwrap(), format!("{initial}\n"));
}
