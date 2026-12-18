// 설정 읽기 시험: 기본값·BOM/CRLF·잘못된 바이트·알 수 없는 키 알림·v0.4.0 단계/엔진 해석 규칙을 확인하고, 읽기가 파일을 바꾸지 않는지 본다.
use oah_core::config::{
    AgentId, AgentSource, AssignmentSource, ConfigFile, Format, ProjectConfig, SourceConfig,
    SourceTable, SourceValue, StageFormat, Table, UserSettings, Value, codes, notice_codes,
};
use std::fs;

#[test]
fn toml_10_grammar_is_the_parse_boundary() {
    let invalid = [
        "info = {\nname = \"sample\",\n}\n",
        "info = { name = \"sample\", }\n",
        "text = \"\\e\"\n",
        "text = \"\\x1b\"\n",
        "time = 12:34\n",
        "time = 2024-01-02T12:34Z\n",
    ];
    for text in invalid {
        let error =
            ConfigFile::from_bytes(Path::new("config.toml"), Some(text.as_bytes().to_vec()))
                .unwrap_err();
        assert_eq!(error.code(), "OAH_CONFIG_INVALID", "{text:?}");
    }
    let valid = [
        "info = { name = \"sample\", nested = { value = 1 } }\n",
        "items = [\n1,\n2,\n]\n",
        "text = \"\\u001b\"\n",
        "time = 12:34:56\n",
        "time = 2024-01-02T12:34:56Z\n",
    ];
    for text in valid {
        let file = ConfigFile::from_bytes(Path::new("config.toml"), Some(text.as_bytes().to_vec()))
            .unwrap();
        assert_eq!(file.source_bytes(), Some(text.as_bytes()));
    }
}
use std::path::{Path, PathBuf};

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn empty() -> Project {
        Project {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn with_bytes(bytes: &[u8]) -> Project {
        let project = Project::empty();
        fs::create_dir_all(project.config().parent().unwrap()).unwrap();
        fs::write(project.config(), bytes).unwrap();
        project
    }

    fn with(text: &str) -> Project {
        Project::with_bytes(text.as_bytes())
    }

    fn config(&self) -> PathBuf {
        self.dir.path().join(".oah").join("config.toml")
    }

    fn read(&self) -> ProjectConfig {
        ProjectConfig::read(&self.config()).unwrap()
    }

    fn error(&self) -> oah_core::config::ConfigError {
        ProjectConfig::read(&self.config()).unwrap_err()
    }
}

/// Every file below `root` with its bytes and modification time.
fn listing(root: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let modified = fs::metadata(&path).unwrap().modified().unwrap();
                out.push((path.clone(), fs::read(&path).unwrap(), modified));
            }
        }
    }
    out.sort();
    out
}

fn codes_of(config: &ProjectConfig) -> Vec<&str> {
    config
        .notices()
        .iter()
        .map(|notice| notice.code())
        .collect()
}

#[test]
fn a_missing_file_reads_as_the_defaults_and_nothing_is_created() {
    let project = Project::empty();
    let config = project.read();
    assert_eq!(config.format(), Format::Missing);
    assert!(config.upgrade_warning().is_none());
    let effective = config.effective();
    let ids: Vec<&str> = effective
        .sections
        .iter()
        .map(|section| section.id.as_str())
        .collect();
    assert_eq!(ids, ["plan", "build", "review", "fix"]);
    assert_eq!(effective.agent_for("plan"), Some(AgentId::Claude));
    assert_eq!(effective.agent_for("build"), Some(AgentId::Claude));
    assert_eq!(effective.agent_for("review"), Some(AgentId::Codex));
    assert_eq!(effective.agent_for("fix"), Some(AgentId::Codex));
    assert_eq!(effective.agents.len(), 8);
    for agent in AgentId::ALL {
        assert_eq!(effective.agent(agent).tiers[3].effort, "high");
    }
    assert_eq!(effective.models.profile, "balanced");
    assert!(config.notices().is_empty());
    assert!(
        listing(project.dir.path()).is_empty(),
        "reading created a file"
    );
    assert!(
        !project.config().parent().unwrap().exists(),
        "reading created .oah"
    );
}

#[test]
fn a_byte_order_mark_and_crlf_line_ends_are_accepted() {
    let project =
        Project::with_bytes(b"\xEF\xBB\xBF[stages]\r\nplan = \"codex\"\r\nfix = \"claude\"\r\n");
    let config = project.read();
    assert_eq!(config.format(), Format::Current);
    assert!(config.file().has_bom());
    assert_eq!(config.effective().agent_for("plan"), Some(AgentId::Codex));
    assert_eq!(config.effective().agent_for("fix"), Some(AgentId::Claude));
}

#[test]
fn bytes_that_are_not_utf8_or_not_toml_are_invalid() {
    let error = Project::with_bytes(b"[stages]\nplan = \"\xC4\xDA\"\n").error();
    assert_eq!(error.code(), codes::INVALID);
    assert!(
        error.message().contains("is not UTF-8 (byte 17)"),
        "{error}"
    );

    let error = Project::with("[stages\nplan = 1\n").error();
    assert_eq!(error.code(), codes::INVALID);
    assert!(error.message().contains("is not valid TOML"), "{error}");
}

#[test]
fn a_wrong_type_is_refused_with_the_v040_wording() {
    let error = Project::with("[models]\nttl_hours = \"soon\"\n").error();
    assert_eq!(error.code(), codes::INVALID);
    assert!(
        error
            .message()
            .ends_with("models.ttl_hours must be a number, not a string; change it to a number or remove it to use the default"),
        "{error}"
    );
    let error = Project::with("stages = \"claude\"\n").error();
    assert!(
        error
            .message()
            .contains("stages must be a table, not a string"),
        "{error}"
    );
}

#[test]
fn unknown_keys_are_notices_and_reading_continues() {
    let config = Project::with("[models]\nprofil = \"efficient\"\nfetch_scores = false\n").read();
    assert_eq!(codes_of(&config), [notice_codes::UNKNOWN_KEY]);
    assert!(
        config.notices()[0]
            .message()
            .contains("unknown key models.profil")
    );
    assert_eq!(config.notices()[0].keys(), ["models.profil"]);
    assert_eq!(config.effective().models.profile, "balanced");
    assert!(!config.effective().models.fetch_scores);
}

#[test]
fn the_three_legacy_stage_keys_map_through_the_legacy_table() {
    let project = Project::with(
        "[stages]\ninitial = \"codex\"\nreview = \"claude\"\ncorrection = \"gemini\"\n",
    );
    let config = project.read();
    assert_eq!(config.format(), Format::Legacy);
    assert!(config.notices().is_empty());
    let effective = config.effective();
    assert_eq!(effective.stage_format, StageFormat::Legacy);
    let read: Vec<(&str, AgentId, AssignmentSource)> = effective
        .stages
        .iter()
        .map(|assignment| {
            (
                assignment.section.as_str(),
                assignment.agent,
                assignment.source,
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            ("plan", AgentId::Codex, AssignmentSource::Legacy("initial")),
            ("build", AgentId::Codex, AssignmentSource::Legacy("initial")),
            ("review", AgentId::Claude, AssignmentSource::File),
            (
                "fix",
                AgentId::Gemini,
                AssignmentSource::Legacy("correction")
            ),
        ]
    );
    let warning = config
        .upgrade_warning()
        .expect("a v0.4.0 file must warn before its first save");
    assert!(
        warning
            .message()
            .contains("oah 0.4 commands will stop reading")
    );
    assert!(warning.message().contains(".oah/config.toml.v0.4.bak"));
}

#[test]
fn review_alone_is_not_a_new_format_signal() {
    let config = Project::with("[stages]\nreview = \"claude\"\n").read();
    assert_eq!(config.format(), Format::Legacy);
    assert_eq!(
        config.effective().agent_for("review"),
        Some(AgentId::Claude)
    );
    assert_eq!(config.effective().agent_for("plan"), Some(AgentId::Claude));
    assert_eq!(config.effective().agent_for("fix"), Some(AgentId::Codex));
    assert!(config.upgrade_warning().is_some());
}

#[test]
fn new_stage_keys_win_and_legacy_keys_are_reported_ignored() {
    let config = Project::with(
        "[stages]\ninitial = \"codex\"\nbuild = \"gemini\"\ncorrection = \"claude\"\n",
    )
    .read();
    assert_eq!(config.format(), Format::Current);
    assert_eq!(codes_of(&config), [notice_codes::STAGES_LEGACY_IGNORED]);
    assert_eq!(
        config.notices()[0].keys(),
        ["stages.initial", "stages.correction"]
    );
    let effective = config.effective();
    assert_eq!(effective.stage_format, StageFormat::New);
    assert_eq!(effective.agent_for("build"), Some(AgentId::Gemini));
    assert_eq!(
        effective.agent_for("plan"),
        Some(AgentId::Claude),
        "unassigned built-ins keep their default"
    );
    assert_eq!(
        effective.agent_for("fix"),
        Some(AgentId::Codex),
        "correction is ignored, not read"
    );
}

#[test]
fn engines_are_read_as_agents_only_when_the_agents_table_is_absent() {
    let legacy = "[engines.claude]\ncommand = [\"claude\", \"--verbose\"]\npermission_mode = \"acceptEdits\"\n\
                  tools = [\"Read\"]\n\n[engines.claude.tiers.high]\neffort = \"max\"\ntimeout_min = 60\n";
    let config = Project::with(legacy).read();
    let claude = config.effective().agent(AgentId::Claude);
    assert_eq!(claude.source, AgentSource::Engines);
    assert_eq!(claude.command, ["claude", "--verbose"]);
    assert_eq!(claude.tiers[2].effort, "max");
    assert_eq!(
        claude.unused_kept_in_file,
        ["permission_mode", "tiers.high.timeout_min", "tools"]
    );
    assert!(
        config.notices().is_empty(),
        "kept v0.4.0 keys are not unknown keys"
    );

    let both = format!("{legacy}\n[agents.claude]\nquality_order = [\"model-a\"]\n");
    let config = Project::with(&both).read();
    let claude = config.effective().agent(AgentId::Claude);
    assert_eq!(claude.source, AgentSource::Agents);
    assert_eq!(
        claude.command,
        ["claude"],
        "[engines.claude] is not merged under [agents.claude]"
    );
    assert_eq!(claude.quality_order, ["model-a"]);
    assert!(claude.unused_kept_in_file.is_empty());
    assert_eq!(config.format(), Format::Current);
}

#[test]
fn cursor_cannot_own_a_section_and_unknown_agents_are_invalid() {
    let error = Project::with("[stages]\nreview = \"cursor\"\n").error();
    assert_eq!(error.code(), codes::AGENT_DEPLOY_ONLY);
    let error = Project::with("[stages]\nplan = \"someone\"\n").error();
    assert_eq!(error.code(), codes::INVALID);
    assert!(
        error
            .message()
            .ends_with("stages.plan = \"someone\"; use one of: claude, codex, gemini, copilot, opencode, antigravity, grok"),
        "{error}"
    );
}

#[test]
fn custom_sections_follow_the_order_and_stay_unassigned_until_given_an_agent() {
    let text = "[sections]\norder = [\"plan\", \"build\", \"docs\", \"review\", \"fix\"]\n\n\
                [sections.docs]\nlabel = \"Write Docs\"\nkind = \"design\"\n\n\
                [sections.retired]\nlabel = \"Old\"\n\n[stages]\nretired = \"claude\"\n";
    let config = Project::with(text).read();
    let effective = config.effective();
    let ids: Vec<&str> = effective
        .sections
        .iter()
        .map(|section| section.id.as_str())
        .collect();
    assert_eq!(ids, ["plan", "build", "docs", "review", "fix"]);
    let docs = &effective.sections[2];
    assert_eq!(docs.label, "Write Docs");
    assert_eq!(docs.kind.as_str(), "design");
    assert_eq!(
        effective.agent_for("docs"),
        None,
        "a custom section without a stage key stays unassigned"
    );
    assert_eq!(
        codes_of(&config),
        [
            notice_codes::SECTION_UNLISTED,
            notice_codes::SECTION_UNLISTED
        ]
    );
    let keys: Vec<&str> = config
        .notices()
        .iter()
        .flat_map(|notice| notice.keys())
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["sections.retired", "stages.retired"]);
}

#[test]
fn an_invalid_section_order_is_refused() {
    let error = Project::with("[sections]\norder = [\"plan\", \"Plan\"]\n").error();
    assert_eq!(error.code(), codes::INVALID);
    let error = Project::with("[sections]\norder = [\"plan\", \"plan\"]\n").error();
    assert!(error.message().contains("twice"), "{error}");
}

#[test]
fn the_generic_section_read_does_not_check_agent_names() {
    let project = Project::with("[stages]\nplan = \"someone\"\n");
    let file = ConfigFile::read(&project.config()).unwrap();
    let mut defaults = Table::new();
    defaults.insert("plan", Value::from("claude"));
    defaults.insert("review", Value::from("codex"));
    let merged = file.section("stages", &defaults).unwrap();
    assert_eq!(merged.table.get("plan"), Some(&Value::from("someone")));
    assert_eq!(merged.table.get("review"), Some(&Value::from("codex")));
    assert!(merged.notices.is_empty());
}

#[test]
fn reading_never_writes_the_project_or_the_settings() {
    let project = Project::with("# note\n[stages]\ninitial = \"codex\"\n[unknown]\nx = 1\n");
    let settings = project.dir.path().join("home").join("settings.toml");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        "[automation]\nlevel = \"recommend-only\"\n[later]\nkept = true\n",
    )
    .unwrap();
    let before = listing(project.dir.path());
    let config = project.read();
    let _ = config.upgrade_warning();
    let read = UserSettings::read(&settings).unwrap();
    assert_eq!(read.values().automation_level, "recommend-only");
    assert_eq!(
        listing(project.dir.path()),
        before,
        "a read changed, added or touched a file"
    );
}

#[test]
fn user_settings_use_the_same_rules() {
    let dir = tempfile::tempdir().unwrap();
    let missing = UserSettings::read(&dir.path().join("settings.toml")).unwrap();
    assert_eq!(missing.values().automation_level, "auto-safe");
    assert_eq!(missing.values().autoload.max_skills, 3);
    assert!(missing.values().history.enabled);
    assert!(!dir.path().join("settings.toml").exists());

    let path = dir.path().join("settings.toml");
    fs::write(
        &path,
        "[history]\nretention_days = 7\nkeep_forever = true\n",
    )
    .unwrap();
    let read = UserSettings::read(&path).unwrap();
    assert_eq!(read.values().history.retention_days, 7);
    assert_eq!(read.notices().len(), 1);
    assert_eq!(read.notices()[0].code(), notice_codes::UNKNOWN_KEY);

    fs::write(&path, "[automation]\nlevel = \"everything\"\n").unwrap();
    assert_eq!(
        UserSettings::read(&path).unwrap_err().code(),
        codes::INVALID
    );
}

#[test]
fn source_errors_stop_at_the_first_unknown_key_without_changing_desktop_notices() {
    let project = Project::with("[models]\nunknown = true\nttl_hours = false\n");
    let before = listing(project.dir.path());
    let source = SourceConfig::load(project.dir.path()).unwrap();
    let defaults = oah_core::config::models_defaults();
    let error = source.section("models", &defaults.into()).unwrap_err();
    assert_eq!(error.code(), codes::UNKNOWN_KEY);
    assert!(error.message().contains("models.unknown"));
    assert!(project.error().message().contains("models.ttl_hours"));
    assert_eq!(listing(project.dir.path()), before);
}

#[test]
fn a_source_read_has_a_distinct_location_for_missing_files_and_commits() {
    let project = Project::empty();
    let missing = SourceConfig::load(project.dir.path()).unwrap();
    assert_eq!(missing.path(), None);
    assert_eq!(missing.where_(), ".oah/config.toml");
    assert!(!project.config().parent().unwrap().exists());
    let empty = Project::with("");
    let present = SourceConfig::load(empty.dir.path()).unwrap();
    assert_eq!(present.path(), Some(empty.config().as_path()));
    assert_eq!(present.file().source_bytes(), Some([].as_slice()));
    let bytes = b"\xef\xbb\xbf[stages]\r\nreview = \"codex\"\r\n";
    let source = SourceConfig::parse(bytes.to_vec(), Some(&project.config()), Some("rev")).unwrap();
    assert_eq!(source.path(), Some(project.config().as_path()));
    assert_eq!(source.where_(), "rev");
    assert_eq!(source.file().source_bytes(), Some(bytes.as_slice()));
    assert_eq!(source.sections().collect::<Vec<_>>(), ["stages"]);
    let unnamed = SourceConfig::parse(Vec::new(), None, Some("")).unwrap();
    assert_eq!(unnamed.where_(), "");
    let bad = SourceConfig::parse(vec![0xff], None, Some("")).unwrap_err();
    assert!(bad.message().starts_with(".oah/config.toml is not UTF-8"));
}

#[test]
fn source_tables_have_one_recursive_representation_and_keep_default_order() {
    let config =
        SourceConfig::parse(b"[s.child]\nz = 2\na = 'new'\n".to_vec(), None, None).unwrap();
    let mut child = Table::new();
    child.insert("a", Value::from("old"));
    child.insert("z", Value::from(1_i64));
    let mut defaults = SourceTable::new();
    defaults.insert("child", Value::Table(child.clone()).into());
    let explicit = SourceValue::Table(child.into());
    assert_eq!(defaults.get("child"), Some(&explicit));
    let merged = config.section("s", &defaults).unwrap();
    let Some(SourceValue::Table(table)) = merged.get("child") else {
        panic!("expected one source table");
    };
    assert_eq!(table.keys().collect::<Vec<_>>(), ["a", "z"]);
    assert_eq!(table.get("z"), Some(&Value::Integer(2).into()));
    assert_eq!(defaults.get("child"), Some(&explicit));
}

#[test]
fn source_defaults_and_results_are_independent_including_nested_null_and_tuple() {
    let source = SourceConfig::parse(b"[x.nested]\na = 1\n".to_vec(), None, None).unwrap();
    let mut nested = SourceTable::new();
    nested.insert("a", SourceValue::None);
    nested.insert("b", SourceValue::Tuple(vec![Value::from("b")]));
    let mut defaults = SourceTable::new();
    defaults.insert("nested", SourceValue::Table(nested));
    let mut first = source.section("x", &defaults).unwrap();
    let Some(SourceValue::Table(inner)) = first.get_mut("nested") else {
        panic!("nested defaults must merge");
    };
    assert_eq!(inner.get("a"), Some(&Value::Integer(1).into()));
    inner.remove("b");
    assert_ne!(source.section("x", &defaults).unwrap(), first);
    assert_eq!(source.section("missing", &defaults).unwrap(), defaults);
}

#[test]
fn source_and_desktop_report_their_own_parser_offsets_and_messages() {
    let bytes = b"\xef\xbb\xbfx=\xff".to_vec();
    let source = SourceConfig::parse(bytes.clone(), None, None).unwrap_err();
    let desktop = ConfigFile::from_bytes(Path::new(".oah/config.toml"), Some(bytes)).unwrap_err();
    assert!(source.message().contains("byte 2"));
    assert!(desktop.message().contains("byte 5"));
    let project = Project::with("[broken");
    let source = SourceConfig::load(project.dir.path()).unwrap_err();
    assert!(source.message().contains("(at end of document)"));
    assert!(project.error().message().contains("line 1, column 8"));
}

#[test]
fn source_keeps_the_parser_diagnostic_outside_proven_translations() {
    let path = Path::new(".oah/config.toml");
    for (text, detail) in [
        ("[a]\n[a]\n", "duplicate key `a` in document root"),
        ("[a.]\n", "column 3: invalid table header"),
        ("[[a]\n", "expected `.`, `]]`"),
        ("[[a]]]\n", "expected newline, `#`"),
        ("a = {b = 1 c = 2}\n", "expected `}`"),
        ("a = 12:34:5\n", "invalid time"),
        ("a = \"unfinished=\n", "invalid basic string"),
    ] {
        let bytes = text.as_bytes().to_vec();
        let desktop = ConfigFile::from_bytes(path, Some(bytes.clone())).unwrap_err();
        let source = SourceConfig::parse(bytes, Some(path), None).unwrap_err();
        assert!(desktop.message().contains(detail), "{desktop}");
        assert_eq!(source, desktop, "{text:?}");
    }
}

#[test]
fn source_maps_invalid_value_tokens_after_equals_without_rewriting_other_strings() {
    let path = Path::new(".oah/config.toml");
    for (text, column) in [
        ("[impact]\nhistory_limit = @\n", 17),
        ("[impact]\ncount = !\n", 9),
        ("[impact]\nenabled = ?\n", 11),
        ("[impact]\nratio = %\n", 9),
        ("[impact]\nname = &\n", 8),
        ("[impact]\nhistory_limit = @", 17),
    ] {
        let bytes = text.as_bytes().to_vec();
        let desktop = ConfigFile::from_bytes(path, Some(bytes.clone())).unwrap_err();
        let source = SourceConfig::parse(bytes, Some(path), None).unwrap_err();
        assert!(desktop.message().contains("invalid string"), "{desktop}");
        assert!(
            source
                .message()
                .contains(&format!("Invalid value (at line 2, column {column})")),
            "{source}"
        );
    }

    let text = "[impact]\nhistory_limit = \"unfinished=\n";
    let bytes = text.as_bytes().to_vec();
    let desktop = ConfigFile::from_bytes(path, Some(bytes.clone())).unwrap_err();
    let source = SourceConfig::parse(bytes, Some(path), None).unwrap_err();
    assert_eq!(source, desktop);
}

#[test]
fn source_time_spelling_does_not_change_desktop_or_saved_precision() {
    let text = "a = 1979-05-27T00:32:00.999999999+00:00\n";
    let bytes = text.as_bytes().to_vec();
    let desktop = ConfigFile::from_bytes(Path::new("file.toml"), Some(bytes.clone())).unwrap();
    let source = SourceConfig::parse(bytes, None, None).unwrap();
    let Some(Value::Datetime(stamp)) = source.file().values().get("a") else {
        panic!("expected an offset datetime");
    };
    assert_eq!(stamp.source_text(), "1979-05-27T00:32:00.999999Z");
    assert_eq!(stamp.text(), "1979-05-27T00:32:00.999999999+00:00");
    assert_eq!(source.file().values(), desktop.values());
    assert_eq!(desktop.values().get("a").unwrap().to_toml(), stamp.text());
    assert_eq!(source.file().source_bytes(), Some(text.as_bytes()));
}

#[test]
fn a_space_before_an_incomplete_time_leaves_a_complete_date() {
    let error = SourceConfig::parse(b"a = 1979-05-27 07:32\n".to_vec(), None, None).unwrap_err();
    assert!(
        error
            .message()
            .contains("after a statement (at line 1, column 16)"),
        "{error}"
    );
}

#[test]
fn source_read_reports_a_directory_in_place_of_the_file() {
    let project = Project::empty();
    fs::create_dir_all(project.config()).unwrap();
    let error = SourceConfig::load(project.dir.path()).unwrap_err();
    assert_eq!(error.code(), codes::INVALID);
    assert!(
        error
            .message()
            .starts_with(&format!("{} cannot be read (", project.config().display()))
    );
    assert!(!error.message().contains("os error"));
    assert!(project.config().is_dir());
}

#[test]
fn source_datetime_refusals_use_the_first_token_and_its_container() {
    let statement = "Expected newline or end of document after a statement";
    let date = "Invalid date or datetime";
    for (text, reason, line, column) in [
        ("a = 23:59:60", statement, 1, 7),
        ("a = 1979-05-27T23:59:60Z", statement, 1, 15),
        ("a = 1979-05-27T07:32:60", statement, 1, 15),
        ("a = 1979-05-27T07:32:60+01:00", statement, 1, 15),
        ("a = 0000-01-01", date, 1, 5),
        ("a = 0000-01-01T00:00:00", date, 1, 5),
        ("d = 09:59:60.000", statement, 1, 6),
        ("d = 1979-05-27 23:59:60", statement, 1, 16),
        ("x = [23:59:60, 0000-01-01]", "Unclosed array", 1, 8),
        (
            "d = { when = 1979-05-27t23:59:60Z }",
            "Unclosed inline table",
            1,
            24,
        ),
        ("k = [{x = [0000-03-04T01:23:45+01:00]}]", date, 1, 12),
        ("a.x = 1\nb = 23:59:60\na.y = 0000-01-01", statement, 2, 7),
        (
            "[[people]]\r\n\"한\" = [\"23:59:60\", {x = 23:59:60}]",
            "Unclosed inline table",
            2,
            27,
        ),
    ] {
        let data = text.as_bytes().to_vec();
        ConfigFile::from_bytes(Path::new("desktop"), Some(data.clone())).unwrap();
        let error = SourceConfig::parse(data, None, Some("revision")).unwrap_err();
        assert_eq!(error.code(), codes::INVALID);
        assert_eq!(
            error.message(),
            format!(
                "revision is not valid TOML ({reason} (at line {line}, column {column})); fix the syntax or remove the file to use the defaults"
            ),
            "{text}"
        );
    }
}

#[test]
fn source_does_not_move_an_initial_comma_or_skip_a_prior_date_error() {
    for (text, expected) in [
        (
            "d = {x = 12:34",
            "Unclosed inline table (at line 1, column 12)",
        ),
        (
            "d = 0000-01-01 09:23",
            "Invalid date or datetime (at line 1, column 5)",
        ),
        (
            "x = {d = 23:59:60, z = \"this, too",
            "Unclosed inline table (at line 1, column 12)",
        ),
        (
            "a = {,}",
            "Invalid initial character for a key part (at line 1, column 6)",
        ),
        (
            "a = { , }",
            "Invalid initial character for a key part (at line 1, column 7)",
        ),
        (
            "a = {b = 1,}",
            "Invalid initial character for a key part (at line 1, column 12)",
        ),
        (
            "d = 0000-01-01\n[broken",
            "Invalid date or datetime (at line 1, column 5)",
        ),
        (
            "wide=1180591620717411303424\nd=0000-01-01\nx=1e400 y",
            "Invalid date or datetime (at line 2, column 3)",
        ),
        (
            "x = [0000-01-01, nope]",
            "Invalid date or datetime (at line 1, column 6)",
        ),
        (
            "x = {a = 23:59:60, b = }",
            "Unclosed inline table (at line 1, column 12)",
        ),
        (
            "x = \nzero = 0000-01-01",
            "Invalid value (at line 1, column 5)",
        ),
    ] {
        let error = SourceConfig::parse(text.as_bytes().to_vec(), None, None).unwrap_err();
        assert_eq!(error.code(), codes::INVALID);
        assert!(error.message().contains(expected), "{text:?}: {error}");
    }
}

#[test]
fn source_rounds_overflowing_floats_without_changing_input_bytes_or_desktop() {
    let text = "a = [1e400, +1_0e3_99, -1e400, 1.8e308]\ns = '1e400'\n";
    let data = text.as_bytes().to_vec();
    let desktop = ConfigFile::from_bytes(Path::new("desktop"), Some(data.clone())).unwrap_err();
    assert!(desktop.message().contains("invalid floating-point number"));
    let source = SourceConfig::parse(data, None, None).unwrap();
    assert_eq!(source.file().text(), text);
    assert_eq!(source.file().source_bytes(), Some(text.as_bytes()));
    assert_eq!(source.file().values().get("s"), Some(&Value::from("1e400")));
    let inf = Value::Float(f64::INFINITY);
    assert_eq!(
        source.file().values().get("a"),
        Some(&Value::Array(vec![
            inf.clone(),
            inf.clone(),
            Value::Float(f64::NEG_INFINITY),
            inf
        ]))
    );
    for malformed in [
        "a = 1e400_",
        "a = 01e400",
        "a = .1e409",
        "a = 1e400e1",
        "a = 1e400x y",
    ] {
        let error = SourceConfig::parse(malformed.as_bytes().to_vec(), None, None).unwrap_err();
        assert_eq!(error.code(), codes::INVALID, "{malformed}");
    }
}

#[test]
fn wide_integers_preserve_section_selection_and_first_merge_failure() {
    let mut defaults = SourceTable::new();
    defaults.insert("x", Value::from(1i64).into());
    let project = Project::with("[other]\nseed=18446744073709551615\n[s]\nx=2\n");
    let source = SourceConfig::load(project.dir.path()).unwrap();
    assert_eq!(
        source.section("s", &defaults).unwrap().get("x"),
        Some(&Value::from(2i64).into())
    );
    let text = "[s]\nzz=9223372036854775808\nx='bad'\n";
    let source = SourceConfig::parse(text.as_bytes().to_vec(), None, None).unwrap();
    let error = source.section("s", &defaults).unwrap_err();
    assert_eq!(error.code(), codes::UNKNOWN_KEY);
    assert!(error.message().contains("s.zz"));
}

#[test]
fn wide_integers_keep_their_identity_across_defaults_and_radices() {
    for (text, decimal) in [
        ("a = 9223372036854775808\n", "9223372036854775808"),
        ("a = -9223372036854775809\n", "-9223372036854775809"),
        ("a = 0x8000000000000000\n", "9223372036854775808"),
    ] {
        let bytes = text.as_bytes().to_vec();
        let desktop =
            ConfigFile::from_bytes(Path::new("config.toml"), Some(bytes.clone())).unwrap();
        let source = SourceConfig::parse(bytes, None, None).unwrap();
        assert_eq!(source.file().values(), desktop.values());
        let Some(Value::WideInteger(number)) = desktop.values().get("a") else {
            panic!("lost integer in {text}");
        };
        assert_eq!(number.get().to_string(), decimal);
    }
    let text = "[s]\nlo=-9223372036854775808\nhi=9223372036854775807\n\
                x=+9_223_372_036_854_775_808\ny=0x8000_0000_0000_0000\nz=-9223372036854775809\n";
    let source = SourceConfig::parse(text.as_bytes().to_vec(), None, None).unwrap();
    let raw = source.file().values().get("s").unwrap().as_table().unwrap();
    assert_eq!(raw.get("lo").unwrap().as_integer(), Some(i64::MIN));
    assert_eq!(raw.get("hi").unwrap().as_integer(), Some(i64::MAX));
    let x = raw.get("x").unwrap();
    assert_eq!(x.type_word(), "an integer");
    assert_eq!(x.as_integer(), None);
    assert_eq!(x, raw.get("y").unwrap());
    assert_ne!(x, raw.get("z").unwrap());
    let mut defaults = SourceTable::new();
    for key in ["lo", "hi", "x", "z"] {
        defaults.insert(key, Value::from(0i64).into());
    }
    defaults.insert("y", SourceValue::None);
    assert_eq!(source.section("s", &defaults).unwrap(), raw.clone().into());
    defaults.insert("x", Value::from("text").into());
    let error = source.section("s", &defaults).unwrap_err();
    assert!(
        error
            .message()
            .contains("s.x must be a string, not an integer")
    );
}

#[test]
fn wide_integer_float_defaults_round_to_even_and_refuse_overflow_at_merge() {
    let mut defaults = SourceTable::new();
    defaults.insert("x", Value::from(0.0).into());
    for (number, bits) in [
        ("9223372036854776832", 0x43e0_0000_0000_0000),
        ("9223372036854776833", 0x43e0_0000_0000_0001),
        ("9223372036854778880", 0x43e0_0000_0000_0002),
        ("-9223372036854778880", 0xc3e0_0000_0000_0002),
    ] {
        let text = format!("[s]\nx={number}");
        let source = SourceConfig::parse(text.into_bytes(), None, None).unwrap();
        assert_eq!(
            source.section("s", &defaults).unwrap().get("x"),
            Some(&Value::Float(f64::from_bits(bits)).into())
        );
    }
    let text = format!("[s]\nx=0x{}b{}", "f".repeat(13), "f".repeat(242));
    let source = SourceConfig::parse(text.into_bytes(), None, None).unwrap();
    assert_eq!(
        source.section("s", &defaults).unwrap().get("x"),
        Some(&Value::Float(f64::MAX).into())
    );
    let text = format!("[s]\nx=0x{}c{}\nzz=1", "f".repeat(13), "0".repeat(242));
    let source = SourceConfig::parse(text.into_bytes(), None, None).unwrap();
    let error = source.section("s", &defaults).unwrap_err();
    assert!(
        error
            .message()
            .contains("int too large to convert to float")
    );
}

#[test]
fn wide_integer_spans_distinguish_real_zero_and_reordered_dotted_keys() {
    let text = "\u{feff}9223372036854775808.k=0x00000000000000000\r\n\
                s=9223372036854775808 # -9223372036854775809\r\n\
                9223372036854775808.n=-9223372036854775809\r\n\
                [[batch]]\r\nv=[0x00000000000000000, {n=0x8000000000000000}]\r\n\
                q=\"\"\"9223372036854775808\nn=0x8000000000000000\"\"\"\r\n\
                d=1979-05-27 07:32:00.9223372036854775808Z\r\n\
                [[batch]]\r\nv=[9223372036854775808.0, 0b1_000000000000000000000000000000000000000000000000000000000000000]";
    let source = SourceConfig::parse(text.as_bytes().to_vec(), None, None).unwrap();
    assert_eq!(source.file().source_bytes(), Some(text.as_bytes()));
    let values = source.file().values();
    assert_eq!(
        values.get_path(&["9223372036854775808", "k"]),
        Some(&Value::Integer(0))
    );
    assert_eq!(
        values
            .get_path(&["9223372036854775808", "n"])
            .unwrap()
            .to_toml(),
        "-9223372036854775809"
    );
    let batch = values.get("batch").unwrap().as_array().unwrap();
    let first = batch[0].as_table().unwrap();
    let mixed = first.get("v").unwrap().as_array().unwrap();
    assert_eq!(mixed[0], Value::Integer(0));
    assert_eq!(mixed[1].as_table().unwrap().get("n"), values.get("s"));
    assert_eq!(
        first.get("q").unwrap().as_str(),
        Some("9223372036854775808\nn=0x8000000000000000")
    );
    assert_eq!(
        first.get("d").unwrap().to_toml(),
        "1979-05-27T07:32:00.922337203Z"
    );
    let second = batch[1]
        .as_table()
        .unwrap()
        .get("v")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(second[0], Value::Float(2f64.powi(63)));
    assert_eq!(Some(&second[1]), values.get("s"));
}

#[test]
fn wide_integer_neighbors_do_not_extend_toml_grammar_or_shift_diagnostics() {
    for invalid in [
        "09223372036854775808",
        "9223372036854775808_",
        "9223__372036854775808",
        "+0x8000000000000000",
        "-0b1111111111111111111111111111111111111111111111111111111111111111",
        "0x_8000000000000000",
        "0o20000000000000000000008",
        "0X8000000000000000",
        "9223372036854775808e",
        "9223372036854775808.0_",
        "9223372036854775808x",
        "9223372036854775808 2",
        "{n=9223372036854775808,}",
        "'unterminated",
    ] {
        let text = format!("n=[9223372036854775808, {invalid}]\n");
        let data = text.into_bytes();
        let source = SourceConfig::parse(data.clone(), None, None).unwrap_err();
        let desktop = ConfigFile::from_bytes(Path::new("t"), Some(data)).unwrap_err();
        assert_eq!(source.code(), codes::INVALID, "{invalid}");
        assert_eq!(desktop.code(), codes::INVALID, "{invalid}");
    }
    let text = "x=['한', 9223372036854775808, {k = 1, }]\r\n";
    let col = text.split_once('}').unwrap().0.chars().count() + 1;
    let error = SourceConfig::parse(text.as_bytes().to_vec(), None, None).unwrap_err();
    assert!(
        error.message().contains(&format!("line 1, column {col}")),
        "{error}"
    );
}

#[test]
fn wide_integers_report_the_separated_trailer_in_both_readers() {
    let path = Path::new(".oah/config.toml");
    for (text, detail) in [
        (
            "x=1180591620717411303424 y",
            "line 1, column 26: expected newline, `#`",
        ),
        (
            "x=+1180591620717411303424\ty",
            "line 1, column 27: expected newline, `#`",
        ),
        (
            "x=[-1180591620717411303424\t1]",
            "line 1, column 28: invalid array\nexpected `]`",
        ),
        (
            "[other]\nx=0x8000000000000000 1979-05-27\n[s]\nx=1",
            "line 2, column 22: expected newline, `#`",
        ),
    ] {
        let bytes = text.as_bytes().to_vec();
        let source = SourceConfig::parse(bytes.clone(), Some(path), None).unwrap_err();
        let desktop = ConfigFile::from_bytes(path, Some(bytes)).unwrap_err();
        assert_eq!(source.code(), codes::INVALID, "{text:?}");
        assert!(source.message().contains(detail), "{text:?}: {source}");
        assert_eq!(source, desktop, "{text:?}");
    }
}

#[test]
fn wide_business_counts_are_refused_instead_of_becoming_defaults() {
    for (table, key) in [
        ("autoload", "budget_ms"),
        ("autoload", "max_skills"),
        ("history", "retention_days"),
        ("wiki_index", "ollama_port"),
    ] {
        let project = Project::with(&format!("[{table}]\n{key}=9223372036854775808"));
        let error = UserSettings::read(&project.config()).unwrap_err();
        assert!(
            error.message().contains(&format!("{table}.{key}")),
            "{error}"
        );
    }
    let error = Project::with("[skills]\nupdate_interval_days=-9223372036854775809").error();
    assert!(error.message().contains("skills.update_interval_days"));
}
