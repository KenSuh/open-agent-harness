mod public;
mod queue;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::Serialize;
use serde_json::{Value, json};

use crate::intent::python_repr;
use crate::lease_document::StateLock;
use crate::review::json::pretty_bytes;

use self::queue::{Queue, RUN_BUDGET};
use super::model::{FAILURES, POLICY, PROBLEMS, validate_head};
use super::{ReadError, Registry, SourceReader, SourceSpec, StateError, freshness, timestamp};
pub use public::{NativeCheck, NativeCheckReport};

const SOURCE_DEADLINE: Duration = Duration::from_secs(600);
const SCHEDULE: &str = "schedule.json";
const SCHEDULE_LIMIT: usize = 1 << 20;

/// Wall time for persisted timestamps and monotonic time for budgets.
pub trait CheckClock {
    fn now(&self) -> DateTime<Utc>;
    fn monotonic(&self) -> Instant;
}

pub struct SystemCheckClock;

impl CheckClock for SystemCheckClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn monotonic(&self) -> Instant {
        Instant::now()
    }
}

#[derive(Default)]
pub struct CheckOptions {
    /// Time available for the whole batch, including fair preparation.
    pub deadline: Option<Duration>,
    /// Number of prepared turns to finish, including fresh and rate-limited skips.
    pub max_sources: Option<usize>,
    pub skip_fresh: bool,
}

#[derive(Default)]
pub struct CheckOneOptions {
    /// Absolute deadline in the same monotonic clock as the observer.
    pub deadline: Option<Instant>,
    pub skip_fresh: bool,
}

pub struct ScheduledCheckOptions {
    /// Monotonic time available for one pass. Its reservation expires after this budget plus two minutes.
    pub budget: Duration,
    /// Record that the caller requested scheduled mode, which is also available to manual callers.
    pub scheduled: bool,
}

impl Default for ScheduledCheckOptions {
    fn default() -> Self {
        Self {
            budget: RUN_BUDGET,
            scheduled: true,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ScanReport {
    pub outcome: &'static str,
    pub results: Vec<CheckResult>,
    pub outstanding: Vec<String>,
    pub retry_after: Option<String>,
}

impl ScanReport {
    fn idle(outcome: &'static str) -> Self {
        Self {
            outcome,
            results: Vec::new(),
            outstanding: Vec::new(),
            retry_after: None,
        }
    }
}

pub enum ObservationKind {
    Unchanged,
    Snapshot {
        digest: String,
        verified: bool,
        problems: Vec<String>,
    },
    Blocked {
        problems: Vec<String>,
    },
    Failed {
        code: String,
        retry_after: Option<DateTime<Utc>>,
    },
}

pub struct Observation {
    pub kind: ObservationKind,
    pub http: Option<i64>,
    pub seen: Option<String>,
    pub selection: Option<String>,
}

pub enum ObservationError {
    /// Unexpected source-local failure. The check records only the stable failure code.
    AttemptFailed,
    /// Transport policy refused the operation. Carries a caller-safe diagnostic and stops the batch.
    Refused(String),
}

/// Runs outside the sources lock. The head is a read-only v1 state document and may be absent.
/// The adapter observes up to the monotonic deadline and stores any referenced snapshot, blob or
/// selection create-only before returning. The core owns the registry, heads and confirmation
/// records. Use a failed observation for ordinary upstream errors and a refusal for policy errors.
/// Snapshot and selection addresses use lowercase `sha256:<hex>`. The optional `seen` value is
/// bare lowercase 40- or 64-digit hex. An unchanged observation requires a verified head pointer.
pub trait SourceObserver {
    fn observe(
        &mut self,
        source: &SourceSpec,
        head: Option<&Value>,
        deadline: Instant,
    ) -> Result<Observation, ObservationError>;
}

impl<F> SourceObserver for F
where
    F: FnMut(&SourceSpec, Option<&Value>, Instant) -> Result<Observation, ObservationError>,
{
    fn observe(
        &mut self,
        source: &SourceSpec,
        head: Option<&Value>,
        deadline: Instant,
    ) -> Result<Observation, ObservationError> {
        self(source, head, deadline)
    }
}

#[derive(Debug, Serialize)]
pub struct CheckResult {
    pub source: String,
    pub result: &'static str,
    pub snapshot: Option<String>,
    pub previous: Option<String>,
    pub problems: Vec<String>,
    pub http: Option<i64>,
    pub notable: bool,
    pub freshness: &'static str,
    pub retry_after: Option<String>,
    pub observation: Option<String>,
    pub selection: Option<String>,
}

impl CheckResult {
    fn new(spec: &str, result: &'static str, notable: bool) -> Self {
        Self {
            source: spec.into(),
            result,
            snapshot: None,
            previous: None,
            problems: Vec::new(),
            http: None,
            notable,
            freshness: "unknown",
            retry_after: None,
            observation: None,
            selection: None,
        }
    }
}

impl SourceReader {
    /// Read the persisted v1 queue, or its initial state if there is no schedule file.
    pub fn schedule_state(&self) -> Result<Value, ReadError> {
        Ok(self.read_schedule()?.0)
    }

    /// Run one cooperative pass using the caller's clock and observer. A fatal check error
    /// leaves the reservation in place so the next owner can recover the in-flight turn.
    pub fn scheduled(
        &self,
        options: ScheduledCheckOptions,
        observer: &mut dyn SourceObserver,
        clock: &dyn CheckClock,
    ) -> Result<ScanReport, ReadError> {
        self.scheduled_pass(options, observer, clock, None)?
            .ok_or_else(|| ReadError::refuse("OAH_SOURCES_USAGE: unsupported source transport"))
    }

    fn scheduled_pass(
        &self,
        options: ScheduledCheckOptions,
        observer: &mut dyn SourceObserver,
        clock: &dyn CheckClock,
        admits: Option<fn(&Registry) -> bool>,
    ) -> Result<Option<ScanReport>, ReadError> {
        let started = clock.now();
        if !self.schedule.enabled {
            self.record_command(
                "disabled",
                started,
                &BTreeMap::new(),
                options.scheduled,
                clock,
            )?;
            return Ok(Some(ScanReport::idle("disabled")));
        }
        let deadline = clock
            .monotonic()
            .checked_add(options.budget)
            .ok_or_else(|| {
                ReadError::refuse("OAH_SOURCES_USAGE: source check deadline is out of range")
            })?;
        if let Some(admits) = admits {
            self.read_schedule()?;
            if !admits(&self.registry()?) {
                return Ok(None);
            }
        }
        let run = {
            let lock = self.state.lock()?;
            let mut queue = self.read_schedule()?;
            let registry = self.registry()?;
            if admits.is_some_and(|admits| !admits(&registry)) {
                return Ok(None);
            }
            let Some(run) = queue.reserve(started, options.budget)? else {
                return Ok(Some(ScanReport::idle("busy")));
            };
            if queue.outstanding().is_empty() {
                if !queue.due(started, self.schedule.interval) {
                    queue.0["scan"]["reservation"] = Value::Null;
                    self.command_evidence(
                        &mut queue,
                        "not-due",
                        started,
                        &BTreeMap::new(),
                        options.scheduled,
                        clock,
                    );
                    self.write_schedule(&lock, &queue)?;
                    return Ok(Some(ScanReport::idle("not-due")));
                }
                queue.start_cycle(&registry, started)?;
            }
            queue.reconcile(&registry);
            self.write_schedule(&lock, &queue)?;
            run
        };

        let mut results = Vec::new();
        let mut transport_changed = false;
        while clock.monotonic() < deadline {
            let (flight, registry) = {
                let lock = self.state.lock()?;
                let mut queue = self.read_schedule()?;
                if !queue.owns(&run) {
                    break;
                }
                let registry = self.registry()?;
                queue.reconcile(&registry);
                if admits.is_some_and(|admits| !admits(&registry)) {
                    transport_changed = true;
                    self.write_schedule(&lock, &queue)?;
                    break;
                }
                let flight = queue.next(clock.now());
                self.write_schedule(&lock, &queue)?;
                (flight, registry)
            };
            let Some(flight) = flight else {
                break;
            };
            let id = flight["id"].as_str().expect("queued id");
            let result = match registry.get(id).and_then(Option::as_ref) {
                Some(spec) if flight["registration"] == spec.registration => self.check_one(
                    spec,
                    CheckOneOptions {
                        deadline: Some(deadline),
                        skip_fresh: true,
                    },
                    observer,
                    clock,
                )?,
                _ => CheckResult::new(id, "superseded", false),
            };
            let outcome = match result.result {
                "skipped-fresh" => "reused",
                "failed"
                    if result
                        .problems
                        .iter()
                        .any(|problem| problem == "rate-limited") =>
                {
                    "rate-limited"
                }
                other => other,
            };
            let lock = self.state.lock()?;
            let mut queue = self.read_schedule()?;
            if !queue.owns(&run) {
                results.push(result);
                break;
            }
            queue.finish(&flight, outcome, clock.now(), result.retry_after.as_deref());
            self.write_schedule(&lock, &queue)?;
            results.push(result);
        }
        let (outcome, queue) = {
            let lock = self.state.lock()?;
            let mut queue = self.read_schedule()?;
            let outcome = queue.close(&run, clock.now(), transport_changed);
            self.write_schedule(&lock, &queue)?;
            (outcome, queue)
        };
        let pending = queue.outstanding();
        let outstanding = pending
            .iter()
            .filter_map(|entry| text(&entry["id"]))
            .collect();
        let retry_after = pending
            .iter()
            .filter_map(|entry| entry["not_before"].as_str())
            .min()
            .map(str::to_owned);
        let mut counts = BTreeMap::new();
        for result in &results {
            *counts.entry(result.result).or_insert(0) += 1;
        }
        self.record_command(outcome, started, &counts, options.scheduled, clock)?;
        Ok(Some(ScanReport {
            outcome,
            results,
            outstanding,
            retry_after,
        }))
    }

    /// Record a command's outcome. The scheduled flag is cooperative evidence and carries
    /// no OS job identity. Corrupt schedule state and a lock timeout skip the receipt.
    pub fn record_command(
        &self,
        outcome: &str,
        started: DateTime<Utc>,
        counts: &BTreeMap<&str, usize>,
        scheduled: bool,
        clock: &dyn CheckClock,
    ) -> Result<(), ReadError> {
        let record = || {
            let lock = self.state.lock()?;
            let mut queue = self.read_schedule()?;
            self.command_evidence(&mut queue, outcome, started, counts, scheduled, clock);
            self.write_schedule(&lock, &queue)
        };
        match record() {
            Ok(()) | Err(StateError::Corrupt(_)) => Ok(()),
            Err(StateError::Io(message)) if message.starts_with("OAH_STATE_LOCK_TIMEOUT:") => {
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    fn read_schedule(&self) -> Result<Queue, StateError> {
        let Some(data) = self.state.json(SCHEDULE, SCHEDULE_LIMIT)? else {
            return Ok(Queue::empty());
        };
        if !Queue::well_formed(&data) {
            return Err(StateError::bad(
                SCHEDULE,
                "is not a version-1 schedule state; oah never resets it",
            ));
        }
        Ok(Queue(data))
    }

    fn write_schedule(&self, lock: &StateLock, queue: &Queue) -> Result<(), StateError> {
        let bytes = pretty_bytes(&queue.0, 2);
        if bytes.len() > SCHEDULE_LIMIT || !Queue::well_formed(&queue.0) {
            return Err(StateError::Io(
                "OAH_SOURCES_LIMIT: the source schedule exceeds its version-1 limits".into(),
            ));
        }
        self.state.write(lock, SCHEDULE, bytes.as_bytes())
    }

    fn command_evidence(
        &self,
        queue: &mut Queue,
        outcome: &str,
        started: DateTime<Utc>,
        counts: &BTreeMap<&str, usize>,
        scheduled: bool,
        clock: &dyn CheckClock,
    ) {
        queue.0["source_command_run"] = json!({
            "command": if scheduled { "sources check --scheduled" } else { "sources check" },
            "started_at": iso(started), "ended_at": iso(clock.now()), "outcome": outcome, "counts": counts,
            "executable": std::env::current_exe().ok().map(|path| path.to_string_lossy().into_owned()),
            "root": self.root.to_string_lossy(), "version": crate::VERSION,
        });
        if scheduled {
            queue.0["cooperative_scheduled_run"] = json!({
                "at": iso(started), "flag": "--scheduled", "job": null, "definition_digest": null,
            });
        }
    }

    /// Check a registration previously returned by the registry. A removed or replaced
    /// registration can still be observed, but its result cannot publish.
    pub fn check_one(
        &self,
        spec: &SourceSpec,
        options: CheckOneOptions,
        observer: &mut dyn SourceObserver,
        clock: &dyn CheckClock,
    ) -> Result<CheckResult, ReadError> {
        if !spec.has_valid_identity() {
            return Err(ReadError::refuse(
                "OAH_SOURCES_USAGE: invalid source identity",
            ));
        }
        self.finish_turn(spec, self.head(spec), &options, observer, clock)
    }

    /// Check the requested IDs (or all), in fair order, with the given count and time budgets.
    pub fn check(
        &self,
        ids: Option<&[&str]>,
        options: CheckOptions,
        observer: &mut dyn SourceObserver,
        clock: &dyn CheckClock,
    ) -> Result<Vec<CheckResult>, ReadError> {
        let registry = self.registry()?;
        let batch = CheckBatch::prepare(&registry, ids)?;
        self.check_batch(batch, options, observer, clock)
    }

    fn check_batch(
        &self,
        batch: CheckBatch<'_>,
        options: CheckOptions,
        observer: &mut dyn SourceObserver,
        clock: &dyn CheckClock,
    ) -> Result<Vec<CheckResult>, ReadError> {
        let CheckBatch { specs, mut results } = batch;
        let deadline = options
            .deadline
            .map(|budget| {
                clock.monotonic().checked_add(budget).ok_or_else(|| {
                    ReadError::refuse("OAH_SOURCES_USAGE: source check deadline is out of range")
                })
            })
            .transpose()?;
        let one = CheckOneOptions {
            deadline,
            skip_fresh: options.skip_fresh,
        };
        let mut turns: Vec<_> = specs
            .into_iter()
            .map(|spec| (spec, self.head(spec)))
            .collect();
        turns.sort_by(|(a, before_a), (b, before_b)| {
            (attempted_at(before_a), &a.id).cmp(&(attempted_at(before_b), &b.id))
        });
        let mut turns = turns.into_iter().enumerate();
        while let Some((index, (spec, before))) = turns.next() {
            if deadline.is_some_and(|limit| clock.monotonic() >= limit)
                || options.max_sources.is_some_and(|max| index >= max)
            {
                results.push(CheckResult::new(&spec.id, "over-budget", true));
                results.extend(
                    turns.map(|(_, (spec, _))| CheckResult::new(&spec.id, "over-budget", true)),
                );
                break;
            }
            results.push(self.finish_turn(spec, before, &one, observer, clock)?);
        }
        Ok(results)
    }

    fn finish_turn(
        &self,
        spec: &SourceSpec,
        prepared: Result<Option<Value>, StateError>,
        options: &CheckOneOptions,
        observer: &mut dyn SourceObserver,
        clock: &dyn CheckClock,
    ) -> Result<CheckResult, ReadError> {
        let started = clock.now();
        let Ok(prepared) = prepared else {
            return self.failed_attempt(spec, None, started, clock, None);
        };
        // The ordering read can be stale by the time earlier turns finish.
        let Ok(before) = self.head(spec) else {
            return self.failed_attempt(spec, Some(&prepared), started, clock, None);
        };
        let deadline = options
            .deadline
            .unwrap_or_else(|| clock.monotonic() + SOURCE_DEADLINE);
        let mut turn = Turn {
            spec,
            before: before.as_ref(),
            started,
            deadline,
            clock,
            publication: None,
        };
        match turn.run(self, options.skip_fresh, observer) {
            Ok(result) => Ok(result),
            Err(TurnError::Fatal(error)) => Err(error),
            Err(TurnError::Local) => self.failed_attempt(
                spec,
                Some(&before),
                started,
                clock,
                turn.publication.as_ref(),
            ),
        }
    }

    fn authority(&self, spec: &SourceSpec) -> Result<(StateLock, bool), ReadError> {
        let lock = self.state.lock()?;
        let registry = self.registry()?;
        let matches = registry
            .get(&spec.id)
            .and_then(Option::as_ref)
            .is_some_and(|entry| {
                entry.registration == spec.registration && entry.spec_digest == spec.spec_digest
            });
        Ok((lock, matches))
    }

    fn failed_attempt(
        &self,
        spec: &SourceSpec,
        before: Option<&Option<Value>>,
        started: DateTime<Utc>,
        clock: &dyn CheckClock,
        publication: Option<&Value>,
    ) -> Result<CheckResult, ReadError> {
        let (lock, matches) = self.authority(spec)?;
        if !matches {
            return Ok(CheckResult::new(&spec.id, "superseded", true));
        }
        let mut result = CheckResult {
            freshness: "unavailable",
            problems: vec!["attempt-failed".into()],
            ..CheckResult::new(&spec.id, "failed", true)
        };
        let record_failure = || -> Result<bool, TurnError> {
            let latest = self.head(spec)?;
            let before = before.ok_or(TurnError::Local)?.as_ref();
            if generation(latest.as_ref()) != generation(before)
                && (publication.is_none() || latest.as_ref() != publication)
            {
                return Ok(false);
            }
            let start = before.cloned().unwrap_or_else(|| empty_head(spec));
            let (mut failed, _) =
                transition(&start, &failure("attempt-failed"), clock.now(), started)?;
            if let Some(latest) = &latest {
                failed["generation"] = json!(generation(Some(latest)).unwrap_or(0) + 1);
            } else {
                self.state.retire_head(&spec.id)?;
            }
            validate_head(&failed, &spec.id).map_err(|_| TurnError::Local)?;
            self.state.write_head(&lock, &spec.id, &failed)?;
            Ok(true)
        };
        match record_failure() {
            Ok(false) => return Ok(CheckResult::new(&spec.id, "superseded", true)),
            Err(_) => result.problems.push("failure-record-unavailable".into()),
            Ok(true) => {}
        }
        Ok(result)
    }
}

struct CheckBatch<'a> {
    specs: Vec<&'a SourceSpec>,
    results: Vec<CheckResult>,
}

impl<'a> CheckBatch<'a> {
    fn prepare(registry: &'a Registry, ids: Option<&[&str]>) -> Result<Self, ReadError> {
        let mut batch = Self {
            specs: Vec::new(),
            results: Vec::new(),
        };
        let all;
        let ids = match ids {
            Some(ids) => ids,
            None => {
                all = registry.keys().map(String::as_str).collect::<Vec<_>>();
                &all
            }
        };
        for &id in ids {
            match registry.get(id) {
                Some(Some(spec)) => batch.specs.push(spec),
                Some(None) => batch
                    .results
                    .push(CheckResult::new(id, "state-corrupt", true)),
                None => {
                    return Err(ReadError::refuse(format!(
                        "OAH_SOURCES_NOT_FOUND: no registered source {}; oah sources list shows them",
                        python_repr(id)
                    )));
                }
            }
        }
        Ok(batch)
    }
}

fn attempted_at(head: &Result<Option<Value>, StateError>) -> Option<&str> {
    head.as_ref().ok()?.as_ref()?["attempted_at"].as_str()
}

enum TurnError {
    Local,
    Fatal(ReadError),
}

impl From<StateError> for TurnError {
    fn from(_: StateError) -> Self {
        Self::Local
    }
}

impl From<ReadError> for TurnError {
    fn from(error: ReadError) -> Self {
        Self::Fatal(error)
    }
}

struct Turn<'a> {
    spec: &'a SourceSpec,
    before: Option<&'a Value>,
    started: DateTime<Utc>,
    deadline: Instant,
    clock: &'a dyn CheckClock,
    publication: Option<Value>,
}

impl Turn<'_> {
    fn run(
        &mut self,
        reader: &SourceReader,
        skip_fresh: bool,
        observer: &mut dyn SourceObserver,
    ) -> Result<CheckResult, TurnError> {
        let spec = self.spec;
        let current = self.freshness(reader, self.before, self.started);
        if let Some((head, retry)) = self
            .before
            .and_then(|head| timestamp(&head["retry_after"]).map(|retry| (head, retry)))
        {
            let anchor = timestamp(&head["attempted_at"])
                .unwrap_or(self.started)
                .min(self.started);
            let cap = anchor
                .checked_add_signed(TimeDelta::days(7))
                .ok_or(TurnError::Local)?;
            let capped = retry.min(cap);
            if self.started < capped {
                if capped < retry {
                    let (lock, matches) = reader.authority(spec)?;
                    let latest = reader.head(spec)?;
                    if !matches || generation(latest.as_ref()) != generation(self.before) {
                        return Ok(self.superseded(current));
                    }
                    let mut updated = head.clone();
                    updated["generation"] = json!(generation(Some(head)).unwrap_or(0) + 1);
                    updated["retry_after"] = json!(iso(capped));
                    self.publish(reader, &lock, updated)?;
                }
                return Ok(CheckResult {
                    freshness: current,
                    problems: vec!["rate-limited".into()],
                    retry_after: Some(iso(capped)),
                    ..CheckResult::new(&spec.id, "skipped-rate-limited", false)
                });
            }
        }
        if skip_fresh && current == "fresh" {
            return Ok(CheckResult {
                freshness: "fresh",
                observation: self.before.and_then(|head| text(&head["observation"])),
                ..CheckResult::new(&spec.id, "skipped-fresh", false)
            });
        }

        let mut observation = match observer.observe(spec, self.before, self.deadline) {
            Ok(observation) => observation,
            Err(ObservationError::AttemptFailed) => return Err(TurnError::Local),
            Err(ObservationError::Refused(message)) => {
                return Err(ReadError::refuse(message).into());
            }
        };
        let (lock, matches) = reader.authority(spec)?;
        if !matches {
            return Ok(self.superseded(current));
        }
        let latest = reader.head(spec)?;
        if generation(latest.as_ref()) != generation(self.before) {
            return Ok(self.superseded(self.freshness(reader, latest.as_ref(), self.clock.now())));
        }
        let start = match latest {
            Some(head) => head,
            None => {
                reader.state.retire_head(&spec.id)?;
                empty_head(spec)
            }
        };
        let now = self.clock.now();
        if self.expired() {
            observation = timeout(observation);
        }
        let (mut updated, mut word) = transition(&start, &observation, now, self.started)?;
        if let Some(outcome) = match word {
            "changed" => Some("established"),
            "unchanged" => Some("confirmed"),
            "recovered" => Some("recovered"),
            _ => None,
        } {
            let record = observation_record(&updated, outcome, now);
            updated["observation"] = json!(reader.state.put_observation(&record)?);
        }
        if self.expired() && !matches!(observation.kind, ObservationKind::Failed { .. }) {
            observation = timeout(observation);
            (updated, word) = transition(&start, &observation, self.clock.now(), self.started)?;
        }
        let first_trouble = matches!(word, "failed" | "blocked")
            && (start["outcome"] != updated["outcome"] || start["problems"] != updated["problems"]);
        let result = CheckResult {
            snapshot: match observation.kind {
                ObservationKind::Snapshot { digest, .. } => Some(digest),
                _ => None,
            },
            previous: text(&start["verified"]["snapshot"]),
            problems: serde_json::from_value(updated["problems"].clone())
                .expect("validated source problems"),
            http: observation.http,
            freshness: self.freshness(reader, Some(&updated), self.clock.now()),
            retry_after: text(&updated["retry_after"]),
            observation: text(&updated["observation"]),
            selection: observation.selection,
            ..CheckResult::new(
                &spec.id,
                word,
                first_trouble || matches!(word, "changed" | "unverified" | "recovered"),
            )
        };
        self.publish(reader, &lock, updated)?;
        Ok(result)
    }

    fn freshness(
        &self,
        reader: &SourceReader,
        head: Option<&Value>,
        now: DateTime<Utc>,
    ) -> &'static str {
        head.map_or("unknown", |head| freshness(head, now, reader.fresh_for))
    }

    fn superseded(&self, current: &'static str) -> CheckResult {
        CheckResult {
            freshness: current,
            ..CheckResult::new(&self.spec.id, "superseded", true)
        }
    }

    fn expired(&self) -> bool {
        self.clock.monotonic() >= self.deadline
    }

    fn publish(
        &mut self,
        reader: &SourceReader,
        lock: &StateLock,
        candidate: Value,
    ) -> Result<(), TurnError> {
        validate_head(&candidate, &self.spec.id).map_err(|_| TurnError::Local)?;
        let candidate = self.publication.insert(candidate);
        reader.state.write_head(lock, &self.spec.id, candidate)?;
        Ok(())
    }
}

fn generation(head: Option<&Value>) -> Option<u64> {
    head.and_then(|head| head["generation"].as_u64())
}

fn iso(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn failure(code: &str) -> Observation {
    Observation {
        kind: ObservationKind::Failed {
            code: code.into(),
            retry_after: None,
        },
        http: None,
        seen: None,
        selection: None,
    }
}

fn timeout(observation: Observation) -> Observation {
    Observation {
        selection: observation.selection,
        ..failure("timeout")
    }
}

fn empty_head(spec: &SourceSpec) -> Value {
    json!({
        "version": 1, "kind": "oah-source-head", "id": spec.id,
        "registration": spec.registration, "spec_digest": spec.spec_digest, "generation": 0,
        "attempted_at": null, "confirmed_at": null, "outcome": null, "problems": [],
        "failure": null, "retry_after": null, "verified": null, "discovered": null,
        "seen": null, "observation": null, "selection": null,
    })
}

fn observation_record(head: &Value, outcome: &str, now: DateTime<Utc>) -> Value {
    json!({
        "version": 1, "kind": "oah-source-observation",
        "source": {"id": head["id"], "registration": head["registration"],
                   "spec_digest": head["spec_digest"]},
        "attempted_at": head["attempted_at"], "observed_at": iso(now), "outcome": outcome,
        "confirmed_at": head["confirmed_at"], "verified_at": head["verified"]["at"],
        "snapshot": head["verified"]["snapshot"], "head_generation": head["generation"],
        "selection_observation": head["selection"], "verification_policy": POLICY,
        "previous": head["observation"],
    })
}

fn transition(
    start: &Value,
    observation: &Observation,
    now: DateTime<Utc>,
    started: DateTime<Utc>,
) -> Result<(Value, &'static str), TurnError> {
    let at = iso(now);
    let mut head = start.clone();
    head["generation"] = json!(generation(Some(start)).unwrap_or(0) + 1);
    head["attempted_at"] = json!(iso(started));
    head["selection"] = json!(observation.selection);
    head["failure"] = Value::Null;
    head["retry_after"] = Value::Null;
    head["problems"] = json!([]);
    let confirm = |head: &mut Value| {
        if start["verified"].is_null() {
            return Err(TurnError::Local);
        }
        head["confirmed_at"] = json!(at);
        head["discovered"] = start["verified"].clone();
        if let Some(seen) = observation.seen.as_deref().filter(|seen| !seen.is_empty()) {
            head["seen"] = json!(seen);
        }
        Ok("unchanged")
    };
    let outcome = match &observation.kind {
        ObservationKind::Unchanged => confirm(&mut head)?,
        ObservationKind::Snapshot {
            digest,
            verified: true,
            ..
        } if start["verified"]["snapshot"] == *digest => confirm(&mut head)?,
        ObservationKind::Snapshot {
            digest,
            verified: true,
            ..
        } => {
            head["verified"] = json!({"snapshot": digest, "at": at});
            head["discovered"] = head["verified"].clone();
            head["confirmed_at"] = json!(at);
            head["seen"] = json!(observation.seen);
            "changed"
        }
        ObservationKind::Snapshot {
            digest,
            verified: false,
            problems,
        } => {
            if start["discovered"]["snapshot"] != *digest {
                head["discovered"] = json!({"snapshot": digest, "at": at});
            }
            head["seen"] = json!(observation.seen);
            head["problems"] = checked_problems(problems, "ref-mismatch");
            "unverified"
        }
        ObservationKind::Blocked { problems } => {
            head["problems"] = checked_problems(problems, "selection-incomplete");
            "blocked"
        }
        ObservationKind::Failed { code, retry_after } => {
            let code = if FAILURES.contains(&code.as_str()) {
                code
            } else {
                "network"
            };
            let previous = &start["failure"];
            let (count, since) = if start["outcome"] == "failed" && !previous.is_null() {
                let count = previous["count"]
                    .as_u64()
                    .and_then(|n| n.checked_add(1))
                    .ok_or(TurnError::Local)?;
                (count, previous["since"].clone())
            } else {
                (1, json!(at))
            };
            head["failure"] =
                json!({"code": code, "http": observation.http, "count": count, "since": since});
            head["retry_after"] = json!(retry_after.map(iso));
            head["problems"] = json!([code]);
            "failed"
        }
    };
    head["outcome"] = json!(outcome);
    validate_head(&head, start["id"].as_str().expect("validated source ID"))
        .map_err(|_| TurnError::Local)?;
    let word = if outcome == "unchanged"
        && matches!(
            start["outcome"].as_str(),
            Some("failed" | "unverified" | "blocked")
        ) {
        "recovered"
    } else {
        outcome
    };
    Ok((head, word))
}

fn checked_problems(problems: &[String], fallback: &str) -> Value {
    let codes: Vec<_> = problems
        .iter()
        .filter(|code| PROBLEMS.contains(&code.as_str()))
        .collect();
    if codes.is_empty() {
        json!([fallback])
    } else {
        json!(codes)
    }
}
