// 파일 시스템에서 설정 바이트를 읽고 경로와 입출력 오류를 각 호출자의 규약에 맞춘다.
use super::file::Reader;
use super::{ConfigError, ConfigFile, SourceConfig};
use crate::fsx::{self, FsxError};
use std::path::Path;

impl ConfigFile {
    /// Reads `path`. Messages name the file by its path.
    pub fn read(path: &Path) -> Result<ConfigFile, ConfigError> {
        Self::read_for(path, Reader::Desktop)
    }

    fn read_for(path: &Path, reader: Reader) -> Result<ConfigFile, ConfigError> {
        let where_ = path.display().to_string();
        let bytes = fsx::read_optional(path).map_err(|error| {
            let reason = error.io_error().map_or_else(|| error.to_string(), ToString::to_string);
            let reason = match reader {
                Reader::Source => reason
                    .rsplit_once(" (os error ")
                    .map_or(reason.as_str(), |(message, _)| message),
                Reader::Desktop => &reason,
            };
            ConfigError::invalid(format!(
                "{where_} cannot be read ({reason}); make it a readable file or remove it to use the defaults"
            ))
        })?;
        let location = if reader == Reader::Source && bytes.is_none() {
            super::source::RELATIVE.to_owned()
        } else {
            where_
        };
        Self::decode(path, bytes, location, reader)
    }
}

impl SourceConfig {
    /// Read `.oah/config.toml` under the project root. Only a missing file gives empty defaults.
    ///
    /// # Errors
    /// Returns `OAH_CONFIG_INVALID` for unreadable files, invalid UTF-8 or invalid TOML.
    pub fn load(root: &Path) -> Result<Self, ConfigError> {
        let root = root.strip_prefix(".").unwrap_or(root);
        let path = root.join(".oah").join("config.toml");
        let file = ConfigFile::read_for(&path, Reader::Source)?;
        Ok(Self {
            has_path: file.exists(),
            file,
        })
    }
}

impl From<FsxError> for ConfigError {
    fn from(error: FsxError) -> Self {
        let text = error.to_string();
        let message = text
            .strip_prefix(error.code())
            .and_then(|rest| rest.strip_prefix(": "))
            .unwrap_or(&text)
            .to_string();
        ConfigError::new(error.code(), message)
    }
}
