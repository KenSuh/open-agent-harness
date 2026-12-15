use std::path::Path;
use std::time::Duration;

use super::{ReadError, Result, unsupported};
use crate::intent::{Intent, parse};
use crate::paths::{Env, find_git};
use crate::proc;

const METADATA_LIMIT: usize = 64 * 1024;
const BLOB_LIMIT: usize = 1024 * 1024;

pub(crate) fn read_only_env(env: &Env) -> Env {
    let mut env = env.clone();
    let trace_variables: Vec<_> = env
        .vars()
        .filter(|(name, _)| {
            name.to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_TRACE")
        })
        .map(|(name, _)| name.to_owned())
        .collect();
    for name in trace_variables {
        env.remove(name);
    }
    env.with("GIT_TRACE2", "0")
        .with("GIT_TRACE2_EVENT", "0")
        .with("GIT_TRACE2_PERF", "0")
        .with("GIT_NO_REPLACE_OBJECTS", "1")
        .with("GIT_OPTIONAL_LOCKS", "0")
        .with("GIT_NO_LAZY_FETCH", "1")
        .with("GIT_ALLOW_PROTOCOL", "")
        .with("GIT_TERMINAL_PROMPT", "0")
}

pub(super) fn read(env: &Env, root: &Path, path: &str) -> Result<Option<Intent>> {
    let git = find_git(env)
        .map_err(|_| ReadError::Environment("OAH_GIT_MISSING: git was not found on PATH".into()))?;
    let run = |args: &[&str], limit| {
        let mut argv = vec!["--no-pager", "--literal-pathspecs"];
        argv.extend_from_slice(args);
        proc::run_args_in(
            env,
            &git,
            &argv,
            Duration::from_secs(30),
            limit,
            Some(root),
            None,
        )
        .map_err(|error| unavailable(&format!("git {}: {error}", args[0])))
    };
    let resolution = run(
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        METADATA_LIMIT,
    )?;
    if resolution.status.code() == Some(1) && resolution.stderr.is_empty() {
        let symbolic = run(&["symbolic-ref", "--quiet", "HEAD"], METADATA_LIMIT)?;
        if symbolic.status.success()
            && let Ok(reference) = std::str::from_utf8(symbolic.stdout.trim_ascii_end())
            && reference.starts_with("refs/heads/")
        {
            let exists = run(
                &["show-ref", "--verify", "--quiet", reference],
                METADATA_LIMIT,
            )?;
            if exists.status.code() == Some(1) && exists.stderr.is_empty() {
                return Ok(None);
            }
        }
    }
    let resolved = checked("resolve HEAD", resolution)?;
    let commit = object_id(resolved.trim_ascii())
        .ok_or_else(|| unavailable("git returned an invalid HEAD object ID"))?;
    let listing = checked(
        "list the packet at HEAD",
        run(
            &["ls-tree", "-z", "--full-tree", commit, "--", path],
            METADATA_LIMIT,
        )?,
    )?;
    if listing.is_empty() {
        return Ok(None);
    }
    let invalid = || unavailable("git returned an invalid tree entry for the packet at HEAD");
    let entry = listing.strip_suffix(b"\0").ok_or_else(invalid)?;
    let tab = entry.iter().position(|b| *b == b'\t').ok_or_else(invalid)?;
    let (header, rest) = entry.split_at(tab);
    let name = &rest[1..];
    if name != path.as_bytes() {
        return Err(invalid());
    }
    let mut fields = header.split(|b| *b == b' ');
    let (Some(mode), Some(kind), Some(oid), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Err(invalid());
    };
    if matches!(kind, b"tree" | b"commit") {
        return Ok(None);
    }
    if kind != b"blob" || !matches!(mode, b"100644" | b"100755" | b"120000") {
        return Err(invalid());
    }
    let oid = object_id(oid).ok_or_else(invalid)?;
    let blob = checked(
        "read the packet at HEAD",
        run(&["cat-file", "blob", oid], BLOB_LIMIT)?,
    )?;
    let text =
        std::str::from_utf8(&blob).map_err(|_| unsupported("the non-UTF-8 packet at HEAD"))?;
    Ok(parse(text).ok())
}

fn checked(operation: &str, output: proc::Output) -> Result<Vec<u8>> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(unavailable(&format!(
            "git could not {operation} ({})",
            output.status
        )))
    }
}

fn object_id(bytes: &[u8]) -> Option<&str> {
    (matches!(bytes.len(), 40 | 64) && bytes.iter().all(u8::is_ascii_hexdigit))
        .then(|| std::str::from_utf8(bytes).expect("ASCII hash"))
}

fn unavailable(reason: &str) -> ReadError {
    ReadError::Environment(format!("OAH_INTENT_HEAD_UNAVAILABLE: {reason}"))
}
