use super::{CheckError, normalized_path, repr};
pub(in crate::cmd) use oah_core::python_json::{Document, Node, parse};
use std::fs;
use std::path::Path;

pub(super) fn check(
    path: &Path,
    key: Option<&str>,
    expected: Option<&str>,
) -> Result<String, CheckError> {
    let expected = expected.map(parse).transpose().map_err(|error| {
        CheckError::Usage(format!(
            "--equals must be JSON, such as '\"text\"', 3 or true ({error})"
        ))
    })?;
    let contents = read(path)?;
    let data = parse(&contents).map_err(|error| {
        CheckError::Failed(format!(
            "json: {} is not valid JSON ({error})",
            path.display()
        ))
    })?;
    let key = key.filter(|key| !key.is_empty());
    let mut selected = data.root();
    if let Some(key) = key {
        for part in key.split('.') {
            selected = selected.child(part).ok_or_else(|| {
                CheckError::Failed(format!(
                    "json: key {key} is not present (stopped at {})",
                    repr(part)
                ))
            })?;
        }
    }
    if let Some(expected) = expected
        && !selected.equal_to(&expected)
    {
        let location = key.unwrap_or("the document");
        return Err(CheckError::Failed(format!(
            "json: {location} is {}, expected {}",
            selected.preview(),
            expected.root().preview(),
        )));
    }
    let mut detail = path.display().to_string();
    if let Some(key) = key {
        detail.push(' ');
        detail.push_str(key);
    }
    Ok(detail)
}

fn read(path: &Path) -> Result<String, CheckError> {
    let display = path.display();
    let file = normalized_path(path);
    if !file.is_file() {
        return Err(CheckError::Failed(format!(
            "{display} does not exist or is not a file; fix the path in the CHECK line"
        )));
    }
    let bytes = fs::read(file)
        .map_err(|error| CheckError::Failed(format!("cannot read {display}: {error}")))?;
    String::from_utf8(bytes).map_err(|error| {
        let position = error.utf8_error();
        let reason = if position.error_len().is_none() {
            "unexpected end of data"
        } else if matches!(
            error.as_bytes().get(position.valid_up_to()),
            Some(0xc2..=0xf4)
        ) {
            "invalid continuation byte"
        } else {
            "invalid start byte"
        };
        CheckError::Failed(format!(
            "{display} is not UTF-8 text ({reason}); save it as UTF-8"
        ))
    })
}
