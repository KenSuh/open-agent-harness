use super::*;
use crate::proc::resolve::{Resolution, Rule, resolve};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const LOCATOR: &str = "https://github.com/acme/fixture";
const BRANCH: &str = "refs/heads/team/main";
const TAG: &str = "refs/tags/v1.0.0";
const OID: &str = "0123456789abcdef0123456789abcdef01234567";
const BLOB: &[u8] = b"fixture\r\n\x00\xff";

const FAKE_GIT: &str = r#"#!/bin/sh
set -eu
fixture=${0%/*}
IFS= read -r real < "$fixture/real"
IFS= read -r mode < "$fixture/mode"
for arg do
    case $arg in
        init|ls-remote|fetch|rev-parse|ls-tree|cat-file) action=$arg; break ;;
    esac
done
printf '%s\n' "$action" >> "$fixture/calls"
printf '%s\n' "$@" > "$fixture/args-$action"
/usr/bin/env > "$fixture/env-$action"
pwd -P > "$fixture/cwd-$action"
if IFS= read -r ignored; then exit 99; fi
case "$action:$mode" in
    ls-remote:fixture) ;;
    ls-remote:emit) exec /bin/cat "$fixture/advertisement" ;;
    ls-remote:noise) /bin/dd if=/dev/zero bs=1048576 count=2 >&2 2>/dev/null; exit 0 ;;
    ls-remote:timeout|fetch:timeout|cat-file:timeout) /bin/sleep 10; exit 0 ;;
    cat-file:overflow) exec /bin/dd if=/dev/zero bs=1048576 count=9 2>/dev/null ;;
    ls-remote:fail|fetch:fail|cat-file:fail)
        printf '%s\n' 'provider raw failure fixture-secret' >&2; exit 1 ;;
esac
case $action in
    ls-remote|fetch)
        while [ "$1" != -- ]; do shift; done
        shift
        [ "$1" = 'https://github.com/acme/fixture' ] || exit 99
        shift
        repo="$fixture/local upstream"
        if [ "$action" = ls-remote ]; then
            if [ "$#" -eq 0 ]; then
                exec "$real" ls-remote --tags -- "$repo"
            fi
            exec "$real" ls-remote -- "$repo" "$@"
        fi
        exec "$real" --git-dir .git fetch --quiet --no-tags --depth 1 --no-recurse-submodules -- "$repo" "$@"
        ;;
esac
exec "$real" "$@"
"#;

struct Fixture {
    _root: tempfile::TempDir,
    bin: PathBuf,
    repo: PathBuf,
    real: PathBuf,
    env: Env,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let host = Env::from_process().unwrap();
        let Resolution::Found(git) = resolve(&host, "git", Rule::Unix) else {
            panic!("native Git source tests require Git");
        };
        let bin = path.join("fixture bin");
        let repo = bin.join("local upstream");
        fs::create_dir_all(&repo).unwrap();
        fs::write(bin.join("real"), format!("{}\n", git.source.display())).unwrap();
        fs::write(bin.join("git"), FAKE_GIT).unwrap();
        fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o700)).unwrap();
        let env = Env::new(&path)
            .unwrap()
            .with("HOME", &path)
            .with("XDG_CACHE_HOME", path.join("cache"))
            .with("PATH", &bin)
            .with("GIT_CONFIG_GLOBAL", bin.join("host.gitconfig"))
            .with("GIT_CONFIG_COUNT", "2")
            .with("GIT_CONFIG_PARAMETERS", "'alias.fetch=fixture'")
            .with("GIT_DIR", repo.join(".git"))
            .with("GIT_SSH_COMMAND", "fixture-ssh")
            .with("GIT_ASKPASS", "fixture-askpass")
            .with("GH_TOKEN", "fixture-secret")
            .with("HTTPS_PROXY", "http://proxy.invalid:8080");
        let fixture = Self {
            _root: root,
            bin,
            repo,
            real: git.source,
            env,
        };
        fixture.mode("fixture");
        fixture
    }

    fn init(&self) {
        self.git(&["init", "-q", "--template=", "-b", "team/main"]);
        fs::write(self.repo.join("LICENSE"), BLOB).unwrap();
        self.git(&["add", "LICENSE"]);
        self.git(&["commit", "-qm", "first"]);
        self.git(&["tag", "-am", "annotated", "v1.0.0"]);
        self.git(&["tag", "lightweight"]);
        self.git(&["tag", "team/main"]);
        fs::create_dir(self.repo.join("docs")).unwrap();
        fs::write(self.repo.join("docs/note"), b"branch only").unwrap();
        self.git(&["add", "docs/note"]);
        self.git(&["commit", "-qm", "second"]);
        self.git(&["tag", "non-commit", "HEAD:LICENSE"]);
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new(&self.real)
            .current_dir(&self.repo)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgSign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn mode(&self, mode: &str) {
        fs::write(self.bin.join("mode"), format!("{mode}\n")).unwrap();
    }

    fn captured(&self, name: &str) -> String {
        fs::read_to_string(self.bin.join(name)).unwrap()
    }

    fn recorded_cwd(&self, action: &str) -> PathBuf {
        self.captured(&format!("cwd-{action}")).trim().into()
    }

    fn assert_isolation(&self, action: &str) {
        let args = self.captured(&format!("args-{action}"));
        for pair in [
            "credential.helper=",
            "core.askPass=",
            "core.hooksPath=/dev/null",
            "protocol.allow=never",
            "protocol.https.allow=always",
            "protocol.file.allow=never",
            "http.followRedirects=false",
            "http.extraHeader=",
        ] {
            assert!(args.contains(&format!("-c\n{pair}\n")), "{action}: {args}");
        }
        assert!(!args.contains("protocol.file.allow=always"));
        assert!(args.contains(&format!("--git-dir\n.git\n{action}\n")));
        let env = self.captured(&format!("env-{action}"));
        for setting in [
            "GIT_CONFIG_NOSYSTEM=1",
            "GIT_CONFIG_GLOBAL=/dev/null",
            "GIT_CONFIG_SYSTEM=/dev/null",
            "GIT_TERMINAL_PROMPT=0",
            "GCM_INTERACTIVE=never",
            "GIT_ASKPASS=",
            "SSH_ASKPASS=",
            "GIT_NO_REPLACE_OBJECTS=1",
            "GIT_NO_LAZY_FETCH=1",
            "HTTPS_PROXY=http://proxy.invalid:8080",
        ] {
            assert!(
                env.lines().any(|line| line == setting),
                "{action}: {setting}"
            );
        }
        for forbidden in [
            "fixture-secret",
            "GIT_CONFIG_COUNT=",
            "GIT_CONFIG_PARAMETERS=",
            "GIT_DIR=",
            "GIT_SSH_COMMAND=",
        ] {
            assert!(!env.contains(forbidden), "{action}: {forbidden}");
        }
        let home = env
            .lines()
            .find_map(|line| line.strip_prefix("HOME="))
            .unwrap();
        assert!(Path::new(home).starts_with(self.env.cwd()) && home.contains("oah-git-home-"));
        for key in ["USERPROFILE", "XDG_CONFIG_HOME", "CURL_HOME"] {
            assert!(env.lines().any(|line| line == format!("{key}={home}")));
        }
    }
}

fn advertised(
    result: Result<Advertisement, TransportError<AdvertisementFailure>>,
) -> Advertisement {
    match result {
        Ok(ad) => ad,
        Err(TransportError::Upstream(error)) => panic!("failed advertisement: {error:?}"),
        Err(TransportError::Refused(message)) => panic!("refused advertisement: {message}"),
    }
}

fn fetched(result: Result<FetchedTree<'_>, TransportError<CollectError>>) -> FetchedTree<'_> {
    match result {
        Ok(fetched) => fetched,
        Err(TransportError::Upstream(error)) => panic!("failed fetch: {error}"),
        Err(TransportError::Refused(message)) => panic!("refused fetch: {message}"),
    }
}

#[test]
fn advertises_exact_refs_and_reads_pinned_tag_and_branch_trees() {
    let fixture = Fixture::new();
    fixture.init();
    let adapter = NativeGitObservation::new(&fixture.env);
    let tags =
        advertised(adapter.advertise(LOCATOR, GitRefs::Tags, Duration::from_secs(5), 8192, 10));
    assert!(tags.started_at <= tags.ended_at);
    let tag_oid = fixture.git(&["rev-parse", TAG]);
    let tag_commit = fixture.git(&["rev-parse", &format!("{TAG}^{{commit}}")]);
    let raw = String::from_utf8(tags.raw).unwrap();
    assert!(raw.contains(&format!("{tag_oid}\t{TAG}\n{tag_commit}\t{TAG}^{{}}\n")));
    assert!(
        fixture
            .captured("args-ls-remote")
            .ends_with(&format!("ls-remote\n--tags\n--\n{LOCATOR}\n"))
    );
    assert!(!fixture.recorded_cwd("ls-remote").exists());
    fixture.assert_isolation("ls-remote");

    for reference in [
        BRANCH,
        TAG,
        "HEAD",
        "refs/tags/lightweight",
        "refs/tags/team/main",
    ] {
        let ad = advertised(adapter.advertise(
            LOCATOR,
            GitRefs::Exact(reference),
            Duration::from_secs(5),
            8192,
            10,
        ));
        let oid = fixture.git(&["rev-parse", reference]);
        assert_eq!(ad.raw, format!("{oid}\t{reference}\n").into_bytes());
        assert!(
            fixture
                .captured("args-ls-remote")
                .ends_with(&format!("ls-remote\n--\n{LOCATOR}\n{reference}\n"))
        );

        let snapshot = fetched(adapter.fetch(LOCATOR, reference, FetchOptions::default()));
        assert_eq!(snapshot.object, oid);
        assert_eq!(
            snapshot.commit,
            fixture.git(&["rev-parse", &format!("{reference}^{{commit}}")])
        );
        assert_eq!(
            snapshot.tree_id,
            fixture.git(&["rev-parse", &format!("{reference}^{{tree}}")])
        );
        fixture.assert_isolation("fetch");
        let args = fixture.captured("args-fetch");
        assert!(args.ends_with(&format!("fetch\n--quiet\n--no-tags\n--depth\n1\n--no-recurse-submodules\n--\n{LOCATOR}\n{reference}\n")));
        let scratch = fixture.recorded_cwd("fetch");
        assert!(scratch.join(".git").is_dir());
        assert!(
            !fs::read_to_string(scratch.join(".git/config"))
                .unwrap()
                .contains(LOCATOR)
        );
        fs::write(
            scratch.join(".git/FETCH_HEAD"),
            format!("{}\n", fixture.git(&["rev-parse", "HEAD"])),
        )
        .unwrap();
        let entries = snapshot.tree.entries("LICENSE").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            snapshot.tree.size(&entries[0].oid).unwrap(),
            BLOB.len() as u64
        );
        assert_eq!(snapshot.tree.read(&entries[0].oid).unwrap(), BLOB);
        assert_eq!(
            snapshot.tree.children("docs").unwrap().len(),
            usize::from(matches!(reference, BRANCH | "HEAD"))
        );
        fixture.assert_isolation("cat-file");
        assert!(snapshot.tree.read("FETCH_HEAD:LICENSE").is_err());
        drop(snapshot);
        assert!(!scratch.exists());
        assert!(fixture.repo.join(".git").is_dir());
    }

    let failed = adapter.fetch(LOCATOR, "refs/tags/non-commit", FetchOptions::default());
    assert!(matches!(failed, Err(TransportError::Upstream(error)) if error == collect_failure()));
    assert!(!fixture.recorded_cwd("fetch").exists());
}

#[test]
fn refuses_unsupported_locators_and_refs_before_starting_git() {
    let fixture = Fixture::new();
    let adapter = NativeGitObservation::new(&fixture.env);
    for locator in [
        "http://github.com/acme/fixture",
        "ssh://github.com/acme/fixture",
        "git@github.com:acme/fixture",
        "file:///acme/fixture",
        "/acme/fixture",
        "https://other.invalid/acme/fixture",
        "https://github.com:443/acme/fixture",
        "https://github.com@other.invalid/acme/fixture",
        "https://token@github.com/acme/fixture",
        "https://github.com/acme/fixture?secret=1",
        "https://github.com/acme/fixture#fragment",
        "https://github.com/acme/fixture.git",
        "https://github.com/acme/%2e%2e",
        "https://github.com/acme/../fixture",
        "https://github.com/acme/fixture\r\n",
        "https://github.com/acme/fixture/",
    ] {
        assert!(
            matches!(
                adapter.advertise(locator, GitRefs::Tags, Duration::from_secs(1), 8192, 10),
                Err(TransportError::Refused(_))
            ),
            "{locator}"
        );
        assert!(
            matches!(
                adapter.fetch(locator, BRANCH, FetchOptions::default()),
                Err(TransportError::Refused(_))
            ),
            "{locator}"
        );
    }
    let overlong = format!("refs/tags/{}", "x".repeat(1001));
    for reference in [
        "--upload-pack=other",
        "main",
        OID,
        "refs/tags/*",
        "refs/heads/team*",
        "refs/heads/main:refs/heads/destination",
        "refs/pull/1/head",
        "refs/heads/",
        "refs/tags/name^{}",
        "refs/tags/name~1",
        "refs/heads//main",
        "refs/heads/.hidden/main",
        "refs/heads/main.lock/other",
        "refs/heads/main.lock",
        "refs/heads/main.",
        "refs/heads/main\n",
        "refs/heads/ma\0in",
        "refs/heads/ma in",
        "refs/heads/ma@{in",
        &overlong,
    ] {
        assert!(
            matches!(
                adapter.advertise(
                    LOCATOR,
                    GitRefs::Exact(reference),
                    Duration::from_secs(1),
                    8192,
                    10
                ),
                Err(TransportError::Refused(_))
            ),
            "{reference}"
        );
        assert!(
            matches!(
                adapter.fetch(LOCATOR, reference, FetchOptions::default()),
                Err(TransportError::Refused(_))
            ),
            "{reference}"
        );
    }
    assert!(!fixture.bin.join("calls").exists());
}

#[test]
fn rejects_incomplete_overflow_and_failed_advertisements() {
    use AdvertisementFailure::{Failed, Malformed, Overflow, Timeout};
    let fixture = Fixture::new();
    let adapter = NativeGitObservation::new(&fixture.env);
    let assert_failure = |expected, timeout, bytes, rows| {
        assert!(
            matches!(adapter.advertise(LOCATOR, GitRefs::Tags, timeout, bytes, rows), Err(TransportError::Upstream(error)) if error == expected),
            "{expected:?}"
        );
        assert!(!fixture.recorded_cwd("ls-remote").exists());
    };
    let limit = Duration::from_secs(5);
    fixture.mode("emit");
    let complete = format!("{OID}\trefs/tags/v1\r\n{OID}\trefs/tags/v2\n");
    fs::write(fixture.bin.join("advertisement"), &complete).unwrap();
    assert_eq!(
        advertised(adapter.advertise(LOCATOR, GitRefs::Tags, limit, complete.len(), 2)).raw,
        complete.as_bytes()
    );
    assert_failure(Overflow, limit, complete.len() - 1, 2);
    assert_failure(Overflow, limit, complete.len(), 1);
    fs::write(
        fixture.bin.join("advertisement"),
        format!("{OID}\trefs/tags/v1\n").repeat(ROW_LIMIT + 1),
    )
    .unwrap();
    assert_failure(Overflow, limit, usize::MAX, usize::MAX);
    let sha256 = format!("{}\trefs/tags/v1\n", "b".repeat(64));
    fs::write(fixture.bin.join("advertisement"), &sha256).unwrap();
    assert_eq!(
        advertised(adapter.advertise(LOCATOR, GitRefs::Tags, limit, sha256.len(), 1)).raw,
        sha256.as_bytes()
    );
    for malformed in [
        format!("{OID}\trefs/tags/v1"),
        format!("{OID}\trefs/tags/v1^{{}}\n"),
        format!("{OID}\trefs/tags/v1\n{OID}\trefs/tags/v1\n"),
        format!("{OID}\trefs/tags/v1\n{}\trefs/tags/v2\n", "b".repeat(64)),
        format!("{}\trefs/tags/v1\n", OID.to_uppercase()),
        format!("{OID}\trefs/heads/main\n"),
    ] {
        fs::write(fixture.bin.join("advertisement"), malformed).unwrap();
        assert_failure(Malformed, limit, 8192, 10);
    }
    fs::write(fixture.bin.join("advertisement"), b"\xff\n").unwrap();
    assert_failure(Malformed, limit, 8192, 10);

    fixture.mode("noise");
    assert!(
        advertised(adapter.advertise(LOCATOR, GitRefs::Tags, limit, 0, 0))
            .raw
            .is_empty()
    );
    fixture.mode("fail");
    assert_failure(Failed, limit, 8192, 10);
    fixture.mode("timeout");
    let before = Instant::now();
    assert_failure(Timeout, Duration::from_millis(400), 8192, 10);
    assert!(before.elapsed() < Duration::from_secs(5));
    let calls = fixture.captured("calls");
    assert_failure(Timeout, Duration::ZERO, 8192, 10);
    assert_eq!(fixture.captured("calls"), calls);
}

#[test]
fn fetch_and_tree_reads_share_the_deadline_and_hide_upstream_errors() {
    let fixture = Fixture::new();
    fixture.init();
    let adapter = NativeGitObservation::new(&fixture.env);
    let options = FetchOptions {
        deadline: Some(Instant::now()),
        ..FetchOptions::default()
    };
    assert!(
        matches!(adapter.fetch(LOCATOR, BRANCH, options), Err(TransportError::Upstream(error)) if error == collect_failure())
    );
    assert!(!fixture.bin.join("calls").exists());

    fixture.mode("fail");
    assert!(
        matches!(adapter.fetch(LOCATOR, BRANCH, FetchOptions::default()), Err(TransportError::Upstream(error)) if error == collect_failure())
    );
    assert!(!fixture.recorded_cwd("fetch").exists());
    let proxy = fixture
        .env
        .clone()
        .with("HTTPS_PROXY", "http://fixture-secret@proxy.invalid");
    let adapter_with_proxy = NativeGitObservation::new(&proxy);
    let calls = fixture.captured("calls");
    assert!(matches!(
        adapter_with_proxy.advertise(LOCATOR, GitRefs::Tags, Duration::from_secs(1), 0, 0),
        Err(TransportError::Upstream(AdvertisementFailure::Failed))
    ));
    assert!(
        matches!(adapter_with_proxy.fetch(LOCATOR, BRANCH, FetchOptions::default()), Err(TransportError::Upstream(error)) if error == collect_failure())
    );
    assert_eq!(fixture.captured("calls"), calls);

    fixture.mode("timeout");
    let start = Instant::now();
    let options = FetchOptions {
        deadline: Some(start + Duration::from_millis(500)),
        ..FetchOptions::default()
    };
    assert!(
        matches!(adapter.fetch(LOCATOR, BRANCH, options), Err(TransportError::Upstream(error)) if error == collect_failure())
    );
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!fixture.recorded_cwd("fetch").exists());

    fixture.mode("fixture");
    let start = Instant::now();
    let deadline = start + Duration::from_secs(2);
    let tree = fetched(adapter.fetch(
        LOCATOR,
        BRANCH,
        FetchOptions {
            deadline: Some(deadline),
            ..FetchOptions::default()
        },
    ))
    .tree;
    let oid = tree.entries("LICENSE").unwrap().remove(0).oid;
    fixture.mode("fail");
    assert_eq!(tree.read(&oid).unwrap_err(), collect_failure());
    fixture.mode("overflow");
    assert_eq!(tree.read(&oid).unwrap_err(), collect_failure());
    fixture.mode("timeout");
    assert_eq!(tree.read(&oid).unwrap_err(), collect_failure());
    assert!(Instant::now() >= deadline && start.elapsed() < Duration::from_secs(6));
    let calls = fixture.captured("calls");
    assert_eq!(tree.children("").unwrap_err(), collect_failure());
    assert_eq!(fixture.captured("calls"), calls);
    let scratch = fixture.recorded_cwd("fetch");
    assert!(scratch.is_dir());
    drop(tree);
    assert!(!scratch.exists());
}
