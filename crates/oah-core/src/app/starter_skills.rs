use super::Ctx;
use crate::error::{Error, UserSkillError};
use crate::fsx::skill_publish::{Engine, SkillLeaf, StarterSkillStatus, UserRoot};
use crate::paths;
use serde::{Deserialize, Serialize};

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
    files: &'static [(&'static str, &'static [u8])],
}

const LICENSE: &[u8] = bundled_file!("LICENSE");
const STARTER_SKILLS: &[StarterSkill] = &[
    StarterSkill {
        name: "diagnosing-bugs",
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
        root.install_starter(req.engine, &leaf, skill.files)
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
    use std::fs;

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
