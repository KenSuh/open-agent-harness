// conformance/v0.4.0/doctor 의 여덟 사례가 실제 oah-core 의 doctor 함수로 고정 기대값과 같게 나오는지 확인한다.
use oah_conformance::runner::{AreaState, run_area};
#[path = "../src/doctor.rs"]
pub mod scripted;

use oah_core::agents::doctor::{Runtime, check_tools, exit_code, render_json};
use oah_core::paths::{Env, canonical_folder};
use serde_json::{Value as Json, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub fn observe(root: &Path, request: &Json) -> Result<Json, String> {
    let root = canonical_folder(root).map_err(|_| "missing fixture root")?;
    let mut env = Env::new(&root).map_err(|_| "invalid fixture root")?;
    if let Some(path) = request["override"].as_str() {
        if !matches!(path, "portable" | "missing") {
            return Err("unexpected fixture directory".into());
        }
        env.set("OAH_UNLAZY_DIR", path);
    }
    let probe = scripted::FixtureProbe::new(
        env,
        request["tools"].as_object().ok_or("missing tools")?.clone(),
    )?;
    let project = (request["project"] == true).then(|| root.join("project"));
    let runtime = Runtime::Python {
        version: serde_json::from_value(request["python"].clone())
            .map_err(|_| "invalid version")?,
        executable: request["executable"]
            .as_str()
            .ok_or("missing interpreter")?,
    };
    let mut rows = check_tools(
        &probe,
        &root.join("user"),
        project.as_deref(),
        runtime,
        Duration::from_millis(request["timeout_ms"].as_u64().ok_or("missing timeout")?),
    );
    for row in &mut rows {
        if row.name == "unlazy"
            && let Some(path) = &row.source
        {
            let relative = Path::new(path)
                .strip_prefix(&root)
                .map_err(|_| "outside fixture")?
                .to_string_lossy()
                .replace('\\', "/");
            let prefix = row.note.strip_suffix(path).ok_or("unlazy note lost path")?;
            row.note = format!("{prefix}{relative}");
            row.source = Some(relative);
        }
    }
    let platform = request["platform"].as_str().ok_or("missing platform")?;
    let encoded = render_json(&rows, platform).map_err(|_| "unknown tool")?;
    let report: Json = serde_json::from_str(&encoded).map_err(|_| "invalid tool report")?;
    Ok(json!({"tools": report["tools"], "exit": exit_code(&rows), "trace": probe.finish()?}))
}

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("conformance")
        .join("v0.4.0")
}

#[test]
fn every_doctor_case_passes_against_the_real_core() {
    let report = run_area(&fixture_root(), "doctor");
    println!("{}", report.summary_line());
    for failure in &report.failures {
        println!("  {failure}");
    }
    assert_eq!(report.state, AreaState::Enabled);
    assert!(report.is_ok(), "doctor failures: {:#?}", report.failures);
    assert_eq!(report.cases, 8);
    assert_eq!(report.passed, 8);
    assert_eq!(report.unchanged, 8);
    assert_eq!(report.design, 0);
    assert_eq!(report.deviations, 0);
}

fn snapshot(root: &Path) -> Vec<(PathBuf, std::time::SystemTime, Vec<u8>)> {
    let mut paths = vec![root.to_owned()];
    let mut result = Vec::new();
    while let Some(path) = paths.pop() {
        let meta = path.symlink_metadata().unwrap();
        let bytes = if meta.is_dir() {
            paths.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            Vec::new()
        } else {
            assert!(meta.is_file());
            std::fs::read(&path).unwrap()
        };
        result.push((path, meta.modified().unwrap(), bytes));
    }
    result.sort();
    result
}

#[test]
fn release_tool_rows_and_probe_order_match_without_writes() {
    let mut defaults: Json = serde_json::from_str(include_str!(
        "../../../conformance/v1.7.13/doctor/cases.json"
    ))
    .unwrap();
    let contract: Json = serde_json::from_str(include_str!(
        "../../../conformance/v1.7.13/doctor/contract.json"
    ))
    .unwrap();
    assert_eq!(contract["base"], "df7302196630eeb2b2798af5c25956505d221f6a");
    let cases = defaults.as_object_mut().unwrap().remove("cases").unwrap();
    assert_eq!(cases.as_object().unwrap().len(), 43);
    assert_eq!(contract["cases"].as_object().unwrap().len(), 43);
    for (name, case) in cases.as_object().unwrap() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let mut request = defaults.clone();
        for (key, value) in case.as_object().unwrap() {
            match key.as_str() {
                "files" => {
                    for (relative, content) in value.as_object().unwrap() {
                        assert!(
                            Path::new(relative)
                                .components()
                                .all(|c| matches!(c, std::path::Component::Normal(_)))
                        );
                        let file = root.join(relative);
                        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                        std::fs::write(file, content.as_str().unwrap()).unwrap();
                    }
                }
                "tools" => {
                    for (tool, spec) in value.as_object().unwrap() {
                        request[key][tool] = spec.clone();
                    }
                }
                _ => request[key] = value.clone(),
            }
        }
        let before = snapshot(root);
        let actual = observe(root, &request).unwrap();
        assert_eq!(snapshot(root), before, "{name}");
        let expected = &contract["cases"][name];
        let tools: Vec<_> = expected["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| &contract["rows"][id.as_u64().unwrap() as usize])
            .collect();
        assert_eq!(tools.len(), 14);
        assert_eq!(actual["tools"], json!(tools), "{name}");
        assert_eq!(actual["exit"], expected["exit"], "{name}");
        let trace = expected["trace"].as_u64().unwrap() as usize;
        assert_eq!(actual["trace"], contract["traces"][trace], "{name}");
        assert!(!actual.to_string().contains("private-fixture-account"));
        assert!(!actual.to_string().contains("synthetic-status-only"));
    }
}
