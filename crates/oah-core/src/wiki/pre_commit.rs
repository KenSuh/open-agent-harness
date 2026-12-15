use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use num_bigint::BigUint;

use super::{JOURNAL, LintConfig, WikiError, git_path, lint, log, markdown};
use crate::intent::python_space;
use crate::paths::{self, Env};
use crate::proc::{self, Output, Run};

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const GIT_OUTPUT_LIMIT: usize = 64 * 1024 * 1024;
const BATCH_INPUT_LIMIT: usize = 128 * 1024;

type Blobs<'a> = BTreeMap<&'a [u8], Vec<u8>>;

#[derive(Default)]
pub struct Verdict {
    pub blocked: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn check(env: &Env) -> Result<Verdict, WikiError> {
    let cwd = env.cwd();
    let root = git_path(env, cwd, &["rev-parse", "--show-toplevel"])?.ok_or_else(|| {
        WikiError::environment(
            "OAH_NOT_A_REPO",
            format!("{} is not inside a git repository", cwd.display()),
        )
    })?;
    let common = git_path(
        env,
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?
    .ok_or_else(|| {
        WikiError::environment(
            "OAH_NOT_A_REPO",
            format!("cannot find the git common directory of {}", root.display()),
        )
    })?;
    let settings = LintConfig::load(&root)?;
    let state = env
        .non_empty("OAH_STATE_DIR")
        .map_or_else(|| common.join("oah"), |value| cwd.join(value));
    if state.join("wiki").join(JOURNAL).exists() {
        return Ok(Verdict {
            blocked: vec!["OAH_WIKI_RECOVERY_PENDING: an interrupted wiki rollover is pending; run `oah wiki recover`, stage the result, then commit again".into()],
            warnings: vec![],
        });
    }

    let executable = paths::find_git(env)
        .map_err(|_| WikiError::environment("OAH_GIT_MISSING", "git was not found on PATH"))?;
    let git = Git {
        env,
        executable: &executable,
        root: &root,
    };
    let prefix = settings.dir.replace('\\', "/");
    let prefix = prefix.trim_matches('/');
    let head = git
        .run(&["rev-parse", "--verify", "--quiet", "HEAD"])?
        .status
        .success();
    let mut args = vec!["diff", "--cached", "--name-status", "-z", "--no-renames"];
    if head {
        args.push("HEAD");
    }
    args.extend(["--", prefix]);
    let changes = git.read(&args)?;
    if changes.is_empty() {
        return Ok(Verdict::default());
    }

    let head_files = if head {
        git.read(&["ls-tree", "-r", "-z", "--name-only", "HEAD", "--", prefix])?
    } else {
        Vec::new()
    };
    let staged_files = git.read(&["ls-files", "-z", "--cached", "--", prefix])?;
    let head_blobs = git.blobs("HEAD", &head_files)?;
    let staged_blobs = git.blobs("", &staged_files)?;

    let mut verdict = Verdict::default();
    let mut added_archive = false;
    let mut changes = paths_in(&changes);
    while let (Some(status), Some(path)) = (changes.next(), changes.next()) {
        let status = status[0];
        let rel = relative_name(prefix, path);
        let name = path_name(path);
        if log::archive_digits(&rel).is_some() {
            if status == b'A' {
                added_archive = true;
            } else {
                verdict.blocked.push(format!("OAH_WIKI_COMMIT_BLOCKED: {name} is an archived log and must never change; restore it with `git restore --staged --worktree -- {name}`"));
            }
        }
        if rel.starts_with("raw/") && status != b'A' {
            verdict.blocked.push(format!("OAH_WIKI_COMMIT_BLOCKED: {name} is an imported source under raw/, which is append-only; restore it with `git restore --staged --worktree -- {name}` and add a new file instead"));
        }
        if matches!(status, b'A' | b'M' | b'T')
            && !valid_utf8(staged_blobs.get(path))
            && (status == b'A' || valid_utf8(head_blobs.get(path)))
        {
            verdict.blocked.push(format!("OAH_WIKI_COMMIT_BLOCKED: {name} has bytes that are not valid UTF-8 (or encode surrogates); save it as UTF-8 and stage it again"));
        }
    }

    let log_path = format!("{prefix}/log.md");
    let staged_log = staged_blobs.get(log_path.as_bytes());
    if let Some(head_log) = head_blobs.get(log_path.as_bytes())
        && staged_log.is_none_or(|log| log.len() < head_log.len())
    {
        let problem = match staged_log.filter(|_| added_archive) {
            None => Some(format!(
                "{log_path} got shorter but no new log archive is staged; use `oah wiki rollover` to move old entries, or restore the removed entries"
            )),
            Some(staged_log) => {
                lost_entries(prefix, (&head_blobs, head_log), (&staged_blobs, staged_log))
            }
        };
        if let Some(problem) = problem {
            verdict
                .blocked
                .push(format!("OAH_WIKI_COMMIT_BLOCKED: {problem}"));
        }
    }

    let broken = |files: &[u8], blobs: &Blobs<'_>| {
        let mut names = lint::Names::new();
        for path in paths_in(files) {
            lint::add_name(&mut names, &relative_name(prefix, path), "");
        }
        for folder in settings.link_roots(&root, env) {
            lint::add_names(&mut names, &folder, "", &lint::files(&folder));
        }
        broken_links(prefix, blobs, &names)
    };
    let before = broken(&head_files, &head_blobs);
    for (key, count) in broken(&staged_files, &staged_blobs) {
        if before.get(&key).is_some_and(|old| *old >= count) {
            continue;
        }
        let (rel, link, certain) = key;
        let line = format!("{prefix}/{rel}: {link} does not resolve");
        if !certain {
            verdict.warnings.push(format!("OAH_WIKI_UNCERTAIN_LINK: {line}; code-or-prose status is uncertain; inspect the candidate and, if prose, create the note or fix the link"));
        } else if settings.block_new_broken_links {
            verdict.blocked.push(format!(
                "OAH_WIKI_COMMIT_BLOCKED: new broken link {line}; create the note or fix the link"
            ));
        } else {
            verdict.warnings.push(format!("OAH_WIKI_NEW_BROKEN_LINKS: {line}; create the note or fix the link (set [wiki] new_broken_links = \"block\" to refuse such commits)"));
        }
    }
    Ok(verdict)
}

fn paths_in(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    raw.split(|byte| *byte == 0).filter(|path| !path.is_empty())
}

fn valid_utf8(blob: Option<&Vec<u8>>) -> bool {
    blob.is_none_or(|data| std::str::from_utf8(data).is_ok())
}

fn relative_name(prefix: &str, path: &[u8]) -> String {
    path_name(path.get(prefix.len() + 1..).unwrap_or_default())
}

fn path_name(path: &[u8]) -> String {
    let mut name = String::new();
    for chunk in path.utf8_chunks() {
        name.push_str(chunk.valid());
        for byte in chunk.invalid() {
            let _ = write!(name, "\\udc{byte:02x}");
        }
    }
    name
}

fn broken_links(
    prefix: &str,
    blobs: &Blobs<'_>,
    names: &lint::Names,
) -> BTreeMap<(String, String, bool), usize> {
    let mut found = BTreeMap::new();
    for (path, data) in blobs {
        let rel = relative_name(prefix, path);
        if lint::without_md(&rel).is_none()
            || matches!(rel.split('/').next(), Some("raw" | "templates"))
            || log::archive_digits(&rel).is_some()
        {
            continue;
        }
        for link in markdown::wikilinks(&String::from_utf8_lossy(data)) {
            if lint::resolve(names, &link.target).next().is_none() {
                *found
                    .entry((rel.clone(), link.raw, link.certain))
                    .or_default() += 1;
            }
        }
    }
    found
}

fn lost_entries(
    prefix: &str,
    (head, head_log): (&Blobs<'_>, &[u8]),
    (staged, staged_log): (&Blobs<'_>, &[u8]),
) -> Option<String> {
    let stream = |blobs: &Blobs<'_>, log_data: &[u8]| -> Result<Vec<u8>, WikiError> {
        let mut archives = BTreeMap::new();
        for (path, bytes) in blobs {
            if let Some(digits) = log::archive_digits(&relative_name(prefix, path)) {
                archives.insert(digits.parse::<BigUint>().expect("ASCII digits"), bytes);
            }
        }
        let mut entries = Vec::new();
        for entry in log::parse_log(log_data, "log.md")?.entries {
            entries.extend_from_slice(&entry.data);
        }
        for (number, bytes) in archives.into_iter().rev() {
            for entry in log::parse_log(bytes, &log::archive_name(&number))?.entries {
                entries.extend_from_slice(&entry.data);
            }
        }
        Ok(entries)
    };
    match stream(head, head_log)
        .and_then(|before| Ok(stream(staged, staged_log)?.ends_with(&before)))
    {
        Ok(true) => None,
        Ok(false) => Some(format!(
            "entries removed from {prefix}/log.md are not in the new archive byte for byte; undo the edit and run `oah wiki rollover` instead"
        )),
        Err(error) => Some(format!(
            "the staged log or an archive does not parse ({error})"
        )),
    }
}

struct Git<'a> {
    env: &'a Env,
    executable: &'a Path,
    root: &'a Path,
}

impl Git<'_> {
    fn failed(&self, action: &str, reason: impl std::fmt::Display) -> WikiError {
        WikiError::environment(
            "OAH_GIT_FAILED",
            format!(
                "git {action} failed in {}: {reason}. Check the repository, then commit again.",
                self.root.display()
            ),
        )
    }

    fn run(&self, args: &[&str]) -> Result<Output, WikiError> {
        proc::run_args_in(
            self.env,
            self.executable,
            args,
            GIT_TIMEOUT,
            GIT_OUTPUT_LIMIT,
            Some(self.root),
            None,
        )
        .map_err(|error| self.failed(args[0], error))
    }

    fn checked(&self, action: &str, output: Output) -> Result<Vec<u8>, WikiError> {
        if output.status.success() {
            return Ok(output.stdout);
        }
        let stderr: String = output.stderr.into_iter().map(char::from).collect();
        Err(self.failed(action, stderr.trim_matches(python_space)))
    }

    fn read(&self, args: &[&str]) -> Result<Vec<u8>, WikiError> {
        self.checked(args[0], self.run(args)?)
    }

    fn blobs<'a>(&self, revision: &str, paths: &'a [u8]) -> Result<Blobs<'a>, WikiError> {
        let mut blobs = BTreeMap::new();
        let mut request = Vec::new();
        let mut names = Vec::new();
        for path in paths_in(paths).filter(|path| {
            !path.contains(&b'\n')
                && [b".md".as_slice(), b".markdown", b".txt", b".canvas"]
                    .iter()
                    .any(|suffix| {
                        path.len()
                            .checked_sub(suffix.len())
                            .is_some_and(|start| path[start..].eq_ignore_ascii_case(suffix))
                    })
        }) {
            if request.len() + revision.len() + path.len() + 2 > BATCH_INPUT_LIMIT
                && !names.is_empty()
            {
                self.read_batch(std::mem::take(&mut request), &names, &mut blobs)?;
                names.clear();
            }
            request.extend_from_slice(revision.as_bytes());
            request.push(b':');
            request.extend_from_slice(path);
            request.push(b'\n');
            names.push(path);
        }
        if !names.is_empty() {
            self.read_batch(request, &names, &mut blobs)?;
        }
        Ok(blobs)
    }

    fn read_batch<'a>(
        &self,
        request: Vec<u8>,
        names: &[&'a [u8]],
        blobs: &mut Blobs<'a>,
    ) -> Result<(), WikiError> {
        let run = Run {
            program: self.executable,
            args: &["cat-file", "--batch"],
            deadline: GIT_TIMEOUT,
            limit: GIT_OUTPUT_LIMIT,
        };
        let output = proc::run_buffered_input(self.env, &run, self.root, request)
            .map_err(|error| self.failed("cat-file", error))?;
        let output = self.checked("cat-file", output)?;
        let malformed = || self.failed("cat-file", "unexpected batch response");
        let mut remaining = output.as_slice();
        for &path in names {
            let end = remaining
                .iter()
                .position(|byte| *byte == b'\n')
                .ok_or_else(malformed)?;
            let (header, rest) = remaining.split_at(end);
            remaining = &rest[1..];
            if header.ends_with(b" missing") {
                continue;
            }
            let size = header
                .rsplit(|byte| *byte == b' ')
                .next()
                .and_then(|field| std::str::from_utf8(field).ok())
                .and_then(|field| field.parse::<usize>().ok())
                .ok_or_else(malformed)?;
            if remaining.get(size) != Some(&b'\n') {
                return Err(malformed());
            }
            blobs.insert(path, remaining[..size].to_vec());
            remaining = &remaining[size + 1..];
        }
        if !remaining.is_empty() {
            return Err(malformed());
        }
        Ok(())
    }
}
