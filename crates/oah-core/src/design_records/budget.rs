use super::{DesignError, MAX_HISTORY_BYTES, MAX_HISTORY_READS, RecordSource, check_size};

pub struct HistoryBudget {
    bytes_left: usize,
    reads_left: usize,
}

impl HistoryBudget {
    pub(crate) fn new() -> Self {
        Self {
            bytes_left: MAX_HISTORY_BYTES,
            reads_left: MAX_HISTORY_READS,
        }
    }

    pub(super) fn reads_left(&self) -> usize {
        self.reads_left
    }

    pub(super) fn count_read(&mut self, path: &str) -> Result<(), DesignError> {
        self.reads_left = self
            .reads_left
            .checked_sub(1)
            .ok_or_else(|| DesignError::limit(path, "too many design record reads"))?;
        Ok(())
    }

    pub(super) fn charge(&mut self, path: &str, bytes: usize) -> Result<(), DesignError> {
        self.bytes_left = self.bytes_left.checked_sub(bytes).ok_or_else(|| {
            DesignError::limit(path, "design history exceeds the 64 MiB read budget")
        })?;
        Ok(())
    }

    pub(super) fn read<S: RecordSource + ?Sized>(
        &mut self,
        source: &S,
        path: &str,
    ) -> Result<Option<Vec<u8>>, S::Error> {
        self.count_read(path)?;
        let data = source.read(path)?;
        if let Some(bytes) = &data {
            check_size(path, bytes.len())?;
            self.charge(path, bytes.len())?;
        }
        Ok(data)
    }
}
