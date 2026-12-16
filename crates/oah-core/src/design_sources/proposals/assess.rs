use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};

use crate::design_coverage::scan_judgement_payload;
use crate::paths::Env;
use crate::review::json::{pretty_bytes, record_bytes};

use super::recorded::{
    ASSESSMENT_LIMIT, Fields, INDEX, INDEX_ENTRIES, INDEX_LIMIT, PURPOSE, URGENCY,
    assessment_enabled, assessment_identity, assessment_settings, assessment_view, digest,
    provider_model, questions, rubric, thresholds, unassessed,
};
use super::{Proposal, ProposalReport, ReadError, SourceReader, StateError};

const MAX_ASSESSMENTS: usize = 64;
const MAX_REQUESTS: usize = 8;

/// The closed source-change request supplied to an already admitted provider.
pub struct AssessmentRequest<'a> {
    fields: &'a [(Value, String)],
    pub provider: &'a str,
    pub requested_model: Option<&'a str>,
}

impl AssessmentRequest<'_> {
    pub fn purpose(&self) -> &'static str {
        PURPOSE
    }

    /// Verified public excerpts and fixed labels, in wire order.
    pub fn fields(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fields.iter().map(|(field, text)| {
            (
                field["role"].as_str().expect("field has a role"),
                text.as_str(),
            )
        })
    }

    /// Fixed question IDs, types, instructions and criteria.
    pub fn questions(&self) -> &'static Value {
        questions()
    }
}

/// Numeric answers to the fixed three Noul questions and one urgency Score.
pub struct AssessmentJudgement {
    pub may_break_users: f64,
    pub security_fix: f64,
    pub drops_platform: f64,
    pub urgency_score: f64,
    pub urgency_confidence: f64,
    /// Probabilities of the three urgency levels, ordered by level (0, 1, 2).
    pub urgency_probabilities: [f64; 3],
    pub answered_model: Option<String>,
}

pub enum AssessmentProviderError {
    Denied,
    Unavailable,
}

pub trait AssessmentProvider {
    fn judge(
        &mut self,
        request: AssessmentRequest<'_>,
    ) -> Result<AssessmentJudgement, AssessmentProviderError>;
}

impl SourceReader {
    /// Explicitly assess a report from `proposals` and save advisory evidence per eligible row.
    ///
    /// Pass the same environment used to open the reader and a UTC clock (normally `Utc::now`).
    /// The caller supplies any admitted adapter for the configured provider. Passing `None` records
    /// the applicable disabled or unavailable reason. A list operation uses `recorded_assessments`
    /// instead. Both return the same report format. Storage errors stop the batch, retaining earlier
    /// committed rows. The adapter runs outside the sources lock and receives only public fields.
    pub fn assess_proposals(
        &self,
        env: &Env,
        mut report: ProposalReport,
        mut provider: Option<&mut dyn AssessmentProvider>,
        now: impl Fn() -> DateTime<Utc>,
    ) -> Result<ProposalReport, ReadError> {
        let policy = self.assessment_policy();
        let mut remaining = MAX_REQUESTS;
        for (index, proposal) in report.proposals.iter_mut().enumerate() {
            proposal.assessment = if index >= MAX_ASSESSMENTS {
                unassessed("budget")
            } else if proposal.status != "open" {
                unassessed("dismissed")
            } else {
                self.assess_one(env, proposal, &policy, &mut provider, &mut remaining, &now)?
                    .unwrap_or_else(|| unassessed("stale-or-unknown"))
            };
        }
        Ok(report)
    }

    fn assess_one(
        &self,
        env: &Env,
        proposal: &Proposal,
        policy: &str,
        provider: &mut Option<&mut dyn AssessmentProvider>,
        remaining: &mut usize,
        now: &impl Fn() -> DateTime<Utc>,
    ) -> Result<Option<Value>, ReadError> {
        let prepare = || {
            self.with_assessment_basis(env, proposal, policy, |basis, view, row, spec| {
                Ok((basis, self.assessment_request(&row, view, &spec)?))
            })
        };
        let Some((basis, fields)) = prepare()? else {
            return Ok(None);
        };
        let input_ref = digest(&basis);
        let judgement =
            self.judge_assessment(&fields, &input_ref, policy, provider, remaining, now)?;
        let Some((latest, fields)) = prepare()? else {
            return Ok(None);
        };
        let applied = self.apply_assessment(&judgement, &latest, &fields, policy, None)?;
        let saved_application = match &applied {
            Ok(advice) => json!({
                "applied": true, "reason": "current", "policy_digest": digest(&judgement["identity"]),
                "outcomes": {"outcome": advice.outcome(), "choice": null, "labels": advice.labels, "urgency": advice.urgency},
            }),
            Err(reason) => {
                json!({"applied": false, "reason": reason, "outcomes": {}, "policy_digest": null})
            }
        };
        let record = json!({
            "version": 1, "kind": "oah-proposal-assessment", "proposal": proposal.key,
            "input_ref": input_ref, "basis": basis, "judgement": judgement,
            "applied": saved_application, "at": isoformat(now()),
        });

        let lock = self.state.lock()?;
        let current =
            self.with_assessment_basis(env, proposal, policy, |basis, _, _, _| Ok(basis))?;
        if current.as_ref() != Some(&latest) {
            return Ok(None);
        }
        let mut pointers = self.assessment_index()?;
        if pointers.len() >= INDEX_ENTRIES && !pointers.contains_key(&proposal.key) {
            return Err(
                StateError::bad(INDEX, "assessment index is full; evidence is retained").into(),
            );
        }
        let bytes = record_bytes(&record);
        if bytes.len() > ASSESSMENT_LIMIT {
            return Err(StateError::bad(
                "assessments",
                "assessment evidence exceeds its byte limit",
            )
            .into());
        }
        let address = self.state.put_record("assessments", &bytes)?;
        pointers.insert(proposal.key.clone(), json!(address));
        let index = pretty_bytes(&json!({"version": 1, "assessments": pointers}), 2);
        debug_assert!(index.len() <= INDEX_LIMIT, "bounded pointers fit the index");
        self.state.write(&lock, INDEX, index.as_bytes())?;
        Ok(Some(assessment_view(&judgement, &applied, &address)))
    }

    fn judge_assessment(
        &self,
        fields: &Fields,
        input_ref: &str,
        policy: &str,
        provider: &mut Option<&mut dyn AssessmentProvider>,
        remaining: &mut usize,
        now: &impl Fn() -> DateTime<Utc>,
    ) -> Result<Value, ReadError> {
        let mut record = json!({
            "version": 1, "kind": "oah-judgement", "purpose": PURPOSE, "identity": null,
            "outcome": null, "choice": null, "labels": null, "answers": null, "provider": null,
            "applied": "not-applied", "answered_model": null, "assessed_at": null, "score_level": null,
        });
        let reason =
            self.assessment_response(fields, input_ref, policy, provider, remaining, &mut record)?;
        record["status"] = match reason {
            Some(reason) => json!(format!("unused({reason})")),
            None => {
                record["assessed_at"] = json!(isoformat(now()));
                json!("used")
            }
        };
        Ok(record)
    }

    fn assessment_response(
        &self,
        fields: &[(Value, String)],
        input_ref: &str,
        policy: &str,
        adapter: &mut Option<&mut dyn AssessmentProvider>,
        remaining: &mut usize,
        record: &mut Value,
    ) -> Result<Option<&'static str>, ReadError> {
        let unused = |reason| Ok(Some(reason));
        if !fields.iter().any(|(field, _)| {
            field["tag"] == "public-snapshot"
                && field["role"]
                    .as_str()
                    .is_some_and(|role| role.ends_with("excerpt"))
        }) {
            return unused("insufficient-input");
        }
        if fields
            .iter()
            .any(|(field, _)| self.field_change(field).is_some())
        {
            return unused("scope");
        }
        let config = self.assessment_config()?;
        let settings = assessment_settings(&config)?;
        if settings["enabled"] != true {
            return unused("judgement-off");
        }
        let (provider, model) = provider_model(&config);
        let payload = json!({
            "model": model,
            "state": {"purpose": PURPOSE, "fields": fields.iter()
                .map(|(field, text)| (field["role"].as_str().expect("field has a role").into(), json!(text)))
                .collect::<serde_json::Map<_, _>>()},
            "questions": questions(),
        });
        let (mut chars, mut flagged) = (0, false);
        scan_judgement_payload(&payload, &mut chars, &mut flagged);
        if 4 > settings["max_questions"].as_u64().unwrap_or_default()
            || chars as u64 > settings["max_state_chars"].as_u64().unwrap_or_default()
        {
            return unused("too-large");
        }
        if flagged {
            return unused("secret");
        }
        if !assessment_enabled(&config) {
            return unused("not-enabled");
        }
        let Some(provider) = provider.filter(|name| !name.trim().is_empty()) else {
            return unused("not-configured");
        };
        let Some(adapter) = adapter.as_deref_mut() else {
            return unused(if provider.trim() == "typesafe" {
                "no key"
            } else {
                "unknown-provider"
            });
        };

        record["identity"] = assessment_identity(
            fields,
            input_ref,
            policy,
            (Some(provider), model),
            &settings,
        );
        if *remaining == 0 {
            return unused("budget");
        }
        *remaining -= 1;
        record["provider"] = json!(provider);
        let response = match adapter.judge(AssessmentRequest {
            fields,
            provider,
            requested_model: model,
        }) {
            Ok(response) => response,
            Err(AssessmentProviderError::Denied) => return unused("error:unauthorized"),
            Err(AssessmentProviderError::Unavailable) => return unused("error:network"),
        };
        let [p0, p1, p2] = response.urgency_probabilities;
        let answers = json!({
            "may_break_users": {"type": "noul", "noul": response.may_break_users},
            "security_fix": {"type": "noul", "noul": response.security_fix},
            "drops_platform": {"type": "noul", "noul": response.drops_platform},
            "urgency": {"type": "score", "score": response.urgency_score,
                        "confidence": response.urgency_confidence,
                        "legend": {"0": URGENCY[0], "1": URGENCY[1], "2": URGENCY[2]},
                        "probabilities": {"0": p0, "1": p1, "2": p2}},
        });
        let Some(advice) = rubric(&answers, &thresholds(&settings)) else {
            return unused("error:bad-response");
        };
        if response.answered_model.as_deref().is_some_and(|model| {
            !(1..=64).contains(&model.len())
                || !model
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        }) {
            return unused("error:bad-response");
        }
        record["answers"] = answers;
        record["outcome"] = json!(advice.outcome());
        record["labels"] = json!(advice.labels);
        record["score_level"] = json!(advice.urgency);
        record["answered_model"] = json!(response.answered_model);
        Ok(None)
    }
}

fn isoformat(time: DateTime<Utc>) -> String {
    let format = if time.timestamp_subsec_micros() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    time.to_rfc3339_opts(format, false)
}
