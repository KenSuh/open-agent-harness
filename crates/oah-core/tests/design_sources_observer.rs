use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use oah_core::design_sources::release::{
    Advertisement, AdvertisementFailure, HttpFailure, MetadataRequest,
};
use oah_core::design_sources::{
    CheckClock, CheckOneOptions, FetchedTree, GitObservation, GitRefs, MetadataObservation,
    SourceReader, TransportError,
};
use oah_core::paths::Env;
use oah_core::review::snapshot::{CollectError, Entry, Tree};
use oah_core::skills::toolkit::fetch::{self, FetchError, FetchOptions};
use serde_json::{Value, json};

const REFUSAL: &str = "transport refused synthetic observation";

struct Clock {
    now: DateTime<Utc>,
    base: Instant,
    tick: Cell<u64>,
}

impl CheckClock for Clock {
    fn now(&self) -> DateTime<Utc> {
        self.now
    }

    fn monotonic(&self) -> Instant {
        self.base + Duration::from_secs(self.tick.get())
    }
}

struct Calls<'a>(RefCell<VecDeque<&'a Value>>);

impl<'a> Calls<'a> {
    fn next(&self, kind: &str, timeout: Duration) -> &'a Value {
        let call = self
            .0
            .borrow_mut()
            .pop_front()
            .expect("unexpected transport call");
        assert_eq!(call["kind"], kind);
        assert_eq!(timeout.as_secs_f64(), call["timeout"].as_f64().unwrap());
        call
    }
}

struct GitFixture<'a> {
    repository: &'a Path,
    env: &'a Env,
    clock: &'a Clock,
    ads: RefCell<VecDeque<&'a Value>>,
    script: &'a Value,
    calls: &'a Calls<'a>,
    deadline: Instant,
}

impl GitObservation for GitFixture<'_> {
    fn advertise(
        &self,
        locator: &str,
        refs: GitRefs<'_>,
        timeout: Duration,
        max_bytes: usize,
        max_rows: usize,
    ) -> Result<Advertisement, TransportError<AdvertisementFailure>> {
        let expected = self.calls.next("advertise", timeout);
        assert_eq!(expected["locator"], locator);
        assert_eq!(expected["tags"], matches!(refs, GitRefs::Tags));
        if let GitRefs::Exact(reference) = refs {
            assert_eq!(expected["ref"], reference);
        }
        assert_eq!(max_bytes, 16 << 20);
        assert_eq!(max_rows, 100_000);
        let reply = self
            .ads
            .borrow_mut()
            .pop_front()
            .expect("missing advertisement");
        match reply["failure"].as_str() {
            Some("refused") => Err(TransportError::Refused(REFUSAL.into())),
            Some("timeout") => Err(TransportError::Upstream(AdvertisementFailure::Timeout)),
            _ => Ok(Advertisement {
                raw: reply.as_str().unwrap().as_bytes().to_vec(),
                started_at: self.clock.now(),
                ended_at: self.clock.now(),
            }),
        }
    }

    fn fetch(
        &self,
        locator: &str,
        reference: &str,
        options: FetchOptions,
    ) -> Result<FetchedTree<'_>, TransportError<CollectError>> {
        let expected = self.calls.next("fetch", options.timeout);
        assert_eq!(expected["locator"], locator);
        assert_eq!(expected["ref"], reference);
        assert_eq!(expected["follow_redirects"], options.follow_redirects);
        assert_eq!(options.deadline, Some(self.deadline));
        let Some(target) = self.script["fetch"].as_str() else {
            assert_eq!(self.script["fetch"]["failure"], "fetch");
            return Err(TransportError::Upstream(CollectError {
                message: "synthetic fetch failure".into(),
            }));
        };
        let scratch = tempfile::tempdir_in(self.env.cwd()).unwrap();
        let tree = fetch::fetch(
            self.env,
            self.repository.to_str().unwrap(),
            target,
            scratch.path(),
            options,
        )
        .expect("fetch the synthetic repository");
        let object = git(scratch.path(), &["rev-parse", "--verify", "FETCH_HEAD"]);
        let tree_id = git(
            scratch.path(),
            &["rev-parse", "--verify", "FETCH_HEAD^{tree}"],
        );
        self.clock
            .tick
            .set(self.clock.tick.get() + self.script["fetch_elapsed"].as_u64().unwrap_or(0));
        Ok(FetchedTree {
            commit: tree.commit().into(),
            object,
            tree_id,
            tree: Box::new(FixtureTree {
                tree,
                _scratch: scratch,
            }),
        })
    }
}

struct FixtureTree {
    tree: fetch::Tree,
    _scratch: tempfile::TempDir,
}

fn collect_error(error: FetchError) -> CollectError {
    CollectError {
        message: error.to_string(),
    }
}

fn entries(result: Result<Vec<fetch::Entry>, FetchError>) -> Result<Vec<Entry>, CollectError> {
    Ok(result
        .map_err(collect_error)?
        .into_iter()
        .map(|entry| Entry {
            mode: entry.mode,
            oid: entry.oid,
            path: entry.path,
        })
        .collect())
}

impl Tree for FixtureTree {
    fn entries(&self, path: &str) -> Result<Vec<Entry>, CollectError> {
        entries(self.tree.entries(path))
    }

    fn children(&self, folder: &str) -> Result<Vec<Entry>, CollectError> {
        entries(self.tree.children(folder))
    }

    fn size(&self, blob: &str) -> Result<u64, CollectError> {
        self.tree.size(blob).map_err(collect_error)
    }

    fn read(&self, blob: &str) -> Result<Vec<u8>, CollectError> {
        self.tree.read(blob).map_err(collect_error)
    }
}

struct Metadata<'a> {
    replies: VecDeque<&'a Value>,
    clock: &'a Clock,
    calls: &'a Calls<'a>,
}

impl MetadataObservation for Metadata<'_> {
    fn get(
        &mut self,
        request: MetadataRequest<'_>,
    ) -> Result<Vec<u8>, TransportError<HttpFailure>> {
        let expected = self.calls.next("get", request.timeout);
        assert_eq!(expected["url"], request.url);
        assert_eq!(expected["bytes"], request.max_bytes);
        assert_eq!(
            expected["headers"],
            json!(request.headers.iter().copied().collect::<BTreeMap<_, _>>())
        );
        let reply = self.replies.pop_front().expect("missing metadata reply");
        match reply["failure"].as_str() {
            Some("refused") => Err(TransportError::Refused(REFUSAL.into())),
            Some("rate-limited") => Err(TransportError::Upstream(HttpFailure {
                code: "rate-limited",
                http: Some(reply["http"].as_u64().unwrap().try_into().unwrap()),
                retry_after: Some(self.clock.now() + TimeDelta::minutes(1)),
            })),
            _ => Ok(reply.as_str().unwrap().as_bytes().to_vec()),
        }
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_WORK_TREE")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim_end().into()
}

fn items(value: &Value) -> VecDeque<&Value> {
    value.as_array().into_iter().flatten().collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            write!(text, "{byte:02x}").unwrap();
            text
        })
}

fn inventory(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            inventory(root, &path, files);
        } else {
            let key = path
                .strip_prefix(root)
                .unwrap()
                .iter()
                .map(|part| part.to_str().unwrap())
                .collect::<Vec<_>>()
                .join("/");
            files.insert(key, hex(&fs::read(path).unwrap()));
        }
    }
}

fn replay(case: &Value, fixture_repo: &Path) -> usize {
    let project = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(project.path()).unwrap();
    let root = root.as_path();
    git(root, &["init", "-q", "--template="]);
    fs::create_dir(root.join(".oah")).unwrap();
    fs::write(
        root.join(".oah/config.toml"),
        "[sources]\ntimeout_seconds = 7.5\n",
    )
    .unwrap();
    let state = root.join("state/sources");
    fs::create_dir_all(&state).unwrap();
    for (file, content) in case["initial"].as_object().unwrap() {
        let bytes = content
            .as_str()
            .unwrap()
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        fs::write(state.join(file), bytes).unwrap();
    }
    let env = Env::new(root)
        .unwrap()
        .with("PATH", std::env::var_os("PATH").unwrap())
        .with("HOME", root)
        .with("LOCALAPPDATA", root)
        .with("OAH_STATE_DIR", root.join("state"));
    let reader = SourceReader::open(&env).unwrap();
    let spec = reader.list().unwrap().sources.pop().unwrap().source;
    let start: DateTime<Utc> = "2026-01-01T00:00:00+00:00".parse().unwrap();
    let turns = case["turns"].as_array().unwrap();
    for (index, turn) in turns.iter().enumerate() {
        let context = format!("{} turn {}", case["name"], index + 1);
        let clock = Clock {
            now: start + TimeDelta::hours(index.try_into().unwrap()),
            base: Instant::now(),
            tick: Cell::new(0),
        };
        let script = &turn["script"];
        let deadline = clock.base + Duration::from_secs(script["deadline"].as_u64().unwrap_or(600));
        let calls = Calls(RefCell::new(items(&turn["calls"])));
        let git = GitFixture {
            repository: fixture_repo,
            env: &env,
            clock: &clock,
            ads: RefCell::new(items(&script["ads"])),
            script,
            calls: &calls,
            deadline,
        };
        let mut metadata = Metadata {
            replies: items(&script["replies"]),
            clock: &clock,
            calls: &calls,
        };
        let mut observer = reader.native_observer(&git, &mut metadata, &clock);
        let result = reader.check_one(
            &spec,
            CheckOneOptions {
                deadline: Some(deadline),
                skip_fresh: false,
            },
            &mut observer,
            &clock,
        );
        let result = match result {
            Ok(result) => serde_json::to_value(result).unwrap(),
            Err(error) if error.is_refusal() => json!({"refused": error.to_string()}),
            Err(error) => panic!("{context}: {error}"),
        };
        assert_eq!(result, turn["result"], "{context}");
        assert!(
            calls.0.borrow().is_empty(),
            "{context} did not make all reference calls"
        );
        let mut stored = BTreeMap::new();
        inventory(&state, &state, &mut stored);
        let expected = turn["state"].as_object().unwrap();
        assert_eq!(
            stored.keys().collect::<Vec<_>>(),
            expected.keys().collect::<Vec<_>>(),
            "{context} state paths"
        );
        for (path, actual) in &stored {
            assert_eq!(
                Some(actual.as_str()),
                expected[path].as_str(),
                "{context} differs at {path}"
            );
        }
    }
    turns.len()
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn native_source_observer_matches_v1714() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let oracle =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_sources_observer_oracle.py");
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| {
        if cfg!(windows) {
            "python"
        } else {
            "python3.14"
        }
        .into()
    });
    let output = Command::new(python)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-X", "utf8", "-I", "-S", "-B"])
        .arg(oracle)
        .arg(&repo)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let turns: usize = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| replay(&serde_json::from_str(line).unwrap(), &repo))
        .sum();
    assert_eq!(turns, 30);
}
