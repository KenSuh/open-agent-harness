use super::string;
use crate::review::json::sha256_hex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    PortableOriginal,
    SavedPart,
}

impl Kind {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::PortableOriginal => "managed-design-portable-original",
            Self::SavedPart => "managed-design-saved-part",
        }
    }

    pub(super) const fn obligation(self) -> &'static str {
        match self {
            Self::PortableOriginal => "whole",
            Self::SavedPart => "available",
        }
    }
}

pub(super) struct File<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) kind: Kind,
    pub(super) roles: Vec<Value>,
}

pub(super) type Files<'a> = BTreeMap<String, File<'a>>;

pub(super) fn add<'a>(
    files: &mut Files<'a>,
    data: &'a str,
    role: Value,
    kind: Kind,
) -> Option<String> {
    let bytes = data.as_bytes();
    let id = sha256_hex(bytes);
    let file = files.entry(id.clone()).or_insert_with(|| File {
        bytes,
        kind,
        roles: Vec::new(),
    });
    if file.bytes != bytes {
        return None;
    }
    if kind == Kind::PortableOriginal {
        file.kind = kind;
    }
    file.roles.push(role);
    Some(id)
}

pub(super) fn data_listing(files: &Files<'_>) -> String {
    let mut listing = String::from(
        "### Design data\nThe originals below are not in this text: every managed run installs them as read-only files and lists their exact paths here. To read one now, use oah design show with its revision and part.\n",
    );
    for (name, file) in files {
        let role = &file.roles[0];
        write!(
            listing,
            "- {} sha256:{name} ({} bytes) — {} r{} {}",
            file.kind.name(),
            file.bytes.len(),
            string(role, "role"),
            role["revision"],
            string(role, "part")
        )
        .unwrap();
        if let Some(blob) = role["blob"].as_str() {
            write!(listing, " blob {blob}").unwrap();
        }
        listing.push('\n');
    }
    listing
}
