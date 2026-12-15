use super::{Failure, path_text, resolved};
use crate::fsx::Fingerprint;
use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

#[derive(Default)]
pub(super) struct Fingerprints {
    paths: Vec<PathCheck>,
    blocks: BTreeSet<BlockCheck>,
}

#[derive(Deserialize)]
struct PathCheck {
    length: usize,
    separator: isize,
    #[serde(deserialize_with = "fingerprint")]
    sha256: Fingerprint,
    #[serde(default)]
    folder: bool,
    #[serde(default, deserialize_with = "fingerprints")]
    ancestors: Vec<Fingerprint>,
}

#[derive(Deserialize, Eq, Ord, PartialEq, PartialOrd)]
struct BlockCheck {
    length: usize,
    rolling: u64,
    #[serde(deserialize_with = "fingerprint")]
    sha256: Fingerprint,
}

fn fingerprint<'de, D: Deserializer<'de>>(value: D) -> Result<Fingerprint, D::Error> {
    Fingerprint::from_hex(&String::deserialize(value)?)
        .ok_or_else(|| D::Error::custom("invalid SHA-256 fingerprint"))
}

fn fingerprints<'de, D: Deserializer<'de>>(value: D) -> Result<Vec<Fingerprint>, D::Error> {
    Vec::<String>::deserialize(value)?
        .iter()
        .map(|item| {
            Fingerprint::from_hex(item)
                .ok_or_else(|| D::Error::custom("invalid SHA-256 fingerprint"))
        })
        .collect()
}

fn invalid() -> Failure {
    Failure::new(
        "OAH_EVAL_CHANNEL_UNCHECKED",
        "this preregistration has invalid oracle fingerprints; preregister again before running",
    )
}

impl Fingerprints {
    pub(super) fn load(data: &Value, blocks: Vec<Value>) -> Result<Self, Failure> {
        let paths: Vec<PathCheck> =
            serde_json::from_value(data["oracle_path_checks"].clone()).map_err(|_| invalid())?;
        let blocks: BTreeSet<BlockCheck> =
            serde_json::from_value(Value::Array(blocks)).map_err(|_| invalid())?;
        if paths.iter().any(|check| {
            check.length == 0
                || check.separator < -1
                || check.separator >= 0 && check.separator as usize >= check.length
                || check.folder && !check.ancestors.contains(&check.sha256)
        }) || blocks.iter().any(|check| check.length < 64)
        {
            return Err(invalid());
        }
        Ok(Self { paths, blocks })
    }

    pub(super) fn overlaps(&self, path: &Path) -> bool {
        if self.paths.is_empty() {
            return false;
        }
        let path = resolved(path);
        let ancestors = path
            .ancestors()
            .map(|ancestor| Fingerprint::of(path_text(&ancestor.to_string_lossy()).as_bytes()))
            .collect::<Vec<_>>();
        self.paths.iter().filter(|check| check.folder).any(|check| {
            ancestors.contains(&check.sha256) || check.ancestors.contains(&ancestors[0])
        })
    }

    pub(super) fn path_match(&self, bytes: &[u8]) -> bool {
        self.paths.iter().any(|check| {
            let Some(last) = bytes.len().checked_sub(check.length) else {
                return false;
            };
            let matches =
                |start: usize| Fingerprint::of(&bytes[start..start + check.length]) == check.sha256;
            if let Ok(offset) = usize::try_from(check.separator) {
                memchr::memchr_iter(b'/', &bytes[offset..=last + offset]).any(matches)
            } else {
                (0..=last).any(matches)
            }
        })
    }

    pub(super) fn block_match(&self, data: &[u8]) -> Result<bool, Failure> {
        for check in &self.blocks {
            let size = check.length;
            if size > data.len() {
                break;
            }
            let mut rolling = data[..size].iter().fold(0u64, |value, &byte| {
                value.wrapping_mul(257).wrapping_add(u64::from(byte))
            });
            let mut power = 1u64;
            for _ in 1..size {
                power = power.wrapping_mul(257);
            }
            let mut verified = 0;
            for (start, window) in data.windows(size).enumerate() {
                if rolling == check.rolling {
                    verified += size;
                    if verified > data.len() {
                        return Err(Failure::new(
                            "OAH_EVAL_CHANNEL_UNCHECKED",
                            "oracle block comparison exceeded its work limit; simplify the channel input, then preregister and run again. No variant was started",
                        ));
                    }
                    if Fingerprint::of(window) == check.sha256 {
                        return Ok(true);
                    }
                }
                if let Some(&next) = data.get(start + size) {
                    rolling = rolling
                        .wrapping_sub(u64::from(window[0]).wrapping_mul(power))
                        .wrapping_mul(257)
                        .wrapping_add(u64::from(next));
                }
            }
        }
        Ok(false)
    }
}
