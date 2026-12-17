use serde_json::Value;

use super::model::{hex_digest, integer, version_one};

type Check = Result<(), String>;

enum Shape {
    Text,
    MaybeText,
    Int,
    Bool,
    List(&'static Shape),
    Object(&'static [(&'static str, Shape)]),
    MaybeObject(&'static [(&'static str, Shape)]),
}

use Shape::*;

const FILE: Shape = Object(&[
    ("path", Text),
    ("mode", Text),
    ("blob", Text),
    ("size", Int),
    ("sha256", Text),
]);
const ORIGINAL: Shape = Object(&[
    ("path", Text),
    ("blob", Text),
    ("size", Int),
    ("sha256", Text),
]);
const SCOPE: Shape = Object(&[
    ("path", Text),
    ("level", MaybeText),
    ("files", List(&Text)),
    ("nested", List(&Text)),
]);
const SPEC: Shape = Object(&[
    ("id", Text),
    ("provider", Text),
    ("locator", Text),
    ("track", Text),
    ("tag_prefix", Text),
    ("channel", Text),
    ("ref", MaybeText),
    ("paths", List(&Text)),
    ("manifest_path", MaybeText),
    ("release_order", MaybeText),
    ("selection_policy", MaybeText),
    ("verification_policy", Text),
]);
const LICENSE: Shape = Object(&[
    ("scopes", List(&SCOPE)),
    ("files", List(&ORIGINAL)),
    ("notices", List(&ORIGINAL)),
    (
        "declared",
        MaybeObject(&[("path", Text), ("field", Text), ("value", Text)]),
    ),
    ("problems", List(&Text)),
]);
const DOCUMENT: Shape = Object(&[
    ("url", Text),
    ("final_url", Text),
    ("status", Int),
    ("content_type", Text),
    ("charset", Text),
    ("bytes", Int),
    ("sha256", Text),
    ("text_sha256", Text),
    ("text_bytes", Int),
]);
const RELEASE: Shape = Object(&[
    ("id", Int),
    ("tag", Text),
    ("tag_object", MaybeText),
    ("commit", Text),
    ("metadata_digest", Text),
    ("tree", Text),
    ("prerelease", Bool),
    ("published_at", MaybeText),
    ("release_observation", Text),
    ("notes", MaybeObject(&[("bytes", Int), ("sha256", Text)])),
    ("selection", Text),
]);

fn shape(value: &Value, expected: &Shape, path: &str) -> Check {
    let problem = |expected: &str| Err(format!("{path} must be {expected}"));
    match expected {
        Text if !value.is_string() => problem("str"),
        MaybeText if !value.is_null() && !value.is_string() => {
            problem("one of the permitted shapes")
        }
        Int if !integer(value) => problem("int"),
        Bool if !value.is_boolean() => problem("bool"),
        List(child) => {
            let Some(items) = value.as_array() else {
                return problem("a list");
            };
            for (index, item) in items.iter().enumerate() {
                shape(item, child, &format!("{path}[{index}]"))?;
            }
            Ok(())
        }
        MaybeObject(fields) if !value.is_null() => {
            shape(value, &Object(fields), path).or_else(|_| problem("one of the permitted shapes"))
        }
        Object(fields) => {
            if !value.as_object().is_some_and(|map| {
                map.len() == fields.len() && fields.iter().all(|(key, _)| map.contains_key(*key))
            }) {
                let mut keys: Vec<_> = fields.iter().map(|(key, _)| *key).collect();
                keys.sort_unstable();
                return problem(&format!("an object with exactly {}", keys.join(", ")));
            }
            for (key, child) in *fields {
                shape(&value[*key], child, &format!("{path}.{key}"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(super) fn validate(manifest: &Value) -> Check {
    if manifest["kind"] != "oah-source-snapshot"
        || !version_one(&manifest["version"])
        || !manifest["spec"].is_object()
        || manifest["content_key"]
            .as_str()
            .and_then(hex_digest)
            .is_none()
    {
        return Err("is not a source snapshot".into());
    }
    validate_shape(manifest)
}

pub(super) fn validate_shape(manifest: &Value) -> Check {
    for key in ["notices", "problems"] {
        shape(&manifest[key], &List(&Text), &format!("manifest.{key}"))?;
    }
    shape(&manifest["verified"], &Bool, "manifest.verified")?;
    shape(&manifest["content_key"], &Text, "manifest.content_key")?;
    shape(&manifest["files"], &List(&FILE), "manifest.files")?;
    let mut spec = manifest["spec"]
        .as_object()
        .ok_or("manifest.spec is not an object")?
        .clone();
    spec.entry("id").or_insert(Value::String("manifest".into()));
    shape(&Value::Object(spec), &SPEC, "manifest.spec")?;
    let license = &manifest["license"];
    if !license.is_null() {
        if !license.is_object() {
            return Err("manifest.license is not an object".into());
        }
        let fields = ["scopes", "files", "notices", "declared", "problems"];
        let subset = Value::Object(
            fields
                .into_iter()
                .map(|key| (key.into(), license[key].clone()))
                .collect(),
        );
        shape(&subset, &LICENSE, "manifest.license")?;
        if !license["manifest"].is_null() {
            shape(&license["manifest"], &ORIGINAL, "manifest.license.manifest")?;
        }
    }
    if !manifest["document"].is_null() {
        shape(&manifest["document"], &DOCUMENT, "manifest.document")?;
    }
    let observed = &manifest["observed"];
    if !observed.is_object() {
        return Err("manifest.observed is not an object".into());
    }
    for key in ["commit", "ref", "tree"] {
        shape(
            &observed[key],
            &MaybeText,
            &format!("manifest.observed.{key}"),
        )?;
    }
    if !observed["release"].is_null() {
        shape(&observed["release"], &RELEASE, "manifest.observed.release")?;
    }
    Ok(())
}
