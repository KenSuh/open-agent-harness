// 데스크톱에서 설정 키와 값을 TOML로 기록할 때의 표기를 담당한다.
use super::Value;
use std::fmt;

impl Value {
    /// The value written as TOML, in the form OAH uses for the values it writes.
    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        encode_value(self, &mut out);
        out
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_toml())
    }
}

/// A key as TOML: bare when it can be, otherwise a basic string.
pub(crate) fn encode_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        key.to_string()
    } else {
        let mut out = String::new();
        encode_string(key, &mut out);
        out
    }
}

fn encode_value(value: &Value, out: &mut String) {
    match value {
        Value::String(text) => encode_string(text, out),
        Value::Integer(number) => out.push_str(&number.to_string()),
        Value::WideInteger(number) => {
            let n = number.get();
            if n.sign() == num_bigint::Sign::Minus {
                out.push_str(&n.to_string());
            } else {
                out.push_str("0x");
                out.push_str(&n.to_str_radix(16));
            }
        }
        Value::Float(number) => {
            if number.is_nan() {
                out.push_str("nan");
            } else if number.is_infinite() {
                out.push_str(if *number > 0.0 { "inf" } else { "-inf" });
            } else {
                // Debug always shows a fraction or an exponent, which TOML needs for a float.
                out.push_str(&format!("{number:?}"));
            }
        }
        Value::Boolean(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Datetime(datetime) => out.push_str(datetime.text()),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                encode_value(item, out);
            }
            out.push(']');
        }
        Value::Table(table) => {
            if table.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{ ");
            for (index, (key, item)) in table.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                out.push_str(&encode_key(key));
                out.push_str(" = ");
                encode_value(item, out);
            }
            out.push_str(" }");
        }
    }
}

fn encode_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            ch if (ch as u32) < 0x20 || ch as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}
