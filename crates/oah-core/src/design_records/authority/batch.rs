use super::git::GIT_TIMEOUT;
use super::{AuthorityError, GitRefReader, HistoryBudget, parse_blob_size};
use std::time::Instant;

const BATCH_RECORDS: usize = 1024;
// Room for a SHA-256 ID, type, a decimal u64 size and both line feeds.
const FRAME_BYTES: usize = 96;

struct SizedBlob<'a> {
    index: usize,
    path: &'a str,
    oid: &'a str,
    size: usize,
}

impl GitRefReader {
    pub(super) fn history(
        &self,
        paths: &[String],
        budget: &mut HistoryBudget,
    ) -> Result<Vec<Option<Vec<u8>>>, AuthorityError> {
        let deadline = Instant::now() + GIT_TIMEOUT;
        let mut records = Vec::with_capacity(paths.len());
        for chunk in paths.chunks(BATCH_RECORDS) {
            let (allowed, excess) = chunk.split_at(chunk.len().min(budget.reads_left()));
            records.extend(self.read_chunk(allowed, budget, deadline)?);
            if let Some(path) = excess.first() {
                budget.count_read(path)?;
            }
        }
        Ok(records)
    }

    fn read_chunk(
        &self,
        paths: &[String],
        budget: &mut HistoryBudget,
        deadline: Instant,
    ) -> Result<Vec<Option<Vec<u8>>>, AuthorityError> {
        let oids: Vec<_> = paths
            .iter()
            .map(|path| self.entries.get(path.as_bytes())?.readable_oid(path))
            .collect();
        let metadata = self.git.cat_batch(
            "--batch-check",
            oids.iter().copied().flatten(),
            paths.len() * FRAME_BYTES,
            deadline,
        )?;
        let mut headers = metadata.as_slice();
        let mut sized = Vec::new();
        let checks = paths.iter().zip(oids).enumerate().try_for_each(
            |(index, (path, oid))| -> Result<(), AuthorityError> {
                budget.count_read(path)?;
                if let Some(oid) = oid {
                    let size =
                        self.blob_size(path, oid, take_header(&mut headers).unwrap_or_default())?;
                    budget.charge(path, size)?;
                    sized.push(SizedBlob {
                        index,
                        path,
                        oid,
                        size,
                    });
                }
                Ok(())
            },
        );

        // An unreadable payload in the accepted prefix precedes an error at a later path.
        let mut records = vec![None; paths.len()];
        self.read_payloads(&sized, &mut records, deadline)?;
        checks?;
        self.check_end(headers)?;
        Ok(records)
    }

    fn read_payloads(
        &self,
        blobs: &[SizedBlob<'_>],
        records: &mut [Option<Vec<u8>>],
        deadline: Instant,
    ) -> Result<(), AuthorityError> {
        let limit = blobs.iter().map(|blob| blob.size + FRAME_BYTES).sum();
        let contents = self.git.cat_batch(
            "--batch",
            blobs.iter().map(|blob| blob.oid),
            limit,
            deadline,
        )?;
        let mut bytes = contents.as_slice();
        for blob in blobs {
            let size = take_header(&mut bytes).and_then(|header| parse_blob_size(blob.oid, header));
            if size != Some(blob.size as u64) {
                return Err(self.unexpected_size(blob.path));
            }
            let (payload, rest) = bytes
                .split_at_checked(blob.size)
                .ok_or_else(|| self.unexpected_size(blob.path))?;
            bytes = rest
                .strip_prefix(b"\n")
                .ok_or_else(|| self.unexpected_size(blob.path))?;
            records[blob.index] = Some(payload.to_vec());
        }
        self.check_end(bytes)
    }

    fn check_end(&self, rest: &[u8]) -> Result<(), AuthorityError> {
        if rest.is_empty() {
            Ok(())
        } else {
            Err(self
                .git
                .unavailable("unexpected trailing data from git cat-file"))
        }
    }
}

fn take_header<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let end = bytes.iter().position(|&byte| byte == b'\n')?;
    let header = &bytes[..end];
    *bytes = &bytes[end + 1..];
    Some(header)
}
