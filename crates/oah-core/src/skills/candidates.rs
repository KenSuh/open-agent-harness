mod store;

use crate::design_coverage::{CoverageRecord, discovery_needs, discovery_seed, empty};

pub fn stored_query(state: &Path, id: &str) -> Result<Option<Value>, String> {
    store::Store::new(state)
        .query(id)
        .map_err(|error| error.to_string())
}
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;

use store::{Error, Store, digest};

#[derive(Serialize)]
struct ReviewRow {
    state: &'static str,
    reason: Option<String>,
    review: Value,
    skill: Value,
    design_stage: Value,
    check: Value,
    seed: Value,
    locator: Value,
    commit: Value,
    path: Value,
    license: Value,
    eligibility: Value,
    hosts: Value,
}

#[derive(Serialize)]
struct HitRow {
    state: &'static str,
    reason: Option<&'static str>,
    hit: String,
    skill: String,
    source: String,
    design_stage: &'static str,
    check: &'static str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Row {
    Review(Box<ReviewRow>),
    Hit(HitRow),
}

#[derive(Serialize)]
struct Candidates {
    candidates: Vec<Row>,
}

fn display(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

impl Row {
    fn design_stage_is(&self, stage: &str) -> bool {
        match self {
            Self::Review(row) => row.design_stage == stage,
            Self::Hit(row) => row.design_stage == stage,
        }
    }

    fn write_text(&self, out: &mut String) {
        let (state, reason, target, skill, stage) = match self {
            Self::Review(row) => (
                row.state,
                row.reason.as_deref(),
                row.review.as_str().expect("verified digest"),
                display(&row.skill),
                match &row.design_stage {
                    Value::Null => "-".into(),
                    Value::String(s) if s.is_empty() => "-".into(),
                    value => display(value),
                },
            ),
            Self::Hit(row) => (
                row.state,
                row.reason,
                row.hit.as_str(),
                row.skill.clone(),
                row.design_stage.into(),
            ),
        };
        let state = reason.map_or_else(|| state.to_owned(), |reason| format!("{state}({reason})"));
        writeln!(out, "{state:34} {skill:30} {stage:10} {target}").expect("write to String");
    }
}

type Purpose = (&'static str, &'static str);

pub fn render(
    state: &Path,
    design: Option<&CoverageRecord>,
    stage: Option<&str>,
    json: bool,
) -> Result<String, String> {
    let rows = rows(state, design).map_err(|error| error.to_string())?;
    let candidates = rows
        .into_iter()
        .filter(|row| {
            stage
                .filter(|stage| !stage.is_empty())
                .is_none_or(|stage| row.design_stage_is(stage))
        })
        .collect::<Vec<_>>();
    if json {
        let mut out = serde_json::to_string_pretty(&Candidates { candidates })
            .expect("candidate rows are JSON values");
        out.push('\n');
        return Ok(out);
    }
    let mut out = String::new();
    for row in candidates {
        row.write_text(&mut out);
    }
    Ok(out)
}

fn rows(state: &Path, design: Option<&CoverageRecord>) -> Result<Vec<Row>, Error> {
    let store = Store::new(state);
    let needs: Vec<_> = design.into_iter().flat_map(discovery_needs).collect();
    let mut current_needs = HashMap::new();
    let mut wanted = HashMap::new();
    for need in &needs {
        let purpose = (need.stage, need.check);
        current_needs.insert(
            digest(&json!({
                "version": 1, "design_stage": need.stage, "check": need.check, "tech": need.tech,
            })),
            purpose,
        );
        for query in &need.queries {
            wanted.insert(query.text.as_str(), purpose);
        }
    }
    let mut choices = HashMap::new();
    for (path, record) in store.choices()? {
        if let Some(purpose) = record["need_id"]
            .as_str()
            .and_then(|id| current_needs.get(id))
        {
            let query = record["exact_query"].as_str().ok_or_else(|| {
                Error::invalid(&path, "has invalid content (the choice has no exact query)")
            })?;
            choices.insert(query.to_owned(), *purpose);
        }
    }
    let fallback;
    let view = if let Some(design) = design {
        design
    } else {
        fallback = empty("en").expect("the built-in coverage catalog has English labels");
        &fallback
    };
    let reviews = store.reviews()?;
    let mut reviewed = HashSet::new();
    let mut out = Vec::new();
    for (path, review) in &reviews {
        let candidate = object_field(review, "candidate", path)?;
        let hit = object_field(candidate, "hit", path)?;
        let seed = &candidate["seed"];
        let (mut state, mut reason, design_stage, check) = if let Some(id) =
            candidate["query_id"].as_str().filter(|id| !id.is_empty())
        {
            let query = store.query(id)?.unwrap_or_default();
            reviewed.insert((id, hit["name"].as_str(), hit["source"].as_str()));
            let purpose: Option<&Purpose> = query["query"]
                .as_str()
                .and_then(|text| wanted.get(text).or_else(|| choices.get(text)));
            if let Some((stage, check)) = purpose {
                ("current", None, json!(stage), json!(check))
            } else {
                (
                    "stale",
                    Some("decision-changed".to_owned()),
                    query["purpose"]["design_stage"].clone(),
                    query["purpose"]["check"].clone(),
                )
            }
        } else if let Some((stage, applies)) = seed.as_str().and_then(|id| discovery_seed(view, id))
        {
            if applies {
                ("current", None, json!(stage), Value::Null)
            } else {
                (
                    "stale",
                    Some("decision-changed".into()),
                    json!(stage),
                    Value::Null,
                )
            }
        } else {
            ("current", Some("explicit".into()), Value::Null, Value::Null)
        };
        let license = object_field(review, "license", path)?;
        let source = object_field(review, "source", path)?;
        let frontmatter = object_field(review, "frontmatter", path)?;
        let compatibility = object_field(review, "compatibility", path)?;
        if review["status"] != "reviewed" {
            state = "excluded";
            reason = Some(format!("rejected:{}", display(&review["reason"])));
        } else if license["eligibility"] != "eligible" {
            state = "excluded";
            reason = Some("license".into());
        }
        out.push(Row::Review(Box::new(ReviewRow {
            state,
            reason,
            review: review["id"].clone(),
            skill: frontmatter["name"].clone(),
            design_stage,
            check,
            seed: seed.clone(),
            locator: source["locator"].clone(),
            commit: source["commit"].clone(),
            path: source["path"].clone(),
            license: license["expression"].clone(),
            eligibility: license["eligibility"].clone(),
            hosts: compatibility["hosts"].clone(),
        })));
    }
    for need in needs {
        for text in need.queries {
            let id = digest(
                &json!({"provider": "skills-sh", "query": text, "parser": "skills-sh-search/v1"}),
            );
            let Some(record) = store.query(&id)?.filter(|record| record["outcome"] == "ok") else {
                continue;
            };
            for (number, hit) in record["hits"]
                .as_array()
                .expect("verified hits")
                .iter()
                .enumerate()
            {
                let name = hit["name"].as_str();
                let source = hit["source"].as_str();
                if !reviewed.contains(&(id.as_str(), name, source)) {
                    out.push(Row::Hit(HitRow {
                        state: "unreviewed-hit",
                        reason: None,
                        hit: format!("{id}:{number}"),
                        skill: name.expect("verified hit name").into(),
                        source: source.expect("verified hit source").into(),
                        design_stage: need.stage,
                        check: need.check,
                    }));
                }
            }
        }
    }
    Ok(out)
}

fn object_field<'a>(object: &'a Value, field: &str, path: &Path) -> Result<&'a Value, Error> {
    let value = &object[field];
    if value.is_null()
        || value.is_object()
        || value == false
        || value == ""
        || value.as_f64() == Some(0.0)
        || value.as_array().is_some_and(Vec::is_empty)
    {
        return Ok(value);
    }
    Err(Error::invalid(
        path,
        format!("has invalid content ({field} must be an object)"),
    ))
}
