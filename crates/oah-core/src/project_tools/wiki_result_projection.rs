//! Assemble the released semantic answer from already verified fixture rows.
//!
//! The ordered rows come from the same resolved response as the metadata. The
//! resolver's strict JSON profile applies to the whole response, and its already
//! rendered diagnostics (including the Unicode 14 nested repr limit) pass through.
//! Scalar evidence outside the match table yields null. JSON arrays and objects
//! raise TypeError at `_MATCH.get` on the first unique hit that uses them.
//! Lone surrogate escapes in response JSON are refused by the resolver.
//! Passage matching uses the existing Unicode 16 case fold, as in CPython 3.14.4.
//! Runtimes with older Unicode tables can choose a different best line.
//!
//! Callbacks run in hit order with the zero-based line index and exact note line,
//! including for unique hits past `count`. A retained surrogate in the title
//! refuses before evidence and the callback. Score conversion follows the callback.
//! Earlier callbacks are observable if a later row fails. In the release, mirror
//! reads interleave with callbacks and TypeError or OverflowError can escape
//! `search`. This stage begins after verification, so the caller owns that ordering.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::{
    wiki_gbrain_results::ResolvedResults,
    wiki_mirror_content::VerifiedRow,
    wiki_semantic_passage::{
        UnsupportedTitle, best_line, find_passage, heading_at, is_python_space, note_lines,
        outline, query_terms, snippet, title, unmatched_snippet,
    },
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum UnsupportedProjection {
    RowJson,
    Title(UnsupportedTitle),
    UnhashableEvidence,
    NonFiniteScore,
}

#[derive(Debug, Serialize)]
pub(super) struct ProjectedResults<'a> {
    pub(super) results: Vec<ProjectedHit<'a>>,
    pub(super) truncated: bool,
    dropped: usize,
    degraded: &'a [String],
}

#[derive(Debug, Serialize)]
pub(super) struct ProjectedHit<'a> {
    pub(super) path: &'a str,
    pub(super) title: String,
    pub(super) heading: &'a str,
    pub(super) line: usize,
    located: bool,
    #[serde(rename = "match")]
    match_strength: Option<&'static str>,
    current: bool,
    pub(super) snippet: String,
    score: Option<f64>,
}

pub(super) fn project<'a>(
    resolved: &'a ResolvedResults<'_, '_>,
    verified: &'a [VerifiedRow<'_>],
    query: &str,
    count: usize,
    snippet_chars: isize,
    mut is_current: impl FnMut(&str, usize, &str) -> bool,
) -> Result<ProjectedResults<'a>, UnsupportedProjection> {
    let terms = query_terms(query);
    let mut notes = HashMap::new();
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for verified in verified {
        let path = verified.row.path;
        let (lines, start, headings) = notes.entry(path).or_insert_with(|| {
            let lines = note_lines(&verified.text);
            let (start, headings) = outline(&lines);
            (lines, start, headings)
        });
        let fields: HashMap<String, &RawValue> = decode(verified.row.row_json)?;
        let passage = passage(&fields)?;
        let found = find_passage(lines, &passage);
        let index = found.map_or(*start, |(first, length)| {
            best_line(lines, first, length, &terms)
        });
        if !seen.insert((path, index)) {
            continue;
        }
        results.push(ProjectedHit {
            path,
            title: title(path, lines, headings).map_err(UnsupportedProjection::Title)?,
            heading: heading_at(headings, index),
            line: index + 1,
            located: found.is_some(),
            match_strength: match_strength(fields.get("evidence").copied())?,
            current: is_current(path, index, lines[index]),
            snippet: if found.is_some() {
                snippet(lines, index, snippet_chars)
            } else {
                unmatched_snippet(&passage, snippet_chars)
            },
            score: score(fields.get("score").copied())?,
        });
    }
    let truncated = results.len() > count;
    results.truncate(count);
    Ok(ProjectedResults {
        results,
        truncated,
        dropped: resolved.dropped,
        degraded: &resolved.degraded,
    })
}

fn passage(fields: &HashMap<String, &RawValue>) -> Result<String, UnsupportedProjection> {
    for key in ["chunk_text", "snippet", "text", "content"] {
        if let Some(raw) = fields.get(key).filter(|raw| raw.get().starts_with('"')) {
            let text: String = decode(raw.get())?;
            if !text.trim_matches(is_python_space).is_empty() {
                return Ok(text);
            }
        }
    }
    Ok(String::new())
}

fn match_strength(raw: Option<&RawValue>) -> Result<Option<&'static str>, UnsupportedProjection> {
    let Some(raw) = raw.map(RawValue::get) else {
        return Ok(None);
    };
    match raw.as_bytes()[0] {
        b'[' | b'{' => Err(UnsupportedProjection::UnhashableEvidence),
        b'"' => Ok(match decode::<String>(raw)?.as_str() {
            "exact_title_match" | "high_vector_match" | "keyword_exact" => Some("strong"),
            "weak_semantic" => Some("weak"),
            _ => None,
        }),
        _ => Ok(None),
    }
}

fn score(raw: Option<&RawValue>) -> Result<Option<f64>, UnsupportedProjection> {
    let Some(raw) = raw
        .map(RawValue::get)
        .filter(|raw| matches!(raw.as_bytes()[0], b'-' | b'0'..=b'9'))
    else {
        return Ok(None);
    };
    // The raw token avoids the JSON decoder's approximate decimal conversion.
    // Python parses integer -0 as zero, while -0.0 and signed underflow keep their sign.
    let value = if raw == "-0" {
        0.0
    } else {
        raw.parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or(UnsupportedProjection::NonFiniteScore)?
    };
    // Round the binary value directly to six decimal places with ties to even.
    Ok(Some(format!("{value:.6}").parse().expect("finite score")))
}

fn decode<'a, T: Deserialize<'a>>(raw: &'a str) -> Result<T, UnsupportedProjection> {
    serde_json::from_str(raw).map_err(|_| UnsupportedProjection::RowJson)
}
