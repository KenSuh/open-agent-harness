// 숫자 값의 원문 범위를 보존한다. 문서 전체의 문법 판정은 기존 TOML 1.0 파서가 맡는다.
use super::{Value, file::Reader};
use num_bigint::BigInt;
use std::{borrow::Cow, collections::HashMap, ops::Range};
use toml_parser::decoder::ScalarKind;
use toml_parser::parser::{Event, EventKind, RecursionGuard, parse_document};
use toml_parser::{Raw, Source, Span};

/// An equal-width zero is a placeholder only at a recorded scalar span. Neither
/// its spelling nor its order in the parsed tree identifies it (dotted keys).
#[derive(Default)]
pub(super) struct Numbers {
    pub wide: HashMap<Range<usize>, Value>,
    pub limit: Option<usize>,
}

// tomllib converts a matched number before checking its delimiter. A broken
// exponent or separator can therefore follow a decimal that already failed.
fn exceeds_limit(raw: &str) -> bool {
    let mut rest = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    if rest.len() <= 4300 || rest.starts_with('0') {
        return false;
    }
    let digit = |c: char| c.is_ascii_digit();
    let mut count = 0;
    while let Some(tail) = rest.strip_prefix(digit) {
        count += 1;
        rest = tail
            .strip_prefix('_')
            .filter(|s| s.starts_with(digit))
            .unwrap_or(tail);
    }
    let fraction = rest.strip_prefix('.');
    let exponent = rest
        .strip_prefix(['e', 'E'])
        .map(|s| s.strip_prefix(['+', '-']).unwrap_or(s));
    count > 4300 && !fraction.or(exponent).is_some_and(|s| s.starts_with(digit))
}

impl Numbers {
    pub fn adapt<'a>(&mut self, text: &'a str, reader: Reader) -> Cow<'a, str> {
        let source = Source::new(text);
        let mut input = Cow::Borrowed(text);
        let mut visit = |event: Event| {
            if event.kind() != EventKind::Scalar || event.encoding().is_some() {
                return;
            }
            let Some(token) = source.get(event) else {
                return;
            };
            // An unquoted scalar event can include later atoms on the same line.
            let raw = token.as_str().split([' ', '\t']).next().unwrap_or_default();
            let start = event.span().start();
            let span = start..start + raw.len();
            if reader == Reader::Source && raw.contains(['e', 'E', '.']) {
                let negative = format!("-{}", raw.strip_prefix('+').unwrap_or(raw));
                if negative
                    .parse::<toml_edit::Value>()
                    .is_ok_and(|v| v.as_float() == Some(f64::NEG_INFINITY))
                {
                    input
                        .to_mut()
                        .replace_range(span, &format!("{:<width$}", "inf", width = raw.len()));
                    return;
                }
            }
            // The shortest out-of-range spelling is 0x8000000000000000.
            if raw.len() < 18 {
                return;
            }
            if exceeds_limit(raw) {
                self.limit.get_or_insert(span.start);
                return;
            }
            let mut digits = String::new();
            let mut error = None;
            let number = Raw::new_unchecked(raw, None, Span::new_unchecked(start, span.end));
            let ScalarKind::Integer(radix) = number.decode_scalar(&mut digits, &mut error) else {
                return;
            };
            if error.is_some() || i64::from_str_radix(&digits, radix.value()).is_ok() {
                return;
            }
            if let Some(n) = BigInt::parse_bytes(digits.as_bytes(), radix.value()) {
                self.wide.insert(span.clone(), Value::from(n));
                let zero = format!("0x{}", "0".repeat(raw.len() - 2));
                input.to_mut().replace_range(span, &zero);
            }
        };
        // Bound discovery like toml_edit. Only its final parse can accept the document.
        let mut guard = RecursionGuard::new(&mut visit, 80);
        parse_document(&source.lex().into_vec(), &mut guard, &mut ());
        input
    }
}
