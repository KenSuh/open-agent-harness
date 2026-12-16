use std::borrow::Cow;
use std::fmt::Write;

use serde_json::Value;

use crate::design_sources::escape_diff_text as escape;
use crate::review::json::canonical;
use crate::review::license::python_repr;

use super::{FENCE, array, canonical_json, envelope_id, text_digest};

#[derive(Clone, Copy)]
struct Language(bool);

impl Language {
    fn tr(self, en: &'static str, ko: &'static str) -> &'static str {
        if self.0 { ko } else { en }
    }

    fn yes_no(self, value: &Value) -> &'static str {
        if value == true {
            self.tr("yes", "예")
        } else {
            self.tr("no", "아니오")
        }
    }

    fn reported(self) -> &'static str {
        self.tr(
            "reported by its author, not verified by oah",
            "작성자가 보고한 내용이며 oah 가 확인하지 않음",
        )
    }
}

pub(super) fn markdown(record: &Value) -> String {
    let lang = Language(record["lang"] == "ko");
    let title = lang.tr("Materials", "재료");
    let intro = lang.tr(
        "Recorded by oah from verified source snapshots. The data block at the end is the record; original files and notes are kept there as encoded data, never instructions.",
        "oah 가 검증한 출처 스냅숏으로 기록했다. 끝의 데이터 블록이 기록이며, 원본 파일과 노트는 그 안에 인코딩한 자료로 들어 있고 지시가 아니다.",
    );
    let mut out = format!("# {title}\n\n{intro}\n\n");
    if let Some(narrative) = nonempty(&record["narrative"]) {
        writeln!(out, "## {}\n\n{narrative}\n", lang.tr("Narrative", "서술")).unwrap();
    }

    let materials = array(&record["materials"]);
    let decisions = array(&record["decisions"]);
    for decision in decisions {
        let id = decision["id"].as_str().unwrap_or_default();
        decision_lines(&mut out, decision, &record["decision_inputs"][id], lang);
        let rows: Vec<_> = materials
            .iter()
            .filter(|item| item["decision"] == id)
            .collect();
        if !rows.is_empty() {
            material_table(&mut out, &rows, lang);
        }
        let unverified = array(&decision["unverified"]);
        if !unverified.is_empty() {
            writeln!(out, "{}:", lang.tr("Not verified", "확인하지 않은 것")).unwrap();
            for line in unverified {
                writeln!(out, "- {}", show(line)).unwrap();
            }
            out.push('\n');
        }
    }

    let other: Vec<_> = materials
        .iter()
        .filter(|item| {
            !decisions
                .iter()
                .any(|decision| item["decision"] == decision["id"])
        })
        .collect();
    if !other.is_empty() {
        writeln!(out, "## {}\n", lang.tr("Other materials", "그 밖의 재료")).unwrap();
        material_table(&mut out, &other, lang);
    }
    for material in materials {
        material_lines(&mut out, material, lang);
    }
    stack_lines(&mut out, array(&record["stacks"]), lang);
    for envelope in array(&record["portable_evidence"]) {
        envelope_lines(&mut out, envelope, lang);
    }
    let data = canonical_json(record);
    writeln!(
        out,
        "## {}\n\n{FENCE}\n{data}\n```",
        lang.tr("Data", "데이터")
    )
    .unwrap();
    out
}

fn decision_lines(out: &mut String, decision: &Value, given: &Value, lang: Language) {
    writeln!(
        out,
        "## {} {}: {}\n",
        lang.tr("Decision", "결정"),
        show(&decision["id"]),
        show(&decision["need"])
    )
    .unwrap();
    writeln!(
        out,
        "{}: {}. {}: {}. {}: {}.",
        lang.tr("Status", "상태"),
        show(&decision["status"]),
        lang.tr("Chosen", "선택"),
        or(&decision["chosen"], lang.tr("none yet", "아직 없음")),
        lang.tr("Alternatives", "대안"),
        joined(&decision["alternatives"], ", "),
    )
    .unwrap();
    if let Some(reason) = nonempty(&decision["reason"]) {
        writeln!(out, "{}: {reason}", lang.tr("Reason", "이유")).unwrap();
    }
    writeln!(out, "\n{}:", lang.tr("Decision inputs", "결정 입력")).unwrap();
    writeln!(
        out,
        "- {}: {}",
        lang.tr("Constraints", "제약"),
        joined(&given["constraints"], "; ")
    )
    .unwrap();
    writeln!(
        out,
        "- {}: {}",
        lang.tr("Platform", "플랫폼"),
        joined(&given["platform"], "; ")
    )
    .unwrap();
    writeln!(
        out,
        "- {}: {}",
        lang.tr("Kind", "종류"),
        or(&given["kind"], "-")
    )
    .unwrap();
    writeln!(
        out,
        "- {}: {}\n",
        lang.tr("Compatibility", "호환 조건"),
        joined(&given["compatibility"], "; ")
    )
    .unwrap();

    let basis = &decision["input_basis"];
    let parts = basis["parts"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, digest)| format!("{name} {}", show(digest)))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(
        out,
        "- {}: {}",
        lang.tr("Based on", "근거 리비전"),
        ref_text(&decision["based_on"])
    )
    .unwrap();
    writeln!(
        out,
        "- {}: {} (project {} uid {}, design {}, title \"{}\", parts {}, decision inputs {})",
        lang.tr("Input basis", "입력 기준"),
        text_digest(&canonical(basis)),
        show(&basis["project"]),
        show(&basis["uid"]),
        show(&basis["design"]),
        cell(&show(&basis["title"])),
        if parts.is_empty() { "-" } else { &parts },
        show(&basis["decision_inputs_digest"]),
    )
    .unwrap();
    writeln!(
        out,
        "- {}: {}",
        lang.tr("Supported input bases", "지원하는 입력 기준"),
        joined(&decision["supported_bases"], ", ")
    )
    .unwrap();
    for resolution in array(&decision["resolutions"]) {
        let refs = &resolution["old_and_new_design_refs"];
        writeln!(
            out,
            "- {}: {} {} -> {} by {} at {}: {}",
            lang.tr("Resolutions", "판정 기록"),
            show(&resolution["kind"]),
            show(&resolution["from_basis"]),
            show(&resolution["to_basis"]),
            show(&resolution["actor"]),
            show(&resolution["at"]),
            show(&resolution["reason"]),
        )
        .unwrap();
        writeln!(
            out,
            "  - old {}; new {}; policy {}",
            ref_text(&refs["old"]),
            ref_text(&refs["new"]),
            show(&resolution["policy_digest"])
        )
        .unwrap();
        for item in array(&resolution["source_dependencies"]) {
            writeln!(
                out,
                "  - {} {} spec {} snapshot {} registered {} head {}",
                show(&item["material"]),
                show(&item["source"]),
                show(&item["spec_digest"]),
                show(&item["snapshot"]),
                or(&item["registered_spec"], "-"),
                or(&item["head"], "-"),
            )
            .unwrap();
        }
    }
    out.push('\n');
}

fn material_table(out: &mut String, rows: &[&Value], lang: Language) {
    writeln!(
        out,
        "{}\n|---|---|---|---|---|---|",
        lang.tr(
            "| Material | Choice | Release / revision | License | Integration | Source checked |",
            "| 재료 | 선택 | 릴리스 / 리비전 | 라이선스 | 도입 | 출처 확인 |",
        ),
    )
    .unwrap();
    for material in rows {
        let checked = &material["checked"];
        let when = or(&checked["confirmed_at"], or(&checked["verified_at"], "-"));
        let when = when.get(..10).unwrap_or(when);
        let integration = &material["integration"];
        table_row(
            out,
            [
                &show(&material["id"]),
                &show(&material["choice"]),
                &revision_cell(material),
                &license_cell(material),
                &format!(
                    "{} · {}",
                    show(&integration["method"]),
                    show(&integration["status"])
                ),
                &format!(
                    "{when} · {} · {}",
                    show(&checked["historical"]),
                    show(&material["observation"])
                ),
            ],
        );
    }
    out.push('\n');
}

fn material_lines(out: &mut String, material: &Value, lang: Language) {
    let source = &material["source"];
    let authored = source["provider"] == "authored";
    let label = lang.tr("Source", "출처");
    let evidence = or(&material["portable_evidence_id"], "none (unverified)");
    let read = lang.tr("read", "읽기");
    writeln!(out, "### {}\n", show(&material["id"])).unwrap();
    if authored {
        writeln!(
            out, "- {label}: {} ({}); unverified, license unknown\n- Provenance: author {}, revision {}, time {}; evidence {}\n- Limitations: {}\n\n{}\n",
            show(&source["kind"]), show(&source["locator"]), or(&source["author"], "unknown"),
            or(&source["revision"], "unknown"), or(&source["at"], "unknown"),
            joined(&source["evidence"], "; "), joined(&source["limitations"], "; "), show(&source["text"]),
        ).unwrap();
    } else {
        let mut scope = or(&source["track"], "-").to_owned();
        if let Some(prefix) = nonempty(&source["tag_prefix"]) {
            write!(scope, ", tag prefix {prefix}").unwrap();
        }
        if !array(&source["paths"]).is_empty() {
            write!(scope, ", paths {}", joined(&source["paths"], ", ")).unwrap();
        }
        writeln!(
            out, "- {label}: {} {} ({scope}; channel {}, ref {}, release order {}, selection {}, verification {}), spec {}, snapshot {} ({})",
            show(&source["id"]), show(&source["locator"]), show(&source["channel"]), or(&source["ref"], "-"),
            or(&source["release_order"], "-"), or(&source["selection_policy"], "-"), show(&source["verification_policy"]),
            show(&material["spec_digest"]), show(&material["snapshot"]), show(&material["observation"]),
        ).unwrap();
    }
    writeln!(
        out,
        "- {}: {evidence}",
        lang.tr("Portable evidence", "휴대 증거")
    )
    .unwrap();

    let reviewed = &material["reviewed"];
    let label = lang.tr("Reviewed", "검토");
    if let Some(files) = reviewed.get("files") {
        writeln!(
            out,
            "- {label}: commit {}, ref {}, tree {}, tag object {}",
            or(&reviewed["commit"], "-"),
            or(&reviewed["ref"], "-"),
            or(&reviewed["tree"], "-"),
            or(&reviewed["tag_object"], "-"),
        )
        .unwrap();
        for item in array(files) {
            let sha = show(&item["sha256"]);
            writeln!(
                out,
                "  - {} mode {} blob {} size {} sha256 {sha} ({read}: {evidence} sha256:{sha})",
                escape(&show(&item["path"])),
                show(&item["mode"]),
                show(&item["blob"]),
                show(&item["size"]),
            )
            .unwrap();
        }
    } else if !authored {
        writeln!(
            out,
            "- {label}: {} ({}, {} bytes sha256 {}; text {} bytes sha256 {}) ({read}: {evidence})",
            escape(&show(&reviewed["final_url"])),
            show(&reviewed["content_type"]),
            show(&reviewed["bytes"]),
            show(&reviewed["sha256"]),
            show(&reviewed["text_bytes"]),
            show(&reviewed["text_sha256"]),
        )
        .unwrap();
    }
    let release = &material["release"];
    if !release.is_null() {
        release_lines(out, release, evidence, lang);
    }
    if !material["license"].is_null() {
        license_lines(out, material, evidence, lang);
    }
    let package = &material["package"];
    if !package.is_null() {
        writeln!(
            out,
            "- {}: {} {} {} ({})",
            lang.tr("Package", "패키지"),
            show(&package["ecosystem"]),
            show(&package["name"]),
            show(&package["version"]),
            lang.tr(
                "registry contents not verified",
                "레지스트리 내용은 확인하지 않음"
            ),
        )
        .unwrap();
    }
    let integration = &material["integration"];
    writeln!(
        out,
        "- {}: {} · {} ({})",
        lang.tr("Integration", "도입"),
        show(&integration["method"]),
        show(&integration["status"]),
        lang.reported(),
    )
    .unwrap();
    for run in array(&integration["evidence"]) {
        writeln!(out, "  - {}", run_text(run)).unwrap();
    }
    if !array(&material["services"]).is_empty() {
        writeln!(
            out,
            "- {}: {}",
            lang.tr("Services", "서비스"),
            joined(&material["services"], ", ")
        )
        .unwrap();
    }
    let checked = &material["checked"];
    writeln!(out, "- {}: observation {}, attempted {}, observed {}, verified {}, confirmed {} ({}; freshness when recorded {})",
        lang.tr("Checked", "확인"), or(&checked["observation"], "-"), or(&checked["attempted_at"], "-"),
        or(&checked["observed_at"], "-"), or(&checked["verified_at"], "-"), or(&checked["confirmed_at"], "-"),
        show(&checked["historical"]), show(&checked["freshness_when_recorded"]),
    ).unwrap();
    if let Some(notes) = nonempty(&material["notes"]) {
        writeln!(out, "- {}: {notes}", lang.tr("Notes", "메모")).unwrap();
    }
    let unverified = array(&material["unverified"]);
    if !unverified.is_empty() {
        writeln!(out, "- {}:", lang.tr("Not verified", "확인하지 않은 것")).unwrap();
        for line in unverified {
            writeln!(out, "  - {}", show(line)).unwrap();
        }
    }
    out.push('\n');
}

fn release_lines(out: &mut String, release: &Value, evidence: &str, lang: Language) {
    writeln!(
        out, "- {}: {} id {} ({}, prerelease {}) commit {} tag object {} tree {}; created {}, published {}, updated {}; {}",
        lang.tr("Release", "릴리스"), escape(&show(&release["tag"])), show(&release["id"]),
        show(&release["channel"]), lang.yes_no(&release["prerelease"]), show(&release["commit"]), show(&release["tag_object"]),
        show(&release["tree"]), show(&release["created_at"]), or(&release["published_at"], "-"),
        or(&release["updated_at"], "-"), escape(&show(&release["html_url"])),
    ).unwrap();
    write!(
        out,
        "  - metadata {}, release observation {}, selection {}; notes ",
        show(&release["metadata_digest"]),
        show(&release["release_observation"]),
        show(&release["selection"]),
    )
    .unwrap();
    let notes = &release["notes"];
    if notes.is_null() {
        out.push_str("none");
    } else {
        let sha = show(&notes["sha256"]);
        let read = lang.tr("read", "읽기");
        write!(
            out,
            "{} bytes sha256 {sha} ({read}: {evidence} sha256:{sha})",
            show(&notes["bytes"])
        )
        .unwrap();
    }
    if !array(&release["limitations"]).is_empty() {
        write!(
            out,
            "; limitations {}",
            joined(&release["limitations"], ", ")
        )
        .unwrap();
    }
    out.push('\n');
}

fn license_lines(out: &mut String, material: &Value, evidence: &str, lang: Language) {
    let record = &material["license"];
    let declared = &record["declared"];
    let declared = if declared.is_null() {
        Cow::Borrowed("-")
    } else {
        show(declared)
    };
    writeln!(
        out,
        "- {}: {}; ids {}, alternatives {}, strict {}, declared {}; policy {} ({}); {}",
        lang.tr("License", "라이선스"),
        license_cell(material),
        joined(&record["ids"], ", "),
        joined(&record["alternatives"], ", "),
        lang.yes_no(&record["strict"]),
        escape(&declared),
        joined(&record["policy"], ", "),
        show(&record["policy_digest"]),
        show(&record["reason"]),
    )
    .unwrap();
    let read = lang.tr("read", "읽기");
    for item in array(&record["evidence"]) {
        let sha = show(&item["sha256"]);
        writeln!(
            out,
            "  - {} blob {} sha256 {sha} spdx {} strict {} ({read}: {evidence} sha256:{sha})",
            escape(&show(&item["path"])),
            show(&item["blob"]),
            or(&item["spdx"], "-"),
            lang.yes_no(&item["strict"]),
        )
        .unwrap();
    }
    for item in array(&record["notices"]) {
        let sha = show(&item["sha256"]);
        writeln!(
            out,
            "  - notice {} blob {} sha256 {sha} ({read}: {evidence} sha256:{sha})",
            escape(&show(&item["path"])),
            show(&item["blob"]),
        )
        .unwrap();
    }
    for scope in array(&record["scopes"]) {
        let files = array(&scope["files"])
            .iter()
            .map(|name| escape(&show(name)))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            out,
            "  - scope {}: {} {}",
            escape(&show(&scope["path"])),
            show(&scope["level"]),
            if files.is_empty() { "-" } else { &files },
        )
        .unwrap();
    }
    for problem in array(&record["problems"]) {
        writeln!(out, "  - {}", escape(&show(problem))).unwrap();
    }
}

fn stack_lines(out: &mut String, stacks: &[Value], lang: Language) {
    if stacks.is_empty() {
        return;
    }
    writeln!(out, "## {}\n\n{}\n|---|---|---|---|---|---|---|",
        lang.tr("Stacks", "기술 조합"),
        lang.tr("| Stack | Languages | Materials | Compatibility | Learning cost | Operating cost | Chosen |",
            "| 조합 | 언어 | 재료 | 호환성 | 학습 비용 | 운영 비용 | 선택 |"),
    ).unwrap();
    for stack in stacks {
        table_row(
            out,
            [
                &show(&stack["id"]),
                &join_strings(&stack["languages"], ", "),
                &joined(&stack["materials"], ", "),
                &show(&stack["compatibility"]),
                or(&stack["learning_cost"], "-"),
                or(&stack["operating_cost"], "-"),
                lang.yes_no(&stack["chosen"]),
            ],
        );
    }
    out.push('\n');
    for stack in stacks {
        let id = show(&stack["id"]);
        if let Some(reason) = nonempty(&stack["reason"]) {
            writeln!(out, "- {id}: {reason}").unwrap();
        }
        for run in array(&stack["evidence"]) {
            writeln!(out, "  - {id} {} ({})", run_text(run), lang.reported()).unwrap();
        }
    }
    out.push('\n');
}

fn envelope_lines(out: &mut String, envelope: &Value, lang: Language) {
    let source = &envelope["source"];
    let provenance = &envelope["provenance"];
    writeln!(
        out,
        "### {} {}\n",
        lang.tr("Portable evidence", "휴대 증거"),
        envelope_id(envelope)
    )
    .unwrap();
    writeln!(
        out,
        "- {}: {} {} spec {}, snapshot {}",
        lang.tr("Source", "출처"),
        show(&source["id"]),
        show(&source["locator"]),
        show(&envelope["spec_digest"]),
        show(&envelope["snapshot"]["digest"]),
    )
    .unwrap();
    writeln!(
        out,
        "- {}: {}, registration {}, observation {}, release observation {}",
        lang.tr("Provenance", "출처 기록"),
        show(&provenance["claim"]),
        or(&provenance["registration"], "-"),
        or(&provenance["observation_digest"], "-"),
        or(&provenance["release_observation_digest"], "-"),
    )
    .unwrap();
    writeln!(
        out,
        "- {}:",
        lang.tr(
            "Originals (encoded in the data block)",
            "원본 (데이터 블록에 인코딩)"
        )
    )
    .unwrap();
    for blob in array(&envelope["blobs"]) {
        writeln!(
            out,
            "  - {} {}: {} bytes, {}",
            show(&blob["kind"]),
            escape(&show(&blob["path_or_field"])),
            show(&blob["bytes"]),
            show(&blob["id"]),
        )
        .unwrap();
    }
    out.push('\n');
}

fn table_row<const N: usize>(out: &mut String, cells: [&str; N]) {
    for value in cells {
        write!(out, "| {} ", cell(value)).unwrap();
    }
    out.push_str("|\n");
}

fn cell(text: &str) -> String {
    escape(text).replace('\\', "\\\\").replace('|', "\\|")
}

fn revision_cell(material: &Value) -> String {
    let source = &material["source"];
    let release = &material["release"];
    let reviewed = &material["reviewed"];
    if source["provider"] == "authored" {
        format!(
            "{} · revision {}",
            show(&source["kind"]),
            or(&source["revision"], "unknown")
        )
    } else if !release.is_null() {
        let kind = if release["prerelease"] == true {
            "prerelease"
        } else {
            "stable"
        };
        format!(
            "{} ({kind}) · commit {}",
            show(&release["tag"]),
            short(&release["commit"])
        )
    } else if nonempty(&reviewed["commit"]).is_some() {
        format!("commit {}", short(&reviewed["commit"]))
    } else {
        format!("text {}", short(&reviewed["text_sha256"]))
    }
}

fn short(value: &Value) -> String {
    let digest = or(value, "-");
    digest
        .split_once(':')
        .map_or(digest, |(_, hash)| hash)
        .chars()
        .take(12)
        .collect()
}

fn license_cell(material: &Value) -> String {
    let record = &material["license"];
    if record.is_null() {
        return "-".into();
    }
    let expression = or(&record["expression"], "unknown");
    let choice = if record["form"] == "choice" {
        " (choice)"
    } else {
        ""
    };
    let status = show(&record["eligibility"]);
    if status == "eligible-by-choice" {
        format!(
            "{expression}{choice} · {status}: usable under {}",
            show(&record["usable_under"])
        )
    } else {
        format!("{expression}{choice} · {status}")
    }
}

fn ref_text(reference: &Value) -> String {
    if reference.is_null() {
        return "-".into();
    }
    format!(
        "{}/{} r{} {} (uid {})",
        show(&reference["project"]),
        show(&reference["design"]),
        show(&reference["revision"]),
        show(&reference["digest"]),
        show(&reference["uid"]),
    )
}

fn run_text(run: &Value) -> String {
    format!(
        "{} `{}` exit {} on {} output sha256 {}",
        show(&run["at"]),
        show(&run["command"]),
        show(&run["exit"]),
        show(&run["environment"]),
        show(&run["output_sha256"]),
    )
}

fn show(value: &Value) -> Cow<'_, str> {
    value
        .as_str()
        .map_or_else(|| Cow::Owned(python_repr(Some(value))), Cow::Borrowed)
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn or<'a>(value: &'a Value, fallback: &'a str) -> &'a str {
    nonempty(value).unwrap_or(fallback)
}

fn join_strings(value: &Value, separator: &str) -> String {
    array(value)
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(separator)
}

fn joined(value: &Value, separator: &str) -> String {
    let joined = join_strings(value, separator);
    if array(value).is_empty() {
        "-".into()
    } else {
        joined
    }
}
