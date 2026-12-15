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

pub(super) fn push_decoded(output: &mut String, mut text: &[u8], push: impl Fn(&mut String, &str)) {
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
    // Use serde_json's shortest digits (ties to even). Its fixed range starts at
    // exponent -5, one lower than CPython's. Move the point without rounding.
    let shortest = serde_json::to_string(&value).expect("finite JSON number");
    if let Some((mantissa, exponent)) = shortest.split_once('e') {
        let exponent: i32 = exponent.parse().unwrap();
        write!(out, "{mantissa}e{exponent:+03}").unwrap();
    } else if let Some(digits) = shortest.trim_start_matches('-').strip_prefix("0.0000") {
        if value.is_sign_negative() {
            out.push('-');
        }
        let (first, rest) = digits.split_at(1);
        out.push_str(first);
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest);
        }
        out.push_str("e-05");
    } else {
        out.push_str(&shortest);
    }
}

#[cfg(test)]
mod tests {
    use super::{pretty, push_float, render_json, status_line};
    use serde_json::value::RawValue;

    #[test]
    fn floats_use_cpython_shortest_digits() {
        let power = f64::from_bits(0x3e70_0000_0000_0000);
        let scientific_midpoint = f64::from_bits(0x3e60_0000_0000_0000);
        let midpoint = f64::from_bits(0x4310_0000_0000_0001);
        for (value, expected) in [
            (power, "5.960464477539063e-08"),
            (-power, "-5.960464477539063e-08"),
            (scientific_midpoint, "2.9802322387695312e-08"),
            (midpoint, "1125899906842624.2"),
            (-midpoint, "-1125899906842624.2"),
            (-0.0, "-0.0"),
            (1e-4, "0.0001"),
            (1.25e-5, "1.25e-05"),
            (-1e-5, "-1e-05"),
            (1e-6, "1e-06"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1e100, "1e+100"),
            (f64::from_bits(1), "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
        ] {
            let mut actual = String::new();
            push_float(&mut actual, value);
            assert_eq!(actual, expected, "{:#018x}", value.to_bits());
        }
    }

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
