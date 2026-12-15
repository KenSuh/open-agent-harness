use std::ffi::OsString;

use super::{
    EntryKind, Error, Folder, Git, META_LIMIT, OUTPUT_LIMIT, Path, checked_oid, config_pair, fs,
    input_error, line, optional_folder, put, read, records,
};
use crate::project_tools::impact_map_manifest::{
    CONTENT_LIMIT, MAX_RECORDS, check_path, settings::Settings,
};

const PROJECTION_LIMIT: usize = 16 << 20;
const BATCH_OUTPUT_LIMIT: usize = CONTENT_LIMIT + MAX_RECORDS * 96;

pub(in crate::project_tools::impact_map_manifest) struct Committed<'a> {
    git: &'a Git<'a>,
    _repo: tempfile::TempDir,
    objects: Folder,
    object_env: [(OsString, OsString); 1],
    prefix: Vec<OsString>,
    width: usize,
}

impl<'a> Committed<'a> {
    pub(in crate::project_tools::impact_map_manifest) fn open(
        git: &'a Git<'a>,
        rev: &str,
    ) -> Result<Self, Error> {
        let worktree = git.gate.worktree;
        let common = &worktree.common;
        let admin = worktree.admin()?;
        let local = read(common, "config", super::CONFIG_LIMIT)?.unwrap_or_default();
        let system = git.system_files()?;
        let profile = git.profile(&local, &system)?;
        let head = read(&admin, "HEAD", META_LIMIT)?.ok_or(Error::GitFailed)?;
        check_ref(&head, profile.width)?;
        let shallow = read(common, "shallow", super::CONFIG_LIMIT)?;
        let repo = git.private_repo(profile.width, &head, shallow.as_deref())?;
        let dir = repo.path();

        let mut projection = Projection {
            git,
            bytes: PROJECTION_LIMIT,
            entries: MAX_RECORDS,
        };
        projection.file(common, dir, "packed-refs", OUTPUT_LIMIT)?;
        projection.tree(common, dir, "refs", profile.width)?;
        if worktree.common_path != worktree.root.join(".git") {
            for name in ["bisect", "rewritten", "worktree"] {
                if let Some(refs) = optional_folder(&admin, "refs")? {
                    projection.tree(&refs, &dir.join("refs"), name, profile.width)?;
                }
            }
        }
        for name in [
            "ORIG_HEAD",
            "FETCH_HEAD",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "REBASE_HEAD",
            "BISECT_HEAD",
            "AUTO_MERGE",
        ] {
            projection.file(&admin, dir, name, META_LIMIT)?;
        }
        if rev.contains("@{") {
            if let Some(logs) = optional_folder(common, "logs")? {
                let output = dir.join("logs");
                fs::create_dir(&output).map_err(|_| Error::Io)?;
                projection.tree(&logs, &output, "refs", 0)?;
            }
            if let Some(logs) = optional_folder(&admin, "logs")? {
                let output = dir.join("logs");
                fs::create_dir_all(&output).map_err(|_| Error::Io)?;
                projection.file(&logs, &output, "HEAD", OUTPUT_LIMIT)?;
            }
        }
        let flags = if rev.contains("@{") {
            git.tracking_flags(&local)?
        } else {
            Vec::new()
        };
        let prefix = git.prefix(dir, &git.scratch, &flags, false);
        let objects = common.folder("objects").map_err(input_error)?;
        admin.check().map_err(input_error)?;
        git.gate.check()?;
        Ok(Self {
            git,
            _repo: repo,
            objects,
            object_env: git.object_env(),
            prefix,
            width: profile.width,
        })
    }

    pub(in crate::project_tools::impact_map_manifest) fn from_mirror(
        git: &'a Git<'a>,
        mirror: &Folder,
        path: &Path,
        commit: &str,
    ) -> Result<Self, Error> {
        let width = commit.len();
        if !matches!(width, 40 | 64) {
            return Err(Error::GitOutput);
        }
        checked_oid(commit, width)?;
        let repo = git.private_repo(width, format!("{commit}\n").as_bytes(), None)?;
        let prefix = git.prefix(repo.path(), &git.scratch, &[], false);
        let objects = mirror.folder("objects").map_err(input_error)?;
        mirror.check().map_err(input_error)?;
        Ok(Self {
            git,
            _repo: repo,
            objects,
            object_env: [(
                "GIT_OBJECT_DIRECTORY".into(),
                path.join("objects").into_os_string(),
            )],
            prefix,
            width,
        })
    }

    pub(in crate::project_tools::impact_map_manifest) fn resolve(
        &self,
        rev: &str,
    ) -> Result<String, Error> {
        let expression = format!("{rev}^{{commit}}");
        let mut args = self.prefix.clone();
        args.extend(
            [
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &expression,
            ]
            .map(OsString::from),
        );
        self.git.check_objects(&self.objects)?;
        let result = self.git.run_output(
            &args,
            &self.object_env,
            &[],
            super::PROBE_TIMEOUT,
            META_LIMIT,
        )?;
        self.git.check_objects(&self.objects)?;
        if result.status.success() {
            checked_oid(line(&result.stdout)?, self.width)
        } else if result.status.code() == Some(1) && result.stdout.is_empty() {
            Err(Error::BadRef(rev.to_owned()))
        } else {
            Err(Error::GitFailed)
        }
    }

    pub(in crate::project_tools::impact_map_manifest) fn tree(
        &self,
        head: &str,
        settings: &Settings,
    ) -> Result<Vec<u8>, Error> {
        let tree = self.git.repo_command(
            &self.prefix,
            &["ls-tree", "-r", "-z", "--full-tree", head],
            settings.timeout,
            &self.object_env,
        )?;
        self.git.check_objects(&self.objects)?;
        Ok(tree)
    }

    pub(in crate::project_tools::impact_map_manifest) fn blobs(
        &self,
        input: &[u8],
        settings: &Settings,
    ) -> Result<Vec<u8>, Error> {
        if input.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = self.prefix.clone();
        args.extend(["cat-file", "--batch"].map(OsString::from));
        let blobs = self.git.run(
            &args,
            &self.object_env,
            input,
            settings.timeout,
            BATCH_OUTPUT_LIMIT,
        )?;
        self.git.check_objects(&self.objects)?;
        Ok(blobs)
    }

    pub(in crate::project_tools::impact_map_manifest) fn history(
        &self,
        head: &str,
        settings: &Settings,
    ) -> Result<Vec<u8>, Error> {
        let history = self.git.history(
            &self.prefix,
            head,
            settings.history_limit,
            settings.timeout,
            &self.object_env,
        )?;
        self.git.check_objects(&self.objects)?;
        Ok(history)
    }
}

impl Git<'_> {
    fn tracking_flags(&self, local: &[u8]) -> Result<Vec<String>, Error> {
        let parsed = self.parse_config(local)?;
        let mut remaining = META_LIMIT;
        let mut flags = Vec::new();
        for entry in records(&parsed)? {
            let (key, value) = config_pair(entry);
            if matches!(key, "remote.pushdefault" | "push.default")
                || key.starts_with("branch.")
                    && [".remote", ".merge", ".pushremote"]
                        .iter()
                        .any(|suffix| key.ends_with(suffix))
                || key.starts_with("remote.")
                    && [".fetch", ".push"]
                        .iter()
                        .any(|suffix| key.ends_with(suffix))
            {
                let flag = format!("{key}={value}");
                remaining = remaining.checked_sub(flag.len() + 8).ok_or(Error::Limit)?;
                flags.push(flag);
            }
        }
        Ok(flags)
    }
}

struct Projection<'a> {
    git: &'a Git<'a>,
    bytes: usize,
    entries: usize,
}

impl Projection<'_> {
    fn file(
        &mut self,
        source: &Folder,
        dest: &Path,
        name: &str,
        limit: usize,
    ) -> Result<(), Error> {
        if let Some(bytes) = read(source, name, limit.min(self.bytes))? {
            self.bytes -= bytes.len();
            put(dest, name, Some(&bytes))?;
        }
        Ok(())
    }

    fn tree(
        &mut self,
        source: &Folder,
        dest: &Path,
        name: &str,
        ref_width: usize,
    ) -> Result<(), Error> {
        if let Some(source) = optional_folder(source, name)? {
            let dest = dest.join(name);
            fs::create_dir_all(&dest).map_err(|_| Error::Io)?;
            self.copy_entries(&source, &dest, "", ref_width)?;
        }
        Ok(())
    }

    fn copy_entries(
        &mut self,
        source: &Folder,
        dest: &Path,
        relative: &str,
        ref_width: usize,
    ) -> Result<(), Error> {
        self.git.gate.remaining()?;
        let listing = source.list(self.entries).map_err(input_error)?;
        if listing.truncated {
            return Err(Error::Limit);
        }
        self.entries -= listing.entries.len();
        for entry in listing.entries {
            self.git.gate.remaining()?;
            let name = &entry.name;
            if name.ends_with(".lock") {
                continue;
            }
            let path = format!("{relative}{name}");
            check_path(&path)?;
            match entry.kind {
                EntryKind::Folder => {
                    let child = source.working_folder(name).map_err(input_error)?;
                    let target = dest.join(name);
                    fs::create_dir_all(&target).map_err(|_| Error::Io)?;
                    self.copy_entries(&child, &target, &format!("{path}/"), ref_width)?;
                }
                EntryKind::File if ref_width == 0 => self.file(source, dest, name, OUTPUT_LIMIT)?,
                EntryKind::File => {
                    let bytes = read(source, name, META_LIMIT.min(self.bytes))?
                        .ok_or(Error::ChangedDuringCapture)?;
                    check_ref(&bytes, ref_width)?;
                    self.bytes -= bytes.len();
                    put(dest, name, Some(&bytes))?;
                }
                EntryKind::Other => return Err(Error::UnsafePath),
            }
        }
        source.check().map_err(input_error)
    }
}

fn check_ref(bytes: &[u8], width: usize) -> Result<(), Error> {
    let text = line(bytes)?;
    if let Some(reference) = text.strip_prefix("ref: ") {
        if !reference.starts_with("refs/") {
            return Err(Error::GitOutput);
        }
        check_path(reference)?;
    } else {
        checked_oid(text, width)?;
    }
    Ok(())
}
