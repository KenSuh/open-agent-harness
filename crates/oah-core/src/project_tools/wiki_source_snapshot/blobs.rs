use std::time::Instant;

use crate::app::Ctx;

use super::super::wiki_mirror_content::git_blob_oid;
use super::{Entry, Error, Git, RELEASED_LIMITS, Snapshot, git_format, lower_hex, remaining};

const BATCH_BYTES: usize = 8 << 20;
const BATCH_ENTRIES: usize = 500;
const RECORD_OVERHEAD: usize = 128;
const _: () = assert!(RELEASED_LIMITS.max_file_bytes <= BATCH_BYTES as u64);

impl Snapshot {
    pub(in crate::project_tools) fn read_blobs<'snapshot, E: From<Error>>(
        &'snapshot self,
        ctx: &Ctx<'_>,
        deadline: Instant,
        mut visit: impl FnMut(&'snapshot Entry, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        remaining(ctx.cancel, deadline)?;
        self.check_blob_limits()?;
        let git = Git::open(
            ctx.env,
            &self.worktree,
            &self.store.common,
            ctx.cancel,
            deadline,
        )?;
        if git.store()? != self.store {
            return Err(Error::Worktree.into());
        }
        let format = git.format()?;
        if format
            .strip_suffix(b"\n")
            .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
            != Some(self.object_format.as_bytes())
            || git.tree(&self.commit)? != self.tree
        {
            return Err(Error::GitOutput.into());
        }

        let mut pending = self.entries.as_slice();
        while !pending.is_empty() {
            let (batch, rest, bytes) = batch(pending);
            pending = rest;
            let mut input = String::with_capacity(batch.len() * (self.commit.len() + 1));
            for entry in batch {
                input.push_str(&entry.oid);
                input.push('\n');
            }
            let data = git.blobs(input.as_bytes(), bytes + batch.len() * RECORD_OVERHEAD)?;
            let mut records = data.as_slice();
            for entry in batch {
                remaining(ctx.cancel, deadline)?;
                let (body, tail) = decode_blob(records, entry, self.object_format)?;
                visit(entry, body)?;
                records = tail;
            }
            if !records.is_empty() {
                return Err(Error::GitOutput.into());
            }
        }
        git.verify()?;
        remaining(ctx.cancel, deadline)?;
        Ok(())
    }

    fn check_blob_limits(&self) -> Result<(), Error> {
        let limits = RELEASED_LIMITS;
        if git_format(&self.commit) != Some(self.object_format)
            || !lower_hex(&self.tree, self.commit.len())
            || self.entries.is_empty()
        {
            return Err(Error::GitOutput);
        }
        if self.entries.len() > limits.max_files || self.total_bytes > limits.max_total_bytes {
            return Err(Error::TooLarge);
        }
        let mut total = 0_u64;
        for entry in &self.entries {
            if !lower_hex(&entry.oid, self.commit.len()) || entry.size == 0 {
                return Err(Error::GitOutput);
            }
            if entry.size > limits.max_file_bytes || entry.path.len() > limits.max_path_bytes {
                return Err(Error::TooLarge);
            }
            total = total
                .checked_add(entry.size)
                .filter(|&bytes| bytes <= limits.max_total_bytes)
                .ok_or(Error::TooLarge)?;
        }
        if total != self.total_bytes {
            return Err(Error::GitOutput);
        }
        Ok(())
    }
}

fn batch(entries: &[Entry]) -> (&[Entry], &[Entry], usize) {
    let mut bytes = 0;
    let mut count = 0;
    for entry in entries.iter().take(BATCH_ENTRIES) {
        let size = entry.size as usize;
        if bytes + size > BATCH_BYTES {
            break;
        }
        bytes += size;
        count += 1;
    }
    let (selected, rest) = entries.split_at(count);
    (selected, rest, bytes)
}

fn decode_blob<'a>(
    data: &'a [u8],
    entry: &Entry,
    object_format: &str,
) -> Result<(&'a [u8], &'a [u8]), Error> {
    let end = data
        .iter()
        .position(|&byte| byte == b'\n')
        .ok_or(Error::GitOutput)?;
    let (header, rest) = data.split_at(end);
    if header != format!("{} blob {}", entry.oid, entry.size).as_bytes() {
        return Err(Error::GitOutput);
    }
    let (body, tail) = rest[1..]
        .split_at_checked(entry.size as usize)
        .ok_or(Error::GitOutput)?;
    let tail = tail.strip_prefix(b"\n").ok_or(Error::GitOutput)?;
    if git_blob_oid(body, object_format).as_deref() != Some(entry.oid.as_str()) {
        return Err(Error::GitOutput);
    }
    Ok((body, tail))
}
