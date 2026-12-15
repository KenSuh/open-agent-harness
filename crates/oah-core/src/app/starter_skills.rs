use super::Ctx;
use crate::error::{Error, UserSkillError};
use crate::fsx::Fingerprint;
use crate::fsx::skill_publish::{BundledPreview, Engine, SkillLeaf, StarterSkillStatus, UserRoot};
use crate::paths;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::SystemTime;

macro_rules! bundled_file {
    ($path:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../skills/mattpocock-skills/",
            $path
        ))
    };
}

struct StarterSkill {
    name: &'static str,
    catalog_path: &'static str,
    files: &'static [(&'static str, &'static [u8])],
}

const LICENSE: &[u8] = bundled_file!("LICENSE");
const ITEM: &str = "mattpocock-skills";
const REPOSITORY: &str = "https://github.com/mattpocock/skills";
const COMMIT: &str = "b2fb44151ea2afdfc7a15b5928eff495285e2dc4";
const SUBPATH: &str = "skills";
const SPDX: &str = "MIT";
const MARKER: &str = ".oah-skill.json";
const STARTER_SKILLS: &[StarterSkill] = &[
    StarterSkill {
        name: "diagnosing-bugs",
        catalog_path: "engineering/diagnosing-bugs",
        files: &[
            (
                "SKILL.md",
                bundled_file!("engineering/diagnosing-bugs/SKILL.md"),
            ),
            (
                "agents/openai.yaml",
                bundled_file!("engineering/diagnosing-bugs/agents/openai.yaml"),
            ),
            (
                "scripts/hitl-loop.template.sh",
                bundled_file!("engineering/diagnosing-bugs/scripts/hitl-loop.template.sh"),
            ),
            ("LICENSE", LICENSE),
        ],
    },
    StarterSkill {
        name: "tdd",
        catalog_path: "engineering/tdd",
        files: &[
            ("SKILL.md", bundled_file!("engineering/tdd/SKILL.md")),
            ("tests.md", bundled_file!("engineering/tdd/tests.md")),
            ("mocking.md", bundled_file!("engineering/tdd/mocking.md")),
            (
                "agents/openai.yaml",
                bundled_file!("engineering/tdd/agents/openai.yaml"),
            ),
            ("LICENSE", LICENSE),
        ],
    },
    StarterSkill {
        name: "code-review",
        catalog_path: "engineering/code-review",
        files: &[
            (
                "SKILL.md",
                bundled_file!("engineering/code-review/SKILL.md"),
            ),
            (
                "agents/openai.yaml",
                bundled_file!("engineering/code-review/agents/openai.yaml"),
            ),
            ("LICENSE", LICENSE),
        ],
    },
    StarterSkill {
        name: "writing-for-agents",
        catalog_path: "productivity/writing-for-agents",
        files: &[
            (
                "SKILL.md",
                bundled_file!("productivity/writing-for-agents/SKILL.md"),
            ),
            (
                "SKILL-MECHANICS.md",
                bundled_file!("productivity/writing-for-agents/SKILL-MECHANICS.md"),
            ),
            (
                "agents/openai.yaml",
                bundled_file!("productivity/writing-for-agents/agents/openai.yaml"),
            ),
            ("LICENSE", LICENSE),
        ],
    },
];

impl StarterSkill {
    fn payload(&self) -> Result<BTreeMap<String, Vec<u8>>, UserSkillError> {
        let mut files = self
            .files
            .iter()
            .map(|&(name, data)| (name.to_owned(), data.to_vec()))
            .collect::<BTreeMap<_, _>>();
        let mut provenance = serde_json::to_vec_pretty(&serde_json::json!({
            "kit": "open-agent-harness",
            "item": ITEM,
            "skill": self.catalog_path,
            "repository": REPOSITORY,
            "subpath": format!("{SUBPATH}/{}", self.catalog_path),
            "commit": COMMIT,
            "spdx": SPDX,
            "license_file": "LICENSE",
            "license_sha256": Fingerprint::of(LICENSE).to_hex(),
            "executables": [],
            "installed_at": crate::dto::rfc3339_utc(SystemTime::now()),
        }))
        .map_err(|_| crate::fsx::skill_publish::PublishError::InvalidPayload)?;
        provenance.push(b'\n');
        files.insert(MARKER.to_owned(), provenance);
        Ok(files)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallStarterSkillsReq {
    pub engine: Engine,
}

#[derive(Debug, Serialize)]
pub struct StarterSkillEntry {
    pub name: &'static str,
    pub status: StarterSkillStatus,
}

#[derive(Debug, Serialize)]
pub struct StarterSkillGroup {
    pub engine: Engine,
    pub skills: Vec<StarterSkillEntry>,
}

fn user_root(ctx: &Ctx<'_>) -> Result<UserRoot, UserSkillError> {
    let home = paths::user_home(ctx.env).map_err(|_| UserSkillError::HomeUnverified)?;
    Ok(UserRoot::open(&home)?)
}

pub struct BundledSkill(&'static StarterSkill);

impl BundledSkill {
    pub fn source() -> String {
        format!("{REPOSITORY} @ {COMMIT} ({SPDX})")
    }

    pub fn named(name: &str) -> Option<Self> {
        STARTER_SKILLS
            .iter()
            .find(|skill| skill.name == name)
            .map(Self)
    }

    pub fn plan(&self, ctx: &Ctx<'_>, engines: &[Engine]) -> Result<BundledSkillPlan, Error> {
        ctx.cancel.check()?;
        let home = paths::user_home(ctx.env).map_err(|_| UserSkillError::HomeUnverified)?;
        let root = UserRoot::open(&home).map_err(UserSkillError::from)?;
        let leaf = SkillLeaf::new(self.0.name).map_err(UserSkillError::from)?;
        let preview = root
            .preview_bundled(engines, &leaf)
            .map_err(UserSkillError::from)?;
        let destinations = engines
            .iter()
            .map(|&engine| {
                (
                    engine,
                    home.join(engine.skill_folder())
                        .join("skills")
                        .join(self.0.name),
                )
            })
            .collect();
        Ok(BundledSkillPlan {
            skill: self.0,
            root,
            leaf,
            preview,
            destinations,
        })
    }
}

pub struct BundledSkillPlan {
    skill: &'static StarterSkill,
    root: UserRoot,
    leaf: SkillLeaf,
    preview: BundledPreview,
    destinations: Vec<(Engine, PathBuf)>,
}

impl BundledSkillPlan {
    pub fn destinations(&self) -> &[(Engine, PathBuf)] {
        &self.destinations
    }

    pub fn apply(
        self,
        ctx: &Ctx<'_>,
        mut installed: impl FnMut(&std::path::Path),
    ) -> Result<(), Error> {
        ctx.cancel.check()?;
        let engines: Vec<_> = self
            .destinations
            .iter()
            .map(|(engine, _)| *engine)
            .collect();
        self.root
            .install_bundled(
                &engines,
                &self.leaf,
                &self.preview,
                &self.skill.payload()?,
                |engine| {
                    if let Some((_, path)) = self
                        .destinations
                        .iter()
                        .find(|(target, _)| *target == engine)
                    {
                        installed(path);
                    }
                },
            )
            .map_err(UserSkillError::from)?;
        Ok(())
    }
}

fn group(root: &UserRoot, engine: Engine) -> Result<StarterSkillGroup, UserSkillError> {
    let mut skills = Vec::with_capacity(STARTER_SKILLS.len());
    for skill in STARTER_SKILLS {
        let leaf = SkillLeaf::new(skill.name)?;
        skills.push(StarterSkillEntry {
            name: skill.name,
            status: root.starter_status(engine, &leaf)?,
        });
    }
    Ok(StarterSkillGroup { engine, skills })
}

pub fn starter_skills_status(ctx: &Ctx<'_>) -> Result<Vec<StarterSkillGroup>, Error> {
    let root = user_root(ctx)?;
    Ok(vec![
        group(&root, Engine::Claude)?,
        group(&root, Engine::Codex)?,
    ])
}

pub fn install_starter_skills(
    ctx: &Ctx<'_>,
    req: InstallStarterSkillsReq,
) -> Result<StarterSkillGroup, Error> {
    let root = user_root(ctx)?;
    for skill in STARTER_SKILLS {
        ctx.cancel.check()?;
        let leaf = SkillLeaf::new(skill.name).map_err(UserSkillError::from)?;
        root.install_starter(req.engine, &leaf, &skill.payload()?)
            .map_err(UserSkillError::from)?;
    }
    Ok(group(&root, req.engine)?)
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::app::Session;
    use crate::paths::Env;
    use crate::tasks::{CancelToken, NoProgress};
    use sha1::{Digest, Sha1};
    use std::fs;

    #[test]
    fn starter_payload_matches_the_catalog_pin() {
        let toolkit: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../src/oah/templates/toolkit/upstreams.json"
        ))
        .unwrap();
        let pack = toolkit["bundled"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "mattpocock-skills")
            .unwrap();
        let upstream: serde_json::Value =
            serde_json::from_slice(bundled_file!("UPSTREAM.json")).unwrap();
        for key in ["commit", "repository", "spdx", "subpath"] {
            assert_eq!(pack[key], upstream[key], "{key}");
        }
        assert_ne!(pack["default"], false);
        assert_eq!(pack["spdx"], "MIT");
        assert_eq!(
            BundledSkill::source(),
            format!(
                "{} @ {} ({})",
                pack["repository"].as_str().unwrap(),
                pack["commit"].as_str().unwrap(),
                pack["spdx"].as_str().unwrap(),
            )
        );
        for skill in STARTER_SKILLS {
            let folder = pack["skills"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(serde_json::Value::as_str)
                .find(|path| path.rsplit('/').next() == Some(skill.name))
                .unwrap();
            assert!(pack["support"][folder].is_null());
            assert_eq!(skill.catalog_path, folder);
            assert_eq!(upstream["subpath"], SUBPATH);
            assert_eq!(upstream["license_file"], "LICENSE");
            let payload = skill.payload().unwrap();
            let marker: serde_json::Value = serde_json::from_slice(&payload[MARKER]).unwrap();
            assert_eq!(marker["kit"], "open-agent-harness");
            assert_eq!(marker["item"], pack["name"]);
            assert_eq!(marker["skill"], folder);
            assert_eq!(marker["subpath"], format!("{SUBPATH}/{folder}"));
            assert_eq!(marker["executables"], serde_json::json!([]));
            for key in [
                "repository",
                "commit",
                "spdx",
                "license_file",
                "license_sha256",
            ] {
                assert_eq!(marker[key], upstream[key], "{key}");
            }
            assert!(upstream["notice_files"].as_array().unwrap().is_empty());
            let prefix = format!("{folder}/");
            let files = upstream["files"].as_object().unwrap();
            assert_eq!(
                skill.files.len(),
                1 + files.keys().filter(|key| key.starts_with(&prefix)).count()
            );
            for (path, bytes) in skill.files {
                let source = if *path == "LICENSE" {
                    upstream["license_file"].as_str().unwrap().to_owned()
                } else {
                    format!("{prefix}{path}")
                };
                assert!(
                    !upstream["executables"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|item| item == &source)
                );
                let mut blob = Sha1::new();
                blob.update(format!("blob {}\0", bytes.len()));
                blob.update(bytes);
                let oid: String = blob
                    .finalize()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                assert_eq!(files[&source], oid, "{source}");
            }
        }
    }

    #[test]
    fn bundled_plan_rejects_cancellation_and_a_changed_destination() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let mut env = Env::new(home.clone()).unwrap();
        env.set("HOME", &home);
        env.set("USERPROFILE", &home);
        let session = Session::new(env);
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        let skill = BundledSkill::named("tdd").unwrap();
        let plan = skill.plan(&ctx, &[Engine::Codex]).unwrap();
        cancel.cancel();
        assert!(plan.apply(&ctx, |_| panic!("published")).is_err());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);

        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        let plan = skill.plan(&ctx, &[Engine::Codex]).unwrap();
        fs::create_dir(home.join(".agents")).unwrap();
        let error = plan.apply(&ctx, |_| panic!("published")).unwrap_err();
        assert_eq!(error.to_dto(ctx.env).code, "OAH_SKILL_ACQUISITION_CHANGED");
        assert!(!home.join(".oah").exists());
        assert!(!home.join(".agents/skills").exists());
    }

    #[test]
    fn starter_install_is_engine_scoped_and_preserves_existing_skill_folders() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let mut env = Env::new(home.clone()).unwrap();
        env.set("HOME", &home);
        env.set("USERPROFILE", &home);
        let session = Session::new(env);
        let token = CancelToken::new();
        let ctx = session.ctx(&token, &NoProgress);
        let first = starter_skills_status(&ctx).unwrap();
        assert!(
            first
                .iter()
                .flat_map(|group| &group.skills)
                .all(|skill| skill.status == StarterSkillStatus::Missing)
        );
        assert!(!home.join(".oah").exists());

        let skills = home.join(".agents/skills");
        let existing = skills.join("tdd");
        fs::create_dir_all(&existing).unwrap();
        let custom = b"---\nname: tdd\ndescription: My existing TDD workflow\n---\n";
        fs::write(existing.join("SKILL.md"), custom).unwrap();
        fs::write(skills.join("writing-for-agents"), b"keep this file").unwrap();

        for _ in 0..2 {
            let result = install_starter_skills(
                &ctx,
                InstallStarterSkillsReq {
                    engine: Engine::Codex,
                },
            )
            .unwrap();
            assert_eq!(
                result
                    .skills
                    .iter()
                    .map(|skill| (skill.name, skill.status))
                    .collect::<Vec<_>>(),
                [
                    ("diagnosing-bugs", StarterSkillStatus::Present),
                    ("tdd", StarterSkillStatus::Present),
                    ("code-review", StarterSkillStatus::Present),
                    ("writing-for-agents", StarterSkillStatus::Occupied),
                ]
            );
        }
        assert_eq!(fs::read(existing.join("SKILL.md")).unwrap(), custom);
        assert_eq!(
            fs::read(skills.join("writing-for-agents")).unwrap(),
            b"keep this file"
        );
        assert_eq!(
            fs::read(skills.join("diagnosing-bugs/scripts/hitl-loop.template.sh")).unwrap(),
            bundled_file!("engineering/diagnosing-bugs/scripts/hitl-loop.template.sh")
        );
        assert!(!skills.join("orchestration").exists());
        assert!(!home.join(".claude").exists());
    }
}
