mod json;
mod original;
mod portable;

use std::ops::Range;

use original::Decoded;
pub(super) use original::Original;
use original::decode_originals;
use serde_json::{Value, json};

use crate::lease_document::LeaseWriteError;
use crate::review::json::canonical;

use super::{
    block::{Part, fence},
    privacy::screen_hit,
    refused,
};

pub(super) const ENTRY_LIMIT: usize = 512;
pub(super) const PART_LIMIT: usize = 1024 * 1024;
pub(super) const BUNDLE_LIMIT: usize = 4 * 1024 * 1024;
pub(super) const TOO_LARGE: &str = "OAH_DESIGN_CONTEXT_TOO_LARGE";

pub(super) enum Screened {
    Plain,
    Unrecognized(String),
    Materials(Materials),
}

pub(super) struct Materials {
    record: Value,
    body: Range<usize>,
    human_end: usize,
    pub originals: Vec<Original>,
}

pub(super) fn screen(task: &str, part: &Part) -> Result<Screened, LeaseWriteError> {
    let text = &part.text;
    let mut openers = text
        .split_inclusive('\n')
        .scan(0, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start, line.strip_suffix('\n').unwrap_or(line)))
        })
        .filter_map(|(start, line)| {
            let fence = line.strip_suffix("oah-materials")?;
            (fence.len() >= 3 && fence.bytes().all(|b| b == b'`')).then_some((
                start,
                fence,
                start + line.len(),
            ))
        });
    let Some((start, fence, info_end)) = openers.next() else {
        if let Some(rule) = screen_hit(text) {
            return Err(refused(
                task,
                format!("the semantic text of {part} matches the privacy rule {rule}"),
            ));
        }
        return Ok(Screened::Plain);
    };
    let refusal = |why| refused(task, format!("{part} {why}"));
    if text.len() >= PART_LIMIT {
        return Err(refusal("exceeds the bounded materials inspection"));
    }
    if info_end == text.len() || openers.next().is_some() {
        return Err(refusal("has an ambiguous materials record"));
    }
    let body_start = info_end + 1;
    let (body, following) = text[body_start..]
        .split_once('\n')
        .unwrap_or((&text[body_start..], ""));
    let record =
        json::parse(body).map_err(|_| refusal("cannot be screened as bounded materials JSON"))?;
    if !shape(&record) {
        return Err(refusal("has an unknown materials schema"));
    }
    let decoded = decode_originals(task, part, &record)?;
    let mut semantic = record.clone();
    for (n, blobs) in decoded.iter().enumerate() {
        for m in 0..blobs.len() {
            let data = &mut semantic["portable_evidence"][n]["blobs"][m]["data"];
            *data = Value::Null;
        }
    }
    let body_end = body_start + body.len();
    let hit = semantic_hit(&semantic).or_else(|| {
        screen_hit(&format!(
            "{}{}\n{following}",
            &text[..start],
            &text[start..info_end]
        ))
    });
    if let Some(rule) = hit {
        return Err(refused(
            task,
            format!("the materials record of {part} matches the privacy rule {rule}"),
        ));
    }
    if !text.ends_with('\n') || text.ends_with("\n\n") || following.split('\n').count() != 2 {
        return Ok(unknown(
            "its oah-materials block is not the one fenced block that ends the part",
        ));
    }
    if following.strip_suffix('\n') != Some(fence) {
        return Ok(unknown(
            "its oah-materials fence is not closed on the part's last line",
        ));
    }
    if body.split(|c| c != '`').any(|run| run.len() >= fence.len()) {
        return Ok(unknown(
            "its oah-materials JSON holds a backtick run as long as its fence",
        ));
    }
    if canonical(&record) != body {
        return Ok(unknown(
            "its oah-materials JSON is not canonical sorted compact JSON (an edited representation)",
        ));
    }
    match portable::originals(&record, decoded) {
        Ok(originals) => Ok(Screened::Materials(Materials {
            record,
            body: body_start..body_end,
            human_end: start,
            originals,
        })),
        Err(problem) => Ok(Screened::Unrecognized(problem)),
    }
}

fn unknown(reason: &str) -> Screened {
    Screened::Unrecognized(reason.to_owned())
}

fn shape(record: &Value) -> bool {
    portable::exact(
        record,
        &[
            "version",
            "lang",
            "narrative",
            "decision_inputs",
            "decisions",
            "materials",
            "stacks",
            "portable_evidence",
        ],
    ) && record["version"].as_u64() == Some(2)
        && matches!(record["lang"].as_str(), Some("en" | "ko"))
        && record["narrative"].is_string()
        && record["decision_inputs"].is_object()
        && ["decisions", "materials", "stacks", "portable_evidence"]
            .iter()
            .all(|key| record[*key].is_array())
}

fn semantic_hit(value: &Value) -> Option<&'static str> {
    match value {
        Value::String(text) => screen_hit(text),
        Value::Array(items) => items.iter().find_map(semantic_hit),
        Value::Object(items) => items
            .iter()
            .find_map(|(key, value)| screen_hit(key).or_else(|| semantic_hit(value))),
        _ => None,
    }
}

impl Materials {
    pub fn inspection(&self, text: &str) -> String {
        let mut record = self.record.clone();
        for original in &self.originals {
            *original.data(&mut record) = Value::Null;
        }
        format!(
            "{}{}{}",
            &text[..self.body.start],
            canonical(&record),
            &text[self.body.end..]
        )
    }

    pub fn projection(&self, text: &str) -> (String, String) {
        let mut record = self.record.clone();
        for original in self
            .originals
            .iter()
            .filter(|original| original.projectable)
        {
            *original.data(&mut record) = json!({"oah_read": original.sha, "bytes": original.text.len(),
                                               "sha256": format!("sha256:{}", original.sha)});
        }
        let render = |body: &str| {
            let fence = fence(body);
            format!(
                "{}{fence}oah-materials-projection\n{body}\n{fence}\n",
                &text[..self.human_end]
            )
        };
        let projected = render(&canonical(&record));
        for original in self
            .originals
            .iter()
            .filter(|original| !original.projectable)
        {
            *original.data(&mut record) = Value::Null;
        }
        (projected, render(&canonical(&record)))
    }
}
