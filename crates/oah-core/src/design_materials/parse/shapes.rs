use serde_json::Value;

use super::{Result, invalid};

#[derive(Clone, Copy)]
enum Shape {
    Str,
    Int,
    Bool,
    Null,
    Object(&'static [(&'static str, Shape)]),
    List(&'static Shape),
    Any(&'static [Shape]),
}

use Shape::*;

const TEXT: Shape = Any(&[Str, Null]);
const STRINGS: Shape = List(&Str);
const FILE: Shape = Object(&[
    ("path", Str),
    ("mode", Str),
    ("blob", Str),
    ("size", Int),
    ("sha256", Str),
]);
const NOTICE: Shape = Object(&[("path", Str), ("blob", Str), ("sha256", Str)]);
const DECLARED: Shape = Any(&[
    Null,
    Object(&[("path", Str), ("field", Str), ("value", Str)]),
]);
const SCOPE: Shape = Object(&[
    ("path", Str),
    ("level", TEXT),
    ("files", STRINGS),
    ("nested", STRINGS),
]);
const SOURCE: Shape = Object(&[
    ("id", Str),
    ("provider", Str),
    ("locator", Str),
    ("track", Str),
    ("tag_prefix", Str),
    ("channel", Str),
    ("ref", TEXT),
    ("paths", STRINGS),
    ("manifest_path", TEXT),
    ("release_order", TEXT),
    ("selection_policy", TEXT),
    ("verification_policy", Str),
]);
const CHECKED: Shape = Object(&[
    ("observation", TEXT),
    ("attempted_at", TEXT),
    ("observed_at", TEXT),
    ("verified_at", TEXT),
    ("confirmed_at", TEXT),
    ("historical", Str),
    ("freshness_when_recorded", Str),
]);
const REVIEWED: Shape = Any(&[
    Null,
    Object(&[
        ("commit", TEXT),
        ("ref", TEXT),
        ("tree", TEXT),
        ("tag_object", TEXT),
        ("files", List(&FILE)),
    ]),
    Object(&[
        ("url", Str),
        ("final_url", Str),
        ("content_type", Str),
        ("bytes", Int),
        ("sha256", Str),
        ("text_sha256", Str),
        ("text_bytes", Int),
    ]),
]);
const RELEASE: Shape = Any(&[
    Null,
    Object(&[
        ("id", Int),
        ("tag", Str),
        ("tag_object", TEXT),
        ("commit", Str),
        ("tree", Str),
        ("channel", Str),
        ("prerelease", Bool),
        ("created_at", TEXT),
        ("published_at", TEXT),
        ("updated_at", TEXT),
        ("html_url", TEXT),
        ("metadata_digest", Str),
        ("release_observation", Str),
        (
            "notes",
            Any(&[Null, Object(&[("bytes", Int), ("sha256", Str)])]),
        ),
        ("selection", Str),
        ("limitations", STRINGS),
    ]),
]);
const LICENSE: Shape = Any(&[
    Null,
    Object(&[
        ("form", Str),
        ("expression", TEXT),
        ("ids", STRINGS),
        ("alternatives", STRINGS),
        ("strict", Bool),
        ("eligibility", Str),
        ("usable_under", TEXT),
        ("policy", STRINGS),
        ("policy_digest", Str),
        ("reason", Str),
        (
            "evidence",
            List(&Object(&[
                ("path", Str),
                ("blob", Str),
                ("sha256", Str),
                ("spdx", TEXT),
                ("strict", Bool),
            ])),
        ),
        ("notices", List(&NOTICE)),
        ("declared", DECLARED),
        ("scopes", List(&SCOPE)),
        ("problems", STRINGS),
    ]),
]);

pub(super) fn material(value: &Value, what: &str) -> Result<()> {
    for (field, shape) in [
        ("checked", CHECKED),
        ("reviewed", REVIEWED),
        ("release", RELEASE),
        ("license", LICENSE),
    ] {
        validate(&value[field], shape, &format!("{what}.{field}"))?;
    }
    Ok(())
}

pub(super) fn source(value: &Value, path: &str) -> Result<()> {
    validate(value, SOURCE, path)
}

fn validate(value: &Value, shape: Shape, path: &str) -> Result<()> {
    let expected = match shape {
        Object(fields) => {
            if value.as_object().is_some_and(|map| {
                map.len() == fields.len() && fields.iter().all(|(key, _)| map.contains_key(*key))
            }) {
                for &(key, child) in fields {
                    validate(&value[key], child, &format!("{path}.{key}"))?;
                }
                return Ok(());
            }
            let mut keys: Vec<_> = fields.iter().map(|(key, _)| *key).collect();
            keys.sort_unstable();
            return Err(invalid(format!(
                "{path} must be an object with exactly {}",
                keys.join(", ")
            )));
        }
        List(child) => {
            if let Some(items) = value.as_array() {
                for (index, item) in items.iter().enumerate() {
                    validate(item, *child, &format!("{path}[{index}]"))?;
                }
                return Ok(());
            }
            "a list"
        }
        Any(alternatives) => {
            if alternatives
                .iter()
                .any(|&shape| validate(value, shape, path).is_ok())
            {
                return Ok(());
            }
            "one of the permitted shapes"
        }
        Str if value.is_string() => return Ok(()),
        Str => "str",
        Int if super::fields::integer(value) => return Ok(()),
        Int => "int",
        Bool if value.is_boolean() => return Ok(()),
        Bool => "bool",
        Null if value.is_null() => return Ok(()),
        Null => "NoneType",
    };
    Err(invalid(format!("{path} must be {expected}")))
}
