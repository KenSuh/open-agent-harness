// 설정의 문자열 한 값을 바꾸고 나머지 값과 원래 인코딩을 보존한다.
use super::encode::encode_key;
use super::file::{BOM, Reader, parse_for};
use super::{ConfigError, ConfigFile, Table, Value};

pub(crate) fn parse_values(text: &str, where_: &str) -> Result<Table, ConfigError> {
    parse_for(text, where_, Reader::Desktop)
}

impl ConfigFile {
    pub(crate) fn with_string(&self, path: &[&str], text: &str) -> Result<Vec<u8>, ConfigError> {
        let value = Value::from(text);
        let updated = if let [key] = path
            && !self.values().contains_key(key)
        {
            let newline = if self
                .text()
                .split_inclusive('\n')
                .next()
                .is_some_and(|line| line.ends_with("\r\n"))
            {
                "\r\n"
            } else {
                "\n"
            };
            let root_assignment = format!("{} = {}", encode_key(key), value.to_toml());
            let updated = format!("{root_assignment}{newline}{}", self.text());
            let mut expected = self.values().clone();
            expected.insert(*key, value);
            if parse_values(&updated, self.where_())? != expected {
                return Err(ConfigError::invalid(format!(
                    "{}: model edit changed other settings",
                    self.where_()
                )));
            }
            updated
        } else {
            let edit = super::patch::Op::Set {
                path: path.iter().map(|key| (*key).to_owned()).collect(),
                value,
            };
            super::patch::patch(self.text(), self.values(), &[edit], self.where_())?
        };
        let mut bytes = Vec::new();
        if self.has_bom() {
            bytes.extend_from_slice(BOM);
        }
        bytes.extend_from_slice(updated.as_bytes());
        Ok(bytes)
    }
}
