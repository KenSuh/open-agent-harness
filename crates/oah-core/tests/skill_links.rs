// 스킬 링크 시험: 링크가 이름 붙인 브랜치·태그·커밋은 기본 브랜치 커밋일 때만 검토하고, 저장소 링크에서 스킬 폴더 후보를 찾는지 본다.
use oah_core::app::{self, CANDIDATE_LIMIT, Session};
use oah_core::dto::{
    DiscoverSkillsReq, ReviewOutcomeDto, ReviewReq, ReviewSpecDto, SkillCandidatesDto,
};
use oah_core::net::{RecordingTransport, Response};
use oah_core::paths::{self, Env};
use oah_core::registry::github::Recorded;
use oah_core::review::Store;
use oah_core::tasks::{CancelToken, NoProgress};
use oah_core::{Coded, Error};
use serde_json::Value;
use std::fs;
use std::sync::Arc;

const REPO: &str = "acme/skills";
const COMMIT_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const COMMIT_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SKILL: &str = "---\nname: tidy\ndescription: Tidies notes\n---\nKeep notes short.\n";
const UNSUPPORTED: &str = "OAH_SKILL_SOURCE_UNSUPPORTED";

struct Fixture {
    session: Session,
    transport: Arc<RecordingTransport>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = paths::canonical_folder(dir.path()).unwrap();
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        let mut env = Env::new(&root).unwrap();
        for name in [
            "PATH",
            "SystemRoot",
            "windir",
            "ComSpec",
            "PATHEXT",
            "TEMP",
            "TMP",
        ] {
            if let Some(value) = std::env::var_os(name) {
                env.set(name, value);
            }
        }
        env.set("HOME", &home);
        env.set("USERPROFILE", &home);
        let transport = Arc::new(RecordingTransport::new());
        let session = Session::with_transport(env, transport.clone());
        Self {
            session,
            transport,
            _dir: dir,
        }
    }

    fn ctx<T>(&self, op: impl FnOnce(&app::Ctx<'_>) -> T) -> T {
        op(&self.session.ctx(&CancelToken::new(), &NoProgress))
    }

    fn review(&self, reference: Option<&str>) -> Result<ReviewOutcomeDto, Error> {
        self.ctx(|ctx| {
            app::review(
                ctx,
                ReviewReq {
                    spec: ReviewSpecDto {
                        repo: REPO.into(),
                        path: "skills/tidy".into(),
                        reference: reference.map(Into::into),
                    },
                    scope: None,
                    search_name: None,
                },
            )
        })
    }

    fn discover(&self, repo: &str, reference: Option<&str>) -> Result<SkillCandidatesDto, Error> {
        self.ctx(|ctx| {
            app::discover_skills(
                ctx,
                DiscoverSkillsReq {
                    repo: repo.into(),
                    reference: reference.map(Into::into),
                },
            )
        })
    }

    /// GitHub resolves the link's `reference` to `commit`.
    fn resolve(&self, recorded: &Recorded, reference: &str, commit: &str) {
        self.transport.answer(
            recorded.reference_url(reference),
            Response::new(200, commit.as_bytes())
                .with_header("content-type", "application/vnd.github.sha; charset=utf-8"),
        );
    }

    fn urls(&self) -> Vec<String> {
        self.transport
            .requests()
            .into_iter()
            .map(|request| request.url)
            .collect()
    }

    fn stored_reviews(&self) -> usize {
        let store = self.ctx(|ctx| Store::new(&paths::user_state_dir(ctx.env).unwrap()));
        store.reviews().unwrap().len()
    }
}

fn recorded(commit: &str) -> Recorded {
    let input: Value = serde_json::from_str(include_str!(
        "../../../conformance/v0.4.0/review/record-mit-reviewed/input.json"
    ))
    .unwrap();
    let license = input["upstream"]["files"]["LICENSE"].as_str().unwrap();
    Recorded::new(REPO, commit)
        .file("LICENSE", license)
        .file("skills/tidy/SKILL.md", SKILL)
}

fn refused(result: Result<impl std::fmt::Debug, Error>) -> Error {
    let error = result.expect_err("a refusal");
    assert_eq!(error.code(), UNSUPPORTED, "{error}");
    error
}

#[test]
fn a_link_ref_at_the_default_commit_reviews_exactly_that_commit() {
    let fixture = Fixture::new();
    let recorded = recorded(COMMIT_A);
    recorded.script(&fixture.transport);
    fixture.resolve(&recorded, "main", COMMIT_A);
    let outcome = fixture.review(Some("main")).unwrap();
    assert_eq!(outcome.record.source.commit.as_deref(), Some(COMMIT_A));
    let urls = fixture.urls();
    let named = urls
        .iter()
        .position(|url| *url == recorded.reference_url("main"));
    let metadata = urls.iter().position(|url| *url == recorded.metadata_url());
    assert!(named.unwrap() < metadata.unwrap(), "{urls:?}");
}

#[test]
fn a_link_ref_at_another_commit_is_refused_before_any_file_is_read() {
    let fixture = Fixture::new();
    let recorded = recorded(COMMIT_A);
    recorded.script(&fixture.transport);
    fixture.resolve(&recorded, "dev", COMMIT_B);
    let error = refused(fixture.review(Some("dev")));
    let message = error.message();
    assert!(
        message.contains("\"dev\"") && message.contains("default branch"),
        "{message}"
    );
    assert!(
        message.contains(&COMMIT_B[..7]) && message.contains(&COMMIT_A[..7]),
        "{message}"
    );
    let urls = fixture.urls();
    assert_eq!(urls, [recorded.commit_url(), recorded.reference_url("dev")]);
    assert_eq!(fixture.stored_reviews(), 0);
}

#[test]
fn an_unknown_link_ref_is_refused() {
    let fixture = Fixture::new();
    let recorded = recorded(COMMIT_A);
    recorded.script(&fixture.transport);
    fixture
        .transport
        .answer(recorded.reference_url("gone"), Response::new(404, ""));
    let error = refused(fixture.review(Some("gone")));
    assert!(
        error.message().contains("no branch, tag or commit"),
        "{error}"
    );
    assert_eq!(fixture.stored_reviews(), 0);
}

#[test]
fn a_ref_that_is_not_one_plain_name_is_refused_without_a_request() {
    let fixture = Fixture::new();
    for reference in [
        "feature/x",
        "../main",
        "-x",
        ".hidden",
        "a b",
        "main.lock",
        "",
    ] {
        refused(fixture.review(Some(reference)));
        refused(fixture.discover(REPO, Some(reference)));
    }
    assert!(fixture.transport.requests().is_empty());
}

#[test]
fn head_names_the_default_branch_without_another_request() {
    let fixture = Fixture::new();
    let recorded = recorded(COMMIT_A);
    recorded.script(&fixture.transport);
    fixture.review(Some("HEAD")).unwrap();
    assert!(
        !fixture
            .urls()
            .iter()
            .any(|url| url.ends_with("/commits/HEAD") && *url != recorded.commit_url())
    );
    assert!(!fixture.urls().contains(&recorded.reference_url("main")));
}

#[test]
fn a_repository_link_lists_its_skill_folders_and_explains_the_unusable_ones() {
    let fixture = Fixture::new();
    let recorded = recorded(COMMIT_A)
        .file("SKILL.md", SKILL)
        .file("skills/notes/SKILL.md", SKILL)
        .file("skills/notes/guide/README.md", "Read me.\n")
        .file("bad name/SKILL.md", SKILL)
        .symlink("skills/linked/SKILL.md", "../tidy/SKILL.md")
        .file("docs/skill.md", "Not a skill file.\n");
    recorded.script(&fixture.transport);
    let found = fixture.discover("Acme/Skills.git", None).unwrap();
    assert_eq!(found.repo, REPO);
    assert_eq!(found.commit, COMMIT_A);
    assert!(found.plugin_agents.is_empty());
    let mut candidates = found.candidates.clone();
    candidates.sort();
    assert_eq!(candidates, ["skills/notes", "skills/tidy"]);
    let mut unavailable: Vec<&str> = found
        .unavailable
        .iter()
        .map(|item| item.path.as_str())
        .collect();
    unavailable.sort();
    assert_eq!(unavailable, ["", "bad name"]);
    assert!(found.unavailable.iter().all(|item| !item.reason.is_empty()));
    assert!(!found.incomplete && !found.limited);
    let urls = fixture.urls();
    assert!(urls.contains(&recorded.listing_url()), "{urls:?}");
    assert!(
        !urls
            .iter()
            .any(|url| url.contains("raw.githubusercontent.com")),
        "{urls:?}"
    );
}

#[test]
fn a_repository_without_skills_lists_none() {
    let fixture = Fixture::new();
    let recorded = Recorded::new(REPO, COMMIT_A).file("README.md", "No skills here.\n");
    recorded.script(&fixture.transport);
    let found = fixture.discover(REPO, None).unwrap();
    assert!(found.candidates.is_empty() && found.unavailable.is_empty());
    assert!(!found.incomplete && !found.limited);
}

#[test]
fn a_pinned_tree_lists_plugin_providers_and_skills_without_extra_reads() {
    let for_plugin = |recorded: Recorded| {
        recorded
            .file(".cursor-plugin/plugin.json", "{}")
            .file(".github/plugin/marketplace.json", "{}")
            .file(".claude-plugin/plugin.json", "{}")
            .file(".claude-plugin/marketplace.json", "{}")
            .file(".agents/plugins/marketplace.json", "{}")
            .file(".codex-plugin/plugin.json", "{}")
            .executable("gemini-extension.json", "{}")
    };
    for (tree, expected_skills) in [
        (for_plugin(recorded(COMMIT_A)), &["skills/tidy"][..]),
        (for_plugin(Recorded::new(REPO, COMMIT_A)), &[][..]),
    ] {
        let fixture = Fixture::new();
        tree.script(&fixture.transport);
        let found = fixture.discover(REPO, None).unwrap();
        assert_eq!(found.candidates, expected_skills);
        let wire = serde_json::to_value(found).unwrap();
        assert_eq!(
            wire["plugin_agents"],
            serde_json::json!(["claude", "codex", "gemini", "copilot", "cursor"])
        );
        assert_eq!(
            fixture.urls(),
            [tree.commit_url(), tree.metadata_url(), tree.listing_url()]
        );
    }
}

#[test]
fn generic_nested_and_non_regular_manifests_never_prove_a_plugin_provider() {
    let fixture = Fixture::new();
    let skills = recorded(COMMIT_A)
        .file("plugin.json", "{}")
        .file("nested/.codex-plugin/plugin.json", "{}")
        .file("nested/gemini-extension.json", "{}")
        .file(".github/plugin/Plugin.json", "{}")
        .file(".claude-plugin/marketplace.json/child", "{}")
        .symlink(".claude-plugin/plugin.json", "../plugin.json")
        .submodule(".cursor-plugin/marketplace.json", COMMIT_B);
    skills.script(&fixture.transport);
    let found = fixture.discover(REPO, None).unwrap();
    assert_eq!(found.candidates, ["skills/tidy"]);
    assert!(found.plugin_agents.is_empty());
    assert!(
        serde_json::to_value(found)
            .unwrap()
            .get("plugin_agents")
            .is_none()
    );
}

#[test]
fn a_listing_github_cut_short_is_reported_incomplete() {
    let fixture = Fixture::new();
    let recorded = recorded(COMMIT_A);
    recorded.script(&fixture.transport);
    let mut listing = recorded.listing();
    listing["truncated"] = Value::Bool(true);
    fixture.transport.answer(
        recorded.listing_url(),
        Response::new(200, listing.to_string())
            .with_header("content-type", "application/json; charset=utf-8"),
    );
    let found = fixture.discover(REPO, None).unwrap();
    assert!(found.incomplete);
    assert_eq!(found.candidates, ["skills/tidy"]);
}

#[test]
fn more_folders_than_the_limit_are_reported_limited() {
    let fixture = Fixture::new();
    let recorded = (0..=CANDIDATE_LIMIT).fold(Recorded::new(REPO, COMMIT_A), |recorded, n| {
        recorded.file(&format!("skills/s{n:03}/SKILL.md"), SKILL)
    });
    recorded.script(&fixture.transport);
    let found = fixture.discover(REPO, None).unwrap();
    assert_eq!(found.candidates.len(), CANDIDATE_LIMIT);
    assert!(found.limited);
}

#[test]
fn discovery_checks_the_link_ref_and_refuses_an_empty_repository() {
    let fixture = Fixture::new();
    let recorded = recorded(COMMIT_A);
    recorded.script(&fixture.transport);
    fixture.resolve(&recorded, "v1.0", COMMIT_B);
    refused(fixture.discover(REPO, Some("v1.0")));
    assert!(!fixture.urls().contains(&recorded.listing_url()));

    fixture.resolve(&recorded, "v1.1", COMMIT_A);
    assert_eq!(
        fixture.discover(REPO, Some("v1.1")).unwrap().candidates,
        ["skills/tidy"]
    );

    let empty = Fixture::new();
    empty
        .transport
        .answer(recorded.commit_url(), Response::new(409, ""));
    refused(empty.discover(REPO, None));
}

#[test]
fn a_name_that_is_not_a_github_repository_is_refused_without_a_request() {
    let fixture = Fixture::new();
    for repo in [
        "acme",
        "acme/skills/extra",
        "-acme/skills",
        "acme/..",
        "https://github.com/acme/skills",
    ] {
        refused(fixture.discover(repo, None));
    }
    assert!(fixture.transport.requests().is_empty());
}
