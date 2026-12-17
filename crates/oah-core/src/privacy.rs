use std::sync::LazyLock;

use regex::Regex;

use crate::intent::python_space;

pub(crate) fn screen_hit(text: &str) -> Option<&'static str> {
    screen(text, false)
}

pub(crate) fn screen_local(text: &str) -> Option<&'static str> {
    screen(text, true)
}

fn screen(text: &str, local: bool) -> Option<&'static str> {
    static RULES: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
        [
            ("home-path", r#"(?:^|[^A-Za-z0-9_])/(?:Users|home)/[\p{L}\p{N}_.-]+|(?i:(?:^|[^A-Za-z0-9])[A-Z]:\\{1,2}Users\\{1,2}[^\\/\s\x1c-\x1f"'<>]+)"#),
            ("key", r"(?:^|[^A-Za-z0-9])(?:sk-[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,}|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}(?:$|[^A-Za-z0-9]))|-----BEGIN [A-Z ]*PRIVATE KEY-----"),
            ("keychain", r"security[\s\x1c-\x1f]+find-(?:generic|internet)-password"),
        ].into_iter().map(|(name, pattern)| (name, Regex::new(pattern).expect("privacy rule"))).collect()
    });
    for (name, pattern) in RULES.iter().take(2).skip(usize::from(local)) {
        if pattern.is_match(text) {
            return Some(name);
        }
    }
    static ENV: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:[A-Z][A-Z0-9_]*)?(?:KEY|TOKEN|SECRET|PASSWORD)[\s\x1c-\x1f]*[:=]")
            .expect("environment assignment rule")
    });
    if ENV.find_iter(text).any(|assignment| {
        let boundary = assignment.start().checked_sub(1).is_none_or(|before| {
            let byte = text.as_bytes()[before];
            !byte.is_ascii_alphanumeric() && byte != b'_'
        });
        boundary && secret(&text[assignment.end()..])
    }) {
        return Some("env-secret");
    }
    RULES[2].1.is_match(text).then_some("keychain")
}

fn secret(value: &str) -> bool {
    let value = value.trim_start_matches(python_space);
    let quote = value.starts_with(['\'', '"']).then(|| &value[..1]);
    let content = if quote.is_some() { &value[1..] } else { value };
    if content.starts_with('<') || content.starts_with("${{") {
        return false;
    }
    if let Some(variable) = content.strip_prefix('$') {
        let rest = variable.strip_prefix('{').unwrap_or(variable);
        if rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            let end = rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let suffix = &rest[end..];
            if if variable.starts_with('{') {
                suffix.starts_with('}')
            } else {
                suffix.starts_with(['\'', '"'])
                    || suffix.is_empty()
                    || suffix.starts_with(python_space)
            } {
                return false;
            }
        }
    }
    match quote {
        Some(quote) => content.find(quote).is_some_and(|end| {
            !content[..end].contains(['\r', '\n']) && content[..end].chars().count() >= 12
        }),
        None => content
            .split(python_space)
            .next()
            .is_some_and(|word| word.chars().count() >= 12),
    }
}
