use crate::paths::Env;
use std::io;

#[cfg(windows)]
pub(super) mod registry;
#[cfg(windows)]
mod search;

const MAX_UNITS: usize = 32_767;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Value {
    raw: String,
    expand: bool,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "ambiguous or invalid Windows PATH",
    )
}

impl Value {
    fn decode(units: &[u16], expand: bool) -> io::Result<Self> {
        let text = units.strip_suffix(&[0]).ok_or_else(invalid)?;
        if units.len() > MAX_UNITS || text.contains(&0) {
            return Err(invalid());
        }
        Ok(Self {
            raw: String::from_utf16(text).map_err(|_| invalid())?,
            expand,
        })
    }

    fn expanded(&self, env: &Env) -> io::Result<String> {
        if !self.expand {
            return Ok(self.raw.clone());
        }
        let mut text = String::new();
        let mut rest = self.raw.as_str();
        while let Some((prefix, tail)) = rest.split_once('%') {
            let Some((name, after)) = tail.split_once('%') else {
                break;
            };
            text.push_str(prefix);
            if let Some(value) = env.var(name) {
                text.push_str(value.to_str().ok_or_else(invalid)?);
            } else {
                text.push('%');
                text.push_str(name);
                text.push('%');
            }
            if text.len() > MAX_UNITS * 4 {
                return Err(invalid());
            }
            rest = after;
        }
        text.push_str(rest);
        if text.encode_utf16().count() >= MAX_UNITS {
            return Err(invalid());
        }
        Ok(text)
    }

    fn append(&self, dir: &str) -> io::Result<Self> {
        validate(dir)?;
        if !self.raw.matches('"').count().is_multiple_of(2)
            || (self.expand && self.raw.to_ascii_lowercase().contains("%path%"))
        {
            return Err(invalid());
        }
        let mut raw = self.raw.clone();
        if !raw.is_empty() && !raw.ends_with(';') {
            raw.push(';');
        }
        raw.push_str(dir);
        if raw.encode_utf16().count() >= MAX_UNITS {
            return Err(invalid());
        }
        Ok(Self {
            raw,
            expand: self.expand,
        })
    }
}

fn validate(path: &str) -> io::Result<()> {
    let bytes = path.as_bytes();
    if !matches!(bytes, [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..])
        || path.contains('%')
        || path[2..].contains([':', '"', ';', '*', '?', '<', '>', '|'])
        || path.chars().any(char::is_control)
        || path.split(['\\', '/']).any(|s| s.ends_with([' ', '.']))
    {
        return Err(invalid());
    }
    Ok(())
}

fn entries(text: &str) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut dir = String::new();
    let mut quoted = false;
    for ch in text.chars() {
        match ch {
            '"' => quoted = !quoted,
            ';' if !quoted => dirs.push(std::mem::take(&mut dir)),
            _ => dir.push(ch),
        }
    }
    if quoted {
        dirs.extend(dir.split(';').map(str::to_owned));
    } else {
        dirs.push(dir);
    }
    dirs.retain(|s| !s.is_empty());
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_raw_type_quotes_separators_and_unicode() {
        let root = std::env::temp_dir();
        let env = Env::new(root).unwrap().with("USERPROFILE", r"C:\OahQa\A B");
        let raw = r#""C:\Program Files\기존";;%USERPROFILE%\Tools;C:\Temp;"#;
        let mut units: Vec<_> = raw.encode_utf16().collect();
        units.push(0);
        let value = Value::decode(&units, true).unwrap();
        let parsed = entries(&value.expanded(&env).unwrap());
        assert_eq!(
            parsed,
            [r"C:\Program Files\기존", r"C:\OahQa\A B\Tools", r"C:\Temp"]
        );
        let next = value.append(r"C:\OahQa\A B\.oah\bin").unwrap();
        assert!(next.expand);
        assert_eq!(next.raw, format!(r"{raw}C:\OahQa\A B\.oah\bin"));
        let literal = Value {
            raw: r"C:\100%\Tools".into(),
            expand: false,
        };
        assert_eq!(
            entries(&literal.expanded(&env).unwrap()),
            std::slice::from_ref(&literal.raw)
        );
        assert!(!literal.append(r"C:\bin").unwrap().expand);
        assert_eq!(Value::default().append(r"C:\bin").unwrap().raw, r"C:\bin");
    }

    #[test]
    fn foreign_entries_preserve_text_and_expand_before_splitting() {
        let env = Env::new(std::env::temp_dir())
            .unwrap()
            .with("TOOLS", r"C:\one;C:\two");
        let raw = r#"%OLD_SDK%\bin;\\server\share;.; C:\lib;;"C:\X;Y";%TOOLS%;C:\한글\..;"#;
        let value = Value {
            raw: raw.into(),
            expand: true,
        };
        assert_eq!(
            entries(&value.expanded(&env).unwrap()),
            [
                r"%OLD_SDK%\bin",
                r"\\server\share",
                ".",
                r" C:\lib",
                r"C:\X;Y",
                r"C:\one",
                r"C:\two",
                r"C:\한글\.."
            ]
        );
        assert_eq!(
            entries(r#"broken;"malformed;C:\usable"#),
            ["broken", "malformed", r"C:\usable"]
        );
        let next = value.append(r"C:\owned").unwrap();
        assert_eq!(next.raw, format!(r"{raw}C:\owned"));
        assert!(next.expand);
    }

    #[test]
    fn rejects_ambiguous_or_lossy_edits() {
        for units in [&[0xd800, 0][..], &[0, 65, 0], &[65], &[]] {
            assert!(Value::decode(units, false).is_err());
        }
        for raw in [r#""C:\open"#, "%PATH%"] {
            let value = Value {
                raw: raw.to_owned(),
                expand: true,
            };
            assert!(value.append(r"C:\bin").is_err());
        }
        for dir in [
            r#""C:\open"#,
            r"C:\foo;relative",
            "%PATH%",
            "%MISSING%",
            r"C:\bin\..",
            r#""C:\a;b""#,
            r"C:\bad;dir",
            r"C:\%dir%",
            r"\\?\C:\bin",
            r"C:\bad.",
            "C:\\bad\n",
        ] {
            assert!(Value::default().append(dir).is_err());
        }
        let huge = Value {
            raw: "한".repeat(MAX_UNITS - 4),
            expand: false,
        };
        assert!(huge.append(r"C:\bin").is_err());
    }
}
