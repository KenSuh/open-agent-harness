use super::Gap;
use crate::paths::{Env, canonical_folder, find_git};
use crate::proc::tree::{TreeError, TreeRun, run_tree};
use crate::tasks::CancelToken;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::Path;
use std::time::Duration;

const SIMILARITY_LIMIT: usize = 256 * 1024;
const READ_LIMIT: usize = 16 * 1024 * 1024;
const NULL: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rename {
    pub from: String,
    pub to: String,
    #[serde(flatten)]
    pub evidence: RenameEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RenameEvidence {
    Similarity { similarity: Option<u8> },
    Unchecked { kind: &'static str, detail: String },
}

impl Rename {
    pub(super) fn gap(&self) -> Gap {
        let Self { from, to, evidence } = self;
        match evidence {
            RenameEvidence::Unchecked { kind, detail } => {
                Gap::new(kind, detail, json!({"from": from, "to": to}))
            }
            RenameEvidence::Similarity { similarity } => {
                let how = similarity.map_or_else(
                    || "same file name".into(),
                    |score| format!("content similarity {score}%"),
                );
                Gap::new(
                    "rename",
                    format!(
                        "{from} -> {to} looks like a rename ({how}); impact read it as a separate delete and add, so re-check references to both paths"
                    ),
                    self,
                )
            }
        }
    }

    fn matched(from: &str, to: &str, similarity: Option<u8>) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            evidence: RenameEvidence::Similarity { similarity },
        }
    }

    fn unchecked(from: &str, to: &str, reason: impl fmt::Display) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            evidence: RenameEvidence::Unchecked {
                kind: "possible-rename-unchecked",
                detail: format!(
                    "OAH_IMPACT_RENAME_UNCHECKED: {from} -> {to} similarity was not checked because {reason}; review references to both paths manually"
                ),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameError {
    pub code: &'static str,
    pub detail: String,
}

impl fmt::Display for RenameError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(output, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for RenameError {}

impl RenameError {
    fn git(detail: impl Into<String>) -> Self {
        Self {
            code: "OAH_IMPACT_GIT_FAILED",
            detail: detail.into(),
        }
    }
}

/// Compare local commits or a worktree. The caller selects the trusted Git environment and
/// repository; Git may use the repository's configured clean filters in a worktree diff.
/// Large candidates retain exact matching up to the bounded read limit and report a gap above it.
pub fn likely_renames(
    env: &Env,
    root: &Path,
    since: &str,
    revision: Option<&str>,
    timeout: Duration,
) -> Result<Vec<Rename>, RenameError> {
    let root = canonical_folder(root).map_err(|error| RenameError::git(error.to_string()))?;
    let git = Git::new(env, &root, timeout)?;
    let since = git.commit(since)?;
    let revision = revision.map(|value| git.commit(value)).transpose()?;
    let mut args = vec![
        "diff",
        "-M",
        "--name-status",
        "--no-ext-diff",
        "--no-textconv",
        "-z",
        &since,
    ];
    if let Some(revision) = &revision {
        args.push(revision);
    }
    args.push("--");
    let diff = git.read(&args, READ_LIMIT)?;
    let mut fields = paths(&diff, "diff")?;
    let mut pairs = Vec::new();
    let mut added = Vec::new();
    let mut deleted = Vec::new();
    let malformed = || RenameError::git("git diff returned malformed rename records");
    while let Some(status) = fields.next() {
        let path = fields.next().ok_or_else(malformed)?;
        match status.as_bytes().first() {
            Some(b'R') => {
                let to = fields.next().ok_or_else(malformed)?;
                pairs.push(Rename::matched(path, to, status[1..].parse().ok()));
            }
            Some(b'C') => added.push(fields.next().ok_or_else(malformed)?),
            _ if status == "D" => deleted.push(path),
            _ if status == "A" => added.push(path),
            _ => {}
        }
    }
    let untracked = if revision.is_none() {
        git.read(
            &["ls-files", "--others", "--exclude-standard", "-z"],
            READ_LIMIT,
        )?
    } else {
        Vec::new()
    };
    let untracked: Vec<_> = paths(&untracked, "ls-files")?.collect();
    added.extend_from_slice(&untracked);
    for old in deleted {
        let name = basename(old);
        pairs.extend(
            added
                .iter()
                .filter(|new| basename(new) == name)
                .map(|new| Rename::matched(old, new, None)),
        );
        let mut original = None;
        for new in untracked
            .iter()
            .copied()
            .filter(|new| basename(new) != name)
        {
            let Some(candidate) = worktree_content(&root, new) else {
                continue;
            };
            if original.is_none() {
                original = Some(git.content(&since, old)?);
            }
            if let Some(pair) = compare(
                old,
                new,
                original.as_ref().expect("original was read"),
                &candidate,
            ) {
                pairs.push(pair);
            }
        }
    }
    pairs.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    Ok(pairs)
}

fn paths<'a>(bytes: &'a [u8], command: &str) -> Result<impl Iterator<Item = &'a str>, RenameError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        RenameError::git(format!("git {command} returned paths that are not UTF-8"))
    })?;
    if !text.is_empty() && !text.ends_with('\0') {
        return Err(RenameError::git(format!(
            "git {command} returned an unterminated path record"
        )));
    }
    Ok(text.split_terminator('\0'))
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

enum Content {
    NonBlob,
    TooLarge,
    Blob {
        identity: [u8; 32],
        lines: Option<HashSet<Vec<u8>>>,
    },
}

impl Content {
    fn from_bytes(bytes: &[u8]) -> Self {
        let mut lines = (bytes.len() <= SIMILARITY_LIMIT).then(HashSet::new);
        let mut identity = Sha256::new();
        let mut remaining = bytes;
        while !remaining.is_empty() {
            let end = remaining
                .iter()
                .position(|byte| matches!(byte, b'\r' | b'\n'));
            let line = &remaining[..end.unwrap_or(remaining.len())];
            identity.update(line);
            identity.update(b"\n");
            if let Some(lines) = &mut lines {
                lines.insert(line.to_vec());
            }
            remaining = end.map_or(&[][..], |end| {
                let newline = if remaining[end..].starts_with(b"\r\n") {
                    2
                } else {
                    1
                };
                &remaining[end + newline..]
            });
        }
        Self::Blob {
            identity: identity.finalize().into(),
            lines,
        }
    }
}

fn compare(old: &str, new: &str, original: &Content, candidate: &Content) -> Option<Rename> {
    let unchecked = |reason: &str| Some(Rename::unchecked(old, new, reason));
    let (
        Content::Blob { identity, lines },
        Content::Blob {
            identity: other,
            lines: other_lines,
        },
    ) = (original, candidate)
    else {
        return if matches!(original, Content::NonBlob) {
            unchecked("the deleted entry is not a blob")
        } else {
            unchecked(&format!(
                "a file exceeds the {READ_LIMIT}-byte content read limit"
            ))
        };
    };
    if identity == other {
        return Some(Rename::matched(old, new, Some(100)));
    }
    let (Some(lines), Some(other_lines)) = (lines, other_lines) else {
        return unchecked(&format!(
            "a file exceeds the {SIMILARITY_LIMIT}-byte comparison limit"
        ));
    };
    let similarity =
        lines.intersection(other_lines).count() as f64 / lines.union(other_lines).count() as f64;
    (similarity >= 0.5).then(|| Rename::matched(old, new, Some((similarity * 100.0) as u8)))
}

fn worktree_content(root: &Path, path: &str) -> Option<Content> {
    let parts = path.split('/');
    if parts
        .clone()
        .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
    {
        return None;
    }
    read_worktree(root, parts)
}

#[cfg(unix)]
fn read_worktree(root: &Path, parts: std::str::Split<'_, char>) -> Option<Content> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::{fs::File, io::Read};

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut folder = open(root, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    let mut parts = parts;
    let mut part = parts.next()?;
    for next in parts {
        folder = openat(&folder, part, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
        part = next;
    }
    let file = File::from(openat(&folder, part, flags | OFlags::NONBLOCK, Mode::empty()).ok()?);
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() > READ_LIMIT as u64 {
        return Some(Content::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(READ_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(if bytes.len() > READ_LIMIT {
        Content::TooLarge
    } else {
        Content::from_bytes(&bytes)
    })
}

#[cfg(windows)]
fn read_worktree(root: &Path, mut parts: std::str::Split<'_, char>) -> Option<Content> {
    use crate::fsx::skill_publish::{Content as Read, Folder};

    let name = parts.next_back()?;
    let mut folder = Folder::open_checked(root).ok()?;
    for part in parts {
        folder = folder.folder(part).ok()?;
    }
    Some(match folder.read(name, READ_LIMIT as u64).ok()? {
        Read::Bytes(bytes) => Content::from_bytes(&bytes),
        Read::TooLarge => Content::TooLarge,
    })
}

struct Git<'a> {
    root: &'a Path,
    program: std::path::PathBuf,
    timeout: Duration,
    vars: Vec<(OsString, OsString)>,
}

impl<'a> Git<'a> {
    fn new(env: &Env, root: &'a Path, timeout: Duration) -> Result<Self, RenameError> {
        let program = find_git(env).map_err(|error| RenameError::git(error.to_string()))?;
        let vars = [
            "PATH",
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "WINDIR",
            "TMP",
            "TEMP",
            "TMPDIR",
        ]
        .into_iter()
        .filter_map(|key| env.var(key).map(|value| (key.into(), value.to_owned())))
        .chain(
            [
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", NULL),
                ("GIT_NO_LAZY_FETCH", "1"),
                ("GIT_ALLOW_PROTOCOL", ""),
                ("GIT_TERMINAL_PROMPT", "0"),
            ]
            .map(|(key, value)| (key.into(), value.into())),
        )
        .collect();
        Ok(Self {
            root,
            program,
            timeout,
            vars,
        })
    }

    fn read(&self, args: &[&str], limit: usize) -> Result<Vec<u8>, RenameError> {
        let command = args[0];
        let mut argv: Vec<_> = [
            "--no-optional-locks",
            "--literal-pathspecs",
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.quotepath=false",
        ]
        .into_iter()
        .map(OsStr::new)
        .collect();
        argv.extend(args.iter().map(OsStr::new));
        let run = TreeRun {
            program: &self.program,
            args: &argv,
            env: &self.vars,
            cwd: self.root,
            deadline: self.timeout,
            stdout_limit: limit,
            stderr_limit: 64 * 1024,
            grace: Duration::ZERO,
        };
        match run_tree(&run, &CancelToken::new()) {
            Ok(output) if output.status.success() => Ok(output.stdout),
            Ok(output) => Err(RenameError::git(format!(
                "git {command} failed in {}: {}",
                self.root.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ))),
            Err(TreeError::Timeout) => Err(RenameError {
                code: "OAH_IMPACT_GIT_TIMEOUT",
                detail: format!(
                    "git {command} took longer than {}s in {}; raise [impact] git_timeout and retry",
                    self.timeout.as_secs_f64(),
                    self.root.display()
                ),
            }),
            Err(TreeError::TooLarge) => Err(RenameError::git(format!(
                "git {command} exceeded the output limit"
            ))),
            Err(_) => Err(RenameError::git(format!(
                "git {command} could not read {}",
                self.root.display()
            ))),
        }
    }

    fn commit(&self, revision: &str) -> Result<String, RenameError> {
        let commit = self.read(
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{revision}^{{commit}}"),
            ],
            1024,
        )?;
        let commit = std::str::from_utf8(&commit).unwrap_or_default().trim();
        if matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            Ok(commit.into())
        } else {
            Err(RenameError::git("git rev-parse did not return a commit id"))
        }
    }

    fn content(&self, since: &str, path: &str) -> Result<Content, RenameError> {
        let entry = self.read(
            &["ls-tree", "--full-tree", "-l", "-z", since, "--", path],
            READ_LIMIT,
        )?;
        let entry = std::str::from_utf8(&entry).unwrap_or_default();
        let mut fields = entry
            .split('\t')
            .next()
            .unwrap_or_default()
            .split_ascii_whitespace();
        if fields.nth(1) != Some("blob") {
            return Ok(Content::NonBlob);
        }
        let malformed = || RenameError::git("git ls-tree returned an invalid blob record");
        let oid = fields
            .next()
            .filter(|oid| {
                oid.len() == since.len() && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or_else(malformed)?;
        let size = fields
            .next()
            .and_then(|size| size.parse::<u64>().ok())
            .ok_or_else(malformed)?;
        if size > READ_LIMIT as u64 {
            return Ok(Content::TooLarge);
        }
        let bytes = self.read(&["cat-file", "blob", oid], READ_LIMIT)?;
        Ok(Content::from_bytes(&bytes))
    }
}
