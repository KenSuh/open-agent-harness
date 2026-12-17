use oah_core::config::{AgentId, SourceConfig, agent_defaults};
use oah_core::init::{Classification, classify, tier_agents};
use oah_core::stored_models::{Profile, SelectionSettings, Tier};
use oah_core::worker_admission::{
    AdmissionInput, ModelMetadata, ModelScore, ScoreEvidence, check_admission,
};
use oah_core::worker_effort::{
    AUTO_EFFORT_CAP, Runnable, auto_cap_rank, cap_auto_effort, cap_auto_label, effective_auto_cap,
    highest, rank, resolve, runnable,
};
use oah_core::worker_tier::{Axes, floor_tier, recommend};

#[test]
fn high_difficulty_matrix_caps_automatic_effort_at_high_across_engines_and_stages() {
    let combinations = [
        ("max", "max", "critical"),
        ("high", "high", "high"),
        ("high", "xhigh", "high"),
    ];
    let kinds = ["implementation", "review"];
    let agents = [AgentId::Codex, AgentId::Claude, AgentId::Antigravity];
    let catalog_levels: &[&str] = &["low", "medium", "high", "xhigh", "max", "ultra"];
    let cap_rank = auto_cap_rank();

    for (intensity, reasoning, risk) in combinations {
        for kind in kinds {
            let rec = recommend(Axes {
                kind,
                intensity,
                reasoning,
                risk,
            })
            .expect("valid difficulty axes");
            let floor = if kind == "review" {
                floor_tier(kind).max(Tier::Medium)
            } else {
                floor_tier(kind)
            };
            let tier = if kind == "review" {
                rec.tier.max(floor)
            } else {
                rec.tier
            };

            for agent in agents {
                let defaults = agent_defaults(agent);
                let requested = defaults
                    .get_path(&["tiers", tier.as_str(), "effort"])
                    .and_then(|value| value.as_str())
                    .expect("default tier effort string");
                let floor_effort = defaults
                    .get_path(&["tiers", floor.as_str(), "effort"])
                    .and_then(|value| value.as_str())
                    .expect("default floor effort string");

                let result = runnable(
                    catalog_levels,
                    requested,
                    cap_auto_effort(floor_effort),
                    Some(effective_auto_cap(None)),
                );
                let Runnable::Launch { launch, comparable } = result else {
                    panic!(
                        "expected runnable launch for agent={agent} kind={kind} \
                         ({intensity}/{reasoning}/{risk}) tier={} got {result:?}",
                        tier.as_str()
                    );
                };
                assert!(comparable, "capped launch effort must stay comparable");
                let launch_rank = rank(Some(launch)).expect("ordinary launch effort");
                assert!(
                    launch_rank <= cap_rank,
                    "agent={agent} kind={kind} ({intensity}/{reasoning}/{risk}) \
                     produced effort={launch} above {AUTO_EFFORT_CAP}"
                );
                assert!(
                    !matches!(launch, "xhigh" | "max" | "ultra"),
                    "forbidden auto effort {launch} for agent={agent}"
                );
            }
        }
    }
}

#[test]
fn fail_closed_when_model_has_no_supported_effort_at_or_below_high() {
    let above_cap_only = &["xhigh", "max"][..];
    assert_eq!(highest(Some(above_cap_only)), None);
    assert!(resolve("highest", Some(above_cap_only), Some("model-xhigh-only")).is_err());

    assert_eq!(
        runnable(
            above_cap_only,
            "highest",
            "medium",
            Some(effective_auto_cap(None))
        ),
        Runnable::Unsupported
    );
    assert_eq!(
        runnable(
            above_cap_only,
            "max",
            cap_auto_effort("max"),
            Some(effective_auto_cap(None))
        ),
        Runnable::Unsupported
    );
    assert_eq!(
        runnable(
            above_cap_only,
            "max",
            "xhigh",
            Some(effective_auto_cap(None))
        ),
        Runnable::CapBelowFloor
    );
}

#[test]
fn astra_at_high_passes_review_admission_without_unverified_regression() {
    let levels = &["low", "medium", "high", "xhigh", "max"][..];
    let active = [
        ModelScore {
            model: "gpt-6-luna",
            family: "luna",
            score: 10.0,
        },
        ModelScore {
            model: "gpt-6.1-sol",
            family: "sol",
            score: 70.0,
        },
        ModelScore {
            model: "gpt-6-astra",
            family: "astra",
            score: 95.0,
        },
    ];
    let admitted = check_admission(AdmissionInput {
        engine: "codex",
        model: "gpt-6-astra",
        model_source: "scored",
        launch_effort: AUTO_EFFORT_CAP,
        stage: Some("review"),
        tier: Tier::Max,
        floor_tier: Tier::High,
        floor_effort: cap_auto_effort("high"),
        effort_cap: Some(effective_auto_cap(None)),
        catalog_fresh: true,
        model_metadata: ModelMetadata::Listed(levels),
        profile: Profile::Balanced,
        scores: ScoreEvidence {
            active: &active,
            retired: &[],
            scale: Some((0.0, 100.0)),
            selected_superseded: false,
            source: "Epoch AI",
            date: "2026-12-16",
            credit: "",
            failure: "",
        },
    })
    .expect("astra/high review must pass admission");

    assert!(
        admitted.floor_checked,
        "astra/high review must be floor_checked"
    );
    assert!(
        admitted
            .warnings
            .iter()
            .all(|warning| !warning.contains("OAH_MODEL_FLOOR_UNCHECKED")
                && !warning.contains("unverified")),
        "astra/high must not regress to unverified: {:?}",
        admitted.warnings
    );
}

#[test]
fn agent_files_and_legacy_config_clamp_max_tier_effort_to_high() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".oah")).expect("create .oah");
    std::fs::write(
        dir.path().join(".oah/config.toml"),
        r#"
[engines.claude.tiers]
low = { model = "haiku", effort = "low", timeout_min = 15 }
medium = { model = "sonnet", effort = "medium", timeout_min = 30 }
high = { model = "opus", effort = "high", timeout_min = 60 }
max = { model = "opus", effort = "max", timeout_min = 90 }
"#,
    )
    .expect("write config");
    let config = SourceConfig::load(dir.path()).expect("load config");
    let settings = SelectionSettings::from_config(&config).expect("selection settings");
    let generated = tier_agents(&settings, None);
    let max_agent = &generated.files[Tier::Max as usize];
    let text = std::str::from_utf8(&max_agent.bytes).expect("utf-8 agent file");
    assert!(
        text.contains("\neffort: high\n"),
        "expected max tier agent file to cap effort at high, got:\n{text}"
    );
    assert!(!text.contains("\neffort: max\n"));

    let stale_old = oah_core::init::agent_text(Tier::Max, "opus", "max");
    assert!(
        matches!(
            classify(Tier::Max, &stale_old, &max_agent.bytes),
            Classification::Stale { ref effort, .. } if effort == "max"
        ),
        "session-start refresh must detect stale effort=max agent file and upgrade to high"
    );
}

#[test]
fn historical_receipt_and_catalog_effort_ranks_remain_backward_compatible() {
    assert_eq!(rank(Some("low")), Some(2));
    assert_eq!(rank(Some("medium")), Some(3));
    assert_eq!(rank(Some("high")), Some(4));
    assert_eq!(rank(Some("xhigh")), Some(5));
    assert_eq!(rank(Some("max")), Some(6));
    assert_eq!(cap_auto_label("ultra"), "high");
}
