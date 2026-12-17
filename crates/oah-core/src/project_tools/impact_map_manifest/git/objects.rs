use super::{EntryKind, Error, Folder, Git, input_error, optional_folder};
use crate::project_tools::impact_map_manifest::MAX_RECORDS;

impl Git<'_> {
    pub(super) fn check_objects(&self, objects: &Folder) -> Result<(), Error> {
        if let Some(info) = optional_folder(objects, "info")? {
            for name in ["alternates", "http-alternates"] {
                if info.entry_type(name).map_err(input_error)?.is_some() {
                    return Err(Error::UnsafeGitConfig);
                }
            }
            info.check().map_err(input_error)?;
        }
        if let Some(pack) = optional_folder(objects, "pack")? {
            let listing = pack.list(10_000).map_err(input_error)?;
            if listing.truncated {
                return Err(Error::Limit);
            }
            for entry in listing.entries {
                if entry.kind != EntryKind::File
                    || entry.name.to_ascii_lowercase().ends_with(".promisor")
                {
                    return Err(Error::UnsafeGitConfig);
                }
            }
            pack.check().map_err(input_error)?;
        }
        // Status can consult any indexed blob or HEAD tree, including clean
        // symlinks and CRLF blobs. Check every possible loose-object fanout.
        let mut remaining = MAX_RECORDS;
        for byte in 0..=u8::MAX {
            self.gate.remaining()?;
            if let Some(dir) = optional_folder(objects, &format!("{byte:02x}"))? {
                let listing = dir.list(remaining).map_err(input_error)?;
                if listing.truncated {
                    return Err(Error::Limit);
                }
                remaining -= listing.entries.len();
                if listing
                    .entries
                    .iter()
                    .any(|entry| entry.kind != EntryKind::File)
                {
                    return Err(Error::UnsafePath);
                }
                dir.check().map_err(input_error)?;
            }
        }
        objects.check().map_err(input_error)
    }
}
