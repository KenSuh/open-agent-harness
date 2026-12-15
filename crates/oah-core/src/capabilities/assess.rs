use super::select::{
    self, Advice, AdviceRequest, PublicSnapshotField, RELAY_EFFECTS, permits_relay,
};
use super::{CLASSES, Engine, Entry, Inventory, ParentInventory, check_id, digest, qualified};
use crate::lease_document::{LeaseExpiryError, aware_timestamp};
use crate::review::json::{canonical, sha256_hex};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry as Slot};
use std::fmt;

const MAX_ROUNDS: usize = 3;
const RELAY_MAX_BYTES: usize = 65_536;
const DEPENDENCY: &str = "OAH_CAPABILITY_DEPENDENCY_UNSATISFIED";
const UNAVAILABLE: &str = "OAH_CAPABILITY_UNAVAILABLE";
const UNSUPPORTED: &str = "OAH_CAPABILITY_UNSUPPORTED";
const RELAY_REQUIRED: &str = "OAH_CAPABILITY_RELAY_REQUIRED";

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String")]
pub struct CapabilityId(String);

impl TryFrom<String> for CapabilityId {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        check_id(&value)?;
        Ok(Self(value))
    }
}

impl CapabilityId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for CapabilityId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String")]
pub struct Digest(String);

impl TryFrom<String> for Digest {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.strip_prefix("sha256:").is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }) {
            Ok(Self(value))
        } else {
            Err("expected a lowercase sha256 digest")
        }
    }
}

impl Digest {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct CapabilityClass(String);

impl TryFrom<String> for CapabilityClass {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if CLASSES.contains(&value.as_str()) {
            Ok(Self(value))
        } else {
            Err("unknown capability class")
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct TaskIdentity {
    pub intent: IntentIdentity,
    pub lease: LeaseIdentity,
    pub task: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct LeaseIdentity {
    pub generation: Counter,
    pub id: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct IntentIdentity {
    pub digest: Digest,
    pub id: String,
    pub revision: Counter,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DesignIdentity {
    pub design: String,
    pub digest: Digest,
    pub project: String,
    pub revision: u32,
}

/// A lease generation or intent revision carried as exact decimal JSON.
#[derive(Debug, Deserialize, Serialize)]
#[serde(try_from = "Box<RawValue>")]
pub struct Counter(Box<RawValue>);

impl TryFrom<Box<RawValue>> for Counter {
    type Error = &'static str;

    fn try_from(value: Box<RawValue>) -> Result<Self, Self::Error> {
        if value.get() == "-0" {
            return Ok(Self(to_raw_value(&0).expect("zero serializes as JSON")));
        }
        if value.get().len() <= 4300 && value.get().bytes().all(|byte| byte.is_ascii_digit()) {
            Ok(Self(value))
        } else {
            Err("expected a nonnegative integer of at most 4300 digits")
        }
    }
}

impl From<u64> for Counter {
    fn from(value: u64) -> Self {
        Self(to_raw_value(&value).expect("a u64 serializes as JSON"))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Initial,
    Review,
    Correction,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Review => "review",
            Self::Correction => "correction",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Skill,
    Rule,
}

#[derive(Debug, Deserialize)]
pub struct Need {
    pub capability_id: CapabilityId,
    pub required: bool,
    pub origin: Origin,
    pub by: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ClassNeed {
    pub id: Digest,
    pub class: CapabilityClass,
    pub by: Vec<String>,
    pub advice_ref: Option<Digest>,
}

/// The projection of a previously validated relay result that assessment uses.
#[derive(Debug, Deserialize)]
pub struct RelayResult {
    pub id: Digest,
    pub prep_id: Digest,
    pub need_id: Digest,
    pub capability_id: CapabilityId,
    pub entry_digest: Digest,
    pub schema_digest: Digest,
}

pub type DependencyRules = BTreeMap<CapabilityId, Vec<CapabilityId>>;
pub type Advisor<'a> = dyn FnMut(&ClassNeed, &AdviceRequest<'_>) -> Advice + 'a;

pub struct Assessment<'a> {
    pub task: &'a TaskIdentity,
    pub design: Option<&'a DesignIdentity>,
    pub engine: Engine,
    pub stage: Stage,
    pub needs: &'a [Need],
    pub child: &'a Inventory,
    pub parent: Option<&'a ParentInventory>,
    pub results: &'a [RelayResult],
    pub requires: &'a DependencyRules,
    pub now: DateTime<Utc>,
    pub class_needs: &'a [ClassNeed],
    pub class_status: Option<&'a str>,
    pub frozen_prep: Option<&'a Digest>,
}

#[derive(Debug, Serialize)]
pub struct Refusal {
    pub code: &'static str,
    pub reason: &'static str,
    pub message: String,
    pub requests: Vec<Box<RawValue>>,
}

impl Refusal {
    fn new(code: &'static str, reason: &'static str, message: String) -> Self {
        Self {
            code,
            reason,
            message,
            requests: Vec::new(),
        }
    }

    pub fn exit_code(&self) -> u8 {
        if self.code == super::ParentInventoryError::CODE {
            69
        } else {
            1
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)?;
        if !self.reason.is_empty() {
            write!(f, "({})", self.reason)?;
        }
        write!(f, ": {}", self.message)
    }
}

impl std::error::Error for Refusal {}

impl From<LeaseExpiryError> for Refusal {
    fn from(error: LeaseExpiryError) -> Self {
        Self::new(super::ParentInventoryError::CODE, "", error.to_string())
    }
}

struct ExpandedNeed<'a> {
    capability: &'a str,
    required: bool,
    origin: Origin,
    by: Vec<&'a str>,
}

impl ExpandedNeed<'_> {
    fn id(&self) -> String {
        digest(
            json!({"capability_id": self.capability, "required": self.required, "origin": self.origin}),
        )
    }
}

fn dependencies<'a>(
    needs: &'a [Need],
    child: &'a [Entry],
    requires: &'a DependencyRules,
) -> Result<(Vec<ExpandedNeed<'a>>, usize), Refusal> {
    let plugins: BTreeMap<_, _> = child
        .iter()
        .filter_map(|entry| {
            let name = entry.id.strip_prefix("plugin:")?;
            Some((entry.id.as_str(), format!("plugin_{name}_")))
        })
        .collect();
    let mut found: BTreeMap<_, _> = needs
        .iter()
        .map(|need| {
            (
                need.capability_id.as_str(),
                ExpandedNeed {
                    capability: need.capability_id.as_str(),
                    required: need.required,
                    origin: need.origin,
                    by: need.by.iter().map(String::as_str).collect(),
                },
            )
        })
        .collect();
    let mut frontier: Vec<_> = needs
        .iter()
        .map(|need| (vec![need.capability_id.as_str()], need.required))
        .collect();
    let mut rounds = 0;
    // Implicit plugin edges follow the explicit rule list, in stable plugin name order.
    while !frontier.is_empty() {
        let mut following = Vec::new();
        for (chain, required) in frontier {
            let capability = *chain.last().expect("a frontier chain contains its origin");
            let server = server_of(capability).unwrap_or_default();
            let edges = requires
                .get(capability)
                .into_iter()
                .flatten()
                .map(CapabilityId::as_str)
                .chain(
                    plugins
                        .iter()
                        .filter(|(_, prefix)| server.starts_with(prefix.as_str()))
                        .map(|(id, _)| *id),
                );
            for target in edges {
                if chain.contains(&target) {
                    let path = chain
                        .iter()
                        .copied()
                        .chain([target])
                        .collect::<Vec<_>>()
                        .join(" → ");
                    return Err(Refusal::new(
                        DEPENDENCY,
                        "cycle",
                        format!("{path} comes back to itself; nothing was launched"),
                    ));
                }
                match found.entry(target) {
                    Slot::Vacant(slot) => {
                        slot.insert(ExpandedNeed {
                            capability: target,
                            required,
                            origin: Origin::Rule,
                            by: vec![capability],
                        });
                        let mut path = chain.clone();
                        path.push(target);
                        following.push((path, required));
                    }
                    Slot::Occupied(mut slot) => slot.get_mut().required |= required,
                }
            }
        }
        if let Some((first, _)) = following.first() {
            rounds += 1;
            if rounds > MAX_ROUNDS {
                let path = first.join(" → ");
                return Err(Refusal::new(
                    DEPENDENCY,
                    "depth",
                    format!(
                        "{path} needs more than {MAX_ROUNDS} rounds of dependencies; nothing was launched"
                    ),
                ));
            }
        }
        frontier = following;
    }
    Ok((found.into_values().collect(), rounds))
}

fn server_of(capability: &str) -> Option<&str> {
    capability
        .strip_prefix("mcp:")?
        .split_once('/')
        .map(|(server, _)| server)
}

fn child_match<'a>(capability: &str, child: &BTreeMap<&str, &'a Entry>) -> Option<&'a Entry> {
    child.get(capability).copied().or_else(|| {
        let server = server_of(capability)?;
        child.get(format!("mcp:{server}/*").as_str()).copied()
    })
}

fn policy_digest() -> String {
    digest(
        json!({"policy": "oah-capability-plan/v1", "relay_effects": RELAY_EFFECTS, "max_bytes": RELAY_MAX_BYTES}),
    )
}

type Record = BTreeMap<String, Box<RawValue>>;

fn record_digest(record: &Record) -> String {
    let canonical = serde_json::to_string(record).expect("capability records serialize to JSON");
    format!("sha256:{}", sha256_hex(canonical.as_bytes()))
}

fn seal(mut record: Record, id: &str) -> Box<RawValue> {
    record.insert(
        id.into(),
        to_raw_value(&record_digest(&record)).expect("a digest serializes as JSON"),
    );
    to_raw_value(&record).expect("capability records serialize to JSON")
}

impl Assessment<'_> {
    fn target(&self) -> Value {
        json!({"engine": self.engine, "stage": self.stage, "route": "process"})
    }

    /// The pre-result identity is available even when assessment would require a relay.
    pub fn prep_id(&self) -> Result<Digest, Refusal> {
        let (needs, _) = dependencies(self.needs, &self.child.entries, self.requires)?;
        Ok(self.preparation_digest(
            &needs,
            &self.target(),
            &self.child.stable_digest(),
            &policy_digest(),
        ))
    }

    fn preparation_digest(
        &self,
        needs: &[ExpandedNeed<'_>],
        target: &Value,
        child: &str,
        policy: &str,
    ) -> Digest {
        let needs: Vec<_> = needs
            .iter()
            .map(|need| (need.capability, need.required))
            .collect();
        let fields = json!({
            "version": 1, "target": target, "needs": needs,
            "child": child, "parent": self.parent.map(ParentInventory::digest), "policy": policy,
        });
        Digest(record_digest(&self.with_identity(fields)))
    }

    fn with_identity(&self, fields: Value) -> Record {
        let Value::Object(fields) = fields else {
            unreachable!("capability records are JSON objects")
        };
        let mut record: Record = fields
            .into_iter()
            .map(|(key, value)| {
                (
                    key,
                    RawValue::from_string(canonical(&value))
                        .expect("a JSON value has canonical JSON"),
                )
            })
            .collect();
        // The identity structs declare fields in canonical key order and preserve wide counters.
        record.insert(
            "task".into(),
            to_raw_value(self.task).expect("task identity serializes to JSON"),
        );
        record.insert(
            "design".into(),
            to_raw_value(&self.design).expect("design identity serializes to JSON"),
        );
        record
    }
}

fn check_results<'a>(
    results: &'a [RelayResult],
    prep: &Digest,
    stage: Stage,
) -> Result<BTreeMap<&'a str, &'a RelayResult>, Refusal> {
    if stage == Stage::Review && !results.is_empty() {
        return Err(Refusal::new(UNSUPPORTED, "review-isolated",
            "a review stays isolated and never takes relay results; drop --relay-result; nothing was launched".into()));
    }
    let mut ordered: Vec<_> = results.iter().collect();
    ordered.sort_by_key(|result| &result.id);
    for result in &ordered {
        if &result.prep_id != prep {
            let id = result.id.as_str();
            return Err(Refusal::new(
                RELAY_REQUIRED,
                "stale",
                format!(
                    "relay result {id} was made for another preparation (the task, design, needs or inventories changed); plan again and relay again; nothing was launched"
                ),
            ));
        }
    }
    let mut by_need: BTreeMap<_, &RelayResult> = BTreeMap::new();
    for result in ordered {
        let held = by_need.entry(result.need_id.as_str()).or_insert(result);
        if held.id != result.id {
            return Err(Refusal::new(
                RELAY_REQUIRED,
                "conflicting",
                format!(
                    "relay results {} and {} both answer {}; pass only the one to deliver; nothing was launched",
                    held.id.as_str(),
                    result.id.as_str(),
                    result.capability_id.as_str()
                ),
            ));
        }
    }
    Ok(by_need)
}

fn relay_request(
    input: &Assessment<'_>,
    target: &Value,
    prep: &Digest,
    policy: &str,
    need_id: &str,
    entry: &Entry,
    parent: &ParentInventory,
) -> Result<Box<RawValue>, Refusal> {
    let epoch = aware_timestamp("1970-01-01T00:00:00+00:00").expect("valid Unix epoch");
    let mut expires = input.now.timestamp().saturating_add(300);
    for text in [entry.source.expires_at.as_str(), parent.expires_at()] {
        let stamp = aware_timestamp(&super::normalize_z_separator(text))
            .ok_or(LeaseExpiryError::ExpiryTimestamp)?;
        expires = expires.min((stamp - epoch).div_euclid(1_000_000));
    }
    let expires = DateTime::from_timestamp(expires, 0).ok_or(LeaseExpiryError::ExpiryTimestamp)?;
    let fields = json!({
        "version": 1, "prep_id": prep, "run": null,
        "target": target, "need_id": need_id, "capability_id": entry.id,
        "parent_inventory_digest": parent.digest(), "entry_digest": entry.entry_digest,
        "schema_digest": entry.schema.sha256, "permission_digest": digest(&entry.permission),
        "result_kind": "utf8-data", "max_bytes": RELAY_MAX_BYTES, "policy_digest": policy,
        "created_at": input.now.to_rfc3339_opts(SecondsFormat::Secs, false),
        "expires_at": expires.to_rfc3339_opts(SecondsFormat::Secs, false),
    });
    Ok(seal(input.with_identity(fields), "id"))
}

pub fn assess(
    input: &Assessment<'_>,
    mut evidence: impl FnMut(&str) -> Option<PublicSnapshotField>,
    mut advise: Option<&mut Advisor<'_>>,
) -> Result<Box<RawValue>, Refusal> {
    let (expanded, rounds) = dependencies(input.needs, &input.child.entries, input.requires)?;
    let target = input.target();
    let policy = policy_digest();
    let child_digest = input.child.stable_digest();
    let prep = input.preparation_digest(&expanded, &target, &child_digest, &policy);
    let by_need = check_results(
        input.results,
        input.frozen_prep.unwrap_or(&prep),
        input.stage,
    )?;
    let child: BTreeMap<_, _> = input
        .child
        .entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let parent_entries = input.parent.map(ParentInventory::entries);
    let parent: BTreeMap<_, _> = parent_entries
        .unwrap_or_default()
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let review = input.stage == Stage::Review;
    let (mut needs, mut selected, mut requests, mut refusals) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut chosen = BTreeSet::new();
    for need in expanded {
        let id = need.id();
        let capability = need.capability;
        needs.push(json!({"id": id, "class": null, "capability_id": capability, "required": need.required, "origin": need.origin}));
        chosen.insert(capability);
        let own = child_match(capability, &child);
        let lead = parent.get(capability).copied();
        let mut row = json!({
            "id": capability, "need_id": id, "required": need.required, "by": need.by,
            "entry_digest": null, "schema_digest": null, "route": "unsupported",
            "qualification": "unsupported", "enforcement": "recommended", "reason": null,
        });
        if capability.starts_with("plugin:") {
            let installed = own.filter(|entry| entry.installed == "yes");
            if let Some(entry) = installed.filter(|entry| entry.enabled == "yes") {
                direct(&mut row, entry);
            } else {
                let (reason, problem) = if installed.is_some() {
                    ("plugin-disabled", "is not enabled")
                } else {
                    ("plugin-missing", "has no verified installation")
                };
                row["reason"] = json!(reason);
                if need.required {
                    refusals.push((DEPENDENCY, "unsatisfied", format!(
                        "{} needs {capability}, which {problem} for the child; oah never installs or enables it", need.by.join(" / ")
                    )));
                }
            }
        } else if let Some(result) = by_need.get(id.as_str()) {
            relay(
                &mut row,
                json!(result.entry_digest),
                json!(result.schema_digest),
            );
            row["relay"] = json!(result.id);
        } else if let Some((entry, inventory)) = lead.zip(input.parent)
            && !review
            && qualified(entry, input.now)?
            && permits_relay(entry)
        {
            relay(
                &mut row,
                json!(entry.entry_digest),
                json!(entry.schema.sha256),
            );
            if need.required {
                requests.push(relay_request(
                    input, &target, &prep, &policy, &id, entry, inventory,
                )?);
            }
        } else if let Some(entry) =
            own.filter(|entry| entry.enabled == "yes" && entry.approval != "denied")
        {
            let reason = if entry.approval == "pending" {
                "pending-approval"
            } else {
                "unknown-schema"
            };
            direct(&mut row, entry);
            row["reason"] = json!(reason);
            if need.required {
                let relay_hint = if review {
                    ""
                } else {
                    "; give the lead's inventory (--parent-inventory) to relay"
                };
                refusals.push((UNSUPPORTED, reason, format!(
                    "{capability} is only named in the child's configuration; its schema, connection and approval are unknown, so a required need cannot rest on it{relay_hint}"
                )));
            }
        } else {
            let (code, reason, hint) = if review && lead.is_some() {
                (
                    UNSUPPORTED,
                    "review-isolated",
                    " (a review stays isolated and never takes relays)",
                )
            } else if own.is_some() {
                (UNAVAILABLE, "disabled", "")
            } else {
                (UNAVAILABLE, "not-configured", "")
            };
            row["reason"] = json!(reason);
            if need.required {
                refusals.push((
                    code,
                    reason,
                    format!(
                        "{capability} is not available to this {} run{hint}",
                        input.stage.as_str()
                    ),
                ));
            }
        }
        selected.push(row);
    }

    let (mut advice, mut class_refs) = (Vec::new(), BTreeSet::new());
    for need in input.class_needs {
        let class = need.class.0.as_str();
        needs.push(json!({"id": need.id, "class": class, "capability_id": null, "required": false, "origin": "jev"}));
        class_refs.extend(need.advice_ref.as_ref().map(Digest::as_str));
        let found = select::candidates(class, &input.child.entries, parent_entries, input.now)?;
        let mut ask = advise
            .as_deref_mut()
            .map(|callback| move |request: &AdviceRequest<'_>| callback(need, request));
        let selection = select::select(
            select::ClassNeed {
                id: need.id.as_str(),
                class,
            },
            &found,
            prep.as_str(),
            &child_digest,
            &mut evidence,
            ask.as_mut()
                .map(|callback| callback as &mut select::Advisor<'_>),
        );
        if let Some((entry, route)) = selection.choice
            && chosen.insert(&entry.id)
        {
            let reason = if selection.record.applied {
                "chosen by Jev"
            } else {
                "first in configuration order"
            };
            selected.push(json!({
                "id": entry.id, "need_id": need.id, "required": false, "by": need.by,
                "entry_digest": entry.entry_digest, "schema_digest": entry.schema.sha256, "route": route,
                "qualification": "qualified", "enforcement": "recommended", "reason": format!("{class}, {reason}"),
                "class": class, "advice": selection.record.id, "deferred": selection.deferred,
            }));
        }
        advice.push(selection.record);
    }
    let used = advice
        .iter()
        .any(|item| matches!(item.outcome, "selected" | "no-match" | "uncertain"));
    let status = if used {
        "used".into()
    } else if let Some(status) = input.class_status.filter(|status| !status.is_empty()) {
        status.into()
    } else if let Some(first) = advice.first() {
        let word = if matches!(first.outcome, "off" | "error" | "stale") {
            first.reason.as_deref().unwrap_or("None")
        } else {
            first.outcome
        };
        format!("unused({word})")
    } else {
        "unused(no-class-need)".into()
    };
    let changed: BTreeSet<_> = class_refs
        .iter()
        .copied()
        .chain(advice.iter().filter_map(|item| {
            item.judgement_ref
                .as_deref()
                .filter(|reference| item.applied && !reference.is_empty())
        }))
        .collect();
    let judgement = changed.first().copied().filter(|_| changed.len() == 1);
    let mut relay_refs: Vec<_> = by_need.values().map(|result| &result.id).collect();
    relay_refs.sort();
    let plan = json!({
        "version": 1, "prep_id": prep, "target": target,
        "inventory": {"child": child_digest, "parent": input.parent.map(ParentInventory::digest), "effective": null},
        "needs": needs, "selected": selected, "dependencies": {"rounds": rounds},
        "jev": {"status": status, "applied": !class_refs.is_empty() || advice.iter().any(|item| item.applied), "judgement_ref": judgement},
        "class_advice_refs": class_refs, "entry_advice": advice, "relay_refs": relay_refs, "policy_digest": policy,
    });

    if let Some((code, reason, detail)) = refusals.into_iter().min_by_key(|(code, _, _)| {
        [DEPENDENCY, UNAVAILABLE, UNSUPPORTED]
            .iter()
            .position(|item| item == code)
    }) {
        return Err(Refusal::new(
            code,
            reason,
            format!("{detail}; nothing was launched"),
        ));
    }
    if !requests.is_empty() {
        let message = format!(
            "{} required capability need(s) can only be met by the lead: run each tool yourself, then store its result with oah capabilities relay --request FILE --capability ID --result-file FILE --invocation FILE, and call again with --relay-result HASH; nothing was launched",
            requests.len()
        );
        return Err(Refusal {
            code: RELAY_REQUIRED,
            reason: "",
            message,
            requests,
        });
    }
    Ok(seal(input.with_identity(plan), "plan_id"))
}

fn direct(row: &mut Value, entry: &Entry) {
    row["route"] = json!("direct-unverified");
    row["qualification"] = json!("provisional");
    row["entry_digest"] = json!(entry.entry_digest);
}

fn relay(row: &mut Value, entry_digest: Value, schema_digest: Value) {
    row["route"] = json!("parent-relay");
    row["qualification"] = json!("qualified");
    row["entry_digest"] = entry_digest;
    row["schema_digest"] = schema_digest;
}
