use super::*;
use oah_core::fsx::Fingerprint;
use serde_json::{Value, json};
use std::process::Command;

const REVISIONS: &str = "refs/heads/revisions";
const ACCEPTANCES: &str = "refs/heads/acceptances";
const LIMITS: &str = "refs/heads/limits";

fn diagnostic(error: AuthorityError) -> Value {
    match error {
        AuthorityError::RefUnavailable { .. } => json!(["ref-unavailable"]),
        AuthorityError::Design(error) => json!([
            error.code(),
            error.exit_code(),
            format!("{} {}", error.path, error.problem),
        ]),
    }
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE pointing at public 1.7.14"]
fn replay_git_ref_reader_against_release() {
    let repo = Repo::new();
    let [initial, moved] = basic_records(&repo);
    add_booking(&repo);
    let [exact, oversized] = large_blobs(&repo);
    repo.stage(EXACT_LIMIT, "100644", &exact);
    let limits = repo.commit();
    repo.point(LIMITS, &limits);
    let [revisions, acceptances] = bad_histories(&repo, &limits, &oversized);
    repo.point(REVISIONS, &revisions);
    repo.point(ACCEPTANCES, &acceptances);

    let env = Env::from_process().unwrap();
    let pinned = repo.reader(AUTHORITY);
    repo.point(AUTHORITY, &moved);
    let fresh = repo.reader(AUTHORITY);
    let at_limit = repo.reader(LIMITS).read(EXACT_LIMIT).unwrap().unwrap();
    let actual = json!({
        "pinned_commit": pinned.commit(), "moved_commit": fresh.commit(),
        "pinned_bytes": pinned.read(BINARY).unwrap(), "moved_bytes": fresh.read(BINARY).unwrap(),
        "pinned_names": pinned.list_dir(".oah/designs/").unwrap(),
        "moved_names": fresh.list_dir(".oah/designs/").unwrap(),
        "absent_file": pinned.read(MISSING).unwrap(), "absent_dir": pinned.list_dir(MISSING).unwrap(),
        "directory_as_file": repo.reader(LIMITS).read(".oah/designs/acme").unwrap(),
        "empty": pinned.read(EMPTY).unwrap(), "executable": pinned.read(EXECUTABLE).unwrap(),
        "with_lf": pinned.read(LF_NAME).unwrap(), "outside_prefix": pinned.read(OUTSIDE).unwrap(),
        "symlink": diagnostic(pinned.read(LINK).unwrap_err()),
        "invalid_ref": diagnostic(GitRefReader::open(&env, repo.path(), "authority").unwrap_err()),
        "unavailable_ref": diagnostic(GitRefReader::open(&env, repo.path(), "refs/heads/unknown").unwrap_err()),
        "max_blob": [at_limit.len().to_string(), Fingerprint::of(&at_limit).to_hex()],
        "over_limit": diagnostic(repo.reader(REVISIONS).read(R1).unwrap_err()),
        "revision_modes_first": diagnostic(history_error(&repo, REVISIONS)),
        "acceptance_modes_first": diagnostic(history_error(&repo, ACCEPTANCES)),
    });

    repo.point(AUTHORITY, &initial);
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/design_records_replay/design_authority_oracle.py");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B"])
        .arg(oracle)
        .arg(std::env::var_os("OAH_DESIGN_REFERENCE").expect("pinned 1.7.14 checkout"))
        .arg(repo.path())
        .arg(moved)
        .output()
        .expect("run the pinned GitRefReader");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Value = serde_json::from_slice(&output.stdout).unwrap();
    let actual = actual.as_object().unwrap();
    let expected = expected.as_object().unwrap();
    assert_eq!(actual.len(), expected.len());
    for (case, value) in actual {
        assert_eq!(Some(value), expected.get(case), "{case}");
    }
    println!(
        "{} GitRefReader observations matched 1.7.14",
        expected.len()
    );
}
