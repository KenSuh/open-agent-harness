// 파이썬과 네이티브 경로에서 값의 형식·순서와 오류를 같은 관측 형식으로 비교한다.
use oah_core::config::{ConfigError, DatetimeKind, SourceConfig, SourceTable, SourceValue, Value};
use serde_json::{Value as Json, json};
use std::path::Path;

fn ordered<'a, T: 'a>(
    items: impl Iterator<Item = (&'a str, &'a T)>,
    encode: fn(&T) -> Json,
) -> Json {
    let pairs: Vec<_> = items.map(|(k, v)| (k, encode(v))).collect();
    json!({"table": pairs})
}

fn typed(value: &Value) -> Json {
    match value {
        Value::Table(t) => ordered(t.iter(), typed),
        Value::Array(v) => json!({"array": v.iter().map(typed).collect::<Vec<_>>()}),
        Value::Float(f) => json!({"float": format!("{:016x}", f.to_bits())}),
        Value::Datetime(t) => {
            let kind = match t.kind() {
                DatetimeKind::LocalDate => "date",
                DatetimeKind::LocalTime => "time",
                DatetimeKind::LocalDateTime | DatetimeKind::OffsetDateTime => "datetime",
            };
            json!({(kind): t.source_text()})
        }
        Value::String(s) => json!(s),
        Value::Integer(n) => json!(n),
        Value::WideInteger(n) => json!({"integer_hex": n.get().to_str_radix(16)}),
        Value::Boolean(b) => json!(b),
    }
}

fn source_value(value: &SourceValue) -> Json {
    match value {
        SourceValue::None => Json::Null,
        SourceValue::Value(value) => typed(value.value()),
        SourceValue::Tuple(items) => json!({"array": items.iter().map(typed).collect::<Vec<_>>()}),
        SourceValue::Table(table) => ordered(table.iter(), source_value),
    }
}

enum Selection<'a> {
    Raw,
    Section {
        name: &'a str,
        defaults: SourceTable,
        tuple: Option<&'a str>,
    },
}

const INVALID: &str = "ValueError: invalid config request";

fn selection(request: &Json) -> Result<Selection<'_>, &'static str> {
    let fields = request.as_object().ok_or(INVALID)?;
    for (key, value) in fields {
        match key.as_str() {
            "label" | "section" | "defaults" | "none" | "tuple" if value.is_string() => {}
            "invalid" | "anonymous" if value == true => {}
            _ => return Err(INVALID),
        }
    }
    let Some(name) = request["section"].as_str() else {
        if ["defaults", "none", "tuple"]
            .iter()
            .any(|k| fields.contains_key(*k))
        {
            return Err(INVALID);
        }
        return Ok(Selection::Raw);
    };
    let raw = request["defaults"].as_str().ok_or(INVALID)?;
    let config = SourceConfig::parse(raw.as_bytes().to_vec(), None, Some("defaults"))
        .map_err(|_| INVALID)?;
    let mut defaults: SourceTable = config.file().values().clone().into();
    if let Some(key) = request["none"].as_str() {
        defaults.insert(key, SourceValue::None);
    }
    let tuple = request["tuple"].as_str();
    if let Some(key) = tuple {
        let Some(SourceValue::Value(leaf)) = defaults.get(key) else {
            return Err(INVALID);
        };
        let items = leaf.value().as_array().ok_or(INVALID)?;
        defaults.insert(key, SourceValue::Tuple(items.to_vec()));
    }
    Ok(Selection::Section {
        name,
        defaults,
        tuple,
    })
}

fn section_view(result: &SourceTable, tuple: Option<&str>) -> Json {
    let mut view = ordered(result.iter(), source_value);
    if let Some(key) = tuple {
        view["tuple"] = json!(matches!(result.get(key), Some(SourceValue::Tuple(_))));
    }
    view
}

fn read(config: &SourceConfig, selected: Selection<'_>) -> Result<Json, ConfigError> {
    match selected {
        Selection::Raw => Ok(json!({
            "exists": config.path().is_some(),
            "raw": ordered(config.file().values().iter(), typed),
            "sections": config.sections().collect::<Vec<_>>(),
        })),
        Selection::Section {
            name,
            defaults,
            tuple,
        } => Ok(section_view(&config.section(name, &defaults)?, tuple)),
    }
}

fn parse_bytes(text: &str, spec: &Json) -> Result<SourceConfig, ConfigError> {
    let mut data = text.as_bytes().to_vec();
    if spec["invalid"] == true {
        data.push(0xff);
    }
    let path = (spec["anonymous"] != true).then_some(Path::new(".oah/config.toml"));
    SourceConfig::parse(data, path, spec["label"].as_str())
}

fn answer(result: Result<Json, ConfigError>) -> Result<Json, &'static str> {
    match result {
        Ok(value) => Ok(json!({"ok": value})),
        Err(err) if err.source_exception().is_some() => {
            Ok(json!({"exception": err.source_exception()}))
        }
        Err(err) if err.to_string() == format!("{}: {}", err.code(), err.message()) => {
            Ok(json!({"code": err.code(), "message": err.message()}))
        }
        Err(_) => Err("inconsistent config diagnostic"),
    }
}

pub fn parse(text: &str, spec: &Json) -> Result<Json, &'static str> {
    let selected = selection(spec)?;
    answer(parse_bytes(text, spec).and_then(|c| read(&c, selected)))
}

pub mod app {
    use super::*;
    use oah_core::config::ProjectTools;

    fn tools(config: &SourceConfig) -> Result<Json, ConfigError> {
        let tools = ProjectTools::read(config.file())?;
        let mut notices: Vec<_> = tools
            .notices
            .iter()
            .flat_map(|notice| notice.keys().iter().map(|key| (notice.code(), key)))
            .collect();
        notices.sort();
        let mut view = json!(tools);
        view["notices"] = json!(notices);
        Ok(view)
    }

    pub fn observe(root: &Path, text: Option<&str>, spec: &Json) -> Result<Json, &'static str> {
        let fields = spec.as_object().ok_or(INVALID)?;
        if let Some(text) = text
            && !fields.contains_key("tools")
            && !fields.contains_key("impact")
        {
            return parse(text, spec);
        }
        let mut req = fields.clone();
        let mut flag = |key| match req.remove(key) {
            None => Ok(false),
            Some(Json::Bool(true)) => Ok(true),
            _ => Err(INVALID),
        };
        let project = flag("tools")?;
        let impact = flag("impact")?;
        let request = Json::Object(req);
        let selected = selection(&request)?;
        if (project && !matches!(selected, Selection::Raw))
            || (impact && request["section"] != "impact")
        {
            return Err(INVALID);
        }
        let config = match text {
            Some(text) => parse_bytes(text, spec),
            None => SourceConfig::load(root),
        };
        answer(config.and_then(|c| match selected {
            Selection::Raw if project => tools(&c),
            Selection::Section {
                defaults, tuple, ..
            } if impact => Ok(section_view(&c.impact_section(&defaults)?, tuple)),
            other => read(&c, other),
        }))
    }
}
