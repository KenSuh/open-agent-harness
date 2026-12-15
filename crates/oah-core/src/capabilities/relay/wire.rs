use crate::lease_document::{json_tokens, sort_object_keys, source_decode_reason};
use crate::review::json::{python_float, sha256_hex};
use serde_json::{Value, value::RawValue};
use std::collections::BTreeMap;

pub(super) struct Document {
    pub value: Value,
    canonical: String,
}

impl Document {
    pub fn parse(raw: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(raw).map_err(|_| "is not UTF-8")?;
        if let Some(reason) = source_decode_reason(text) {
            let reason: String = reason.chars().take(80).collect();
            return Err(format!("is not valid JSON ({reason})"));
        }
        let mut depth = 0;
        let mut normalized = String::with_capacity(text.len());
        for token in json_tokens(text) {
            match token {
                "}" | "]" => depth -= 1,
                "," | ":" => {}
                _ if depth >= 32 => return Err("nests deeper than 32 levels".into()),
                "{" | "[" => depth += 1,
                _ => {}
            }
            match token.as_bytes()[0] {
                b'"' => {
                    let text = serde_json::from_str::<String>(token)
                        .map_err(|_| "is not valid UTF-8 JSON data")?;
                    normalized.push_str(&serde_json::to_string(&text).expect("JSON string"));
                }
                b'-' | b'0'..=b'9' if token.contains(['.', 'e', 'E']) => {
                    normalized.push_str(&python_float(
                        token.parse().expect("validated finite number"),
                    ));
                }
                _ => normalized.push_str(if token == "-0" { "0" } else { token }),
            }
        }
        let value = serde_json::from_str(&normalized).map_err(|_| "is not valid JSON data")?;
        let canonical = sort_object_keys(&normalized)
            .trim_end_matches('\n')
            .to_owned();
        Ok(Self { value, canonical })
    }

    pub fn body_digest(&self) -> String {
        let mut fields = self.fields();
        fields.remove("id");
        digest_bytes(
            serde_json::to_string(&fields)
                .expect("canonical object")
                .as_bytes(),
        )
    }

    pub fn field_digest(&self, key: &str) -> String {
        digest_bytes(self.fields()[key].get().as_bytes())
    }

    pub fn digest(&self) -> String {
        digest_bytes(self.canonical.as_bytes())
    }

    fn fields(&self) -> BTreeMap<String, &RawValue> {
        serde_json::from_str(&self.canonical).expect("checked canonical object")
    }
}

pub(super) fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}
