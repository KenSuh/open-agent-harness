// CSV 읽기: 파이썬 csv 모듈의 excel 방언(newline="")과 같은 상태 기계로 줄 끝·따옴표·여러 줄 필드를 읽는다.
//! A CSV reader that behaves like Python's `csv.reader` with the `excel` dialect over `io.StringIO(text,
//! newline="")`, which v0.4.0 reads Epoch AI's CSV with: `,` delimiter, `"` quotes doubled inside a quoted field,
//! no escape character, non-strict, lines ending in `\n`, `\r\n` or `\r`, and quoted fields that span lines.

/// Python's default `csv.field_size_limit()`.
const FIELD_LIMIT: usize = 131_072;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    StartRecord,
    StartField,
    InField,
    InQuotedField,
    QuoteInQuotedField,
    EatNewline,
}

fn lines(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let end = text.find(['\r', '\n']).map_or(text.len(), |index| {
            index + 1 + usize::from(text[index..].starts_with("\r\n"))
        });
        let (line, rest) = text.split_at(end);
        text = rest;
        Some(line)
    })
}

struct Reader {
    state: State,
    field: String,
    field_len: usize,
    fields: Vec<String>,
}

impl Reader {
    fn save(&mut self) -> Result<(), String> {
        if self.fields.len() == 4096 {
            return Err("record has more than 4096 fields".to_owned());
        }
        self.fields.push(std::mem::take(&mut self.field));
        self.field_len = 0;
        Ok(())
    }

    fn add(&mut self, c: char) -> Result<(), String> {
        if self.field_len >= FIELD_LIMIT {
            return Err(format!("field larger than field limit ({FIELD_LIMIT})"));
        }
        self.field.push(c);
        self.field_len += 1;
        Ok(())
    }

    fn end_field(&mut self, eol: bool) -> Result<(), String> {
        self.save()?;
        self.state = if eol {
            State::StartRecord
        } else {
            State::EatNewline
        };
        Ok(())
    }

    /// One character, or the end of a line (`None`).
    fn step(&mut self, c: Option<char>) -> Result<(), String> {
        let newline = matches!(c, Some('\n' | '\r'));
        match self.state {
            State::StartRecord if c.is_none() => {}
            State::StartRecord if newline => self.state = State::EatNewline,
            State::StartRecord | State::StartField => match c {
                None => self.end_field(true)?,
                Some('\n' | '\r') => self.end_field(false)?,
                Some('"') => self.state = State::InQuotedField,
                Some(',') => {
                    self.save()?;
                    self.state = State::StartField;
                }
                Some(other) => {
                    self.add(other)?;
                    self.state = State::InField;
                }
            },
            State::InField => match c {
                None => self.end_field(true)?,
                Some('\n' | '\r') => self.end_field(false)?,
                Some(',') => {
                    self.save()?;
                    self.state = State::StartField;
                }
                Some(other) => self.add(other)?,
            },
            State::InQuotedField => match c {
                None => {}
                Some('"') => self.state = State::QuoteInQuotedField,
                Some(other) => self.add(other)?,
            },
            State::QuoteInQuotedField => match c {
                Some('"') => {
                    self.add('"')?;
                    self.state = State::InQuotedField;
                }
                Some(',') => {
                    self.save()?;
                    self.state = State::StartField;
                }
                None => self.end_field(true)?,
                Some('\n' | '\r') => self.end_field(false)?,
                Some(other) => {
                    self.add(other)?;
                    self.state = State::InField;
                }
            },
            State::EatNewline => match c {
                Some('\n' | '\r') => {}
                None => self.state = State::StartRecord,
                Some(_) => {
                    return Err("new-line character seen in unquoted field".into());
                }
            },
        }
        Ok(())
    }
}

pub(super) fn records(
    text: &str,
    mut visit: impl FnMut(&[String]) -> Result<(), String>,
) -> Result<(), String> {
    let mut reader = Reader {
        state: State::StartRecord,
        field: String::new(),
        field_len: 0,
        fields: Vec::new(),
    };
    for line in lines(text) {
        for c in line.chars() {
            reader.step(Some(c))?;
        }
        reader.step(None)?;
        if reader.state == State::StartRecord {
            visit(&reader.fields)?;
            reader.fields.clear();
        }
    }
    if reader.field_len != 0 || reader.state == State::InQuotedField {
        reader.save()?;
        visit(&reader.fields)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    fn records(text: &str) -> Result<Vec<Vec<String>>, String> {
        let mut rows = Vec::new();
        super::records(text, |row| {
            rows.push(row.to_vec());
            Ok(())
        })?;
        Ok(rows)
    }

    fn fields(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(|field| field.to_string()).collect())
            .collect()
    }

    #[test]
    fn quotes_double_inside_quoted_fields_and_fields_span_lines() {
        let read = records("a,\"b\"\"c\",d\r\n\"x\r\ny\",\"z\"w\n\n\"open").unwrap();
        assert_eq!(
            read,
            fields(&[&["a", "b\"c", "d"], &["x\r\ny", "zw"], &[], &["open"]])
        );
    }

    #[test]
    fn line_ends_are_newline_carriage_return_or_both() {
        assert_eq!(
            records("a\rb\nc\r\nd").unwrap(),
            fields(&[&["a"], &["b"], &["c"], &["d"]])
        );
        assert_eq!(records("a,\n").unwrap(), fields(&[&["a", ""]]));
    }
}
