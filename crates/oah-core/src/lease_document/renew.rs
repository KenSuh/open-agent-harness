pub(super) mod paths;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use num_bigint::BigUint;
use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};

use crate::fsx::LockOptions;
use crate::paths::Env;
use crate::scope;

use super::{
    DesignField, LeaseDocumentV1, LeaseRecordV1, json, lease_expired, mutation, transaction,
};
use mutation::{LeaseWriteError, timestamp};

#[derive(Debug)]
pub struct LeaseRenewal<'a> {
    pub task: &'a str,
    pub agent: &'a str,
    pub ttl_hours: f64,
    pub scope: &'a [String],
    pub gates: &'a [String],
}

#[derive(Debug)]
pub struct RenewedLease {
    pub root: PathBuf,
    pub scope: Vec<String>,
    pub expires_at: String,
}

pub fn renew_lease(env: &Env, request: LeaseRenewal<'_>) -> Result<RenewedLease, LeaseWriteError> {
    let project = mutation::locate_writer_project(env)?;
    let scopes = paths::scope(&project.root, request.scope)?;
    let gates = paths::gates(&project.root, env.cwd(), request.gates)?;
    mutation::validate_names(request.task, request.agent)?;
    let ttl = renewal_duration(request.ttl_hours)?;
    let mut renewed = None;
    transaction::transact_with(
        &project,
        env,
        LockOptions::default(),
        true,
        None,
        |document| {
            let (publication, result) = prepare(
                &document,
                &request,
                scopes,
                gates,
                ttl,
                project.root.clone(),
            )?;
            renewed = Some(result);
            Ok::<_, LeaseWriteError>(Some(publication))
        },
        |_| Ok(()),
    )?;
    Ok(renewed.expect("renewal prepared under the lock"))
}

pub(super) fn renewal_duration(hours: f64) -> Result<Duration, LeaseWriteError> {
    if !(hours > 0.0 && hours <= 168.0) {
        let text = format!("{hours:?}");
        let shown = match text.split_once('e') {
            Some((mantissa, exponent)) => {
                let exponent: i32 = exponent.parse().expect("float exponent");
                format!("{mantissa}e{exponent:+03}")
            }
            None if hours.is_nan() => "nan".into(),
            None => text,
        };
        return Err(LeaseWriteError::new(
            "OAH_TTL_INVALID",
            format!("{shown}: the TTL must be above 0 and at most 168 hours"),
        ));
    }
    const MICROS_PER_HOUR: u64 = 3_600_000_000;
    let whole = hours.trunc() as u64 * MICROS_PER_HOUR;
    let fractional = (hours.fract() * MICROS_PER_HOUR as f64).round_ties_even() as u64;
    Ok(Duration::from_micros((whole + fractional).max(1)))
}

pub(super) type Event = BTreeMap<&'static str, Box<RawValue>>;

fn prepare(
    document: &LeaseDocumentV1<'_>,
    request: &LeaseRenewal<'_>,
    scopes: Vec<String>,
    gates: Vec<String>,
    ttl: Duration,
    root: PathBuf,
) -> Result<(transaction::Publication<Event>, RenewedLease), LeaseWriteError> {
    let record = document
        .records
        .iter()
        .find(|record| record.task == request.task.as_bytes())
        .ok_or_else(|| {
            LeaseWriteError::new(
                "OAH_LEASE_NOT_FOUND",
                format!("no lease for task {}", request.task),
            )
        })?;
    let raw = std::str::from_utf8(document.raw.expect("a stored lease has document bytes"))
        .expect("validated lease document");
    let lease = StoredLease { record, raw };
    if lease.text("agent") != request.agent.as_bytes() {
        return Err(LeaseWriteError::new(
            "OAH_LEASE_NOT_YOURS",
            lease.describe()?,
        ));
    }
    if lease.expired()? {
        return Err(LeaseWriteError::new(
            "OAH_LEASE_EXPIRED",
            format!(
                "the lease for {} expired at {}; start a new one",
                request.task,
                utf8(&lease.text("expires_at"))?,
            ),
        ));
    }
    let old_scope = lease.strings("scope")?;
    let scope = if scopes.is_empty() {
        old_scope.clone()
    } else {
        check_conflicts(document, &lease, &scopes)?;
        scopes
    };
    let gates_changed = !gates.is_empty() && !lease.strings("gates").is_ok_and(|old| old == gates);
    let gates = if gates.is_empty() {
        lease.strings("gates")?
    } else {
        gates
    };
    mutation::check_design_preservation(document)?;
    let expires_at = timestamp(SystemTime::now() + ttl)?;
    let generation = next_generation(lease.value("generation").unwrap_or("0"));
    let state = lease.update(
        &expires_at,
        &generation,
        (old_scope != scope).then_some(&scope),
        gates_changed.then_some(&gates),
    )?;
    let event = lease.event(request, &expires_at, generation, &old_scope, &scope, &gates)?;
    Ok((
        transaction::Publication { state, event },
        RenewedLease {
            root,
            scope,
            expires_at,
        },
    ))
}

pub(super) fn check_conflicts(
    document: &LeaseDocumentV1<'_>,
    lease: &StoredLease<'_, '_>,
    scope: &[String],
) -> Result<(), LeaseWriteError> {
    let scope_entries: Vec<_> = scope.iter().map(String::as_str).collect();
    for record in &document.records {
        let other = StoredLease {
            record,
            raw: lease.raw,
        };
        if record.task == lease.record.task || other.expired()? {
            continue;
        }
        let other_scope = other.strings("scope")?;
        let other_entries: Vec<_> = other_scope.iter().map(String::as_str).collect();
        if scope::overlaps(&scope_entries, &other_entries) {
            return Err(LeaseWriteError::new(
                "OAH_LEASE_CONFLICT",
                format!("scope {} overlaps {}", scope.join(", "), other.describe()?),
            ));
        }
    }
    Ok(())
}

pub(super) struct StoredLease<'a, 'raw> {
    pub(super) record: &'a LeaseRecordV1<'raw>,
    pub(super) raw: &'raw str,
}

impl<'raw> StoredLease<'_, 'raw> {
    fn range(&self, key: &str) -> Option<Range<usize>> {
        if key == "design"
            && let DesignField::Valid { span } = &self.record.design
        {
            return Some(span.clone());
        }
        self.record
            .core
            .iter()
            .find(|member| member.name == key.as_bytes())
            .map(|member| member.value_span.clone())
    }

    pub(super) fn value(&self, key: &str) -> Option<&'raw str> {
        Some(&self.raw[self.range(key)?])
    }

    pub(super) fn text(&self, key: &str) -> Cow<'raw, [u8]> {
        self.value(key)
            .and_then(json::string)
            .expect("validated lease string")
    }

    pub(super) fn strings(&self, key: &str) -> Result<Vec<String>, LeaseWriteError> {
        let value = self
            .value(key)
            .filter(|value| *value != "null")
            .unwrap_or("[]");
        json::array(value)
            .expect("validated lease array")
            .map(|span| {
                let text = json::string(&value[span.expect("validated array entry")])
                    .expect("validated string entry");
                utf8(&text).map(str::to_owned)
            })
            .collect()
    }

    pub(super) fn describe(&self) -> Result<String, LeaseWriteError> {
        Ok(format!(
            "task {} held by {} (scope {}; expires {}; worktree {})",
            utf8(&self.record.task)?,
            utf8(&self.text("agent"))?,
            self.strings("scope")?.join(", "),
            utf8(&self.text("expires_at"))?,
            utf8(&self.text("worktree"))?,
        ))
    }

    fn expired(&self) -> Result<bool, LeaseWriteError> {
        let now = timestamp(SystemTime::now())?;
        self.expired_at(&now)
    }

    pub(super) fn expired_at(&self, now: &str) -> Result<bool, LeaseWriteError> {
        lease_expired(&self.text("expires_at"), now.as_bytes())
            .map_err(|error| LeaseWriteError::new("OAH_STATE_CORRUPT", error.to_string()))
    }

    fn update(
        &self,
        expires_at: &str,
        generation: &RawValue,
        scope: Option<&[String]>,
        gates: Option<&[String]>,
    ) -> Result<Vec<u8>, LeaseWriteError> {
        let mut fields = vec![
            ("expires_at", raw_value(&expires_at)),
            ("generation", generation.to_owned()),
        ];
        for (key, replacement) in [("scope", scope), ("gates", gates)] {
            if let Some(paths) = replacement {
                fields.push((key, raw_value(paths)));
            }
        }
        self.update_fields(fields)
    }

    pub(super) fn update_fields(
        &self,
        fields: impl IntoIterator<Item = (&'static str, Box<RawValue>)>,
    ) -> Result<Vec<u8>, LeaseWriteError> {
        let mut edits = Vec::new();
        let mut added = String::new();
        for (key, value) in fields {
            if let Some(span) = self.range(key) {
                edits.push((span, value.get().to_owned()));
            } else {
                added.push_str(&format!(", \"{key}\": {}", value.get()));
            }
        }
        if !added.is_empty() {
            let end = self.record.span.end - 1;
            edits.push((end..end, added));
        }
        edits.sort_unstable_by_key(|(span, _)| span.start);
        let mut state = self.raw.to_owned();
        for (span, value) in edits.into_iter().rev() {
            state.replace_range(span, &value);
        }
        let mut state = state.trim_ascii().as_bytes().to_vec();
        state.push(b'\n');
        mutation::check_state_size(state.len())?;
        Ok(state)
    }

    fn event(
        &self,
        request: &LeaseRenewal<'_>,
        expiry: &str,
        generation: Box<RawValue>,
        old_scope: &[String],
        scope: &[String],
        gates: &[String],
    ) -> Result<Event, LeaseWriteError> {
        let mut event = BTreeMap::from([
            ("ts", raw_value(&timestamp(SystemTime::now())?)),
            ("event", raw_value("lease_renewed")),
            ("task", raw_value(request.task)),
            ("agent", raw_value(request.agent)),
            ("lease_id", raw_value(utf8(&self.text("id"))?)),
            ("scope", raw_value(scope)),
            ("old_scope", raw_value(old_scope)),
            ("expires_at", raw_value(expiry)),
            ("gates", raw_value(gates)),
            ("generation", generation),
            ("transaction_id", raw_value(&mutation::transaction_id()?)),
        ]);
        self.record_design(&mut event)?;
        Ok(event)
    }

    pub(super) fn record_design(&self, event: &mut Event) -> Result<(), LeaseWriteError> {
        match &self.record.design {
            DesignField::Absent => {}
            DesignField::Valid { span } => {
                event.insert("design_schema", raw_value(&2));
                event.insert(
                    "design",
                    serde_json::from_str(&self.raw[span.clone()]).expect("validated Design JSON"),
                );
            }
            DesignField::Invalid(field) => {
                let digest = field
                    .preserved_document_sha256
                    .as_ref()
                    .expect("checked Design preservation");
                event.insert("design_schema", raw_value(&2));
                event.insert("design_problem", raw_value(utf8(&field.code)?));
                event.insert("design_problem_document", raw_value(utf8(digest)?));
            }
        }
        Ok(())
    }
}

pub(super) fn next_generation(previous: &str) -> Box<RawValue> {
    let previous: BigUint = previous
        .trim_start_matches('-')
        .parse()
        .expect("validated generation");
    RawValue::from_string((previous + 1_u32).to_string()).expect("JSON integer")
}

pub(super) fn raw_value(value: &(impl Serialize + ?Sized)) -> Box<RawValue> {
    to_raw_value(value).expect("JSON-serializable lease data")
}

pub(super) fn utf8(bytes: &[u8]) -> Result<&str, LeaseWriteError> {
    std::str::from_utf8(bytes).map_err(|_| {
        LeaseWriteError::new(
            "OAH_STATE_UNSUPPORTED",
            "renewal requires a stored lease value that is not Unicode text",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::renewal_duration;

    #[test]
    fn lease_duration_matches_python_rounding() {
        for (hours, expected_micros) in [
            (1e-50, 1),
            (2.5 / 3_600_000_000.0, 2),
            (3.5 / 3_600_000_000.0, 4),
            (115.29313580486111, 415_055_288_897),
            (130.8282524001389, 470_981_708_641),
            (168.0, 604_800_000_000),
        ] {
            assert_eq!(
                renewal_duration(hours).unwrap().as_micros(),
                expected_micros,
                "{hours}"
            );
        }
    }
}
