use super::{
    destination::Binding,
    identity::Identity,
    policy::{Policy, by_name},
};
use crate::dto::rfc3339_utc;
use crate::fsx::{RegularOpenError, open_regular, write_private_atomic};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{Value, json, value::RawValue};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

pub(super) const SCHEMA: u32 = 1;
const LIMIT: u64 = 64 * 1024;

pub(super) enum Record {
    Absent,
    Disabled,
    Enabled {
        binding: Binding,
        scopes: Vec<(&'static Policy, String)>,
    },
}

pub(super) fn read(folder: &Path, identity: &Identity) -> Result<Record, ()> {
    let projects = folder.join("projects");
    if !existing_directory(&projects).map_err(|_| ())? {
        return Ok(Record::Absent);
    }
    let path = projects.join(format!("{}.json", identity.id));
    let (file, metadata) = match open_regular(&path) {
        Ok(opened) => opened,
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error))
            if error.kind() == io::ErrorKind::NotFound =>
        {
            return Ok(Record::Absent);
        }
        Err(_) => return Err(()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != rustix::process::getuid().as_raw() || metadata.mode() & 0o022 != 0 {
            return Err(());
        }
    }
    if metadata.len() > LIMIT {
        return Err(());
    }
    let mut data = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| ())?;
    if data.len() as u64 > LIMIT {
        return Err(());
    }
    parse(&data, identity).ok_or(())
}

fn parse(data: &[u8], identity: &Identity) -> Option<Record> {
    let value: HashMap<String, &RawValue> = serde_json::from_slice(data).ok()?;
    let get = |key| value.get(key).map(|raw| raw.get());
    let schema: Value = serde_json::from_str(get("schema")?).ok()?;
    if !(schema.as_f64() == Some(f64::from(SCHEMA)) || schema.as_bool() == Some(true)) {
        return None;
    }
    let project: Value = serde_json::from_str(get("project")?).ok()?;
    if project != json!(identity) {
        return None;
    }
    match serde_json::from_str::<String>(get("state")?).ok()?.as_str() {
        "disabled" => Some(Record::Disabled),
        "enabled" => {
            let binding: Binding = serde_json::from_str(get("destination")?).ok()?;
            let Scopes(scopes) = serde_json::from_str(get("scopes")?).ok()?;
            if binding.url.is_empty()
                || binding.key_name.is_empty()
                || binding.model.is_empty()
                || scopes.is_empty()
                || !scopes.iter().all(|(_, digest)| {
                    digest.len() == 64
                        && digest
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                })
            {
                return None;
            }
            Some(Record::Enabled { binding, scopes })
        }
        _ => None,
    }
}

struct Scopes(Vec<(&'static Policy, String)>);

impl<'de> Deserialize<'de> for Scopes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ScopeMap;

        impl<'de> Visitor<'de> for ScopeMap {
            type Value = Scopes;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("the recorded scope digests in file order")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Scopes, M::Error> {
                let mut scopes: Vec<(&Policy, Value)> = Vec::new();
                while let Some((key, digest)) = map.next_entry::<String, Value>()? {
                    let policy = by_name(&key)
                        .ok_or_else(|| serde::de::Error::custom("unknown consent scope"))?;
                    if let Some((_, saved)) = scopes
                        .iter_mut()
                        .find(|(stored, _)| stored.scope == policy.scope)
                    {
                        *saved = digest;
                    } else {
                        scopes.push((policy, digest));
                    }
                }
                scopes
                    .into_iter()
                    .map(|(policy, value)| match value {
                        Value::String(digest) => Ok((policy, digest)),
                        _ => Err(serde::de::Error::custom("expected a consent policy digest")),
                    })
                    .collect::<Result<_, _>>()
                    .map(Scopes)
            }
        }

        deserializer.deserialize_map(ScopeMap)
    }
}

pub(super) fn write(folder: &Path, identity: &Identity, fields: Value) -> io::Result<()> {
    let parent = folder.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    create_directory(folder)?;
    let projects = folder.join("projects");
    create_directory(&projects)?;
    let path = projects.join(format!("{}.json", identity.id));
    let mut fields = fields;
    fields["schema"] = json!(SCHEMA);
    fields["project"] = json!(identity);
    fields["updated"] = json!(rfc3339_utc(SystemTime::now()));
    fields.sort_all_objects();
    let mut bytes = serde_json::to_vec_pretty(&fields)?;
    bytes.push(b'\n');
    write_private_atomic(&path, &bytes).map_err(io::Error::other)
}

fn existing_directory(path: &Path) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if !metadata.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(true)
}

fn create_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let directory = {
        use std::os::unix::fs::DirBuilderExt;
        let mut directory = fs::DirBuilder::new();
        directory.mode(0o700);
        directory
    };
    #[cfg(not(unix))]
    let directory = fs::DirBuilder::new();
    match directory.create(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && existing_directory(path)? => {
            Ok(())
        }
        result => result,
    }
}
