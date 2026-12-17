use super::{
    CoverageError, CoverageRecord, STAGES, Stage, TECH, array, invalid, is_local_tech_value, stage,
    string, tech_values,
};
use crate::intent::python_repr;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn prerequisites(id: &str) -> &'static [&'static str] {
    match id {
        "behavior" => &["purpose"],
        "data" | "quality" => &["behavior"],
        "access" => &["data"],
        "server" => &["behavior", "data", "access"],
        "payment" => &["purpose", "behavior", "data", "access"],
        "materials" => &["data", "access", "server", "payment", "quality"],
        "confirm" => &[
            "purpose",
            "behavior",
            "data",
            "access",
            "server",
            "payment",
            "quality",
            "materials",
        ],
        _ => &[],
    }
}

fn extra_edges(id: &str) -> &'static [&'static str] {
    match id {
        "purpose" => &[
            "data",
            "access",
            "server",
            "payment",
            "quality",
            "materials",
        ],
        "behavior" => &["access", "server", "quality"],
        "data" => &["access", "server", "quality", "materials"],
        "access" => &["data", "server", "quality", "materials"],
        "server" => &["payment", "quality", "materials"],
        "payment" => &["data", "access", "server", "quality", "materials"],
        "quality" => &["materials"],
        "materials" => &["data", "access", "server", "payment", "quality"],
        _ => &[],
    }
}

pub(super) fn reach_into(id: &'static str) -> Vec<&'static str> {
    let mut seen = vec![id];
    let mut index = 0;
    while let Some(&target) = seen.get(index) {
        for source in STAGES {
            if (prerequisites(target).contains(&source.id)
                || extra_edges(source.id).contains(&target))
                && !seen.contains(&source.id)
            {
                seen.push(source.id);
            }
        }
        index += 1;
    }
    STAGES
        .iter()
        .filter_map(|stage| seen.contains(&stage.id).then_some(stage.id))
        .collect()
}

pub(super) fn tech_labels(id: &str) -> &'static [&'static str] {
    match id {
        "behavior" => &["ui"],
        "data" => &["database", "payment-provider", "platform"],
        "access" => &["database", "auth", "platform"],
        "server" => &[
            "database",
            "auth",
            "payment-provider",
            "hosting",
            "platform",
            "durable-workflow",
        ],
        "payment" => &["payment-provider"],
        "quality" => &["database", "hosting", "ui", "durable-workflow"],
        "materials" => &["runtime"],
        _ => &[],
    }
}

pub(super) fn check_required(record: &Value, check: &str) -> bool {
    check != "accessibility"
        || !matches!(
            condition(record, "tech:ui=web,mobile,desktop").0,
            Some(false)
        )
}

pub(super) fn require_stage(id: &str) -> Result<&'static Stage, CoverageError> {
    stage(id).ok_or_else(|| invalid(format!("unknown design stage {}", python_repr(id))))
}

pub(super) enum Clause<'a> {
    Always,
    UserOnly,
    Applies(&'static Stage),
    Tech(&'a str, &'a str),
    Check(&'static str, &'a str),
}

impl<'a> Clause<'a> {
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        if let Some(id) = text.strip_prefix("applies:") {
            stage(id).map(Self::Applies)
        } else if let Some((label, choices)) = text
            .strip_prefix("tech:")
            .and_then(|text| text.split_once('='))
        {
            let allowed = tech_values(label)?;
            choices
                .split(',')
                .all(|choice| allowed.contains(&choice))
                .then_some(Self::Tech(label, choices))
        } else if let Some((id, check)) = text
            .strip_prefix("check:")
            .and_then(|text| text.strip_suffix("!=not-applicable"))
            .and_then(|text| text.split_once('.'))
        {
            let stage = stage(id)?;
            stage
                .checks
                .contains(&check)
                .then_some(Self::Check(stage.id, check))
        } else {
            match text {
                "always" => Some(Self::Always),
                "user-only" => Some(Self::UserOnly),
                _ => None,
            }
        }
    }
}

pub(super) fn condition(record: &Value, condition: &str) -> (Option<bool>, String) {
    let find_row = |id: &str| {
        array(&record["stages"])
            .iter()
            .find(|row| row["id"] == id)
            .expect("validated coverage stage")
    };
    let mut verdict = Some(true);
    let mut reasons = Vec::new();
    for clause in condition.split(" AND ") {
        let (holds, why) = match Clause::parse(clause).expect("validated coverage condition") {
            Clause::Applies(stage) => {
                let id = stage.id;
                let (holds, why) = match string(&find_row(id)["applicability"]) {
                    _ if !stage.may_be_na => (Some(true), "applies"),
                    "applies" => (Some(true), "applies"),
                    "not-applicable" => (Some(false), "is not applicable"),
                    _ => (None, "is undecided"),
                };
                (holds, format!("{id} {why}"))
            }
            Clause::Tech(label, choices) => match record["tech"][label]["value"].as_str() {
                Some(value) => (
                    Some(choices.split(',').any(|choice| choice == value)),
                    format!("{label} is {value}"),
                ),
                None => (None, format!("{label} is undecided")),
            },
            Clause::Check(id, check) => {
                let item = array(&find_row(id)["checks"])
                    .iter()
                    .find(|item| item["id"] == check)
                    .expect("validated coverage check");
                let status = string(&item["status"]);
                (
                    (status != "open").then_some(status != "not-applicable"),
                    format!("{id}.{check} is {status}"),
                )
            }
            Clause::UserOnly => (
                Some(false),
                "user-only: named for explicit use, never delivered automatically".into(),
            ),
            Clause::Always => (Some(true), "always".into()),
        };
        match holds {
            Some(false) => return (holds, why),
            None => verdict = None,
            Some(true) => {}
        }
        reasons.push(why);
    }
    (verdict, reasons.join("; "))
}

pub(crate) struct Seed {
    pub id: &'static str,
    pub skill: &'static str,
    pub repository: (&'static str, &'static str),
    pub path: &'static str,
    pub stages: &'static [&'static str],
    pub condition: &'static str,
    pub mode: &'static str,
}

const MATT: (&str, &str) = (
    "mattpocock/skills",
    "4ae2317ddb22b046e26455e4f9c9b3aaaf62212d",
);
const OBRA: (&str, &str) = (
    "obra/superpowers",
    "2ce8aa15d05bd57213e6f746f953aafb7ded7a8b",
);
const SUPABASE: (&str, &str) = (
    "supabase/agent-skills",
    "c9be0e931b7930f7d02126d04774d904c381e7d7",
);
const WSH: (&str, &str) = (
    "wshobson/agents",
    "7e2fb559cf4b824b27f1fec49fe88f7511066d26",
);
const STRIPE: (&str, &str) = ("stripe/ai", "5091f72943e6cb4ca439c98ee4783d6085de1318");

const fn seed(
    id: &'static str,
    skill: &'static str,
    repository: (&'static str, &'static str),
    path: &'static str,
    stages: &'static [&'static str],
    condition: &'static str,
    mode: &'static str,
) -> Seed {
    Seed {
        id,
        skill,
        repository,
        path,
        stages,
        condition,
        mode,
    }
}

#[rustfmt::skip]
pub(crate) const SEEDS: &[Seed] = &[
    seed("M1", "grilling", MATT, "skills/productivity/grilling", &["purpose", "behavior"], "always", "interview"),
    seed("M2", "domain-modeling", MATT, "skills/engineering/domain-modeling", &["purpose", "behavior", "data"], "always", "reference"),
    seed("O1", "brainstorming", OBRA, "skills/brainstorming", &["behavior"], "always", "optional-reference"),
    seed("S1", "supabase-postgres-best-practices", SUPABASE, "skills/supabase-postgres-best-practices", &["data"], "tech:database=postgresql", "conditional"),
    seed("S2", "supabase", SUPABASE, "skills/supabase", &["access"], "tech:platform=supabase", "conditional"),
    seed("W1", "auth-implementation-patterns", WSH, "plugins/developer-essentials/skills/auth-implementation-patterns", &["access"], "applies:access", "conditional"),
    seed("W2", "api-design-principles", WSH, "plugins/backend-development/skills/api-design-principles", &["server"], "applies:server", "conditional"),
    seed("W3", "secrets-management", WSH, "plugins/cicd-automation/skills/secrets-management", &["server"], "check:server.secrets!=not-applicable", "conditional"),
    seed("W4", "workflow-orchestration-patterns", WSH, "plugins/backend-development/skills/workflow-orchestration-patterns", &["server"], "tech:durable-workflow=temporal", "reference"),
    seed("P1", "stripe-best-practices", STRIPE, "skills/stripe-best-practices", &["payment"], "applies:payment AND tech:payment-provider=stripe", "conditional"),
    seed("W5", "wcag-audit-patterns", WSH, "plugins/accessibility-compliance/skills/wcag-audit-patterns", &["quality"], "tech:ui=web,mobile,desktop", "conditional"),
    seed("W6", "incident-runbook-templates", WSH, "plugins/incident-response/skills/incident-runbook-templates", &["quality"], "applies:server", "conditional"),
    seed("M3", "research", MATT, "skills/engineering/research", &["materials"], "always", "reference"),
    seed("M4", "codebase-design", MATT, "skills/engineering/codebase-design", &["materials"], "check:materials.module-boundaries!=not-applicable", "reference"),
    seed("M5", "to-spec", MATT, "skills/engineering/to-spec", &["confirm"], "user-only", "user-only"),
    seed("M6", "to-tickets", MATT, "skills/engineering/to-tickets", &["confirm"], "user-only", "user-only"),
    seed("M7", "code-review", MATT, "skills/engineering/code-review", &["confirm"], "always", "conditional"),
    seed("O2", "writing-plans", OBRA, "skills/writing-plans", &["confirm"], "always", "reference"),
];

#[derive(Debug, Serialize)]
pub struct WantedQuery {
    pub design_stage: &'static str,
    pub check: &'static str,
    pub query: String,
    pub tech: BTreeMap<&'static str, String>,
}

type Templates = &'static [(&'static str, &'static str)];

// Catalog order is also the query order for an unbound task.
#[rustfmt::skip]
pub(crate) const QUERY_TEMPLATES: &[(&str, &str, Templates)] = &[
    ("purpose", "terms", &[("", "domain modeling")]),
    ("behavior", "failure-flow", &[("", "error handling patterns")]),
    ("data", "entities", &[("database", "schema design")]),
    ("data", "integrity", &[("database", "migrations constraints")]),
    ("data", "lifetime", &[("database", "backup recovery")]),
    ("access", "rules", &[("auth", "authorization patterns"), ("platform", "row level security")]),
    ("server", "api-contract", &[("", "api design principles")]),
    ("server", "secrets", &[("", "secrets management")]),
    ("server", "external-effects", &[("durable-workflow", "workflow orchestration")]),
    ("payment", "state-transitions", &[("payment-provider", "webhooks")]),
    ("payment", "failure-refund-cancel", &[("payment-provider", "refunds")]),
    ("quality", "accessibility", &[("ui", "accessibility audit")]),
    ("quality", "observability", &[("hosting", "observability")]),
    ("quality", "recovery-scenario", &[("", "incident runbook")]),
    ("materials", "stack-options", &[("runtime", "project structure")]),
    ("materials", "module-boundaries", &[("", "codebase design modules")]),
];

pub(crate) fn query_templates(stage: &str, check: Option<&str>) -> Templates {
    QUERY_TEMPLATES
        .iter()
        .find_map(|&(id, name, templates)| {
            (id == stage && Some(name) == check).then_some(templates)
        })
        .unwrap_or_default()
}

fn public_query(label: &str, value: &str, phrase: &str) -> Option<String> {
    if label.is_empty() {
        return Some(phrase.into());
    }
    (public_tech(value) && value.len() + 1 + phrase.len() <= 60)
        .then(|| format!("{value} {phrase}"))
}

pub(crate) fn public_tech(value: &str) -> bool {
    !matches!(value, "undecided" | "none" | "other") && !is_local_tech_value(value)
}

pub(crate) fn discovery_coverage(pairs: &[String]) -> Result<CoverageRecord, String> {
    let mut tech = BTreeMap::new();
    for pair in pairs {
        let labels = || {
            TECH.iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let bad_label = || {
            format!(
                "--tech {}: use LABEL=VALUE with a label from {}",
                python_repr(pair),
                labels()
            )
        };
        let (label, value) = pair.split_once('=').ok_or_else(bad_label)?;
        let allowed = tech_values(label).ok_or_else(bad_label)?;
        if value != "undecided" && !allowed.contains(&value) && !is_local_tech_value(value) {
            return Err(format!(
                "--tech {}: {label} is one of {}, undecided, or other:<id> for a choice outside the list",
                python_repr(pair),
                allowed.join(", ")
            ));
        }
        if tech.insert(label, value).is_some() {
            return Err(format!("--tech names {label} twice"));
        }
    }
    let mut record = super::empty("en").expect("English coverage is built in");
    for (label, value) in tech.into_iter().filter(|(_, value)| *value != "undecided") {
        record.0["tech"][label] = json!({"value": value, "decision": null, "note": null});
    }
    Ok(record)
}

pub(crate) fn validate_discovery_filter(
    stage_id: Option<&str>,
    check: Option<&str>,
) -> Result<(), String> {
    let selected = stage_id
        .map(|id| {
            stage(id).ok_or_else(|| {
                format!(
                    "--design-stage {} is one of {}",
                    python_repr(id),
                    STAGES
                        .iter()
                        .map(|stage| stage.id)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
        })
        .transpose()?;
    if let Some(check) = check
        && !selected.is_some_and(|stage| stage.checks.contains(&check))
    {
        return Err("--check needs --design-stage and one of that stage's checks".into());
    }
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct DiscoveryQuery<'a> {
    pub text: String,
    pub used: BTreeMap<&'static str, &'a str>,
}

#[derive(Serialize)]
pub(crate) struct LocalQuery<'a> {
    pub template: String,
    reason: &'static str,
    pub labels: BTreeMap<&'static str, &'a str>,
}

pub(crate) struct DiscoveryNeed<'a> {
    pub stage: &'static str,
    pub check: &'static str,
    pub tech: BTreeMap<&'static str, &'a str>,
    pub queries: Vec<DiscoveryQuery<'a>>,
    pub local: Vec<LocalQuery<'a>>,
}

pub(crate) fn discovery_needs(record: &CoverageRecord) -> impl Iterator<Item = DiscoveryNeed<'_>> {
    let record = &record.0;
    QUERY_TEMPLATES
        .iter()
        .filter_map(move |&(stage, check, templates)| {
            let row = array(&record["stages"])
                .iter()
                .find(|row| row["id"] == stage)?;
            let item = array(&row["checks"])
                .iter()
                .find(|item| item["id"] == check)?;
            if row["applicability"] == "not-applicable"
                || item["status"] == "not-applicable"
                || !check_required(record, check)
            {
                return None;
            }
            let mut values = BTreeMap::new();
            let mut queries = Vec::new();
            let mut local = Vec::new();
            for &(label, phrase) in templates {
                let value = record["tech"][label]["value"]
                    .as_str()
                    .unwrap_or("undecided");
                let used = if label.is_empty() {
                    BTreeMap::new()
                } else {
                    values.insert(label, value);
                    BTreeMap::from([(label, value)])
                };
                if let Some(text) = public_query(label, value, phrase) {
                    queries.push(DiscoveryQuery { text, used });
                } else {
                    local.push(LocalQuery {
                        template: format!("{{{label}}} {phrase}"),
                        reason: "public-term-required",
                        labels: if public_tech(value) {
                            BTreeMap::new()
                        } else {
                            used
                        },
                    });
                }
            }
            Some(DiscoveryNeed {
                stage,
                check,
                tech: values,
                queries,
                local,
            })
        })
}

pub(crate) fn explain_seed(seed: &Seed, record: &CoverageRecord) -> (Option<bool>, String) {
    condition(&record.0, seed.condition)
}

pub(crate) fn discovery_seed(record: &CoverageRecord, id: &str) -> Option<(&'static str, bool)> {
    let seed = SEEDS.iter().find(|seed| seed.id == id)?;
    let record = &record.0;
    let applies = array(&record["stages"]).iter().any(|row| {
        row["id"]
            .as_str()
            .is_some_and(|id| seed.stages.contains(&id))
            && row["applicability"] != "not-applicable"
    });
    Some((
        seed.stages[0],
        applies && condition(record, seed.condition).0 != Some(false),
    ))
}

pub fn review_seed_source(id: &str) -> Option<(&'static str, &'static str)> {
    SEEDS
        .iter()
        .find(|seed| seed.id == id)
        .map(|seed| (seed.repository.0, seed.path))
}

pub(super) fn wanted(
    record: &Value,
    row: &Value,
    stage: &'static super::Stage,
) -> Vec<WantedQuery> {
    if row["applicability"] == "not-applicable" {
        return Vec::new();
    }
    let mut wanted = Vec::new();
    for (&id, check) in stage.checks.iter().zip(array(&row["checks"])) {
        if check["status"] == "not-applicable" || !check_required(record, id) {
            continue;
        }
        for &(label, phrase) in query_templates(stage.id, Some(id)) {
            let value = record["tech"][label]["value"]
                .as_str()
                .unwrap_or("undecided");
            let Some(query) = public_query(label, value, phrase) else {
                continue;
            };
            wanted.push(WantedQuery {
                design_stage: stage.id,
                check: id,
                query,
                tech: (!label.is_empty())
                    .then(|| (label, value.into()))
                    .into_iter()
                    .collect(),
            });
        }
    }
    wanted
}
