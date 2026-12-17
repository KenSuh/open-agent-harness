use super::{BUNDLE_LIMIT, ENTRY_LIMIT, Part, TOO_LARGE, refused, screen_hit};
use crate::lease_document::LeaseWriteError;
use serde_json::Value;

pub(crate) struct Original {
    pub evidence_id: String,
    pub sha: String,
    pub kind: &'static str,
    pub text: String,
    pub projectable: bool,
    pub(super) evidence: usize,
    pub(super) blob: usize,
}

pub(super) struct Decoded {
    pub(super) text: String,
    pub(super) canonical: bool,
}

pub(super) fn decode_originals(
    task: &str,
    part: &Part,
    record: &Value,
) -> Result<Vec<Vec<Decoded>>, LeaseWriteError> {
    let uninspectable = || refused(task, format!("{part} has uninspectable originals"));
    let mut count = 0;
    let mut total = 0;
    let mut groups = Vec::new();
    for envelope in record["portable_evidence"].as_array().into_iter().flatten() {
        let mut blobs = Vec::new();
        for blob in envelope["blobs"].as_array().ok_or_else(uninspectable)? {
            count += 1;
            if count > ENTRY_LIMIT {
                return Err(LeaseWriteError::new(
                    TOO_LARGE,
                    format!("{part} exceeds the original entry bound"),
                ));
            }
            let data = blob["data"].as_str().ok_or_else(uninspectable)?;
            let (bytes, canonical) = decode(data).ok_or_else(|| {
                refused(
                    task,
                    format!("{part} has an original that cannot be decoded"),
                )
            })?;
            total += bytes.len();
            if total > BUNDLE_LIMIT {
                return Err(LeaseWriteError::new(
                    TOO_LARGE,
                    format!("{part} exceeds the bounded original inspection"),
                ));
            }
            let text = String::from_utf8(bytes).map_err(|_| {
                refused(
                    task,
                    format!("an original of {part} is not screenable UTF-8 text"),
                )
            })?;
            if text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
            {
                return Err(refused(
                    task,
                    format!("an original of {part} contains an unscreenable text control"),
                ));
            }
            if let Some(rule) = screen_hit(&text) {
                return Err(refused(
                    task,
                    format!("an original of {part} matches the privacy rule {rule}"),
                ));
            }
            blobs.push(Decoded { text, canonical });
        }
        groups.push(blobs);
    }
    Ok(groups)
}

fn decode(encoded: &str) -> Option<(Vec<u8>, bool)> {
    let data = encoded.trim_end_matches('=');
    let padding = encoded.len() - data.len();
    let tail = data.len() % 4;
    if tail == 1 || padding != (4 - tail) % 4 {
        return None;
    }
    let mut decoded = Vec::with_capacity(data.len() * 3 / 4);
    let (mut bits, mut available) = (0_u16, 0);
    for b in data.bytes() {
        let digit = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u16::from(digit);
        available += 6;
        if available >= 8 {
            available -= 8;
            decoded.push((bits >> available) as u8);
        }
    }
    let canonical = bits & ((1 << available) - 1) == 0;
    Some((decoded, canonical))
}

impl Original {
    pub(super) fn data<'a>(&self, record: &'a mut Value) -> &'a mut Value {
        &mut record["portable_evidence"][self.evidence]["blobs"][self.blob]["data"]
    }

    pub fn codec_problem(&self) -> Option<String> {
        codec_problem(&self.text)
    }
}

fn codec_problem(text: &str) -> Option<String> {
    if text.starts_with('\u{feff}') {
        return Some("it starts with a byte-order mark".into());
    }
    if text.contains('\r') {
        return Some("it holds CR line ends".into());
    }
    let longest = text
        .split('\n')
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    (longest > 2000).then(|| {
        format!("a line has {longest} characters, more than the 2000 the Read tool returns whole")
    })
}
