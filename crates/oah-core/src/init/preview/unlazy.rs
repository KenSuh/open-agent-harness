use std::path::Path;

use crate::{
    gates::tools::{PINNED_COMMIT, pinned_scripts_with},
    init::{
        FilePlanError,
        plan_files::{read_user, resolved_path},
        render::{UnlazyFact, preview::metadata},
    },
    paths::{self, Env},
};

use super::PreviewError;

const OVERRIDE: &str = "OAH_UNLAZY_DIR";
const PRIMARY: &str = ".agents/skills/unlazy";
const SECONDARY: &str = ".claude/skills/unlazy";
const CHECK: &str = "scripts/gate-check.mjs";

fn fact(action: &str, note: String) -> UnlazyFact {
    UnlazyFact {
        action: action.into(),
        note,
        backup: String::new(),
        digest: String::new(),
        runs: Vec::new(),
    }
}

fn occupied(path: &str) -> UnlazyFact {
    fact(
        "blocked",
        format!(
            "OAH_INIT_UNLAZY_EXISTS: an existing directory at {} cannot be replaced. Remove it yourself, then rerun oah init --with-unlazy",
            metadata(path)
        ),
    )
}

pub(super) fn plan(env: &Env, root: &Path) -> Result<(UnlazyFact, bool), PreviewError> {
    let [primary, secondary] = match [PRIMARY, SECONDARY].map(|path| resolved_path(root, path)) {
        [Ok(primary), Ok(secondary)] => [primary, secondary],
        [Err(error), _] | [_, Err(error)] => {
            return Ok((fact("blocked", error.to_string()), false));
        }
    };
    let target = root.join(&primary);
    let override_ = env.non_empty(OVERRIDE);
    let candidates = if let Some(value) = override_ {
        vec![env.cwd().join(value)]
    } else {
        let mut candidates = vec![target.clone(), root.join(&secondary)];
        let home = paths::user_home(env).map_err(|_| PreviewError::storage())?;
        candidates.extend([home.join(PRIMARY), home.join(SECONDARY)]);
        candidates
    };
    let mut wrong_copy = None;
    for folder in candidates {
        let local = folder.strip_prefix(root).ok().and_then(Path::to_str);
        let folder = if let Some(local) = local {
            root.join(resolved_path(root, local)?)
        } else {
            folder
        };
        let local = folder.strip_prefix(root).ok().and_then(Path::to_str);
        let found = if let Some(relative) = local {
            read_user(root, &format!("{relative}/{CHECK}"))?.is_some()
        } else {
            folder.join(CHECK).is_file()
        };
        if !found {
            continue;
        }
        let folder = paths::canonical_folder(&folder).map_err(|_| FilePlanError::Read)?;
        let mut read_error = None;
        let pinned = pinned_scripts_with(env, &folder, |name| {
            if let Some(relative) = local {
                match read_user(root, &format!("{relative}/{name}")) {
                    Ok(data) => data,
                    Err(error) => {
                        read_error = Some(error);
                        None
                    }
                }
            } else {
                crate::fsx::read_regular_optional(&folder.join(name))
                    .ok()
                    .flatten()
                    .map(|(bytes, _)| bytes)
            }
        })
        .is_ok();
        if let Some(error) = read_error {
            return Err(error.into());
        }
        if pinned {
            let shown = if folder == target && primary != PRIMARY {
                format!("{PRIMARY} -> {}", metadata(&primary))
            } else {
                metadata(&folder.to_string_lossy())
            };
            return Ok((
                fact(
                    "present",
                    format!(
                        "{shown} is the pinned commit {}, with matching file digests",
                        &PINNED_COMMIT[..12]
                    ),
                ),
                folder == target,
            ));
        }
        const WHY: &str = "its commit or script digests do not match the pin";
        if override_.is_some() {
            return Ok((
                fact(
                    "blocked",
                    format!(
                        "{OVERRIDE} names {}, which is not the pinned unlazy ({WHY}). Clear {OVERRIDE}, then run oah init --with-unlazy again",
                        metadata(&folder.to_string_lossy())
                    ),
                ),
                false,
            ));
        }
        if let Some(path) = local.filter(|path| *path == primary || *path == secondary) {
            return Ok((occupied(path), false));
        }
        wrong_copy = Some(format!(
            "your copy at {} is not the pinned one ({WHY}); init installs the pinned project copy into {PRIMARY}, which oah uses first",
            metadata(&folder.to_string_lossy())
        ));
        break;
    }
    if override_.is_some() {
        return Ok((
            fact(
                "blocked",
                format!(
                    "{OVERRIDE} is set but names no unlazy ({OVERRIDE} has no {CHECK}). Clear {OVERRIDE}, then run oah init --with-unlazy again"
                ),
            ),
            false,
        ));
    }
    if wrong_copy.is_none() && target.symlink_metadata().is_ok() {
        return Ok((occupied(PRIMARY), false));
    }
    let note = wrong_copy.unwrap_or_else(|| {
        let shown = if primary == PRIMARY {
            primary
        } else {
            format!("{PRIMARY} -> {}", metadata(&primary))
        };
        format!(
            "downloads unlazy into {shown} at commit {}",
            &PINNED_COMMIT[..12]
        )
    });
    let mut plan = fact("install", note);
    const GIT: &str = "git -c user.name=oah -c user.email=oah@invalid -c core.logAllRefUpdates=false -c init.templateDir= -c core.hooksPath=.git/oah-no-hooks -C <git common dir>/oah/staging/<run>";
    plan.runs = vec![
        format!("{GIT} clone --quiet https://github.com/Leonxlnx/unlazy.git ."),
        format!("{GIT} --git-dir=.git --work-tree=. checkout --quiet --detach {PINNED_COMMIT}"),
    ];
    Ok((plan, true))
}
