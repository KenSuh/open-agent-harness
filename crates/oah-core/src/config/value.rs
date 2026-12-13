// 설정 값 모델: TOML 파서와 분리된 자체 값 형식과 v0.4.0 타입 이름을 둔다.
use super::integer::Numbers;
pub use super::table::Table;
use num_bigint::BigInt;

/// An exact integer outside i64. Construct through `Value::from(BigInt)` so
/// ordinary integers have just one representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WideInteger(BigInt);

impl WideInteger {
    pub fn get(&self) -> &BigInt {
        &self.0
    }
}

/// A configuration value, independent of the TOML parser that produced it.
#[derive(Debug, Clone)]
pub enum Value {
    String(String),
    Integer(i64),
    WideInteger(WideInteger),
    Float(f64),
    Boolean(bool),
    Datetime(Datetime),
    Array(Vec<Value>),
    Table(Table),
}

/// Which of TOML's four date and time forms a value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatetimeKind {
    OffsetDateTime,
    LocalDateTime,
    LocalDate,
    LocalTime,
}

/// A TOML date or time, kept as its canonical text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datetime {
    kind: DatetimeKind,
    text: String,
}

impl Datetime {
    pub fn kind(&self) -> DatetimeKind {
        self.kind
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Python's ISO spelling for source reads, with UTC as Z and fractions truncated to microseconds.
    /// Keep the original precision in `text()` for Desktop and the TOML writer.
    #[must_use]
    pub fn source_text(&self) -> String {
        let text = self.text();
        let (body, zone) = match text
            .strip_suffix("+00:00")
            .or_else(|| text.strip_suffix("-00:00"))
        {
            Some(body) => (body, "Z"),
            None => (text, ""),
        };
        let Some((seconds, tail)) = body.split_once('.') else {
            return format!("{body}{zone}");
        };
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let micros = &tail[..digits.min(6)];
        let suffix = &tail[digits..];
        if micros.bytes().all(|b| b == b'0') {
            format!("{seconds}{suffix}{zone}")
        } else {
            format!("{seconds}.{micros:0<6}{suffix}{zone}")
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Integer(a), Value::Integer(b)) => a == b,
            (Value::WideInteger(a), Value::WideInteger(b)) => a == b,
            // Bitwise, so a NaN equals itself and an unchanged file compares equal to itself.
            (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
            (Value::Boolean(a), Value::Boolean(b)) => a == b,
            (Value::Datetime(a), Value::Datetime(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => a == b,
            (Value::Table(a), Value::Table(b)) => a == b,
            _ => false,
        }
    }
}

impl Value {
    /// How v0.4.0 named this value's type in messages.
    pub fn type_word(&self) -> &'static str {
        match self {
            Value::Boolean(_) => "true or false",
            Value::Integer(_) | Value::WideInteger(_) => "an integer",
            Value::Float(_) => "a number",
            Value::String(_) => "a string",
            Value::Datetime(datetime) => match datetime.kind {
                DatetimeKind::OffsetDateTime | DatetimeKind::LocalDateTime => "a date-time",
                DatetimeKind::LocalDate => "a date",
                DatetimeKind::LocalTime => "a time",
            },
            Value::Array(_) => "an array",
            Value::Table(_) => "a table",
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Boolean(flag) => Some(*flag),
            _ => None,
        }
    }

    /// Returns only integers that fit in i64. Match `Value::WideInteger` for larger magnitudes.
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Value::Integer(number) => Some(*number),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f64> {
        match self {
            Value::Float(number) => Some(*number),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Value::Table(table) => Some(table),
            _ => None,
        }
    }
}

impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Value::String(text.to_string())
    }
}

impl From<BigInt> for Value {
    fn from(number: BigInt) -> Self {
        match i64::try_from(&number) {
            Ok(n) => Self::Integer(n),
            Err(_) => Self::WideInteger(WideInteger(number)),
        }
    }
}

macro_rules! value_from {
    ($ty:ty, $variant:ident) => {
        impl From<$ty> for Value {
            fn from(value: $ty) -> Self {
                Self::$variant(value)
            }
        }
    };
}

value_from!(String, String);
value_from!(i64, Integer);
value_from!(f64, Float);
value_from!(bool, Boolean);
value_from!(Vec<Value>, Array);
value_from!(Table, Table);

/// v0.4.0's rule for whether `value` may stand where `default` is: booleans only with booleans, a float default
/// takes integers and floats, an array default takes any array, otherwise the same type.
pub(crate) fn same_type(default: &Value, value: &Value) -> bool {
    match (default, value) {
        (
            Value::Float(_) | Value::Integer(_) | Value::WideInteger(_),
            Value::Integer(_) | Value::WideInteger(_),
        ) => true,
        (Value::Datetime(a), Value::Datetime(b)) => {
            a.kind == b.kind
                || matches!(
                    (a.kind, b.kind),
                    (DatetimeKind::LocalDateTime, DatetimeKind::OffsetDateTime)
                        | (DatetimeKind::OffsetDateTime, DatetimeKind::LocalDateTime)
                )
        }
        _ => std::mem::discriminant(default) == std::mem::discriminant(value),
    }
}

impl Numbers {
    fn item(&mut self, item: &toml_edit::Item) -> Option<Value> {
        match item {
            toml_edit::Item::None => None,
            toml_edit::Item::Value(value) => Some(self.value(value)),
            toml_edit::Item::Table(table) => Some(Value::Table(self.table(table))),
            toml_edit::Item::ArrayOfTables(tables) => Some(Value::Array(
                tables
                    .iter()
                    .map(|table| Value::Table(self.table(table)))
                    .collect(),
            )),
        }
    }

    pub(super) fn table(&mut self, table: &toml_edit::Table) -> Table {
        let mut out = Table::new();
        for (key, item) in table.iter() {
            if let Some(value) = self.item(item) {
                out.insert(key, value);
            }
        }
        out
    }

    fn value(&mut self, value: &toml_edit::Value) -> Value {
        match value {
            toml_edit::Value::String(text) => Value::String(text.value().clone()),
            toml_edit::Value::Integer(number) => number
                .span()
                .and_then(|span| self.wide.remove(&span))
                .unwrap_or(Value::Integer(*number.value())),
            toml_edit::Value::Float(number) => Value::Float(*number.value()),
            toml_edit::Value::Boolean(flag) => Value::Boolean(*flag.value()),
            toml_edit::Value::Datetime(datetime) => {
                let datetime = datetime.value();
                let kind = match (
                    datetime.date.is_some(),
                    datetime.time.is_some(),
                    datetime.offset.is_some(),
                ) {
                    (true, true, true) => DatetimeKind::OffsetDateTime,
                    (true, true, false) => DatetimeKind::LocalDateTime,
                    (true, false, _) => DatetimeKind::LocalDate,
                    _ => DatetimeKind::LocalTime,
                };
                Value::Datetime(Datetime {
                    kind,
                    text: datetime.to_string(),
                })
            }
            toml_edit::Value::Array(items) => {
                Value::Array(items.iter().map(|item| self.value(item)).collect())
            }
            toml_edit::Value::InlineTable(table) => {
                let mut out = Table::new();
                for (key, item) in table.iter() {
                    out.insert(key, self.value(item));
                }
                Value::Table(out)
            }
        }
    }
}
