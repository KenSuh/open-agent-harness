use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Value, json};

use crate::ci::diff::{lines, matches, range};
use crate::intent::python_repr;
use crate::review::{
    json::{canonical, sha256_hex},
    license,
};

use super::{ReadError, SourceReader, model::hex_digest, state::State};

const PATH_LIMIT: usize = 200;
const DIFF_LIMIT: usize = 50;
const LINE_LIMIT: usize = 200;
const TOTAL_LIMIT: usize = 64 * 1024;
const OBSERVATION_LIMIT: usize = 10_000;
const CONTEXT: usize = 2;
const IDENTITY: &[&str] = &["mode", "blob", "size", "sha256"];
const SCOPE: &[&str] = &["track", "paths", "ref", "tag_prefix"];
const RELEASE: &[&str] = &[
    "id",
    "tag",
    "tag_object",
    "commit",
    "tree",
    "prerelease",
    "published_at",
    "metadata_digest",
];
const DOCUMENT: &[&str] = &[
    "final_url",
    "content_type",
    "bytes",
    "sha256",
    "text_sha256",
];

impl SourceReader {
    pub fn diff(&self, id: &str, from: &str, to: &str) -> Result<Value, ReadError> {
        if hex_digest(from).is_none() || hex_digest(to).is_none() {
            return Err(ReadError::refuse(
                "OAH_SOURCES_USAGE: --from and --to are snapshot digests (sha256:...)",
            ));
        }
        let before = self.snapshot(from)?;
        let after = self.snapshot(to)?;
        let (Some(before), Some(after)) = (&before, &after) else {
            let missing = if before.is_none() { from } else { to };
            return Ok(json!({
                "version": 1, "kind": "oah-source-diff",
                "source_identity": {"id": id, "from": from, "to": to},
                "from": {"snapshot": from}, "to": {"snapshot": to},
                "completeness": "unavailable", "problems": [format!("snapshot-unavailable:{missing}")],
            }));
        };
        let provider = string(&after["spec"]["provider"]);
        let locator = string(&after["spec"]["locator"]);
        if before["spec"]["provider"] != provider || before["spec"]["locator"] != locator {
            return Err(ReadError::refuse(
                "OAH_SOURCES_SOURCE_MISMATCH: the two snapshots come from different sources; diff compares snapshots of one provider and locator",
            ));
        }
        let observations = match self.registry()?.remove(id) {
            Some(Some(spec)) if (spec.provider(), spec.locator()) == (provider, locator) => {
                self.observations(&spec, OBSERVATION_LIMIT)?
            }
            Some(Some(_)) => {
                return Err(ReadError::refuse(format!(
                    "OAH_SOURCES_SOURCE_MISMATCH: source {id} is registered for another provider or locator than these snapshots; an ID that was reused is not a comparison",
                )));
            }
            Some(None) => {
                return Err(ReadError::environment(format!(
                    "OAH_SOURCES_STATE_CORRUPT: the registry entry {} cannot be read",
                    python_repr(id),
                )));
            }
            None => Vec::new(),
        };

        let old_files = by_path(&before["files"]);
        let new_files = by_path(&after["files"]);
        let names: BTreeSet<_> = old_files.keys().chain(new_files.keys()).copied().collect();
        let mut added = Vec::new();
        let mut removed = Vec::new();
        let mut changed = Vec::new();
        let mut unchanged = 0;
        let mut diffs = TextDiffs::default();
        for name in names {
            let old = old_files.get(name).map(|item| fields(item, IDENTITY));
            let new = new_files.get(name).map(|item| fields(item, IDENTITY));
            if old == new {
                unchanged += 1;
                continue;
            }
            let (kind, group) = match (&old, &new) {
                (None, _) => ("added", &mut added),
                (_, None) => ("removed", &mut removed),
                (Some(old), Some(new)) => {
                    diffs.add(
                        &self.state,
                        format!("path:{name}"),
                        &old["sha256"],
                        &new["sha256"],
                    )?;
                    ("changed", &mut changed)
                }
            };
            group.push(json!({"path": name, "change": kind, "from": old, "to": new}));
        }
        let counts = json!({"added": added.len(), "removed": removed.len(), "changed": changed.len(), "unchanged": unchanged});
        let entries: Vec<_> = added.into_iter().chain(removed).chain(changed).collect();
        let beyond: Vec<_> = entries
            .iter()
            .skip(PATH_LIMIT)
            .map(|item| &item["path"])
            .collect();

        let old_license = &before["license"];
        let new_license = &after["license"];
        let old_ids = license_ids(old_license);
        let new_ids = license_ids(new_license);
        if old_ids != new_ids {
            let old = by_path(&old_license["files"]);
            for file in array(&new_license["files"]) {
                let path = string(&file["path"]);
                if let Some(previous) = old.get(path)
                    && previous["sha256"] != file["sha256"]
                {
                    diffs.add(
                        &self.state,
                        format!("license:{path}"),
                        &previous["sha256"],
                        &file["sha256"],
                    )?;
                }
            }
        }
        let old_release = &before["observed"]["release"];
        let new_release = &after["observed"]["release"];
        let release = if old_release.is_null() && new_release.is_null() {
            Value::Null
        } else {
            let mut changed = changed_fields(old_release, new_release, RELEASE);
            let old = &old_release["notes"]["sha256"];
            let new = &new_release["notes"]["sha256"];
            if old != new {
                changed.push("notes");
                if !string(old).is_empty() && !string(new).is_empty() {
                    diffs.add(&self.state, "release-notes".into(), old, new)?;
                }
            }
            let mut from = fields(old_release, RELEASE);
            let mut to = fields(new_release, RELEASE);
            from["notes"] = old_release["notes"].clone();
            to["notes"] = new_release["notes"].clone();
            json!({"from": from, "to": to, "changed": changed})
        };
        let old_doc = &before["document"];
        let new_doc = &after["document"];
        let document = if old_doc.is_null() && new_doc.is_null() {
            Value::Null
        } else {
            if old_doc["text_sha256"] != new_doc["text_sha256"] {
                diffs.add(
                    &self.state,
                    "document-text".into(),
                    &old_doc["text_sha256"],
                    &new_doc["text_sha256"],
                )?;
            }
            json!({"from": fields(old_doc, DOCUMENT), "to": fields(new_doc, DOCUMENT),
                   "changed": changed_fields(old_doc, new_doc, DOCUMENT)})
        };
        let policy = canonical(
            &json!({"version": "license-policy-v1", "license_allow": self.license_allow,
                                       "verification_policy": "source-verification-v1"}),
        );
        let policy = format!("sha256:{}", sha256_hex(policy.as_bytes()));
        let eligible_from = self.eligibility(old_license)?;
        let eligible_to = self.eligibility(new_license)?;
        let problems = diffs.problems();
        let summary = |snapshot: &str, value: &Value| {
            json!({
                "snapshot": snapshot, "spec_digest": value["spec_digest"], "content_key": value["content_key"],
            })
        };
        Ok(json!({
            "version": 1, "kind": "oah-source-diff",
            "source_identity": {"id": id, "from": from, "to": to, "provider": provider, "locator": locator},
            "from": summary(from, before), "to": summary(to, after),
            "completeness": if problems.is_empty() { "complete" } else { "partial" },
            "scope": {"compared": if before["spec_digest"] != after["spec_digest"] { "spec" } else { "same-spec" },
                      "from": fields(&before["spec"], SCOPE), "to": fields(&after["spec"], SCOPE)},
            "paths": {"counts": counts, "unchanged_compared_by": "identity", "entries": entries,
                      "display_limit": PATH_LIMIT, "beyond_display_limit": beyond},
            "license": {"source_bytes_changed": old_ids != new_ids, "from": old_ids, "to": new_ids,
                        "eligibility": {"policy": policy, "from": eligible_from, "to": eligible_to,
                                        "changed": eligible_from != eligible_to}},
            "release": release, "document": document,
            "notices": {"from": before["notices"], "to": after["notices"]},
            "observation_times": {"from": times(&observations, from), "to": times(&observations, to)},
            "text_diffs": diffs.items, "omitted_diffs": diffs.omitted,
            "limits": {"paths": PATH_LIMIT, "diffs": DIFF_LIMIT, "lines": LINE_LIMIT, "bytes": TOTAL_LIMIT},
            "problems": problems,
        }))
    }

    pub(super) fn eligibility(
        &self,
        evidence: &Value,
    ) -> Result<license::EligibilityStatus, ReadError> {
        let read_error = OnceCell::new();
        let verdict = license::verdict(Some(evidence), &|hash| match self.state.blob(hash) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = read_error.set(error);
                None
            }
        });
        if let Some(error) = read_error.into_inner() {
            return Err(error.into());
        }
        Ok(license::eligibility(&verdict, &self.license_allow).status)
    }
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn by_path(files: &Value) -> BTreeMap<&str, &Value> {
    array(files)
        .iter()
        .map(|item| (string(&item["path"]), item))
        .collect()
}

fn fields(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .map(|key| (key.to_string(), value[*key].clone()))
            .collect(),
    )
}

fn changed_fields<'a>(old: &Value, new: &Value, keys: &'a [&str]) -> Vec<&'a str> {
    keys.iter()
        .copied()
        .filter(|key| old[*key] != new[*key])
        .collect()
}

fn license_ids(evidence: &Value) -> Vec<Value> {
    if evidence.is_null() {
        return Vec::new();
    }
    let mut ids: Vec<_> = ["files", "notices"]
        .into_iter()
        .map(|key| {
            Value::Array(
                array(&evidence[key])
                    .iter()
                    .map(|item| fields(item, &["path", "sha256"]))
                    .collect(),
            )
        })
        .collect();
    ids.push(evidence["declared"].clone());
    ids
}

fn times(observations: &[Value], digest: &str) -> Value {
    let mut records = observations
        .iter()
        .filter(|record| record["snapshot"] == digest);
    let Some(newest) = records.next() else {
        return Value::Null;
    };
    let mut count = 1;
    let mut oldest = newest;
    for record in records {
        count += 1;
        oldest = record;
    }
    json!({"verified_at": oldest["verified_at"], "first_observed_at": oldest["observed_at"],
           "confirmed_at": newest["confirmed_at"], "observations": count,
           "first_observation": oldest["digest"], "last_observation": newest["digest"]})
}

pub fn escape(text: &str) -> String {
    static UNSAFE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]--[\t]]").unwrap());
    UNSAFE
        .replace_all(text, |matched: &Captures<'_>| {
            let ch = matched[0].chars().next().expect("one Unicode scalar");
            format!("\\u{:04x}", u32::from(ch))
        })
        .into_owned()
}

#[derive(Default)]
struct TextDiffs {
    count: usize,
    bytes: usize,
    items: Vec<Value>,
    omitted: Vec<Value>,
}

impl TextDiffs {
    fn add(
        &mut self,
        state: &State,
        name: String,
        old: &Value,
        new: &Value,
    ) -> Result<(), ReadError> {
        let before = state.blob(string(old))?;
        let after = state.blob(string(new))?;
        let item = match (before.as_deref(), after.as_deref()) {
            (Some(before), Some(after)) => match (decode_text(before), decode_text(after)) {
                (Some(before), Some(after))
                    if self.count < DIFF_LIMIT && self.bytes < TOTAL_LIMIT =>
                {
                    self.count += 1;
                    let mut preview = Preview {
                        remaining: TOTAL_LIMIT - self.bytes,
                        ..Preview::default()
                    };
                    if before != after {
                        unified(before, after, &mut preview);
                    }
                    self.bytes = TOTAL_LIMIT - preview.remaining;
                    json!({"item": name, "status": if preview.truncated { "truncated" } else { "complete" },
                           "label": "external-data", "lines": preview.lines, "total_lines": preview.total})
                }
                (Some(_), Some(_)) => {
                    self.omitted
                        .push(json!({"item": name, "reason": "diff-limit"}));
                    json!({"item": name, "status": "omitted"})
                }
                _ => json!({"item": name, "status": "binary-no-text-diff"}),
            },
            _ => json!({"item": name, "status": "unavailable"}),
        };
        self.items.push(item);
        Ok(())
    }

    fn problems(&self) -> Vec<&'static str> {
        let mut problems = Vec::new();
        if self
            .items
            .iter()
            .any(|item| item["status"] == "unavailable")
        {
            problems.push("bytes-unavailable");
        }
        if !self.omitted.is_empty() || self.items.iter().any(|item| item["status"] == "truncated") {
            problems.push("text-diff-limited");
        }
        problems
    }
}

fn decode_text(data: &[u8]) -> Option<&str> {
    std::str::from_utf8(data)
        .ok()
        .filter(|text| !text.contains('\0'))
}

#[derive(Default)]
struct Preview {
    lines: Vec<String>,
    total: usize,
    remaining: usize,
    truncated: bool,
}

impl Preview {
    fn push(&mut self, prefix: &str, line: &str) {
        self.total += 1;
        if self.truncated
            || self.lines.len() == LINE_LIMIT
            || prefix.len() + line.len() + 1 > self.remaining
        {
            self.truncated = true;
            return;
        }
        let rendered = format!("{prefix}{}", escape(line));
        let size = rendered.len() + 1;
        if size > self.remaining {
            self.truncated = true;
            return;
        }
        self.remaining -= size;
        self.lines.push(rendered);
    }

    fn extend(&mut self, prefix: &str, lines: &[&str]) {
        for line in lines {
            self.push(prefix, line);
        }
    }
}

fn unified(before: &str, after: &str, output: &mut Preview) {
    let (a, b) = (lines(before, false), lines(after, false));
    let mut edits = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (old, new, size) in matches(&a, &b) {
        if i != old || j != new {
            edits.push((i, old, j, new));
        }
        (i, j) = (old + size, new + size);
    }
    if edits.is_empty() {
        return;
    }
    output.push("--- ", "");
    output.push("+++ ", "");
    for hunk in edits.chunk_by(|left, right| right.0 - left.1 <= CONTEXT * 2) {
        let (a0, _, b0, _) = hunk[0];
        let (_, a1, _, b1) = hunk[hunk.len() - 1];
        let (a0, b0) = (a0.saturating_sub(CONTEXT), b0.saturating_sub(CONTEXT));
        let (a1, b1) = ((a1 + CONTEXT).min(a.len()), (b1 + CONTEXT).min(b.len()));
        output.push("", &format!("@@ -{} +{} @@", range(a0, a1), range(b0, b1)));
        let mut previous = a0;
        for &(old_start, old_end, new_start, new_end) in hunk {
            output.extend(" ", &a[previous..old_start]);
            output.extend("-", &a[old_start..old_end]);
            output.extend("+", &b[new_start..new_end]);
            previous = old_end;
        }
        output.extend(" ", &a[previous..a1]);
    }
}
