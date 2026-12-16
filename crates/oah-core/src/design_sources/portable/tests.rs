use std::path::Path;
use std::process::Command;

use super::*;

fn expected_error(error: PortableError) -> Value {
    json!({"error": error.to_string(), "code": error.code()})
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn replay_against_pinned_python() {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_sources_portable_oracle.py");
    let default = if cfg!(windows) {
        "python"
    } else {
        "python3.14"
    };
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| default.into());
    let output = Command::new(python)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-X", "utf8", "-I", "-S", "-B"])
        .arg(script)
        .output()
        .expect("run pinned portable oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut accepted = 0;
    let mut refused = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let result = if let Some(input) = case.get("inputs") {
            let optional = |key| input.get(key).filter(|value| !value.is_null());
            let inputs = BuildInput {
                source_id: input["source_id"].as_str().unwrap(),
                spec: &input["spec"],
                snapshot: input["snapshot"].as_str().unwrap(),
                manifest: &input["manifest"],
                registration: input["registration"].as_str(),
                observation: optional("observation"),
                release_observation: optional("release_observation"),
                selection: optional("selection"),
            };
            let mut reads = BTreeSet::new();
            match build(inputs, |sha| {
                assert!(
                    reads.insert(sha.to_owned()),
                    "duplicate read of {sha} in {name}"
                );
                STANDARD.decode(case["bytes"][sha].as_str()?).ok()
            }) {
                Ok(envelope) => json!({"ok": canonical(&envelope)}),
                Err(error) => expected_error(error),
            }
        } else {
            let envelope = &case["envelope"];
            assert_eq!(json!(payload_bytes(envelope)), case["payload"], "{name}");
            assert_eq!(envelope_id(envelope), case["ident"], "{name}");
            let originals = match uses(
                &envelope["snapshot"]["manifest"],
                Some(&envelope["provenance"]["selection"]),
            ) {
                Ok(items) => json!({"ok": items.iter().map(|item| {
                    json!([item.kind, item.path_or_field, item.sha256])
                }).collect::<Vec<_>>() }),
                Err(error) => expected_error(error),
            };
            assert_eq!(originals, case["uses"], "{name}");
            match verify(envelope) {
                Ok(evidence) => {
                    let blobs: BTreeMap<_, _> = evidence
                        .blobs
                        .iter()
                        .map(|(sha, blob)| {
                            assert_eq!(evidence.read(sha), Some(blob.data.as_slice()));
                            let first = originals["ok"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .find(|item| item[2] == *sha)
                                .unwrap();
                            assert_eq!(blob.kind, first[0]);
                            assert_eq!(blob.path_or_field, first[1]);
                            (sha, STANDARD.encode(&blob.data))
                        })
                        .collect();
                    assert_eq!(
                        evidence.provenance.registration,
                        envelope["provenance"]["registration"]
                    );
                    json!({"ok": {
                        "ident": evidence.ident, "source_id": evidence.source_id, "spec": evidence.spec,
                        "spec_digest": evidence.spec_digest, "snapshot": evidence.snapshot, "manifest": evidence.manifest,
                        "observation": evidence.provenance.observation,
                        "release_observation": evidence.provenance.release_observation, "selection": evidence.provenance.selection,
                        "blobs": blobs, "times": evidence.times(),
                    }})
                }
                Err(error) => expected_error(error),
            }
        };
        assert_eq!(result, case["expected"], "{name}");
        if result.get("ok").is_some() {
            accepted += 1;
        } else {
            refused += 1;
        }
    }
    assert_eq!((accepted, refused), (11, 30));
}
