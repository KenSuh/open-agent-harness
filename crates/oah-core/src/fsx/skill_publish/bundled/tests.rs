use super::*;
use crate::fsx::skill_publish::native::Selection;
use std::collections::BTreeMap;
use std::fs;
use std::io;

const BOTH: [Engine; 2] = [Engine::Claude, Engine::Codex];

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    leaf: SkillLeaf,
    files: Payload,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap().join("home");
        fs::create_dir(&home).unwrap();
        Self {
            _temp: temp,
            home,
            leaf: SkillLeaf::new("fixture").unwrap(),
            files: BTreeMap::from([
                ("SKILL.md".to_owned(), b"starter".to_vec()),
                ("notes/details.txt".to_owned(), b"nested file".to_vec()),
            ]),
        }
    }

    fn pin(&self) -> Dir {
        Selection::open(&self.home).unwrap().1
    }

    fn target(&self, engine: Engine) -> PathBuf {
        self.home
            .join(engine.skill_folder())
            .join("skills")
            .join(&self.leaf.0)
    }

    fn stages(&self) -> Vec<PathBuf> {
        fs::read_dir(self.home.join(".oah/user-skills-v1"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.file_name().unwrap() != "writer.lock")
            .collect()
    }

    fn attempt(&self, step: impl FnMut(Step, Engine, &Path) -> Result<()>) -> Result<()> {
        let home = self.pin();
        let approved = preview(&home, &BOTH, &self.leaf)?;
        install_with(&home, &BOTH, &self.leaf, &approved, &self.files, step)
    }
}

fn denied() -> PublishError {
    PublishError::Io(io::ErrorKind::PermissionDenied.into())
}

#[test]
fn failures_preparing_or_publishing_either_target_remove_only_their_own_entries() {
    for failing_step in [Step::BeforePrepare, Step::BeforeMove] {
        for failed in BOTH {
            let f = Fixture::new();
            let error = f
                .attempt(|step, engine, _| {
                    if step == Step::BeforePrepare {
                        assert!(!f.target(Engine::Claude).exists());
                    }
                    if step == Step::BeforeMove && engine == Engine::Claude {
                        let drafts = f.stages();
                        assert_eq!(drafts.len(), 2);
                        for draft in drafts {
                            assert_eq!(fs::read(draft.join("SKILL.md"))?, b"starter");
                            assert_eq!(fs::read(draft.join("notes/details.txt"))?, b"nested file");
                        }
                        for engine in BOTH {
                            assert!(f.target(engine).parent().unwrap().is_dir());
                            assert!(!f.target(engine).exists());
                        }
                    }
                    if step == failing_step && engine == failed {
                        Err(denied())
                    } else {
                        Ok(())
                    }
                })
                .unwrap_err();
            assert!(
                matches!(&error, PublishError::AtDestination { path, cause }
                if path == &f.target(failed) && matches!(cause.as_ref(), PublishError::Io(_))),
                "{error}"
            );
            assert!(f.stages().is_empty());
            for engine in BOTH {
                assert!(!f.home.join(engine.skill_folder()).exists());
            }
            f.attempt(|_, _, _| Ok(())).unwrap();
            for engine in BOTH {
                assert_eq!(
                    fs::read(f.target(engine).join("SKILL.md")).unwrap(),
                    b"starter"
                );
            }
        }
    }
}

#[test]
fn late_destination_and_parent_races_are_changed_and_foreign_entries_survive() {
    for is_parent_race in [true, false] {
        let f = Fixture::new();
        let claude = f.target(Engine::Claude);
        let codex = f.target(Engine::Codex);
        let point = if is_parent_race {
            Step::BeforePrepare
        } else {
            Step::BeforeMove
        };
        let raced_path = if is_parent_race {
            f.home.join(".agents")
        } else {
            codex.clone()
        };
        let error = f
            .attempt(|step, engine, _| {
                if step == point && engine == Engine::Codex {
                    fs::create_dir(&raced_path)?;
                    fs::write(raced_path.join("keep"), "foreign")?;
                }
                Ok(())
            })
            .unwrap_err();
        assert!(
            matches!(&error, PublishError::AtDestination { path, cause }
            if path == &raced_path && matches!(cause.as_ref(), PublishError::Changed)),
            "{error}"
        );
        assert_eq!(fs::read(raced_path.join("keep")).unwrap(), b"foreign");
        assert!(!claude.exists());
        assert!(f.stages().is_empty());
        if !is_parent_race {
            assert!(matches!(preview(&f.pin(), &BOTH, &f.leaf),
                Err(PublishError::AtDestination { path, cause })
                    if path == codex && matches!(cause.as_ref(), PublishError::Occupied)));
        }
    }
}

#[test]
fn post_move_error_reports_the_live_path_and_a_vacant_target_can_retry() {
    for failed in BOTH {
        let f = Fixture::new();
        let error = f
            .attempt(|step, engine, _| {
                if step == Step::AfterMove && engine == failed {
                    Err(denied())
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
        assert!(
            matches!(&error, PublishError::BundledRecovery { published, retained, cause }
            if published == &[(failed, f.target(failed))] && retained.is_empty()
                && matches!(cause.as_ref(), PublishError::MovedUnverified { path } if path == &f.target(failed))),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains("Inspect that path before retrying this target")
        );
        assert_eq!(
            fs::read(f.target(failed).join("SKILL.md")).unwrap(),
            b"starter"
        );
        assert!(f.stages().is_empty());
        let vacant = [if failed == Engine::Claude {
            Engine::Codex
        } else {
            Engine::Claude
        }];
        let home = f.pin();
        let approved = preview(&home, &vacant, &f.leaf).unwrap();
        install(&home, &vacant, &f.leaf, &approved, &f.files).unwrap();
        assert_eq!(
            fs::read(f.target(vacant[0]).join("SKILL.md")).unwrap(),
            b"starter"
        );
    }
}

#[test]
fn rollback_preserves_an_edited_published_copy_and_names_its_target() {
    let f = Fixture::new();
    let claude = f.target(Engine::Claude);
    let error = f
        .attempt(|step, engine, _| {
            if step == Step::BeforeMove && engine == Engine::Codex {
                fs::write(claude.join("SKILL.md"), b"my edits")?;
                return Err(denied());
            }
            Ok(())
        })
        .unwrap_err();
    assert!(
        matches!(&error, PublishError::BundledRecovery { published, retained, .. }
        if published == &[(Engine::Claude, claude.clone())] && retained.is_empty()),
        "{error}"
    );
    assert_eq!(fs::read(claude.join("SKILL.md")).unwrap(), b"my edits");
    assert!(!f.target(Engine::Codex).exists());
    assert!(f.stages().is_empty());
}

#[test]
fn refuses_to_publish_or_clean_a_replaced_stage() {
    let f = Fixture::new();
    let replaced = f.home.join("original-stage");
    let home = f.pin();
    let engines = [Engine::Codex];
    let approved = preview(&home, &engines, &f.leaf).unwrap();
    let error = install_with(
        &home,
        &engines,
        &f.leaf,
        &approved,
        &f.files,
        |step, _, _| {
            if step == Step::BeforeMove {
                let [stage]: [PathBuf; 1] = f.stages().try_into().unwrap();
                fs::rename(&stage, &replaced)?;
                fs::create_dir(&stage)?;
                fs::write(stage.join("SKILL.md"), b"another copy")?;
            }
            Ok(())
        },
    )
    .unwrap_err();
    let [replacement]: [PathBuf; 1] = f.stages().try_into().unwrap();
    assert!(
        matches!(&error, PublishError::BundledRecovery { published, retained, .. }
        if published.is_empty() && retained == std::slice::from_ref(&replacement)),
        "{error}"
    );
    assert_eq!(
        fs::read(replacement.join("SKILL.md")).unwrap(),
        b"another copy"
    );
    assert_eq!(fs::read(replaced.join("SKILL.md")).unwrap(), b"starter");
    assert!(!f.target(Engine::Codex).exists());
}

#[test]
fn rejects_nonportable_payload_paths_before_creating_state() {
    for bad in [
        "../fixture",
        "NUL.txt",
        "skill.md",
        "dir\\file",
        "SKILL.md/nested",
    ] {
        let mut f = Fixture::new();
        f.files.insert(bad.to_owned(), vec![0]);
        assert!(matches!(
            f.attempt(|_, _, _| Ok(())),
            Err(PublishError::InvalidPayload)
        ));
        assert_eq!(fs::read_dir(&f.home).unwrap().count(), 0, "{bad}");
    }
}

#[test]
fn refuses_path_links_and_preserves_the_target_of_the_link() {
    for part in [".oah", ".claude", ".agents"] {
        let f = Fixture::new();
        let outside = f.home.with_file_name("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"outside").unwrap();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        std::os::unix::fs::symlink(&outside, f.home.join(part)).unwrap();
        #[cfg(windows)]
        junction::create(&outside, f.home.join(part)).unwrap();
        assert!(
            matches!(f.attempt(|_, _, _| Ok(())), Err(PublishError::UnsafePath)),
            "{part}"
        );
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"outside");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&f.home).unwrap().count(), 1);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn ancestor_permissions_are_checked_above_home_and_again_at_apply() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    let ancestor = f.home.parent().unwrap();
    let set_mode = |mode| fs::set_permissions(ancestor, fs::Permissions::from_mode(mode)).unwrap();
    let root = f.pin();
    let approved = preview(&root, &BOTH, &f.leaf).unwrap();
    set_mode(0o770);
    for error in [
        preview(&root, &BOTH, &f.leaf).unwrap_err(),
        install(&root, &BOTH, &f.leaf, &approved, &f.files).unwrap_err(),
    ] {
        assert!(
            matches!(&error, PublishError::UntrustedDirectory(detail) if detail.path() == ancestor),
            "{error}"
        );
        assert!(error.to_string().contains("other users can rename"));
    }
    assert_eq!(fs::read_dir(&f.home).unwrap().count(), 0);
    set_mode(0o1777);
    assert!(preview(&root, &BOTH, &f.leaf).is_ok());
    set_mode(0o700);
    let agent = f.home.join(".agents");
    fs::create_dir(&agent).unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o1777)).unwrap();
    assert!(matches!(preview(&root, &BOTH, &f.leaf),
        Err(PublishError::UntrustedDirectory(detail)) if detail.path() == agent));
    assert!(!f.home.join(".oah").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn granting_acl_on_a_home_ancestor_refuses_publication() {
    use std::process::Command;

    let f = Fixture::new();
    let ancestor = f.home.parent().unwrap();
    let result = Command::new("/bin/chmod")
        .args(["+a", "group:everyone allow add_file"])
        .arg(ancestor)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let error = preview(&f.pin(), &BOTH, &f.leaf).unwrap_err();
    assert!(
        matches!(&error, PublishError::UntrustedDirectory(detail) if detail.path() == ancestor),
        "{error}"
    );
    assert!(error.to_string().contains("access control list"), "{error}");
    assert_eq!(fs::read_dir(&f.home).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn inherited_windows_grant_refuses_a_destination_before_state_creation() {
    use std::process::Command;

    let f = Fixture::new();
    let parent = f.home.join(".agents");
    fs::create_dir(&parent).unwrap();
    let system = PathBuf::from(std::env::var_os("SYSTEMROOT").unwrap());
    let result = Command::new(system.join("System32/icacls.exe"))
        .arg(&parent)
        .args(["/grant", "*S-1-1-0:(OI)(CI)(IO)RX"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let error = preview(&f.pin(), &BOTH, &f.leaf).unwrap_err();
    assert!(
        matches!(&error, PublishError::UntrustedDirectory(detail) if detail.path() == parent),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("access list admits someone else"),
        "{error}"
    );
    assert!(!f.home.join(".oah").exists());
    assert!(!f.target(Engine::Codex).exists());
}
