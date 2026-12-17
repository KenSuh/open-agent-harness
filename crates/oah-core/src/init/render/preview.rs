use std::sync::LazyLock;

use regex::Regex;

use crate::intent::{python_printable, python_space};

pub(in crate::init) fn metadata(text: &str) -> String {
    if preview_text(text.as_bytes()).is_none() {
        return "<withheld metadata>".into();
    }
    text.chars()
        .map(|c| match c {
            '\r' => "\\r".into(),
            '\n' => "\\n".into(),
            '\t' => "\\t".into(),
            _ => c.to_string(),
        })
        .collect()
}

pub(in crate::init) fn preview_text(data: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(data).ok()?;
    (text
        .chars()
        .all(|c| python_printable(c) || matches!(c, '\r' | '\n' | '\t'))
        && !content_hit(text)
        && !token_hit(text)
        && !private_email(text)
        && !credential_value(text))
    .then_some(text)
}

fn content_hit(text: &str) -> bool {
    static RULES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?:^|[^A-Za-z0-9_])/(?:Users|home)/[\p{L}\p{N}_.-]+"#,
            r#"|(?i:(?:^|[^A-Za-z0-9])[A-Z]:\\{1,2}Users\\{1,2}[^\\/\s"'<>]+)"#,
            r"|(?:^|[^A-Za-z0-9])(?:sk-[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,}|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}(?:$|[^A-Za-z0-9]))",
            r"|-----BEGIN [A-Z ]*PRIVATE KEY-----|security\s+find-(?:generic|internet)-password",
        ))
        .expect("init preview content rules")
    });
    static ENV: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:[A-Z][A-Z0-9_]*)?(?:KEY|TOKEN|SECRET|PASSWORD)\s*[:=]")
            .expect("init preview environment assignment")
    });
    RULES.is_match(text)
        || ENV.find_iter(text).any(|m| {
            let boundary = m.start().checked_sub(1).is_none_or(|index| {
                let byte = text.as_bytes()[index];
                !byte.is_ascii_alphanumeric() && byte != b'_'
            });
            boundary && env_value(&text[m.end()..])
        })
}

fn env_value(value: &str) -> bool {
    let value = value.trim_start_matches(python_space);
    let quote = value.chars().next().filter(|c| matches!(c, '\'' | '"'));
    let content = quote.map_or(value, |quote| value.strip_prefix(quote).unwrap_or(value));
    if content.starts_with('<') || content.starts_with("${{") {
        return false;
    }
    static VARIABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\$(?:\{[A-Za-z_][A-Za-z0-9_]*\}|[A-Za-z_][A-Za-z0-9_]*(?:['"\s]|$))"#)
            .expect("init preview environment placeholder")
    });
    if VARIABLE.is_match(content) {
        return false;
    }
    match quote {
        Some(quote) => content.split_once(quote).is_some_and(|(inside, _)| {
            !inside.contains(['\r', '\n']) && inside.chars().count() >= 12
        }),
        None => content
            .split(python_space)
            .next()
            .is_some_and(|word| word.chars().count() >= 12),
    }
}

fn token_hit(text: &str) -> bool {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[A-Za-z0-9_+/=\-]{20,}").expect("init preview token alphabet")
    });
    TOKEN.find_iter(text).any(|token| {
        let token = token.as_str();
        let mut counts = [0_usize; 128];
        let mut distinct = Vec::new();
        for byte in token.bytes() {
            let i = usize::from(byte);
            if counts[i] == 0 {
                distinct.push(i);
            }
            counts[i] += 1;
        }
        let entropy: f64 = distinct
            .into_iter()
            .map(|i| {
                let fraction = counts[i] as f64 / token.len() as f64;
                -fraction * fraction.log2()
            })
            .sum();
        entropy >= 3.0
    })
}

fn private_email(text: &str) -> bool {
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").expect("init preview email")
    });
    EMAIL.find_iter(text).any(|m| {
        let address = m.as_str().to_ascii_lowercase();
        let Some((_, domain)) = address.rsplit_once('@') else {
            return false;
        };
        !matches!(
            address.as_str(),
            "noreply@github.com" | "noreply@anthropic.com" | "git@github.com"
        ) && ![
            "users.noreply.github.com",
            "example.com",
            "example.org",
            "example.net",
        ]
        .iter()
        .any(|allowed| {
            domain
                .strip_suffix(allowed)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
        }) && ![".example", ".test", ".invalid", ".localhost"]
            .iter()
            .any(|tld| domain.ends_with(tld))
    })
}

fn credential_value(text: &str) -> bool {
    static AUTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i:author[iİı]zat[iİı]on["']?\s*[:=])|(?:^|[^\p{L}\p{N}_])(?i:bearer|bas[iİı]c)\s+"#)
            .expect("init preview authorization")
    });
    static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?i:[\p{L}\p{N}_-]*(?:key|token|secret|password|cook[iİı]e|credent[iİı]al|account[_-]?[iİı]d)"#,
            r#"|(?:[\p{L}\p{N}_-]+[_-])?pat)["']?\s*[:=]"#,
        ))
        .expect("init preview credential assignment")
    });
    AUTH.is_match(text)
        || ASSIGNMENT.find_iter(text).any(|m| {
            !text[..m.start()].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-'))
                // The optional opening quote in the pinned pattern can backtrack.
                && text[m.end()..].trim_start_matches(python_space)
                    .starts_with(|c: char| !python_space(c) && !matches!(c, '$' | '<'))
        })
}
