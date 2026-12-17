use super::{AuthorityError, Git, GitRefReader, METADATA_LIMIT, REGISTRY, object_id, valid_branch};
use crate::paths::Env;
use std::path::Path;

const MAX_BRANCHES: usize = 256;
const REF_LIST_LIMIT: usize = 256 * 1024;
const HEADS: &str = "refs/heads/";

pub(in crate::design_records) fn head_ref(env: &Env, root: &Path) -> Option<String> {
    let git = Git::new(env, root, "HEAD").ok()?;
    let output = git
        .run(&["symbolic-ref", "--quiet", "HEAD"], METADATA_LIMIT, None)
        .ok()?;
    let reference = std::str::from_utf8(&output).ok()?.trim();
    reference.starts_with(HEADS).then(|| reference.to_owned())
}

#[derive(Clone)]
pub(in crate::design_records) struct BranchTip {
    pub(in crate::design_records) reference: String,
    commit: String,
}

impl BranchTip {
    pub(in crate::design_records) fn open_registry(
        &self,
        env: &Env,
        root: &Path,
    ) -> Result<GitRefReader, AuthorityError> {
        self.open(env, root, REGISTRY)
    }

    pub(in crate::design_records) fn open_project(
        &self,
        env: &Env,
        root: &Path,
        project: &str,
    ) -> Result<GitRefReader, AuthorityError> {
        self.open(env, root, &format!("{REGISTRY}/{project}"))
    }

    fn open(&self, env: &Env, root: &Path, prefix: &str) -> Result<GitRefReader, AuthorityError> {
        let git = Git::new(env, root, &self.reference)?;
        GitRefReader::open_commit(git, &self.commit, prefix)
    }
}

pub(in crate::design_records) fn local_branches(
    env: &Env,
    root: &Path,
) -> Result<Vec<BranchTip>, AuthorityError> {
    let git = Git::new(env, root, HEADS)?;
    let count = format!("--count={}", MAX_BRANCHES + 1);
    let output = git.run(
        &[
            "for-each-ref",
            &count,
            "--sort=refname",
            "--format=%(refname)%09%(objectname)",
            "--",
            HEADS,
        ],
        REF_LIST_LIMIT,
        None,
    )?;
    let invalid = || git.unavailable("git for-each-ref returned invalid branch data");
    let output = std::str::from_utf8(&output).map_err(|_| invalid())?;
    let mut branches = Vec::new();
    for line in output.lines() {
        if branches.len() == MAX_BRANCHES {
            return Err(git.unavailable(format!("more than {MAX_BRANCHES} local branches")));
        }
        let (reference, commit) = line
            .split_once('\t')
            .filter(|(name, _)| valid_branch(name))
            .ok_or_else(invalid)?;
        let commit = object_id(commit.as_bytes()).ok_or_else(invalid)?;
        branches.push(BranchTip {
            reference: reference.into(),
            commit: commit.into(),
        });
    }
    Ok(branches)
}
