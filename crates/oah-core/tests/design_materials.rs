use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use oah_core::{Coded, design_materials as materials};
use serde_json::{Value, json, value::RawValue, value::to_raw_value};

#[test]
fn renders_a_materials_part_without_evidence() {
    let record = json!({
        "version": 2, "lang": "ko", "narrative": "작업 🧪", "decision_inputs": {},
        "decisions": [], "materials": [], "stacks": [], "portable_evidence": [],
    });
    let text = materials::render(&record).unwrap();
    assert_eq!(
        materials::parse(&text).unwrap().get(),
        materials::canonical_json(&record)
    );
    assert!(materials::refs_of(&text).unwrap().is_empty());
    let canonical = r#"{"decision_inputs":{},"decisions":[],"lang":"ko","materials":[],"narrative":"\uc791\uc5c5 \ud83e\uddea","portable_evidence":[],"stacks":[],"version":2}"#;
    assert_eq!(materials::canonical_json(&record), canonical);
    assert!(text.starts_with("# 재료\n\n"));
    assert!(text.ends_with(&format!(
        "## 데이터\n\n```oah-materials\n{canonical}\n```\n"
    )));
    let projection = materials::projection(&text, &record);
    assert_eq!(projection["part_bytes"], text.len());
    assert_eq!(projection["semantic_bytes"], text.len());
    assert_eq!(projection["original_payload_bytes"], 0);
    assert_eq!(projection["envelopes"], json!([]));
    assert_eq!(projection["semantic_fits_inline"], true);
    assert_eq!(projection["limit"], 1_048_576);
    assert_eq!(
        materials::canonical_json(&json!({"\u{202e}": "\t\u{85}\u{7f}\n\\|"})),
        r#"{"\u202e":"\t\u0085\u007f\n\\|"}"#,
    );
}

#[test]
fn collects_local_material_errors_and_retains_the_rest_of_the_record() {
    let record = json!({
        "version": 2, "lang": "en", "narrative": "", "decision_inputs": {},
        "decisions": [], "stacks": [], "portable_evidence": [],
        "materials": [{
            "id": "memo", "decision": null, "choice": "candidate",
            "source": null, "spec_digest": null, "snapshot": null, "observation": "unverified",
            "reviewed": null, "release": null, "package": null, "license": null, "integration": null,
            "services": [], "checked": {
                "observation": null, "attempted_at": null, "observed_at": null,
                "verified_at": null, "confirmed_at": null, "historical": "unverified",
                "freshness_when_recorded": "unknown",
            },
            "unverified": [], "notes": "", "portable_evidence_id": null,
        }]
    });
    let text = format!(
        "```oah-materials\n{}\n```\n",
        materials::canonical_json(&record)
    );
    let refusal = materials::parse(&text).unwrap_err();
    assert_eq!(refusal.code(), "OAH_MATERIALS_INVALID");
    assert_eq!(refusal.message(), "material memo: source is an object");
    assert_eq!(materials::refs_of(&text).unwrap_err(), refusal);

    let mut errors = BTreeMap::new();
    assert_eq!(
        materials::parse_with_material_errors(&text, &mut errors)
            .unwrap()
            .get(),
        materials::canonical_json(&record)
    );
    assert_eq!(
        errors,
        BTreeMap::from([("memo".into(), refusal.to_string())])
    );
}

fn pinned_oracle(args: &[&str]) -> String {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_materials_oracle.py");
    let default_python = if cfg!(windows) {
        "python"
    } else {
        "python3.14"
    };
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| default_python.into());
    let output = Command::new(python)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-X", "utf8", "-I", "-S", "-B"])
        .arg(oracle)
        .args(args)
        .output()
        .expect("run pinned materials oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

struct BuildFixture<'a> {
    row: &'a Value,
    policy: Vec<String>,
}

fn optional_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

impl materials::MaterialSources for BuildFixture<'_> {
    fn license_allow(&self) -> &[String] {
        &self.policy
    }

    fn check_registry(&self) -> Result<(), materials::BuildError> {
        if self.row["registry_unreadable"] == true {
            return Err(materials::BuildError::new(
                "OAH_SOURCES_STATE_INVALID",
                "fixture registry unreadable",
            ));
        }
        Ok(())
    }

    fn status(
        &self,
        source: &str,
    ) -> Result<Option<materials::SourceStatus>, materials::BuildError> {
        if self.row["status_unreadable"] == true {
            return Err(materials::BuildError::new(
                "OAH_SOURCES_STATE_INVALID",
                "fixture status unreadable",
            ));
        }
        let status = &self.row["statuses"][source];
        Ok((!status.is_null()).then(|| materials::SourceStatus {
            spec_digest: text(&status["spec_digest"]),
            freshness: text(&status["freshness"]),
            problem: optional_text(&status["problem"]),
            verified: optional_text(&status["verified"]),
            discovered: optional_text(&status["discovered"]),
        }))
    }

    fn heads(&self, source: &str) -> materials::SourceHeads {
        let heads = &self.row["heads"][source];
        materials::SourceHeads {
            registered_spec: optional_text(&heads["registered_spec"]),
            verified: optional_text(&heads["verified"]),
        }
    }

    fn verified_evidence(
        &self,
        source: &str,
        snapshot: &str,
        license_allow: &[String],
    ) -> Result<materials::VerifiedEvidence, materials::BuildError> {
        assert_eq!(license_allow, self.policy);
        let evidence = self.row["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["source"] == source && row["snapshot"] == snapshot)
            .unwrap_or_else(|| {
                panic!(
                    "{} requested unexpected evidence for {source} at {snapshot}",
                    self.row["name"]
                )
            });
        if let Some(code) = evidence["code"].as_str() {
            let code = match code {
                "OAH_SOURCES_EVIDENCE_MISSING" => "OAH_SOURCES_EVIDENCE_MISSING",
                "OAH_SOURCES_EVIDENCE_INVALID" => "OAH_SOURCES_EVIDENCE_INVALID",
                "OAH_SOURCES_SOURCE_MISMATCH" => "OAH_SOURCES_SOURCE_MISMATCH",
                _ => panic!("unknown test error code {code}"),
            };
            return Err(materials::BuildError::new(code, text(&evidence["message"])));
        }
        Ok(materials::VerifiedEvidence {
            envelope: evidence["envelope"].clone(),
            reviewed: evidence["reviewed"].clone(),
            release: evidence["release"].clone(),
            license: evidence["license"].clone(),
        })
    }
}

fn design_reference(value: &Value) -> materials::MaterialsDesignRef {
    materials::MaterialsDesignRef {
        project: text(&value["project"]),
        uid: text(&value["uid"]),
        design: text(&value["design"]),
        revision: value["revision"].as_u64().unwrap(),
        digest: text(&value["digest"]),
    }
}

fn design_snapshot(value: &Value) -> materials::MaterialsSnapshot {
    materials::MaterialsSnapshot {
        reference: design_reference(&value["ref"]),
        title: text(&value["title"]),
        parts: serde_json::from_value(value["parts"].clone()).unwrap(),
        materials_text: optional_text(&value["materials"]),
    }
}

#[test]
fn checks_opaque_legacy_decisions_without_reading_evidence() {
    let text = concat!(
        "```oah-materials\n",
        r#"{"version":1.0,"decisions":[false,{"id":[18446744073709551616,"\ud800"],"status":"\u0073elected"},{}],"materials":[],"stacks":[],"opaque":"\udc00"}"#,
        "\n```\n",
    );
    let report = materials::check(Some(text), materials::CheckOptions::default(), |_, _| {
        panic!("legacy decisions have no portable facts")
    })
    .unwrap();
    assert_eq!(
        report.overall,
        materials::CheckStatus::Unknown,
        "{report:?}"
    );
    assert_eq!(report.decisions.len(), 2);
    assert_eq!(report.decisions[0].execution_relevance, "selected");
    let wire = serde_json::to_string(&report).unwrap();
    assert!(wire.contains(r#""id":[18446744073709551616,"\ud800"]"#));
    assert!(wire.contains(r#""id":null,"selection_status":null"#));
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn checks_materials_against_pinned_python() {
    let mut statuses = BTreeSet::new();
    let mut count = 0;
    for line in pinned_oracle(&["--check"]).lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let name = row["name"].as_str().unwrap();
        let view = &row["view"];
        let snapshots = view.is_object().then(|| materials::MaterialsDesignView {
            current: design_snapshot(&view["current"]),
            accepted: view["accepted"]
                .is_object()
                .then(|| design_snapshot(&view["accepted"])),
            history: view["history"]
                .as_array()
                .unwrap()
                .iter()
                .map(design_reference)
                .collect(),
        });
        let context = snapshots.as_ref().map(|snapshots| materials::CheckContext {
            view: snapshots,
            project: view["project"].as_str().unwrap(),
            uid: view["uid"].as_str().unwrap(),
            design: view["design"].as_str().unwrap(),
            authority: view["authority"].as_str().unwrap(),
            source: view["source"].as_str().unwrap(),
            freshness: view["freshness"].as_str().unwrap(),
            page_state: view["page_state"].as_str().unwrap(),
            recovery_pending: view["recovery_pending"].as_bool().unwrap(),
            acceptance: view
                .get("acceptance")
                .filter(|acceptance| !acceptance.is_null()),
        });
        let sources = row["license_allow"].is_array().then(|| BuildFixture {
            row: &row,
            policy: serde_json::from_value(row["license_allow"].clone()).unwrap(),
        });
        let override_allow: Option<Vec<String>> =
            serde_json::from_value(row["override"].clone()).unwrap();
        let options = materials::CheckOptions {
            sources: sources
                .as_ref()
                .map(|sources| sources as &dyn materials::MaterialSources),
            license_allow: override_allow.as_deref(),
            context,
            unavailable: row["unavailable"].as_str(),
        };
        let called = RefCell::new(BTreeSet::new());
        let actual = materials::check(row["text"].as_str(), options, |evidence, allow| {
            let default = ["MIT".to_owned()];
            assert_eq!(
                allow,
                override_allow
                    .as_deref()
                    .or_else(|| sources.as_ref().map(|s| s.policy.as_slice()))
                    .unwrap_or(&default),
                "{name}"
            );
            let facts = &row["facts"][&evidence.ident];
            assert_eq!(facts["source"]["id"], evidence.source_id, "{name}");
            assert_eq!(facts["snapshot"], evidence.snapshot, "{name}");
            assert_eq!(facts["spec_digest"], evidence.spec_digest, "{name}");
            assert_eq!(facts["portable_evidence_id"], evidence.ident, "{name}");
            called.borrow_mut().insert(evidence.ident.clone());
            Ok(facts.clone())
        })
        .unwrap();
        let actual: Value = serde_json::from_str(&serde_json::to_string(&actual).unwrap()).unwrap();
        let expected = &row["expected"];
        assert_eq!(&actual, expected, "{name}");
        assert_eq!(
            called.into_inner(),
            row["facts"].as_object().unwrap().keys().cloned().collect(),
            "{name}"
        );
        statuses.insert(text(&actual["overall"]));
        count += 1;
    }
    assert!(count >= 30, "compared {count} reports");
    assert_eq!(
        statuses,
        ["current", "invalid", "needs-review", "stale", "unknown"]
            .map(str::to_owned)
            .into(),
    );
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn builds_materials_against_pinned_python() {
    let mut count = (0, 0);
    for line in pinned_oracle(&["--build"]).lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let name = row["name"].as_str().unwrap();
        let view = materials::MaterialsDesignView {
            current: design_snapshot(&row["view"]["current"]),
            accepted: (!row["view"]["accepted"].is_null())
                .then(|| design_snapshot(&row["view"]["accepted"])),
            history: row["view"]["history"]
                .as_array()
                .unwrap()
                .iter()
                .map(design_reference)
                .collect(),
        };
        let parts = serde_json::from_value(row["parts"].clone()).unwrap();
        let mut options =
            materials::BuildOptions::new(row["now"].as_str().unwrap().parse().unwrap());
        options.allow_unverified = row["allow_unverified"].as_bool().unwrap();
        options.title = row["title"].as_str();
        options.parts = Option::as_ref(&parts);
        for (key, which) in [
            ("current", materials::SnapshotChoice::Current),
            ("accepted", materials::SnapshotChoice::Accepted),
        ] {
            let basis = materials::input_basis(
                &view,
                &row["basis_inputs"],
                which,
                options.title,
                options.parts,
            );
            assert_eq!(json!(basis), row["basis"][key], "{name}: {key} basis");
        }
        let sources = BuildFixture {
            policy: serde_json::from_value(row["license_allow"].clone()).unwrap(),
            row: &row,
        };
        assert_eq!(
            materials::policy_digest(&sources.policy),
            row["policy"],
            "{name}: policy"
        );
        let expected = &row["expected"];
        match materials::build(&row["selection"], &sources, &view, options) {
            Ok(built) => {
                assert_eq!(built.record, expected["record"], "{name}: record");
                assert_eq!(
                    json!(built.warnings),
                    expected["warnings"],
                    "{name}: warnings"
                );
                assert_eq!(
                    built.projection, expected["projection"],
                    "{name}: projection"
                );
                assert_bytes(
                    name,
                    "built Markdown",
                    &built.text,
                    expected["text"].as_str().unwrap(),
                );
                let parsed = materials::parse(&built.text).unwrap();
                assert_eq!(
                    serde_json::from_str::<Value>(parsed.get()).unwrap(),
                    built.record,
                    "{name}: round trip"
                );
                count.0 += 1;
            }
            Err(error) => {
                assert_eq!(error.code(), expected["code"], "{name}: code ({error})");
                assert_eq!(error.message(), expected["message"], "{name}: message");
                assert_eq!(error.details, expected["details"], "{name}: details");
                count.1 += 1;
            }
        }
    }
    assert_eq!(count, (16, 29));
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn replay_materials_against_pinned_python() {
    let output = pinned_oracle(&[]);
    let mut names = Vec::new();
    let mut accepted = 0;
    let mut refused = 0;
    for line in output.lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let record = &case["record"];
        let expected = &case["expected"];
        let canonical = materials::canonical_json(record);
        assert_bytes(
            name,
            "canonical JSON",
            &canonical,
            case["canonical"].as_str().unwrap(),
        );
        match materials::render(record) {
            Ok(text) => {
                assert_bytes(
                    name,
                    "Markdown",
                    &text,
                    expected["text"].as_str().expect(name),
                );
                assert_eq!(
                    materials::projection(&text, record),
                    expected["projection"],
                    "{name}: projection"
                );
                assert_eq!(
                    materials::size_report(record, text.len()),
                    expected["size"],
                    "{name}: size report"
                );
                if let Some(padding) = expected["padding"].as_u64() {
                    let padded = format!("{}{text}", "x".repeat(padding as usize));
                    assert_eq!(
                        materials::projection(&padded, record),
                        expected["padded_projection"],
                        "{name}: inline boundary"
                    );
                }
                accepted += 1;
            }
            Err(error) => {
                assert_eq!(
                    error.code(),
                    expected["code"].as_str().expect(name),
                    "{name}: code"
                );
                assert_eq!(
                    error.to_string(),
                    expected["message"].as_str().unwrap(),
                    "{name}: message"
                );
                assert_eq!(error.details, expected["size"], "{name}: reported size");
                refused += 1;
            }
        }
        names.push(name.to_owned());
    }
    assert_eq!(
        names,
        [
            "empty-en",
            "empty-ko",
            "authored-ko",
            "portable-en",
            "portable-ko",
            "carry-en",
            "part-limit-1",
            "part-limit+0",
            "part-limit+1",
        ]
    );
    assert_eq!((accepted, refused), (7, 2));
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn replay_materials_parser_against_pinned_python() {
    let mut names = BTreeSet::new();
    let mut accepted = 0;
    let mut local_errors = 0;
    let mut global_errors = 0;
    for line in pinned_oracle(&["--parse"]).lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        assert!(names.insert(name.to_owned()), "duplicate case {name}");
        let text = case["text"].as_str().unwrap();
        let strict = materials::parse(text);
        let mut errors = BTreeMap::from([("sentinel".to_owned(), "existing entry".to_owned())]);
        let collected = materials::parse_with_material_errors(text, &mut errors);
        let refs = materials::refs_of(text).map(|refs| to_raw_value(&refs).unwrap());
        for (field, result) in [
            ("strict", &strict),
            ("collected", &collected),
            ("refs", &refs),
        ] {
            assert_parse_outcome(
                name,
                field,
                result,
                &case[field],
                case["exact_wire"] == true,
            );
        }
        assert_eq!(
            json!(errors),
            case["material_errors"],
            "{name}: material errors"
        );
        if strict.is_ok() {
            accepted += 1;
        } else if collected.is_ok() {
            local_errors += 1;
        } else {
            global_errors += 1;
        }
    }
    assert!(
        accepted >= 10 && local_errors >= 10 && global_errors >= 25,
        "only {accepted} valid, {local_errors} material errors, {global_errors} global errors"
    );
    for expected in [
        "legacy-wide-integer",
        "legacy-unpaired-surrogate",
        "legacy-lossless-references",
    ] {
        assert!(names.contains(expected), "missing oracle case {expected}");
    }
    eprintln!(
        "{accepted} valid cases, {local_errors} recoverable material errors, {global_errors} record errors"
    );
}

fn assert_parse_outcome(
    name: &str,
    field: &str,
    result: &Result<Box<RawValue>, materials::MaterialsInvalid>,
    expected: &Value,
    exact_wire: bool,
) {
    match result {
        Ok(actual) => {
            let expected = expected["value"]
                .as_str()
                .unwrap_or_else(|| panic!("{name}: {field}: expected {expected}"));
            if exact_wire {
                assert_bytes(name, field, actual.get(), expected);
            } else {
                let native = serde_json::from_str::<Value>(actual.get()).unwrap();
                let pinned = serde_json::from_str::<Value>(expected).unwrap();
                assert_eq!(native, pinned, "{name}: {field}");
            }
        }
        Err(error) => {
            assert_eq!(error.code(), materials::INVALID_CODE);
            assert_eq!(
                error.to_string(),
                expected["error"].as_str().unwrap_or_default(),
                "{name}: {field}"
            );
        }
    }
}

fn assert_bytes(name: &str, what: &str, actual: &str, expected: &str) {
    if actual != expected {
        let offset = actual
            .bytes()
            .zip(expected.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| actual.len().min(expected.len()));
        let context = |text: &str| {
            let bytes = text.as_bytes();
            String::from_utf8_lossy(&bytes[offset.saturating_sub(24)..bytes.len().min(offset + 64)])
                .into_owned()
        };
        panic!(
            "{name}: {what} differs at byte {offset}\nRust {:?}\nPython {:?}",
            context(actual),
            context(expected)
        );
    }
}
