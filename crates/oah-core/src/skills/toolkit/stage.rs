use super::{Bundled, InstallError, MARKER, UPSTREAM, fetch, full_commit};
use crate::Coded;
use crate::fsx::{
    scratch::create_eval,
    skill_publish::toolkit::{Entry, Payload},
};
use crate::intent::python_repr;
use crate::paths::Env;
use crate::review::{
    identity::{portable_component_key, portable_paths},
    json::{pretty_bytes, sha256_hex},
};
use chrono::NaiveDate;
use serde_json::json;
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, BTreeSet};

const ITEM_BYTES: u64 = 128 * 1024 * 1024;

pub(super) fn fetch_item(
    env: &Env,
    item: &Bundled,
    fetched: NaiveDate,
) -> Result<Payload, InstallError> {
    validate_pin(item)?;
    let scratch = create_eval(env, "oah-skills-").map_err(|error| {
        InstallError(
            "OAH_SCRATCH_UNSAFE",
            format!("cannot use the private scratch folder {}: {}; check ownership and permissions, then retry", error.path().display(), error.detail()),
        )
    })?;
    let tree = fetch::fetch(
        env,
        &item.repository,
        &item.commit,
        &scratch.environment_path().join("fetch"),
        fetch::FetchOptions::default(),
    )
    .map_err(fetch_error)?;
    stage_item(item, &tree, fetched)
}

pub(super) fn validate_pin(item: &Bundled) -> Result<(), InstallError> {
    let pin = &item.pin;
    let valid_path = |path: &str| {
        !path.contains(['\\', ':']) && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
    };
    if !full_commit(&item.commit)
        || pin.reference.is_empty()
        || item.spdx.is_empty()
        || (!pin.subpath.is_empty() && !valid_path(&pin.subpath))
        || item.skills.is_empty()
        || !item
            .skills
            .iter()
            .all(|path| path == "." || valid_path(path))
        || !item.support.keys().all(|skill| item.skills.contains(skill))
        || !std::iter::once(&pin.license_path)
            .chain(&pin.notice_paths)
            .chain(&pin.include)
            .chain(item.support.values().flatten())
            .all(|path| valid_path(path))
    {
        return Err(InstallError(
            "OAH_TOOLKIT_CATALOG_INVALID",
            format!(
                "{} needs a full commit id, ref, SPDX id and relative item paths",
                item.name
            ),
        ));
    }
    fetch::validate_repository(&item.repository).map_err(fetch_error)
}

pub(super) fn stage_item(
    item: &Bundled,
    tree: &fetch::Tree,
    fetched: NaiveDate,
) -> Result<Payload, InstallError> {
    let commit = tree.commit();
    if commit != item.commit {
        return Err(refused(format!(
            "{} resolved to {commit}; expected pinned commit {}",
            item.repository, item.commit
        )));
    }
    stage_tracked(item, tree, fetched)
}

pub(super) fn stage_tracked(
    item: &Bundled,
    tree: &fetch::Tree,
    fetched: NaiveDate,
) -> Result<Payload, InstallError> {
    let commit = tree.commit();
    if !full_commit(commit) {
        return Err(refused(
            "the toolkit upstream did not resolve to a 40-character commit id",
        ));
    }
    let pin = &item.pin;
    let entries = tree.entries("").map_err(fetch_error)?;
    stage_paths(entries.iter().map(|entry| entry.path.clone()).collect())?;
    let missing = |path: &str| refused(format!("{} has no {path} at {commit}", item.repository));
    let prefix = if pin.subpath.is_empty() {
        String::new()
    } else {
        format!("{}/", pin.subpath)
    };
    let selected: Vec<_> = entries
        .iter()
        .filter_map(|entry| entry.path.strip_prefix(&prefix).map(|local| (local, entry)))
        .collect();
    if selected.is_empty() {
        return Err(missing(if pin.subpath.is_empty() {
            "files"
        } else {
            &pin.subpath
        }));
    }
    let includes = |path: &str, include: &str| {
        path == include
            || path
                .strip_prefix(include)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    for include in &pin.include {
        if !selected.iter().any(|(path, _)| includes(path, include)) {
            return Err(missing(&format!("{prefix}{include}")));
        }
    }
    let selected = selected.into_iter().filter(|(path, _)| {
        pin.include.is_empty() || pin.include.iter().any(|include| includes(path, include))
    });
    let mut files = BTreeMap::new();
    for (local, entry) in selected {
        match entry.mode.as_str() {
            "120000" => {
                return Err(refused(format!(
                    "{} is a symbolic link; oah does not bundle links",
                    entry.path
                )));
            }
            "160000" => {
                return Err(refused(format!(
                    "{} is a submodule; oah does not bundle submodules",
                    entry.path
                )));
            }
            _ => add_file(&mut files, local, entry)?,
        }
    }
    let mut extras = std::iter::once(pin.license_path.as_str())
        .chain(pin.notice_paths.iter().map(String::as_str))
        .map(|path| {
            let entry = entries
                .iter()
                .find(|entry| entry.path == path)
                .ok_or_else(|| missing(path))?;
            let local = path.strip_prefix(&prefix).unwrap_or_else(|| basename(path));
            add_file(&mut files, local, entry)?;
            Ok(local.to_owned())
        })
        .collect::<Result<Vec<_>, InstallError>>()?
        .into_iter();
    let license_file = extras.next().expect("license path");
    let notice_files = extras.collect::<Vec<_>>();
    stage_paths(files.keys().map(|path| (*path).to_owned()).collect())?;

    let mut manifest = BTreeMap::new();
    let mut executables = Vec::new();
    let mut payload = Payload::new();
    let mut remaining = ITEM_BYTES;
    for (path, (oid, executable)) in files {
        let size = tree.size(oid).map_err(fetch_error)?;
        remaining = remaining.checked_sub(size).ok_or_else(|| {
            refused(format!(
                "{} exceeds the native toolkit item size limit",
                item.name
            ))
        })?;
        let bytes = tree.read(oid).map_err(fetch_error)?;
        let mut digest = Sha1::new();
        digest.update(format!("blob {}\0", bytes.len()));
        digest.update(&bytes);
        let digest: String = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if bytes.len() as u64 != size || digest != oid {
            return Err(refused(format!(
                "staged bytes for {path} differ from the manifest; retry on a supported filesystem"
            )));
        }
        if executable {
            executables.push(path);
        }
        manifest.insert(path, oid);
        let mut parent = path;
        while let Some((directory, _)) = parent.rsplit_once('/') {
            payload.entry(directory.into()).or_insert(Entry::Directory);
            parent = directory;
        }
        payload.insert(
            path.into(),
            Entry::File {
                bytes,
                mode: mode(executable),
            },
        );
    }
    let Entry::File { bytes: license, .. } = &payload[&license_file] else {
        unreachable!("verified license blob");
    };
    let spdx = identify_license(license);
    if spdx != Some(&item.spdx) {
        return Err(refused(format!(
            "{} at {commit} reads as {}, not {}; the item is not bundled until its license is checked again",
            pin.license_path,
            spdx.unwrap_or("an unrecognized license"),
            item.spdx
        )));
    }
    let receipt = json!({
        "name": item.name, "repository": item.repository, "subpath": pin.subpath,
        "ref": pin.reference, "commit": commit, "spdx": spdx, "license_path": pin.license_path,
        "license_file": license_file, "license_sha256": text_digest(license),
        "notice_files": notice_files, "executables": executables, "files": manifest,
        "fetched": fetched.to_string(), "include": pin.include,
    });
    payload.insert(
        UPSTREAM.into(),
        Entry::File {
            bytes: pretty_bytes(&receipt, 2).into_bytes(),
            mode: mode(false),
        },
    );
    Ok(payload)
}

fn add_file<'a>(
    files: &mut BTreeMap<&'a str, (&'a str, bool)>,
    local: &'a str,
    entry: &'a fetch::Entry,
) -> Result<(), InstallError> {
    if !matches!(entry.mode.as_str(), "100644" | "100755") || !full_commit(&entry.oid) {
        return Err(refused(format!(
            "{} is not a regular file; ask upstream to replace it before retrying",
            entry.path
        )));
    }
    let file = files.entry(local).or_insert((&entry.oid, false));
    if file.0 != entry.oid {
        return Err(refused(format!(
            "{} would overwrite a different {local} in the item",
            entry.path
        )));
    }
    file.1 |= entry.mode == "100755";
    Ok(())
}

fn stage_paths(paths: Vec<String>) -> Result<(), InstallError> {
    portable_paths(&paths).map_err(refused)?;
    for path in &paths {
        if path.split('/').any(|part| {
            matches!(
                portable_component_key(part).as_str(),
                "upstream.json" | MARKER
            )
        }) {
            return Err(refused(format!(
                "unsafe or reserved upstream path {}; ask upstream to rename it before retrying",
                python_repr(path)
            )));
        }
    }
    Ok(())
}

pub(super) fn verify_copy(
    payload: &Payload,
    source: &Payload,
    extras: &[&str],
    executable: &BTreeSet<String>,
) -> Result<(), InstallError> {
    if payload.len() > 16_384
        || payload
            .iter()
            .any(|(path, entry)| matches!(entry, Entry::Directory) && path.len() > 2048)
        || payload
            .values()
            .filter_map(|entry| match entry {
                Entry::File { bytes, .. } => Some(bytes.len() as u64),
                Entry::Directory => None,
            })
            .sum::<u64>()
            > ITEM_BYTES
    {
        return Err(refused(
            "the installed skill exceeds native toolkit publication limits",
        ));
    }
    let paths = payload
        .iter()
        .filter(|(_, entry)| matches!(entry, Entry::File { .. }))
        .map(|(path, _)| path.clone())
        .collect::<Vec<_>>();
    portable_paths(&paths).map_err(refused)?;
    for &path in extras {
        if payload.get(basename(path)) != source.get(path) {
            return Err(refused(format!(
                "the installed skill shadows required license or notice {path}"
            )));
        }
    }
    if cfg!(unix) {
        for path in paths {
            let Entry::File { mode, .. } = &payload[&path] else {
                unreachable!()
            };
            if *mode != self::mode(executable.contains(&path)) {
                return Err(refused(format!(
                    "installed mode for {path} differs from the manifest"
                )));
            }
        }
    }
    if executable
        .iter()
        .any(|path| !matches!(payload.get(path), Some(Entry::File { .. })))
    {
        return Err(refused("an executable named in the manifest is missing"));
    }
    Ok(())
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn mode(executable: bool) -> u32 {
    if !cfg!(unix) {
        0
    } else if executable {
        0o755
    } else {
        0o644
    }
}

fn fetch_error(error: fetch::FetchError) -> InstallError {
    InstallError(error.code(), error.message())
}

fn refused(message: impl Into<String>) -> InstallError {
    InstallError("OAH_SKILLS_STAGE_REFUSED", message.into())
}

pub(super) fn text_digest(data: &[u8]) -> String {
    let mut text = Vec::with_capacity(data.len());
    let mut input = data.iter().copied().peekable();
    while let Some(byte) = input.next() {
        if byte != b'\r' || input.peek() != Some(&b'\n') {
            text.push(byte);
        }
    }
    sha256_hex(&text)
}

pub(super) fn identify_license(data: &[u8]) -> Option<&'static str> {
    let body = String::from_utf8_lossy(data).to_lowercase();
    let body = body
        .split(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let licenses: &[(&str, &[&str])] = &[
        (
            "Apache-2.0",
            &[
                "apache license",
                "version 2.0",
                "terms and conditions for use, reproduction",
            ],
        ),
        (
            "MIT",
            &[
                "permission is hereby granted, free of charge",
                "the above copyright notice and this permission notice shall be included",
            ],
        ),
        (
            "BSD-3-Clause",
            &[
                "redistribution and use in source and binary forms",
                "neither the name",
            ],
        ),
        (
            "BSD-2-Clause",
            &["redistribution and use in source and binary forms"],
        ),
        (
            "ISC",
            &["permission to use, copy, modify, and/or distribute this software for any purpose"],
        ),
    ];
    licenses
        .iter()
        .find(|(_, phrases)| phrases.iter().all(|phrase| body.contains(phrase)))
        .map(|(spdx, _)| *spdx)
}
