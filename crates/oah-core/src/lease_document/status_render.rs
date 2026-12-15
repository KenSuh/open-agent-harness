use std::fmt::Write;

use serde::Serialize;

use super::{DOCUMENT_LIMIT, json};

pub(super) fn status_line(mut text: String, windows: bool) -> String {
    text.push('\n');
    if windows {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

pub(super) fn push_text(output: &mut String, text: &[u8]) {
    push_decoded(output, text, String::push_str);
}

fn push_decoded(output: &mut String, mut text: &[u8], push: fn(&mut String, &str)) {
    while let Err(error) = std::str::from_utf8(text) {
        let (valid, remaining) = text.split_at(error.valid_up_to());
        push(output, std::str::from_utf8(valid).unwrap());
        let [0xed, middle @ 0xa0..=0xbf, low @ 0x80..=0xbf, rest @ ..] = remaining else {
            unreachable!("lease text is UTF-8 with escaped surrogates preserved");
        };
        let unit = 0xd000 | (u16::from(middle & 0x3f) << 6) | u16::from(low & 0x3f);
        write!(output, "\\u{unit:04x}").unwrap();
        text = rest;
    }
    push(output, std::str::from_utf8(text).unwrap());
}

#[derive(Serialize)]
struct Status<T> {
    leases: Vec<T>,
}

pub(super) fn render_json(leases: Vec<impl Serialize>, windows: bool) -> Option<String> {
    let projected = serde_json::to_string(&Status { leases }).expect("validated lease projection");
    pretty(&projected, DOCUMENT_LIMIT * 8).map(|text| status_line(text, windows))
}

// RawValue bypasses serde's pretty printer. Walk the validated tokens in order, including
// saved object keys that may contain lone surrogates and integers wider than u64.
fn pretty(projected: &str, limit: usize) -> Option<String> {
    let mut out = String::with_capacity(projected.len());
    let mut depth = 0;
    let mut tokens = json::tokens(projected).peekable();
    while let Some(token) = tokens.next() {
        match token {
            "[" | "{" => {
                out.push_str(token);
                let close = if token == "[" { "]" } else { "}" };
                if tokens.next_if_eq(&close).is_some() {
                    out.push_str(close);
                } else {
                    depth += 1;
                    indent(&mut out, depth);
                }
            }
            "]" | "}" => {
                depth -= 1;
                indent(&mut out, depth);
                out.push_str(token);
            }
            "," => {
                out.push(',');
                indent(&mut out, depth);
            }
            ":" => out.push_str(": "),
            _ if token.starts_with('"') => {
                out.push('"');
                push_decoded(&mut out, &json::string(token)?, push_ascii);
                out.push('"');
            }
            "-0" => out.push('0'),
            "true" | "false" | "null" => out.push_str(token),
            _ if token.contains(['.', 'e', 'E']) => push_float(&mut out, token.parse().ok()?),
            _ => out.push_str(token),
        }
        // Bound indentation expansion of deeply nested, otherwise valid extension data.
        if out.len() > limit {
            return None;
        }
    }
    Some(out)
}

fn indent(out: &mut String, depth: usize) {
    out.push('\n');
    out.extend(std::iter::repeat_n(' ', depth * 2));
}

fn push_ascii(out: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    let quoted = serde_json::to_string(text).expect("JSON string");
    for unit in quoted[1..quoted.len() - 1].encode_utf16() {
        if unit < 0x7f {
            out.push(unit as u8 as char);
        } else {
            write!(out, "\\u{unit:04x}").unwrap();
        }
    }
}

fn push_float(out: &mut String, value: f64) {
    if value.is_infinite() {
        out.push_str(if value.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        });
        return;
    }
    let shortest = format!("{value:e}");
    let (mantissa, exponent) = shortest.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let precision = mantissa.bytes().filter(u8::is_ascii_digit).count() - 1;
    if (-4..16).contains(&exponent) {
        let places = (precision as i32 - exponent).max(1) as usize;
        write!(out, "{value:.places$}").unwrap();
    } else {
        let rounded = format!("{value:.precision$e}");
        let (digits, _) = rounded.split_once('e').unwrap();
        write!(out, "{digits}e{exponent:+03}").unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::{pretty, render_json, status_line};
    use serde_json::value::RawValue;

    #[test]
    fn saved_values_are_rendered_in_order_on_both_platforms() {
        let raw = r#"{ "z" : ["\u0061\/\u007F", "🐈\uD800", "\\ud800", "\uDC80"],
            "a" : {"\uDFFF": [0.2500, -0, -0.0, 1e-5, 1.0e16, 1234567890123456789012345], "x": {}} }"#;
        let row: &RawValue = serde_json::from_str(raw).unwrap();
        let expected = r#"{
  "leases": [
    {
      "z": [
        "a/\u007f",
        "\ud83d\udc08\ud800",
        "\\ud800",
        "\udc80"
      ],
      "a": {
        "\udfff": [
          0.25,
          0,
          -0.0,
          1e-05,
          1e+16,
          1234567890123456789012345
        ],
        "x": {}
      }
    }
  ]
}
"#;
        assert_eq!(render_json(vec![row], false).unwrap(), expected);
        assert_eq!(
            render_json(vec![row], true).unwrap(),
            expected.replace('\n', "\r\n")
        );
        assert_eq!(
            render_json(Vec::<&RawValue>::new(), true).unwrap(),
            "{\r\n  \"leases\": []\r\n}\r\n"
        );
        assert_eq!(
            status_line("reason\nnext".into(), true),
            "reason\r\nnext\r\n"
        );
    }

    #[test]
    fn expanded_json_over_the_limit_is_never_truncated() {
        let expected = "[\n  \"\\u00e9\"\n]";
        assert_eq!(pretty("[\"é\"]", expected.len()).unwrap(), expected);
        assert_eq!(pretty("[\"é\"]", expected.len() - 1), None);
    }
}
