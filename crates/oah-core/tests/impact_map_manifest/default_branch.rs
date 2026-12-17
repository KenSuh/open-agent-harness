use std::collections::BTreeMap;

use oah_core::project_tools::impact_map_manifest::default_branch::{
    DefaultBranch, Options, QueryError, State, with_query,
};

use super::*;

const ONLINE: Options = Options {
    offline: false,
    no_refresh: false,
};
const OFFLINE: Options = Options {
    offline: true,
    no_refresh: false,
};
const NO_REFRESH: Options = Options {
    offline: true,
    no_refresh: true,
};

struct Local {
    lane: Repo,
    writer: Repo,
    origin: PathBuf,
    state: PathBuf,
}

impl Local {
    fn new() -> Self {
        let mut lane = Repo::new("sha1").unwrap();
        let mut writer = Repo::new("sha1").unwrap();
        lane.env.set("GIT_ALLOW_PROTOCOL", "file");
        writer.env.set("GIT_ALLOW_PROTOCOL", "file");
        let origin = lane.env.cwd().join("origin with spaces.git");
        writer.git([
            OsStr::new("clone"),
            "--bare".as_ref(),
            "--quiet".as_ref(),
            ".".as_ref(),
            origin.as_os_str(),
        ]);
        lane.git(["remote", "add", "origin", "../origin with spaces.git"]);
        let state = lane.env.cwd().join("state");
        Self {
            lane,
            writer,
            origin,
            state,
        }
    }

    fn settings(&self, lines: &str) {
        put(
            &self.lane.root,
            ".oah/config.toml",
            format!("[impact]\n{lines}\n").as_bytes(),
        );
    }

    fn advance(&self, branch: &str, name: &str) -> String {
        put(&self.writer.root, name, b"release change\n");
        self.writer.git(["add", "."]);
        self.writer.git(["commit", "-qm", name]);
        self.writer.git([
            OsStr::new("push"),
            "-q".as_ref(),
            self.origin.as_os_str(),
            format!("HEAD:refs/heads/{branch}").as_ref(),
        ]);
        self.at_origin(["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")]);
        self.revision("HEAD")
    }

    fn revision(&self, rev: &str) -> String {
        String::from_utf8(success(self.writer.run_git(["rev-parse", rev])))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn at_origin(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) {
        let mut command = vec![
            OsStr::new("-C").to_owned(),
            self.origin.as_os_str().to_owned(),
        ];
        command.extend(args.into_iter().map(|arg| arg.as_ref().to_owned()));
        self.lane.git(command);
    }

    fn query<T>(&self, options: Options, read: impl FnOnce(&DefaultBranch) -> T) -> T {
        let (session, id) = self.lane.open(&self.lane.root, Some(&self.state));
        with_query(
            &session.ctx(&CancelToken::new(), &NoProgress),
            &id,
            LEGACY,
            options,
            read,
        )
        .unwrap()
    }

    fn summary(&self, options: Options) -> (State, String, Option<String>) {
        self.query(options, |branch| {
            (branch.state, branch.reason.clone(), branch.commit.clone())
        })
    }

    fn repo_bytes(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn collect(root: &Path, path: &Path, bytes: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(path).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    collect(root, &path, bytes);
                } else {
                    bytes.insert(
                        path.strip_prefix(root).unwrap().into(),
                        fs::read(&path).unwrap(),
                    );
                }
            }
        }
        let mut bytes = BTreeMap::new();
        collect(&self.lane.root, &self.lane.root, &mut bytes);
        bytes
    }
}

#[test]
fn default_branch_fetches_new_generations_without_touching_the_checkout() {
    let local = Local::new();
    put(&local.lane.root, "staged.md", b"staged\n");
    local.lane.git(["add", "staged.md"]);
    put(&local.lane.root, "tracked.txt", b"working bytes\n");
    put(&local.lane.root, "untracked.md", b"untracked\n");
    let before = local.repo_bytes();
    let old_sha = local.revision("HEAD");
    let old_mirror = local.query(ONLINE, |branch| {
        assert_eq!(branch.state, State::Fresh);
        assert_eq!(branch.commit.as_deref(), Some(old_sha.as_str()));
        assert_eq!(
            branch.reference().as_deref(),
            Some("refs/remotes/origin/main")
        );
        assert!(branch.data().unwrap()["files"].get("staged.md").is_none());
        branch.source().unwrap().to_owned()
    });
    let new_sha = local.advance("release/trunk", "remote-only.md");
    let new_mirror = local.query(ONLINE, |branch| {
        assert_eq!(branch.state, State::Fresh);
        assert_eq!(
            branch.reference().as_deref(),
            Some("refs/remotes/origin/release/trunk")
        );
        assert_eq!(branch.commit.as_deref(), Some(new_sha.as_str()));
        assert_eq!(branch.data().unwrap()["files"]["remote-only.md"], "doc");
        let source = branch.source().unwrap();
        assert!(!source.join("FETCH_HEAD").exists());
        assert!(!source.join("logs").exists());
        assert!(
            !fs::read_to_string(source.join("config"))
                .unwrap()
                .contains("origin with spaces")
        );
        source.to_owned()
    });
    assert_ne!(old_mirror, new_mirror);
    assert!(!old_mirror.exists());
    assert!(new_mirror.is_dir());
    assert_eq!(local.repo_bytes(), before);
}

#[test]
fn default_branch_distinguishes_absence_and_refresh_options() {
    let local = Local::new();
    assert_eq!(
        local.summary(OFFLINE),
        (State::Unavailable, "offline".into(), None)
    );
    assert_eq!(
        local.summary(NO_REFRESH),
        (State::Unavailable, "no-refresh".into(), None)
    );
    local.settings("refresh_default_branch = false");
    assert_eq!(
        local.summary(ONLINE),
        (
            State::Unavailable,
            "refresh_default_branch=false".into(),
            None
        )
    );
    local.lane.git(["remote", "remove", "origin"]);
    local
        .lane
        .git(["remote", "add", "elsewhere", "../origin with spaces.git"]);
    let absent_state = local.lane.env.cwd().join("unused-state");
    let (session, id) = local.lane.open(&local.lane.root, Some(&absent_state));
    let absent = with_query(
        &session.ctx(&CancelToken::new(), &NoProgress),
        &id,
        LEGACY,
        ONLINE,
        |branch| {
            assert!(branch.data().is_none());
            branch.reason.clone()
        },
    )
    .unwrap();
    assert_eq!(absent, "no remote");
    assert!(!absent_state.exists());
    local.settings("");
    local
        .lane
        .git(["config", "branch.main.remote", "elsewhere"]);
    local
        .lane
        .git(["remote", "add", "origin", "../missing.git"]);
    local.query(ONLINE, |branch| {
        assert_eq!(branch.state, State::Fresh);
        assert_eq!(branch.remote.as_deref(), Some("elsewhere"));
    });
}

#[test]
fn default_branch_fallback_isolated_from_transport_map_and_invalid_cache_errors() {
    let local = Local::new();
    let old_sha = local.revision("HEAD");
    let mirror = local.query(ONLINE, |branch| branch.source().unwrap().to_owned());
    let map = fs::read_dir(local.state.join("impact/maps"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let recorded = fs::read(&map).unwrap();
    let stale = |reason: &str| (State::Stale, reason.into(), Some(old_sha.clone()));
    assert_eq!(local.summary(OFFLINE), stale("offline"));
    assert_eq!(local.summary(NO_REFRESH), stale("no-refresh"));
    local.settings("refresh_default_branch = false");
    assert_eq!(local.summary(ONLINE), stale("refresh_default_branch=false"));
    local.settings("");
    local
        .lane
        .git(["remote", "set-url", "origin", "../missing.git"]);
    let before = local.repo_bytes();
    assert_eq!(local.summary(ONLINE), stale("fetch failed"));
    assert_eq!(local.repo_bytes(), before);
    local
        .lane
        .git(["remote", "set-url", "origin", "../origin with spaces.git"]);
    local.at_origin(["update-ref", "--no-deref", "HEAD", &old_sha]);
    assert_eq!(local.summary(ONLINE), stale("default branch lookup failed"));
    local.advance("main", "remote.md");
    local.settings("history_limit = 10001");
    assert_eq!(
        local.summary(ONLINE),
        stale("map failed: OAH_IMPACT_INPUT_LIMIT")
    );
    local.settings("");
    assert_eq!(fs::read(&map).unwrap(), recorded);
    assert_eq!(fs::read_dir(mirror.parent().unwrap()).unwrap().count(), 1);
    local.lane.git(["remote", "remove", "origin"]);
    assert_eq!(local.summary(ONLINE), stale("no remote"));
    let mut invalid: Value = serde_json::from_slice(&recorded).unwrap();
    invalid["data"]["files"]["corrupt.md"] = json!({});
    fs::write(map, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert_eq!(
        local.summary(ONLINE),
        (State::Unavailable, "no remote".into(), None)
    );
}

#[test]
fn default_branch_timeout_retires_candidate_and_keeps_lock_through_read() {
    let local = Local::new();
    let old_sha = local.revision("HEAD");
    local.settings("lock_timeout = 0.05");
    let (session, id) = local.lane.open(&local.lane.root, Some(&local.state));
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let old_mirror = local.query(ONLINE, |branch| {
        assert!(matches!(
            with_query(&ctx, &id, LEGACY, OFFLINE, |_| ()),
            Err(QueryError::LockTimeout { .. })
        ));
        assert!(branch.source().unwrap().is_dir());
        branch.source().unwrap().to_owned()
    });
    local.advance("main", "next.md");
    local.settings("git_timeout = 0.000000001");
    assert_eq!(
        local.summary(ONLINE),
        (State::Stale, "fetch timed out".into(), Some(old_sha))
    );
    assert_eq!(
        fs::read_dir(old_mirror.parent().unwrap()).unwrap().count(),
        1
    );
    local.settings("");
    let retry = local.query(ONLINE, |branch| branch.source().unwrap().to_owned());
    assert_ne!(retry, old_mirror);
    assert!(!old_mirror.exists());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn default_branch_fetch_deadline_stops_git_and_its_child_before_cleanup() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    let mut local = Local::new();
    let old = local.query(ONLINE, |branch| branch.source().unwrap().to_owned());
    let bin = local.lane.env.cwd().join("fixture-bin");
    let started = bin.join("started");
    let survived = bin.join("survived");
    put(
        &bin,
        "git",
        br#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = fetch ]; then
        : > "$OAH_FIXTURE_STARTED"
        ( /bin/sleep 1; : > "$OAH_FIXTURE_SURVIVED" ) &
        wait
        exit 1
    fi
done
exec /usr/bin/git "$@"
"#,
    );
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.clone())
            .chain(std::env::split_paths(local.lane.env.var("PATH").unwrap())),
    )
    .unwrap();
    local.lane.env.set("PATH", path);
    local.lane.env.set("OAH_FIXTURE_STARTED", &started);
    local.lane.env.set("OAH_FIXTURE_SURVIVED", &survived);
    local.settings("git_timeout = 0.4");
    assert_eq!(
        local.summary(ONLINE),
        (
            State::Stale,
            "fetch timed out".into(),
            Some(local.revision("HEAD"))
        )
    );
    assert!(started.is_file());
    assert_eq!(fs::read_dir(old.parent().unwrap()).unwrap().count(), 1);
    std::thread::sleep(Duration::from_millis(1100));
    assert!(!survived.exists());
}

#[test]
#[ignore = "requires the pinned OAH_IMPACT_ORACLE v1.7.14 source and Python 3.14"]
fn default_branch_matches_pinned_v1_7_14() {
    let local = Local::new();
    let legacy_state = local.lane.env.cwd().join("legacy-state");
    let compare = |options| {
        let expected = oracle(&local, &legacy_state, options);
        let actual = local.query(options, projection);
        assert_eq!(actual, expected);
        expected
    };
    compare(OFFLINE);
    compare(NO_REFRESH);
    local.settings("refresh_default_branch = false");
    compare(ONLINE);
    local.settings("");
    compare(ONLINE);
    local.advance("release/trunk", "fetched.md");
    let before = local.repo_bytes();
    compare(ONLINE);
    compare(OFFLINE);
    compare(NO_REFRESH);
    assert_eq!(local.repo_bytes(), before);
    local
        .lane
        .git(["remote", "set-url", "origin", "../missing.git"]);
    compare(ONLINE);
    local.lane.git(["remote", "remove", "origin"]);
    let legacy = compare(ONLINE);
    let (session, id) = local.lane.open(&local.lane.root, Some(&legacy_state));
    let from_released_cache = with_query(
        &session.ctx(&CancelToken::new(), &NoProgress),
        &id,
        LEGACY,
        ONLINE,
        |branch| {
            assert!(branch.source().unwrap().is_dir());
            projection(branch)
        },
    )
    .unwrap();
    assert_eq!(from_released_cache, legacy);
}

fn projection(branch: &DefaultBranch) -> Value {
    json!([
        branch.state,
        branch.reason,
        branch.remote,
        branch.branch,
        branch.commit,
        branch.data()
    ])
}

fn oracle(local: &Local, state: &Path, options: Options) -> Value {
    let checkout = std::env::var_os("OAH_IMPACT_ORACLE").unwrap();
    let python = std::env::var_os("OAH_IMPACT_PYTHON").unwrap_or_else(|| "python3.14".into());
    let output = Command::new(python)
        .env_clear()
        .envs(local.lane.env.vars())
        .env("OAH_STATE_DIR", state)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(&local.lane.root)
        .args(["-c", ORACLE])
        .arg(checkout)
        .args([
            if options.offline { "1" } else { "0" },
            if options.no_refresh { "1" } else { "0" },
        ])
        .output()
        .unwrap();
    serde_json::from_slice(&success(output)).unwrap()
}

const ORACLE: &str = r#"
from hashlib import sha256
import json
from pathlib import Path
import sys

assert sys.version_info[:2] == (3, 14)
src = Path(sys.argv[1]).resolve() / 'src'
assert sha256((src / 'oah/impact/defaultbranch.py').read_bytes().replace(b'\r\n', b'\n')).hexdigest() == 'bb615150b378d57256263a7b3255148fcd8c6084d482214985bfdb6ced6ba6ca'
sys.path.insert(0, str(src))
from oah import __version__
from oah.impact import defaultbranch
from oah.impact.defaults import configured

assert __version__ == '1.7.14'
root = Path.cwd()
with defaultbranch._query_context(root, configured(root), offline=sys.argv[2] == '1', no_refresh=sys.argv[3] == '1') as branch:
    print(json.dumps([branch.state, branch.reason, branch.remote, branch.branch, branch.commit, branch.data]))
"#;
