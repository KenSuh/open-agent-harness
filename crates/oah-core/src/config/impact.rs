// 원본 CLI의 Impact 설정에서 명시한 목록이 없을 때만 위키 경로를 상속한다.
use super::{ConfigError, SourceConfig, SourceTable, Value, tools};

impl SourceConfig {
    /// Impact inherits a valid wiki folder only in the absence of an explicit list.
    ///
    /// # Errors
    /// Propagates [`Self::section`] errors for `impact`. An invalid wiki setting is ignored.
    pub fn impact_section(&self, defaults: &SourceTable) -> Result<SourceTable, ConfigError> {
        let mut merged = self.section("impact", defaults)?;
        if self
            .file()
            .values()
            .get_path(&["impact", "wiki_dirs"])
            .is_none()
            && let Some(dir) = tools::selected_wiki_dir(self.file())
        {
            merged.insert("wiki_dirs", Value::Array(vec![Value::from(dir)]).into());
        }
        Ok(merged)
    }
}
