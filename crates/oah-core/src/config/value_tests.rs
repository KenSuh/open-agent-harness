// 설정 값과 키를 다시 읽었을 때의 형식과 동등성을 확인한다.
use super::encode::encode_key;
use super::value::{Table, Value, same_type};

fn parse(text: &str) -> Table {
    super::write::parse_values(text, "test").unwrap()
}

#[test]
fn encoded_values_parse_back_to_the_same_value() {
    let mut inner = Table::new();
    inner.insert("model", Value::from(""));
    inner.insert("needs quote", Value::from("a \"b\" \\ c\n\t\u{1}"));
    let values = vec![
        Value::from("plain"),
        Value::from(-7i64),
        Value::from(24.0),
        Value::from(1e-7),
        Value::from(true),
        Value::Array(vec![Value::from("a"), Value::from(2i64)]),
        Value::Table(inner),
        Value::Array(Vec::new()),
        Value::Table(Table::new()),
    ];
    for value in values {
        let text = format!("k = {}\n", value.to_toml());
        let parsed = parse(&text);
        assert_eq!(parsed.get("k"), Some(&value), "{text}");
    }
}

#[test]
fn wide_values_encode_losslessly_even_beyond_the_decimal_limit() {
    let text = format!(
        "k=[-9223372036854775809, {{n=0x{}}}, 0o1000000000000000000000]",
        "f".repeat(3600)
    );
    let values = parse(&text);
    let encoded = values.get("k").unwrap().to_toml();
    assert!(encoded.contains(&format!("0x{}", "f".repeat(3600))));
    assert_eq!(parse(&format!("k={encoded}")), values);
}

#[test]
fn keys_are_bare_only_when_toml_allows_it() {
    assert_eq!(encode_key("model-a_1"), "model-a_1");
    assert_eq!(encode_key("a.b"), "\"a.b\"");
    assert_eq!(encode_key(""), "\"\"");
    assert_eq!(encode_key("모델"), "\"모델\"");
}

#[test]
fn table_equality_ignores_order_but_array_equality_does_not() {
    assert_eq!(parse("a = 1\nb = 2\n"), parse("b = 2\na = 1\n"));
    assert_ne!(parse("a = [1, 2]\n"), parse("a = [2, 1]\n"));
}

#[test]
fn type_words_follow_v040() {
    let table = parse(
        "a = 2024-01-02T03:04:05Z\nb = 2024-01-02T03:04:05\nc = 2024-01-02\nd = 03:04:05\ne = 1.5\n",
    );
    let words: Vec<&str> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|key| table.get(key).unwrap().type_word())
        .collect();
    assert_eq!(
        words,
        ["a date-time", "a date-time", "a date", "a time", "a number"]
    );
}

#[test]
fn a_float_default_takes_an_integer_but_a_bool_never_stands_for_a_number() {
    assert!(same_type(&Value::from(1.0), &Value::from(2i64)));
    assert!(!same_type(&Value::from(1i64), &Value::from(2.0)));
    assert!(!same_type(&Value::from(1i64), &Value::from(true)));
    assert!(!same_type(&Value::from(true), &Value::from(1i64)));
}
