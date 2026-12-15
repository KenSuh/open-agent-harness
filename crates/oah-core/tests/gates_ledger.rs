use oah_core::gates::ledger::{
    Evidence, GateState, classify_evidence, definition_digest, gate_state, parse_ledger, parse_text,
};
use oah_core::gates::status::{Verdict, structural_status, with_unlazy};
use oah_core::gates::tools::{ToolResult, ToolVerdict};

#[test]
fn reads_live_rows_with_locations_and_scoped_inputs() {
    let text = concat!(
        "OWNS: ./src//main, docs\\manual, src/.\n",
        "   ````md\n- [ ] ignored: example\n```\n- [ ] ignored2: example\n````\n",
        "- [X] test.main: a portable result\n",
        "  CHECK: oah check exists README.md\n",
        "  OAH-INPUTS: ./src, tests\\unit, src//., ./.github\n",
        "  EXPECT: OAH_CHECK_OK\n  CWD: examples\n  EVIDENCE: pending\n",
        "- [x] copy-review: release wording is reviewed\n  EVIDENCE: issue 3\n",
        "ABANDON: test.main: ci-check:\"test (Windows, 1/2)\" \"test (Windows, 2/2)\" for landing\n",
    );
    let ledger = parse_text(text);
    assert_eq!(ledger, parse_text(&text.replace('\n', "\r\n")));
    assert!(ledger.errors.is_empty(), "{:?}", ledger.errors);
    assert_eq!(ledger.owns, ["src/main", "docs/manual", "src"]);
    let gate = ledger.gate("test.main").unwrap();
    assert!(gate.checked && gate.runnable());
    assert_eq!((gate.line, gate.evidence_line), (6, Some(11)));
    assert_eq!(
        gate.inputs.as_ref().unwrap(),
        &["src", "tests/unit", ".github"]
    );
    assert_eq!(gate.cwd.as_deref(), Some("examples"));
    assert_eq!(
        ledger.deferred["test.main"],
        ["test (Windows, 1/2)", "test (Windows, 2/2)"]
    );
    assert!(ledger.abandoned["test.main"].ends_with("for landing"));
    let status = structural_status(&ledger);
    assert_eq!(status.verdict, Verdict::Handoff);
    assert_eq!(status.abandoned, ["test.main"]);
    assert_eq!(status.states[1].1, GateState::Met);
}

#[test]
fn orders_structure_diagnostics_and_refuses_malformed_ci_rows() {
    let bad = parse_text(concat!(
        "  EVIDENCE: orphan\n",
        "- [ ] example without ID\n",
        "  CHECK: \n  CHECK: echo ok\n",
        "  OAH-INPUTS: ../outside, /abs, C:\\abs\n",
        "  ABANDON: L2 wrong column\n",
        "- [ ] example: correct ID\n",
        "- [ ] example: duplicate\n",
        "OWNS: docs\n",
        "EXPECT: yes\n",
        "ABANDON: unknown-z unknown\nABANDON: unknown-a unknown\n",
        "~~~unclosed\n",
    ));
    assert_eq!(
        bad.errors,
        [
            "line 1: orphan EVIDENCE is not attached to a gate",
            "line 2: gate needs an explicit ID followed by a colon",
            "line 4: duplicate CHECK for gate L2",
            "line 5: OAH-INPUTS needs repository-relative paths without '..' (got ../outside, /abs, C:\\abs)",
            "line 6: indented ABANDON is not applied; start ABANDON at column 1",
            "line 8: duplicate gate id example (first declared on line 7)",
            "line 9: OWNS must appear before the first gate",
            "line 10: unindented EXPECT is not attached to a gate; indent attribute lines with spaces",
            "unclosed fenced block",
            "gate L2: runnable gates require both non-blank CHECK and EXPECT",
            "ABANDON references unknown gate unknown-z",
            "ABANDON references unknown gate unknown-a",
        ]
    );
    for (reason, message) in [
        ("ci-check:", "needs one or more"),
        ("ci-check: bare", "needs one or more"),
        ("ci-check: \"win", "needs one or more"),
        ("ci-check: \"win\" \"mac", "needs one or more"),
        ("ci-check: \"win\"mac", "needs one or more"),
        ("ci-check: \"win\"\"mac\"", "needs one or more"),
        ("ci-check: \" \"", "blank check-run name"),
        ("ci-check: \"win\tmac\"", "control characters"),
        (
            "ci-check: \"win\" \"win\"",
            "names the same check run twice",
        ),
    ] {
        let ledger = parse_text(&format!("- [ ] G1: Windows checks\nABANDON: G1 {reason}\n"));
        assert_eq!(ledger.errors.len(), 1, "{ledger:?}");
        assert!(ledger.errors[0].starts_with("line 2: ABANDON G1 ci-check:"));
        assert!(ledger.errors[0].contains(message));
        assert!(ledger.deferred.is_empty());
        assert_eq!(structural_status(&ledger).verdict, Verdict::Invalid);
    }
    let ledger = parse_text("- [ ] G1: a handoff\nABANDON: G1 owner unavailable\n");
    assert_eq!(structural_status(&ledger).verdict, Verdict::Handoff);
    assert!(ledger.deferred.is_empty());
}

#[test]
fn matches_pinned_definition_digests_and_evidence_states() {
    let digest = "5521fb09c4113f05404bfcfdc6eacca1e7c2be20e4da3efb2415d7211756dd0e";
    assert_eq!(
        definition_digest(Some("python -m unittest"), Some("/^OK/m"), None).as_deref(),
        Some(digest)
    );
    assert_eq!(
        definition_digest(
            Some("node a.mjs \"é\" \t\u{2028}"),
            Some("ok"),
            Some("pkg/sub")
        )
        .as_deref(),
        Some("d3e1ebfe63af21cb9f5abc5d0d3d18214c26eb74e2b8afaf5c65bd097b9201cf")
    );
    assert_eq!(definition_digest(None, Some("ok"), None), None);
    let evidence = |bytes, shell: &str| {
        format!(
            "automatic-evidence=v1; definition-sha256={digest}; exit=0; EXPECT=matched; output-sha256={}; output-bytes={bytes}; shell={shell}",
            "a".repeat(64),
        )
    };
    let runnable = "  CHECK: python -m unittest\n  EXPECT: /^OK/m\n";
    for (box_char, run, record, evidence_class, state) in [
        (
            'x',
            runnable,
            evidence(1048576, "sh"),
            Evidence::AutomaticCurrent,
            GateState::Met,
        ),
        (
            'x',
            runnable,
            evidence(1048577, "sh"),
            Evidence::AutomaticStale,
            GateState::StaleUnmet,
        ),
        (
            'x',
            runnable,
            evidence(0, &"s".repeat(901)),
            Evidence::AutomaticStale,
            GateState::StaleUnmet,
        ),
        (
            'x',
            runnable,
            "reviewed".into(),
            Evidence::Human,
            GateState::StaleUnmet,
        ),
        (
            'x',
            runnable,
            "PeNdInG".into(),
            Evidence::Pending,
            GateState::StaleUnmet,
        ),
        (
            'x',
            "",
            "PeNdInG".into(),
            Evidence::Pending,
            GateState::UnmetNoEvidence,
        ),
        (
            'x',
            "",
            "exit=0; shell=sh".into(),
            Evidence::AutomaticStale,
            GateState::StaleUnmet,
        ),
        (
            'x',
            "",
            evidence(0, "sh"),
            Evidence::AutomaticStale,
            GateState::StaleUnmet,
        ),
        ('x', "", "reviewed".into(), Evidence::Human, GateState::Met),
        (
            ' ',
            "",
            "reviewed".into(),
            Evidence::Human,
            GateState::Unmet,
        ),
    ] {
        let ledger = parse_text(&format!(
            "- [{box_char}] G1: t\n{run}  EVIDENCE: {record}\n"
        ));
        let gate = &ledger.gates[0];
        assert_eq!(classify_evidence(gate), evidence_class, "{gate:?}");
        assert_eq!(gate_state(gate, &ledger.abandoned), state, "{gate:?}");
    }
}

#[test]
fn reads_lossy_utf8_and_reports_io_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.md");
    std::fs::write(&path, b"- [ ] G1: wrong \xff\n").unwrap();
    let ledger = parse_ledger(&path);
    assert_eq!(ledger.path.as_deref(), Some(path.as_path()));
    assert_eq!(ledger.gates[0].title, "wrong \u{fffd}");
    let missing = parse_ledger(&dir.path().join("missing"));
    assert!(missing.errors[0].starts_with("cannot read "));
}

#[test]
fn disagreement_and_tool_errors_fail_closed() {
    let ledger = parse_text("- [ ] G1: unfinished\n");
    let result = |verdict, stdout: &str, stderr: &str| ToolResult {
        code: Some(2),
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
        verdict,
    };
    let disagreement = with_unlazy(
        structural_status(&ledger),
        &result(ToolVerdict::Met, "ALL MET (1 met)\n", ""),
    );
    assert_eq!(disagreement.verdict, Verdict::Unmet);
    assert!(!disagreement.structural_only);
    assert!(disagreement.detail.contains("they disagree"));
    let invalid = with_unlazy(
        structural_status(&ledger),
        &result(ToolVerdict::Error, "", "first\nsecond\nthird\nfourth\n"),
    );
    assert_eq!(invalid.verdict, Verdict::Invalid);
    assert_eq!(invalid.errors, ["first", "second", "third"]);
    assert_eq!(invalid.output, "first\nsecond\nthird\nfourth");
}
