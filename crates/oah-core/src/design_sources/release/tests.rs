use std::cell::Cell;
use std::path::Path;
use std::process::Command;

use super::*;
use crate::review::json::record_bytes;

const TREE: &str = "3333333333333333333333333333333333333333";

struct Clock {
    now: DateTime<Utc>,
    start: Instant,
    elapsed: Cell<Duration>,
}

impl CheckClock for Clock {
    fn now(&self) -> DateTime<Utc> {
        self.now
    }

    fn monotonic(&self) -> Instant {
        self.start + self.elapsed.get()
    }
}

struct Transport<'a> {
    clock: &'a Clock,
    ads: std::slice::Iter<'a, Value>,
    responses: std::slice::Iter<'a, Value>,
    requests: Vec<Value>,
}

impl ReleaseTransport for Transport<'_> {
    fn advertise_tags(
        &mut self,
        git_url: &str,
        timeout: Duration,
        max_bytes: usize,
        max_rows: usize,
    ) -> Result<Advertisement, AdvertisementFailure> {
        assert_eq!((max_bytes, max_rows), (16 << 20, 100_000));
        self.requests
            .push(json!({"git": git_url, "tags": true, "timeout": timeout.as_secs_f64()}));
        if timeout.is_zero() {
            return Err(AdvertisementFailure::Timeout);
        }
        Ok(Advertisement {
            raw: self
                .ads
                .next()
                .unwrap()
                .as_str()
                .unwrap()
                .as_bytes()
                .to_vec(),
            started_at: self.clock.now(),
            ended_at: self.clock.now(),
        })
    }

    fn get(&mut self, request: MetadataRequest<'_>) -> Result<Vec<u8>, HttpFailure> {
        let headers: BTreeMap<_, _> = request.headers.iter().copied().collect();
        self.requests
            .push(json!({"url": request.url, "headers": headers,
            "timeout": request.timeout.as_secs_f64(), "max_bytes": request.max_bytes}));
        let item = self
            .responses
            .next()
            .unwrap_or_else(|| panic!("unexpected request: {}", request.url));
        self.clock
            .elapsed
            .set(self.clock.elapsed.get() + seconds(&item["elapsed"]));
        if let Some(code) = item["code"].as_str() {
            return Err(HttpFailure {
                code: match code {
                    "not-found" => "not-found",
                    "moved" => "moved",
                    "rate-limited" => "rate-limited",
                    "timeout" => "timeout",
                    "oversize" => "oversize",
                    _ => panic!("unknown fixture code {code}"),
                },
                http: item["http"].as_u64().map(|n| u16::try_from(n).unwrap()),
                retry_after: item["retry"]
                    .as_f64()
                    .map(|epoch| DateTime::from_timestamp_secs(epoch as i64).unwrap()),
            });
        }
        let mut body = item["body"].as_str().unwrap().as_bytes().to_vec();
        let padded = item["size"].as_u64().unwrap_or_default() as usize;
        body.resize(body.len().max(padded), b' ');
        Ok(body)
    }
}

fn seconds(value: &Value) -> Duration {
    Duration::from_secs_f64(value.as_f64().unwrap_or_default())
}

fn error_record(error: &SelectionError) -> Value {
    match error {
        SelectionError::Changed => json!(["changed-during-check"]),
        SelectionError::Incomplete(reason) => json!(["selection-incomplete", reason.as_str()]),
        SelectionError::Advertisement(reason) => json!([match reason {
            AdvertisementFailure::Failed => "ls-remote-failed",
            AdvertisementFailure::Timeout => "ls-remote-timeout",
            AdvertisementFailure::Overflow => "ls-remote-overflow",
            AdvertisementFailure::Malformed => "ls-remote-malformed",
        }]),
        SelectionError::Http(error) => json!([
            error.code,
            error.http,
            error.retry_after.map(|time| time.timestamp() as f64)
        ]),
        SelectionError::Storage(error) => panic!("fixture storage: {error}"),
    }
}

fn replay(case: &Value) {
    let plan = &case["plan"];
    let name = plan["name"].as_str().unwrap();
    let clock = Clock {
        now: "2026-12-01T09:00:00Z".parse().unwrap(),
        start: Instant::now(),
        elapsed: Cell::new(Duration::ZERO),
    };
    let mut transport = Transport {
        clock: &clock,
        ads: plan["ads"].as_array().unwrap().iter(),
        responses: plan["responses"].as_array().unwrap().iter(),
        requests: Vec::new(),
    };
    let mut blobs = Vec::new();
    let mut store = |body: &[u8]| {
        let hash = sha256_hex(body);
        blobs.push(json!([body.len(), hash]));
        Ok(hash)
    };
    let spec = SourceSpec::parse(case["spec"]["id"].as_str().unwrap(), &case["spec"]).unwrap();
    let mut selector = Selector::new(
        &spec,
        SelectorOptions {
            api_base: "https://fixtures.invalid/api/",
            git_url: "https://fixtures.invalid/repo.git",
            deadline: clock.start
                + plan
                    .get("deadline")
                    .map_or(Duration::from_secs(90), seconds),
            http_timeout: Duration::from_secs(30),
        },
        &mut transport,
        &mut store,
        &clock,
    )
    .unwrap();
    let prior = plan["prior"]["tag"].as_str().map(|tag| PriorRelease {
        tag,
        commit: plan["prior"]["commit"].as_str(),
        tag_object: plan["prior"]["tag_object"].as_str(),
    });
    let mut fields = Value::Null;
    let mut moved = None;
    let mut observation = Value::Null;
    let mut commit = String::new();
    let mut address = String::new();
    let attempt: Result<(), SelectionError> = (|| {
        let Some(candidate) = selector.observe(prior.map(|item| item.tag))? else {
            selector.confirm()?;
            return Ok(());
        };
        fields = json!(candidate.fields);
        let tag_moved = prior.is_some_and(|prior| candidate.tag_moved(prior));
        moved = Some(tag_moved);
        if candidate.notes_too_large() {
            return Ok(());
        }
        commit = candidate.commit().into();
        clock
            .elapsed
            .set(clock.elapsed.get() + seconds(&plan["content_elapsed"]));
        selector.confirm()?;
        observation = selector.release_observation_record()?.unwrap();
        address = format!(
            "sha256:{}",
            sha256_hex(record_bytes(&observation).as_bytes())
        );
        Ok(())
    })();
    let (result, error) = match &attempt {
        Err(error) => (SelectionOutcome::Failed(error), error_record(error)),
        Ok(()) if observation.is_object() => {
            let evidence = ContentEvidence {
                commit: &commit,
                tree: TREE,
                release_observation_digest: &address,
            };
            let outcome = if moved == Some(true) {
                SelectionOutcome::Unverified(evidence)
            } else {
                SelectionOutcome::LatestObserved(evidence)
            };
            (outcome, Value::Null)
        }
        Ok(()) if fields.is_object() => (SelectionOutcome::NotesTooLarge, Value::Null),
        Ok(()) => (SelectionOutcome::NoMatchingRelease, Value::Null),
    };
    let actual = selector.record(result);
    assert_eq!(error, case["error"], "{name} error");
    assert_eq!(fields, case["fields"], "{name} normalized fields");
    assert_eq!(json!(moved), case["moved"], "{name} prior identity");
    assert_eq!(
        canonical(&observation),
        case["observation"].as_str().unwrap(),
        "{name} observation record"
    );
    let expected = case["selection"].as_str().unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(expected).unwrap(),
        "{name} selection fields"
    );
    assert_eq!(canonical(&actual), expected, "{name} canonical selection");
    let mut expected = case["requests"].as_array().unwrap().clone();
    for request in &mut expected {
        request["timeout"] = json!(request["timeout"].as_f64().unwrap());
    }
    assert_eq!(transport.requests, expected, "{name} request sequence");
    assert_eq!(json!(blobs), case["blobs"], "{name} blob writes");
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn replay_release_selector_against_pinned_python() {
    let oracle =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_sources_release_oracle.py");
    let default_python = if cfg!(windows) {
        "python"
    } else {
        "python3.14"
    };
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| default_python.into());
    let output = Command::new(python)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-X", "utf8", "-I", "-S", "-B"])
        .arg(oracle)
        .output()
        .expect("run pinned release selector oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut count = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        replay(&serde_json::from_str(line).unwrap());
        count += 1;
    }
    assert_eq!(count, 40);
}

#[test]
fn release_refs_preserve_object_and_peel_and_refuse_ambiguity() {
    let object = "a".repeat(64);
    let peeled = "b".repeat(64);
    let raw = format!("{object}\trefs/tags/x/v1.0.0\r\n{peeled}\trefs/tags/x/v1.0.0^{{}}\r\n");
    let (rows, tags) = tag_map(raw.as_bytes(), "x/").unwrap();
    assert_eq!(rows, 2);
    assert_eq!(tags["x/v1.0.0"].object, object);
    assert_eq!(tags["x/v1.0.0"].peeled.as_deref(), Some(peeled.as_str()));
    for bad in [
        format!("{object}\trefs/tags/v0.0.1^{{}}\n"),
        format!("{object}\trefs/tags/v0.0.1"),
        format!("{raw}{object}\trefs/tags/x/v1.0.0\n"),
        format!("{raw}{}\trefs/tags/x/v2.0.0\n", "c".repeat(40)),
    ] {
        assert!(matches!(
            tag_map(bad.as_bytes(), ""),
            Err(SelectionError::Advertisement(
                AdvertisementFailure::Malformed
            ))
        ));
    }
}
