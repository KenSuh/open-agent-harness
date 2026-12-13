// 파일을 읽은 뒤 기본값과 병합한 표와 알림을 확인한다.
use super::file::{BOM, ConfigFile, Merger};
use super::write::parse_values;
use super::{Table, notice_codes};
use std::path::Path;

fn file(text: &str) -> ConfigFile {
    ConfigFile::from_bytes(
        Path::new(".oah/config.toml"),
        Some(text.as_bytes().to_vec()),
    )
    .unwrap()
}

fn defaults(text: &str) -> Table {
    parse_values(text, "defaults").unwrap()
}

#[test]
fn a_missing_file_is_empty_and_every_section_is_its_defaults() {
    let config = ConfigFile::from_bytes(Path::new("x/config.toml"), None).unwrap();
    assert!(!config.exists());
    let wanted = defaults("a = 1\n");
    assert_eq!(config.section("s", &wanted).unwrap().table, wanted);
}

#[test]
fn nested_tables_merge_key_by_key() {
    let config = file("[s.inner]\nb = 3\n");
    let merged = config
        .section("s", &defaults("[inner]\na = 1\nb = 2\n"))
        .unwrap();
    assert_eq!(merged.table, defaults("[inner]\na = 1\nb = 3\n"));
    assert!(merged.notices.is_empty());
}

#[test]
fn an_unknown_key_is_a_notice_and_is_left_out() {
    let config = file("[s]\na = 5\nzz = 1\n");
    let merged = config.section("s", &defaults("a = 1\nb = 2\n")).unwrap();
    assert_eq!(merged.table, defaults("a = 5\nb = 2\n"));
    assert_eq!(merged.notices.len(), 1);
    assert_eq!(merged.notices[0].code(), notice_codes::UNKNOWN_KEY);
    assert_eq!(merged.notices[0].keys(), ["s.zz".to_string()]);
}

#[test]
fn an_empty_default_table_accepts_any_key() {
    let config = file("[s.open]\n\"model-a\" = \"high\"\n");
    let merged = config.section("s", &defaults("[open]\n")).unwrap();
    assert_eq!(merged.table, defaults("[open]\n\"model-a\" = \"high\"\n"));
}

#[test]
fn the_used_part_holds_only_given_known_keys() {
    let config = file("[s]\na = 5\nzz = 1\n[s.inner]\nq = 1\n");
    let mut merger = Merger::new("f");
    let given = config
        .values()
        .get("s")
        .unwrap()
        .as_table()
        .unwrap()
        .clone();
    let (_, used) = merger
        .merge(&defaults("a = 1\n[inner]\nb = 2\n"), &given, "s")
        .unwrap();
    assert_eq!(used, defaults("a = 5\n"));
}

#[test]
fn a_crlf_file_with_a_bom_reads_like_lf() {
    let mut bytes = BOM.to_vec();
    bytes.extend_from_slice(b"[s]\r\na = 2\r\n");
    let config = ConfigFile::from_bytes(Path::new("f"), Some(bytes)).unwrap();
    assert!(config.has_bom());
    assert_eq!(config.values(), &defaults("[s]\na = 2\n"));
}
