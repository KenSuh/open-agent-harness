// 사용자 스킬 설치 시험: 합성 홈의 에이전트 사용자 스킬 폴더에 검토한 스킬을 설치·반복·갱신하고, 충돌과 거절에는 아무것도 쓰지 않는지 본다.
#![cfg(any(target_os = "macos", windows))]

use oah_core::app::{self, Session};
use oah_core::dto::{
    ApplyProjectSkillDto, ApplyProjectSkillReq, ApplyProjectSkillStatus as Status,
    ApplyUserSkillReq, Empty, InstalledSkillTarget, RemoveInstalledSkillReq, ReviewOutcomeDto,
    ReviewReq, ReviewSpecDto, SkillDestinationDto, SkillDestinationState as State,
    SkillDestinationsReq, SkillScopeDto,
};
use oah_core::fsx::skill_publish::Engine;
use oah_core::net::RecordingTransport;
use oah_core::paths::{self, Env};
use oah_core::registry::github::Recorded;
use oah_core::tasks::{CancelToken, NoProgress};
use oah_core::{Coded, Error};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const REPO: &str = "acme/skills";
const COMMIT_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const COMMIT_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SKILL_A: &str = "---\r\nname: tidy\r\ndescription: Tidies notes\r\n---\r\nShort notes.\r\n";
const SKILL_B: &str = "---\nname: tidy\ndescription: Tidies notes\n---\nKeep notes short.\n";

struct Fixture {
    session: Session,
    transport: Arc<RecordingTransport>,
    root: PathBuf,
    home: PathBuf,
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
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set("GIT_CEILING_DIRECTORIES", &root);
        let transport = Arc::new(RecordingTransport::new());
        let session = Session::with_transport(env, transport.clone());
        Self {
            session,
            transport,
            root,
            home,
            _dir: dir,
        }
    }

    fn ctx<T>(&self, op: impl FnOnce(&app::Ctx<'_>) -> T) -> T {
        op(&self.session.ctx(&CancelToken::new(), &NoProgress))
    }

    fn review(&self, recorded: &Recorded) -> ReviewOutcomeDto {
        self.review_at_scope(recorded, None)
    }

    fn review_at_scope(
        &self,
        recorded: &Recorded,
        scope: Option<SkillScopeDto>,
    ) -> ReviewOutcomeDto {
        recorded.script(&self.transport);
        self.ctx(|ctx| {
            app::review(
                ctx,
                ReviewReq {
                    spec: ReviewSpecDto {
                        repo: REPO.into(),
                        path: "skills/tidy".into(),
                        reference: None,
                    },
                    scope,
                    search_name: None,
                },
            )
        })
        .unwrap()
    }

    fn destinations(&self, review: &ReviewOutcomeDto) -> Vec<SkillDestinationDto> {
        self.ctx(|ctx| {
            app::skill_destinations(
                ctx,
                &SkillDestinationsReq {
                    review_id: review.record.id.clone(),
                },
            )
        })
        .unwrap()
    }

    fn destination(
        &self,
        review: &ReviewOutcomeDto,
        scope: SkillScopeDto,
        engine: Engine,
    ) -> SkillDestinationDto {
        self.destinations(review)
            .into_iter()
            .find(|row| row.scope == scope && row.engine == engine)
            .unwrap()
    }

    /// Installs with no network request, as a confirmed apply only reads the stored review.
    fn install(
        &self,
        engine: Engine,
        review: &ReviewOutcomeDto,
        expected: Option<&ReviewOutcomeDto>,
        acknowledge_warnings: bool,
    ) -> Result<ApplyProjectSkillDto, Error> {
        let sent = self.transport.requests().len();
        let req = ApplyUserSkillReq {
            engine,
            review_id: review.record.id.clone(),
            expected_review_id: expected.map(|review| review.record.id.clone()),
            acknowledge_warnings,
        };
        let result = self.ctx(|ctx| app::apply_user_skill(ctx, &req));
        assert_eq!(self.transport.requests().len(), sent);
        result
    }

    fn display(&self, path: &Path) -> String {
        self.ctx(|ctx| oah_core::dto::display_path(ctx.env, path))
    }

    fn receipts(&self) -> PathBuf {
        self.home.join(".oah/user-skills-v1")
    }

    /// Removes a skill as Installed > Remove does, after its preview, and returns where its archive is.
    fn remove(&self, folder: &Path, project: Option<&str>) -> PathBuf {
        let shown = self.display(folder);
        let location = self
            .ctx(|ctx| app::skills_installed(ctx, Empty {}))
            .unwrap()
            .into_iter()
            .find(|skill| Path::new(&skill.location) == Path::new(&shown))
            .unwrap_or_else(|| panic!("skill missing from Installed: {}", folder.display()))
            .location;
        let target = InstalledSkillTarget {
            project: project.map(str::to_owned),
            location,
        };
        let preview = self
            .ctx(|ctx| app::inspect_installed_skill(ctx, &target))
            .unwrap();
        let removed = self
            .ctx(|ctx| {
                app::remove_installed_skill(
                    ctx,
                    &RemoveInstalledSkillReq {
                        target,
                        revision: preview.revision,
                        confirm_shared: true,
                    },
                )
            })
            .unwrap();
        assert!(!folder.exists());
        match removed.archive.strip_prefix('~') {
            Some(rest) => self.home.join(rest.trim_start_matches(['/', '\\'])),
            None => PathBuf::from(removed.archive),
        }
    }

    fn open_project(&self, project: &Path) -> String {
        self.ctx(|ctx| app::project_open(ctx, project)).unwrap().id
    }

    fn apply_project(
        &self,
        project: &str,
        engine: Engine,
        review: &ReviewOutcomeDto,
    ) -> Result<ApplyProjectSkillDto, Error> {
        let req = ApplyProjectSkillReq {
            project: project.to_owned(),
            engine,
            review_id: review.record.id.clone(),
            expected_review_id: None,
            acknowledge_warnings: false,
        };
        self.ctx(|ctx| app::apply_project_skill(ctx, &req))
    }
}

fn recorded(commit: &str, skill: &str) -> Recorded {
    let input: Value = serde_json::from_str(include_str!(
        "../../../conformance/v0.4.0/review/record-mit-reviewed/input.json"
    ))
    .unwrap();
    let license = input["upstream"]["files"]["LICENSE"].as_str().unwrap();
    Recorded::new(REPO, commit)
        .file("LICENSE", license)
        .file("skills/tidy/SKILL.md", skill)
        .file("skills/tidy/notes/source.txt", commit)
}

fn assert_installed(folder: &Path, body: &str, commit: &str) {
    assert_eq!(fs::read(folder.join("SKILL.md")).unwrap(), body.as_bytes());
    assert_eq!(
        fs::read(folder.join("notes/source.txt")).unwrap(),
        commit.as_bytes()
    );
}

fn assert_code<T: std::fmt::Debug>(result: Result<T, Error>, code: &str) {
    let error = result.expect_err("a refusal");
    assert_eq!(error.code(), code, "{error}");
}

#[test]
fn a_reviewed_skill_installs_in_the_chosen_agents_user_folder_without_a_project() {
    let fixture = Fixture::new();
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let claude = fixture.home.join(".claude").join("skills").join("tidy");
    let codex = fixture.home.join(".agents").join("skills").join("tidy");

    let rows = fixture.destinations(&review);
    let shape: Vec<_> = rows
        .iter()
        .map(|row| (row.scope, row.engine, row.state))
        .collect();
    assert_eq!(
        shape,
        [
            (SkillScopeDto::User, Engine::Claude, State::Vacant),
            (SkillScopeDto::User, Engine::Codex, State::Vacant),
            (SkillScopeDto::Project, Engine::Claude, State::Unavailable),
            (SkillScopeDto::Project, Engine::Codex, State::Unavailable),
        ]
    );
    assert_eq!(
        rows[0].path.as_deref(),
        Some(fixture.display(&claude).as_str())
    );
    assert!(rows[0].path.as_deref().unwrap().starts_with('~'));
    assert_eq!(
        rows[1].path.as_deref(),
        Some(fixture.display(&codex).as_str())
    );
    for row in &rows[2..] {
        assert_eq!(row.reason.as_ref().unwrap().code, "OAH_PROJECT_NOT_OPEN");
        assert!(row.path.is_none());
    }

    let installed = fixture
        .install(Engine::Claude, &review, None, false)
        .unwrap();
    assert_eq!(installed.status, Status::Installed);
    assert_eq!(installed.review_id, review.record.id);
    assert_installed(&claude, SKILL_A, COMMIT_A);
    assert!(
        !fixture.home.join(".agents").exists(),
        "only the chosen agent's folder is written"
    );
    assert!(fixture.receipts().join(".claude").is_dir());

    let row = fixture.destination(&review, SkillScopeDto::User, Engine::Claude);
    assert_eq!(row.state, State::Installed);
    assert_eq!(
        row.installed_review_id.as_deref(),
        Some(review.record.id.as_str())
    );
    let inventory = fixture
        .ctx(|ctx| app::skills_installed(ctx, Empty {}))
        .unwrap();
    assert!(
        inventory
            .iter()
            .any(|skill| skill.scope == SkillScopeDto::User
                && Path::new(&skill.location) == Path::new(&fixture.display(&claude)))
    );
}

#[test]
fn installing_the_same_review_again_changes_nothing() {
    let fixture = Fixture::new();
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    fixture
        .install(Engine::Codex, &review, None, false)
        .unwrap();
    let folder = fixture.home.join(".agents/skills/tidy");
    let before = fs::metadata(folder.join("SKILL.md"))
        .unwrap()
        .modified()
        .unwrap();
    let again = fixture
        .install(Engine::Codex, &review, None, false)
        .unwrap();
    assert_eq!(again.status, Status::Unchanged);
    assert_eq!(again.review_id, review.record.id);
    assert_installed(&folder, SKILL_A, COMMIT_A);
    assert_eq!(
        fs::metadata(folder.join("SKILL.md"))
            .unwrap()
            .modified()
            .unwrap(),
        before
    );
}

#[test]
fn a_newer_review_of_the_same_source_updates_only_with_the_installed_revision() {
    let fixture = Fixture::new();
    let old = fixture.review(&recorded(COMMIT_A, SKILL_A));
    fixture.install(Engine::Claude, &old, None, false).unwrap();
    let new = fixture.review(&recorded(COMMIT_B, SKILL_B));
    let folder = fixture.home.join(".claude/skills/tidy");

    let row = fixture.destination(&new, SkillScopeDto::User, Engine::Claude);
    assert_eq!(row.state, State::Update);
    assert_eq!(
        row.installed_review_id.as_deref(),
        Some(old.record.id.as_str())
    );
    assert_code(
        fixture.install(Engine::Claude, &new, None, false),
        "OAH_SKILL_DESTINATION_OCCUPIED",
    );
    assert_installed(&folder, SKILL_A, COMMIT_A);

    let updated = fixture
        .install(Engine::Claude, &new, Some(&old), false)
        .unwrap();
    assert_eq!(updated.status, Status::Updated);
    assert_installed(&folder, SKILL_B, COMMIT_B);
    assert_eq!(
        fixture
            .destination(&new, SkillScopeDto::User, Engine::Claude)
            .state,
        State::Installed
    );
}

#[test]
fn confirmed_update_rejects_a_reinstalled_skill_or_replaced_home_with_the_same_review() {
    for replace_home in [false, true] {
        let fixture = Fixture::new();
        let old = fixture.review(&recorded(COMMIT_A, SKILL_A));
        let new = fixture.review(&recorded(COMMIT_B, SKILL_B));
        let req = ApplyUserSkillReq {
            engine: Engine::Claude,
            review_id: new.record.id.clone(),
            expected_review_id: Some(old.record.id.clone()),
            acknowledge_warnings: false,
        };
        fixture.install(req.engine, &old, None, false).unwrap();
        let sent = fixture.transport.requests().len();
        let saved = fixture.root.join("saved");
        let skill = Path::new(".claude").join("skills").join("tidy");
        fixture.ctx(|ctx| {
            let target = app::user_skill_update_target(ctx, &req).unwrap();
            assert_eq!(target.path, fixture.display(&fixture.home.join(&skill)));
            let expected = if replace_home {
                fs::rename(&fixture.home, &saved).unwrap();
                fs::create_dir_all(fixture.home.join(".oah")).unwrap();
                fs::rename(
                    saved.join(".oah").join("state"),
                    paths::user_state_dir(ctx.env).unwrap(),
                )
                .unwrap();
                "OAH_SKILL_PATH_UNSAFE"
            } else {
                fs::create_dir_all(saved.join(".oah")).unwrap();
                fs::rename(fixture.home.join(".claude"), saved.join(".claude")).unwrap();
                fs::rename(
                    fixture.receipts(),
                    saved.join(".oah").join("user-skills-v1"),
                )
                .unwrap();
                "OAH_SKILL_ACQUISITION_CHANGED"
            };
            fixture.install(req.engine, &old, None, false).unwrap();
            let fresh = app::user_skill_update_target(ctx, &req).unwrap();
            assert_eq!(fresh.path, target.path);
            assert_code(target.apply(), expected);
            assert_installed(&saved.join(&skill), SKILL_A, COMMIT_A);
            assert_installed(&fixture.home.join(&skill), SKILL_A, COMMIT_A);
            assert_eq!(fresh.apply().unwrap().status, Status::Updated);
        });
        assert_eq!(fixture.transport.requests().len(), sent);
        assert_installed(&fixture.home.join(&skill), SKILL_B, COMMIT_B);
    }
}

#[test]
fn a_standalone_user_skill_update_uses_the_user_policy_when_a_project_is_open() {
    let fixture = Fixture::new();
    let old = fixture.review(&recorded(COMMIT_A, SKILL_A));
    fixture.install(Engine::Claude, &old, None, false).unwrap();
    let inventory = || {
        fixture
            .ctx(|ctx| app::skills_installed(ctx, Empty {}))
            .unwrap()
    };
    let [installed] = inventory().try_into().expect("one installed skill");
    let managed = installed.managed.expect("verified standalone user receipt");
    assert_eq!(managed.review_id, old.record.id);

    let project = fixture.root.join("project");
    fs::create_dir_all(project.join(".oah")).unwrap();
    fs::write(
        project.join(".oah/config.toml"),
        "[skills.review]\nlicense_allow = [\"MIT\"]\n",
    )
    .unwrap();
    fixture.open_project(&project);

    let source = recorded(COMMIT_B, SKILL_B);
    let project_review = fixture.review(&source);
    let user_review = fixture.review_at_scope(&source, Some(SkillScopeDto::User));
    assert_ne!(project_review.record.id, user_review.record.id);
    let updated = fixture
        .install(Engine::Claude, &user_review, Some(&old), false)
        .unwrap();
    assert_eq!(updated.status, Status::Updated);
    assert_installed(&fixture.home.join(".claude/skills/tidy"), SKILL_B, COMMIT_B);
    assert!(!project.join(".claude").exists());

    let alias = fixture.home.join(".codex/skills/tidy");
    fs::create_dir_all(&alias).unwrap();
    fs::write(alias.join("SKILL.md"), SKILL_B).unwrap();
    let rows = inventory();
    assert_eq!(rows.len(), 2);
    for row in rows {
        if Path::new(&row.location).ends_with(".codex/skills/tidy") {
            assert!(row.managed.is_none());
        } else {
            assert_eq!(row.managed.unwrap().review_id, user_review.record.id);
        }
    }
}

#[test]
fn an_existing_folder_oah_did_not_install_is_never_replaced() {
    let fixture = Fixture::new();
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let folder = fixture.home.join(".agents/skills/tidy");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("SKILL.md"), "my own skill\n").unwrap();

    let row = fixture.destination(&review, SkillScopeDto::User, Engine::Codex);
    assert_eq!(row.state, State::Occupied);
    assert_eq!(
        row.reason.as_ref().unwrap().code,
        "OAH_SKILL_DESTINATION_OCCUPIED"
    );
    let error = fixture
        .install(Engine::Codex, &review, None, false)
        .unwrap_err();
    assert_eq!(error.code(), "OAH_SKILL_DESTINATION_OCCUPIED");
    assert!(error.message().contains("user skills folder"), "{error}");
    assert_eq!(
        fs::read(folder.join("SKILL.md")).unwrap(),
        b"my own skill\n"
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    assert!(
        !fixture.receipts().exists(),
        "a refused install makes no receipt"
    );
    assert_eq!(
        fixture
            .destination(&review, SkillScopeDto::User, Engine::Claude)
            .state,
        State::Vacant,
        "the other agent's folder is still free"
    );
}

#[cfg(unix)]
#[test]
fn a_linked_agent_folder_is_refused_without_writing() {
    let fixture = Fixture::new();
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let elsewhere = fixture.root.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, fixture.home.join(".claude")).unwrap();

    let row = fixture.destination(&review, SkillScopeDto::User, Engine::Claude);
    assert_eq!(row.state, State::Unavailable);
    assert_eq!(row.reason.as_ref().unwrap().code, "OAH_SKILL_PATH_UNSAFE");
    assert_code(
        fixture.install(Engine::Claude, &review, None, false),
        "OAH_SKILL_PATH_UNSAFE",
    );
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn warnings_need_an_acknowledgement_and_a_blocked_review_never_installs() {
    let fixture = Fixture::new();
    let warned = fixture.review(
        &recorded(COMMIT_A, SKILL_A)
            .executable("skills/tidy/scripts/inert.txt", "Read me as data.\n"),
    );
    assert_eq!(warned.gate.result, "warn");
    assert_code(
        fixture.install(Engine::Claude, &warned, None, false),
        "OAH_SKILL_APPROVAL_REQUIRED",
    );
    assert!(!fixture.home.join(".claude").exists());
    let installed = fixture
        .install(Engine::Claude, &warned, None, true)
        .unwrap();
    assert_eq!(installed.status, Status::Installed);
    assert_eq!(
        fs::read(fixture.home.join(".claude/skills/tidy/scripts/inert.txt")).unwrap(),
        b"Read me as data.\n"
    );

    let blocked = fixture.review(&recorded(
        COMMIT_B,
        &format!("{SKILL_B}\n<!-- oah fixture -->\n"),
    ));
    assert_eq!(blocked.gate.result, "block");
    for row in fixture
        .destinations(&blocked)
        .iter()
        .filter(|row| row.scope == SkillScopeDto::User)
    {
        assert_eq!(row.state, State::Unavailable);
        assert_eq!(
            row.reason.as_ref().unwrap().code,
            "OAH_SKILL_INSTALL_BLOCKED"
        );
    }
    assert_code(
        fixture.install(Engine::Codex, &blocked, None, true),
        "OAH_SKILL_INSTALL_BLOCKED",
    );
    assert!(!fixture.home.join(".agents").exists());
}

#[test]
fn a_cancelled_install_writes_nothing() {
    let fixture = Fixture::new();
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let cancel = CancelToken::new();
    cancel.cancel();
    let req = ApplyUserSkillReq {
        engine: Engine::Claude,
        review_id: review.record.id.clone(),
        expected_review_id: None,
        acknowledge_warnings: false,
    };
    let error =
        app::apply_user_skill(&fixture.session.ctx(&cancel, &NoProgress), &req).unwrap_err();
    assert!(error.is_cancelled(), "{error}");
    assert!(!fixture.home.join(".claude").exists());
    assert!(!fixture.receipts().exists());
}

#[test]
fn the_project_install_keeps_writing_only_in_the_open_project() {
    let fixture = Fixture::new();
    let project = fixture.root.join("project");
    fs::create_dir(&project).unwrap();
    let id = fixture
        .ctx(|ctx| app::project_open(ctx, &project))
        .unwrap()
        .id;
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let row = fixture.destination(&review, SkillScopeDto::Project, Engine::Claude);
    assert_eq!(row.state, State::Vacant);
    assert_eq!(row.project.as_deref(), Some(id.as_str()));
    let folder = project.join(".claude").join("skills").join("tidy");
    assert_eq!(row.path.as_deref(), Some(fixture.display(&folder).as_str()));

    let applied = fixture
        .ctx(|ctx| {
            app::apply_project_skill(
                ctx,
                &ApplyProjectSkillReq {
                    project: id.clone(),
                    engine: Engine::Claude,
                    review_id: review.record.id.clone(),
                    expected_review_id: None,
                    acknowledge_warnings: false,
                },
            )
        })
        .unwrap();
    assert_eq!(applied.status, Status::Installed);
    assert_installed(&folder, SKILL_A, COMMIT_A);
    assert!(
        !fixture.home.join(".claude").exists(),
        "a project install leaves the home folder alone"
    );
    assert_eq!(
        fixture
            .destination(&review, SkillScopeDto::Project, Engine::Claude)
            .state,
        State::Installed
    );
    assert_eq!(
        fixture
            .destination(&review, SkillScopeDto::User, Engine::Claude)
            .state,
        State::Vacant
    );
}

#[test]
fn a_removed_skill_is_offered_again_and_installs_beside_its_archive() {
    let fixture = Fixture::new();
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let folder = fixture.home.join(".claude").join("skills").join("tidy");
    fixture
        .install(Engine::Claude, &review, None, false)
        .unwrap();
    let archive = fixture.remove(&folder, None);

    let row = fixture.destination(&review, SkillScopeDto::User, Engine::Claude);
    assert_eq!(row.state, State::Vacant, "{:?}", row.reason);
    assert!(row.reason.is_none());
    assert_eq!(row.path.as_deref(), Some(fixture.display(&folder).as_str()));
    let again = fixture
        .install(Engine::Claude, &review, None, false)
        .unwrap();
    assert_eq!(again.status, Status::Installed);
    assert_installed(&folder, SKILL_A, COMMIT_A);
    assert_installed(&archive, SKILL_A, COMMIT_A);
    assert_eq!(
        fixture
            .destination(&review, SkillScopeDto::User, Engine::Claude)
            .state,
        State::Installed
    );
}

#[test]
fn after_a_removal_a_folder_put_there_by_someone_else_is_still_refused() {
    let fixture = Fixture::new();
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let folder = fixture.home.join(".agents/skills/tidy");
    fixture
        .install(Engine::Codex, &review, None, false)
        .unwrap();
    fixture.remove(&folder, None);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("SKILL.md"), "my own skill\n").unwrap();

    let row = fixture.destination(&review, SkillScopeDto::User, Engine::Codex);
    assert_eq!(row.state, State::Unavailable);
    assert_eq!(
        row.reason.as_ref().unwrap().code,
        "OAH_SKILL_ACQUISITION_CHANGED"
    );
    assert_code(
        fixture.install(Engine::Codex, &review, None, false),
        "OAH_SKILL_ACQUISITION_CHANGED",
    );
    assert_eq!(
        fs::read(folder.join("SKILL.md")).unwrap(),
        b"my own skill\n"
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}

#[test]
fn a_removed_project_skill_is_offered_again_in_that_project() {
    let fixture = Fixture::new();
    let project = fixture.root.join("project");
    fs::create_dir(&project).unwrap();
    let id = fixture.open_project(&project);
    let review = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let folder = project.join(".claude/skills/tidy");
    fixture.apply_project(&id, Engine::Claude, &review).unwrap();
    fixture.remove(&folder, Some(&id));

    let row = fixture.destination(&review, SkillScopeDto::Project, Engine::Claude);
    assert_eq!(row.state, State::Vacant, "{:?}", row.reason);
    let again = fixture.apply_project(&id, Engine::Claude, &review).unwrap();
    assert_eq!(again.status, Status::Installed);
    assert_installed(&folder, SKILL_A, COMMIT_A);
}

#[test]
fn a_review_under_another_license_list_names_how_to_review_for_this_place() {
    const FOR_PROJECT: &str = "This review used another license list than this project's. Review the skill again with this project open to install it here.";
    const FOR_USER: &str = "This review used another license list than your user skills, which follow OAH's default list. Review the skill again with no project open to install it here.";
    let fixture = Fixture::new();
    let project = fixture.root.join("project");
    fs::create_dir_all(project.join(".oah")).unwrap();
    fs::write(
        project.join(".oah/config.toml"),
        "[skills.review]\nlicense_allow = [\"MIT\"]\n",
    )
    .unwrap();

    // Reviewed before a project is open, under OAH's default list: fit for the user skills only.
    let plain = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let id = fixture.open_project(&project);
    for row in fixture.destinations(&plain) {
        if row.scope == SkillScopeDto::User {
            assert_eq!(row.state, State::Vacant, "{:?}", row.reason);
            continue;
        }
        let reason = row.reason.unwrap();
        assert_eq!(row.state, State::Unavailable);
        assert_eq!(reason.code, "OAH_SKILL_INSTALL_BLOCKED");
        assert_eq!(reason.message, FOR_PROJECT);
    }
    let refused = fixture
        .apply_project(&id, Engine::Claude, &plain)
        .unwrap_err();
    assert_eq!(refused.code(), "OAH_SKILL_INSTALL_BLOCKED");
    assert_eq!(refused.message(), FOR_PROJECT);
    assert!(!project.join(".claude").exists());

    // Reviewed in the project, under its own list: fit for the project only.
    let scoped = fixture.review(&recorded(COMMIT_A, SKILL_A));
    assert_ne!(scoped.record.id, plain.record.id);
    for row in fixture.destinations(&scoped) {
        if row.scope == SkillScopeDto::Project {
            assert_eq!(row.state, State::Vacant, "{:?}", row.reason);
            continue;
        }
        let reason = row.reason.unwrap();
        assert_eq!(row.state, State::Unavailable);
        assert_eq!(reason.code, "OAH_SKILL_INSTALL_BLOCKED");
        assert_eq!(reason.message, FOR_USER);
        assert_eq!(
            reason.hint.as_deref(),
            Some("Your user skills use OAH's default license list whatever project is open.")
        );
    }
    let refused = fixture
        .install(Engine::Claude, &scoped, None, false)
        .unwrap_err();
    assert_eq!(refused.code(), "OAH_SKILL_INSTALL_BLOCKED");
    assert_eq!(refused.message(), FOR_USER);
    assert!(!fixture.home.join(".claude").exists());
    assert!(!fixture.receipts().exists());
}

#[test]
fn skill_install_and_update_keep_usage_at_zero_until_observed_execution() {
    let fixture = Fixture::new();
    let project = fixture.root.join("project");
    fs::create_dir_all(project.join(".oah")).unwrap();
    let project_id = fixture.open_project(&project);

    let first = fixture.review(&recorded(COMMIT_A, SKILL_A));
    let second = fixture.review(&recorded(COMMIT_B, SKILL_B));
    let user_first =
        fixture.review_at_scope(&recorded(COMMIT_A, SKILL_A), Some(SkillScopeDto::User));
    let user_second =
        fixture.review_at_scope(&recorded(COMMIT_B, SKILL_B), Some(SkillScopeDto::User));

    // Maintenance: install + update BOTH a project skill and a user skill.
    assert_eq!(
        fixture
            .apply_project(&project_id, Engine::Claude, &first)
            .unwrap()
            .status,
        Status::Installed
    );
    assert_eq!(
        fixture
            .ctx(|ctx| {
                app::apply_project_skill(
                    ctx,
                    &ApplyProjectSkillReq {
                        project: project_id.clone(),
                        engine: Engine::Claude,
                        review_id: second.record.id.clone(),
                        expected_review_id: Some(first.record.id.clone()),
                        acknowledge_warnings: false,
                    },
                )
            })
            .unwrap()
            .status,
        Status::Updated
    );
    assert_eq!(
        fixture
            .install(Engine::Codex, &user_first, None, false)
            .unwrap()
            .status,
        Status::Installed
    );
    assert_eq!(
        fixture
            .install(Engine::Codex, &user_second, Some(&user_first), false)
            .unwrap()
            .status,
        Status::Updated
    );

    // Also add an unobservable OpenCode skill in the project to verify covered-zero vs unavailable.
    let passive_skill = project.join(".opencode/skills/passive");
    fs::create_dir_all(&passive_skill).unwrap();
    fs::write(
        passive_skill.join("SKILL.md"),
        "---\nname: passive\ndescription: Unobserved OpenCode skill.\n---\n",
    )
    .unwrap();

    // Installed-but-never-called Claude/Codex items MUST stay at covered 0 (Unused), while
    // unobservable OpenCode skills MUST report usage = None (unavailable).
    let rows = fixture
        .ctx(|ctx| app::skills_installed_enriched(ctx, Empty {}))
        .unwrap();
    assert_eq!(rows.len(), 3);
    let proj_row = rows
        .iter()
        .find(|r| r.skill.scope == SkillScopeDto::Project && r.skill.name == "tidy")
        .unwrap();
    let user_row = rows
        .iter()
        .find(|r| r.skill.scope == SkillScopeDto::User && r.skill.name == "tidy")
        .unwrap();
    let passive_row = rows.iter().find(|r| r.skill.name == "passive").unwrap();
    assert_ne!(proj_row.meta_key, user_row.meta_key);
    for row in [proj_row, user_row] {
        let usage = row.usage.as_ref().expect("observable skill usage present");
        assert_eq!(
            usage.count, 0,
            "maintenance install/update must not fabricate usage for {}",
            row.skill.location
        );
        assert!(usage.last_used_at.is_none());
    }
    assert!(
        passive_row.usage.is_none(),
        "unobservable OpenCode skill must report unavailable usage, got {:?}",
        passive_row.usage
    );

    // Real production execution event via packet_render::stage_plans selects the project copy of
    // `tidy` and increments ONLY that installation's usage count end-to-end.
    let state = project.join(".git/oah");
    fs::create_dir_all(&state).unwrap();
    fs::write(
        project.join(".oah/config.toml"),
        "[stages]\ninitial = \"claude\"\n\n[skills]\ntelemetry = true\nrules = [{ skill = \"tidy\", kinds = [\"implementation\"], stages = [\"initial\"], reason = \"tidy check\" }]\n",
    )
    .unwrap();
    let plan = fixture
        .ctx(|ctx| {
            oah_core::packet_render::stage_plans(
                ctx,
                &project,
                &state,
                &["src/lib.rs"],
                oah_core::packet_render::StagePlanOptions {
                    kind: Some("implementation"),
                    no_rerank: true,
                    ..Default::default()
                },
                |_| {},
            )
        })
        .unwrap();
    assert!(
        plan.stages[0].skills.iter().any(|s| s.id == "tidy"),
        "expected stage_plans to select tidy, got {:?}",
        plan.stages[0].skills
    );

    let after = fixture
        .ctx(|ctx| app::skills_installed_enriched(ctx, Empty {}))
        .unwrap();
    let used = after
        .iter()
        .find(|r| r.meta_key == proj_row.meta_key)
        .unwrap();
    let unused = after
        .iter()
        .find(|r| r.meta_key == user_row.meta_key)
        .unwrap();
    let passive_after = after
        .iter()
        .find(|r| r.meta_key == passive_row.meta_key)
        .unwrap();
    assert_eq!(used.usage.as_ref().unwrap().count, 1);
    assert!(used.usage.as_ref().unwrap().last_used_at.is_some());
    assert_eq!(unused.usage.as_ref().unwrap().count, 0);
    assert!(unused.usage.as_ref().unwrap().last_used_at.is_none());
    assert!(passive_after.usage.is_none());
}
