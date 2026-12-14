//! Validate the metadata used by the local wiki index, following the released
//! Python sidecar. HTTP, loopback and redirect enforcement, and gbrain are
//! responsibilities of the eventual caller.
//!
//! The response profile is strict UTF-8 JSON as decoded by `serde_json::Value`.
//! Duplicate object keys use the last value. CPython's `NaN` and `Infinity`
//! extensions, overflowing numbers that CPython can decode, lone surrogate
//! escapes, and inputs beyond the decoder's nesting limit are outside this
//! profile. Name syntax is ASCII and versions are sliced by Unicode code point
//! without normalization, like Python on Unicode scalar strings.

use std::{borrow::Cow, collections::BTreeMap};

use serde::Deserialize;
use serde_json::{Value, value::RawValue};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataError {
    InvalidName,
    CloudName,
    InvalidJson,
    InvalidVersion,
    InvalidTags,
    ModelMissing,
    ModelNotLocal,
    NotEmbeddingModel,
    InvalidEmbedding,
    DimensionMismatch { measured: usize, configured: usize },
}

impl MetadataError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidName => "OAH_WIKI_INDEX_USAGE",
            Self::CloudName | Self::ModelNotLocal => "OAH_WIKI_INDEX_NOT_LOCAL",
            Self::InvalidJson | Self::InvalidVersion | Self::InvalidTags => {
                "OAH_WIKI_INDEX_OLLAMA_DOWN"
            }
            Self::ModelMissing => "OAH_WIKI_INDEX_MODEL_MISSING",
            Self::NotEmbeddingModel | Self::InvalidEmbedding | Self::DimensionMismatch { .. } => {
                "OAH_WIKI_INDEX_MODEL_UNUSABLE"
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ListedModel<'a> {
    pub name: &'a str,
    pub resolved: Cow<'a, str>,
    pub digest: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CheckedModel<'a> {
    pub version: String,
    pub model: ListedModel<'a>,
    pub dimensions: usize,
}

/// Return the requested spelling and the exact name to look up in the listing.
pub fn model_names(name: &str) -> Result<(&str, Cow<'_, str>), MetadataError> {
    let (path, tag) = match name.split_once(':') {
        Some((path, tag)) => (path, Some(tag)),
        None => (name, None),
    };
    if name.len() > 128 || !path.split('/').all(name_part) || tag.is_some_and(|tag| !name_part(tag))
    {
        return Err(MetadataError::InvalidName);
    }
    match tag {
        Some(tag) if tag == "cloud" || tag.ends_with("-cloud") => Err(MetadataError::CloudName),
        Some(_) => Ok((name, Cow::Borrowed(name))),
        None => Ok((name, Cow::Owned(format!("{name}:latest")))),
    }
}

fn name_part(part: &str) -> bool {
    let mut bytes = part.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub fn version(body: &[u8]) -> Result<String, MetadataError> {
    let answer: Value = decode(body)?;
    let version = answer
        .get("version")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty())
        .ok_or(MetadataError::InvalidVersion)?;
    Ok(version.chars().take(40).collect())
}

pub fn listed_model<'a>(name: &'a str, body: &[u8]) -> Result<ListedModel<'a>, MetadataError> {
    let (name, resolved) = model_names(name)?;
    let answer: Value = decode(body)?;
    let models = answer
        .get("models")
        .and_then(Value::as_array)
        .ok_or(MetadataError::InvalidTags)?;
    let (index, found) = models
        .iter()
        .enumerate()
        .find(|(_, item)| {
            ["name", "model"]
                .iter()
                .any(|key| item.get(key).and_then(Value::as_str) == Some(resolved.as_ref()))
        })
        .ok_or(MetadataError::ModelMissing)?;

    let digest = found
        .get("digest")
        .and_then(Value::as_str)
        .map(|digest| digest.strip_prefix("sha256:").unwrap_or(digest))
        .filter(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or(MetadataError::ModelNotLocal)?;

    // Value can round a large integer to a float or a tiny float to zero.
    // Read the selected row's numeric evidence from its original JSON tokens.
    let fields = listed_fields(body, index)?;
    let size = fields.get("size").map_or("", |size| size.get());
    if ["remote_host", "remote_model"].iter().any(|key| {
        fields
            .get(*key)
            .is_some_and(|flag| remote_marker(flag.get()))
    }) || !matches!(size.as_bytes().first(), Some(b'1'..=b'9'))
        || !size.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(MetadataError::ModelNotLocal);
    }
    if found
        .get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|caps| !caps.iter().any(|cap| cap.as_str() == Some("embedding")))
    {
        return Err(MetadataError::NotEmbeddingModel);
    }
    Ok(ListedModel {
        name,
        resolved,
        digest: digest.to_owned(),
    })
}

type Fields<'a> = BTreeMap<String, &'a RawValue>;

fn listed_fields(body: &[u8], index: usize) -> Result<Fields<'_>, MetadataError> {
    let root: Fields<'_> = decode(body)?;
    let tags = root.get("models").ok_or(MetadataError::InvalidTags)?;
    let rows: Vec<&RawValue> = decode(tags.get().as_bytes())?;
    let row = rows.get(index).ok_or(MetadataError::ModelMissing)?;
    decode(row.get().as_bytes())
}

fn remote_marker(raw: &str) -> bool {
    match raw.as_bytes().first() {
        Some(b'[' | b'{') => !raw[1..raw.len() - 1].trim().is_empty(),
        Some(b'-' | b'0'..=b'9') => raw.parse::<f64>() != Ok(0.0),
        _ => !matches!(raw, "null" | "false" | "\"\""),
    }
}

pub fn measure(body: &[u8], configured: Option<usize>) -> Result<usize, MetadataError> {
    let answer: Value = decode(body)?;
    let first = answer
        .get("embeddings")
        .and_then(Value::as_array)
        .and_then(|vectors| vectors.first())
        .and_then(Value::as_array)
        // Python's numeric type check includes bools in a vector, unlike the size check.
        .filter(|vector| {
            !vector.is_empty() && vector.iter().all(|x| x.is_number() || x.is_boolean())
        })
        .ok_or(MetadataError::InvalidEmbedding)?;
    let measured = first.len();
    if let Some(configured) = configured
        && configured != measured
    {
        return Err(MetadataError::DimensionMismatch {
            measured,
            configured,
        });
    }
    Ok(measured)
}

/// Validate three in-memory responses in release order. A transport caller can
/// use the individual checks before making each subsequent request.
pub fn checked_model<'a>(
    name: &'a str,
    configured: Option<usize>,
    version_body: &[u8],
    tags_body: &[u8],
    embed_body: &[u8],
) -> Result<CheckedModel<'a>, MetadataError> {
    let version = version(version_body)?;
    let model = listed_model(name, tags_body)?;
    let dimensions = measure(embed_body, configured)?;
    Ok(CheckedModel {
        version,
        model,
        dimensions,
    })
}

fn decode<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, MetadataError> {
    serde_json::from_slice(body).map_err(|_| MetadataError::InvalidJson)
}
