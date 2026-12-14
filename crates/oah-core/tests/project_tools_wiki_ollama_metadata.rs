use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use oah_core::project_tools::wiki_ollama_metadata::{self as ollama, MetadataError::*};
use serde::Serialize;
use serde_json::{Value, json};

const NAME: &str = "demo/embed_v1";
const RESOLVED: &str = "demo/embed_v1:latest";
const VERSION: &str = "0.0.0-fixture";
const DIGEST: &str = "789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456";

#[derive(Clone, Serialize)]
struct Fixture<'a> {
    label: &'a str,
    name: &'a str,
    configured: Option<usize>,
    version: String,
    tags: String,
    embedding: String,
    requests: usize,
}

fn tags(rows: &[Value]) -> String {
    json!({"models": rows}).to_string()
}

#[test]
fn ollama_metadata_matches_the_released_sidecar() {
    let row = json!({"name": RESOLVED, "digest": format!("sha256:{DIGEST}"), "size": 42,
        "capabilities": ["embedding"]});
    let baseline = Fixture {
        label: "default latest tag",
        name: NAME,
        configured: None,
        version: json!({"version": VERSION}).to_string(),
        tags: tags(std::slice::from_ref(&row)),
        embedding: r#"{"embeddings":[[0,1.5,-2]]}"#.into(),
        requests: 3,
    };
    let accepted = Ok((VERSION, RESOLVED, DIGEST, 3));
    let mut cases = vec![(baseline.clone(), accepted)];

    let length_limit = "a".repeat(128);
    let max_label = format!("{length_limit}:latest");
    for (name, resolved) in [
        (
            "Org/sub.model_v1/Embed:Release-2",
            "Org/sub.model_v1/Embed:Release-2",
        ),
        ("embed:Cloud", "embed:Cloud"),
        ("embed-cloud", "embed-cloud:latest"),
        (length_limit.as_str(), max_label.as_str()),
    ] {
        cases.push((
            Fixture {
                label: "preserve valid spelling and match model alias",
                name,
                configured: Some(3),
                tags: tags(&[
                    json!(null),
                    json!({"model": resolved, "name": 17, "digest": DIGEST, "size": 1}),
                ]),
                ..baseline.clone()
            },
            Ok((VERSION, resolved, DIGEST, 3)),
        ));
    }

    let too_long = "a".repeat(129);
    for (names, error) in [
        (
            vec![
                "",
                "-embed",
                "demo//embed",
                "demo/_embed",
                "embed:",
                "embed:t:u",
                "embed:t/u",
                "embed\n",
                "embed\u{a0}",
                "\u{e9}",
                too_long.as_str(),
            ],
            InvalidName,
        ),
        (
            vec!["demo/embed:cloud", "demo/embed:small-cloud"],
            CloudName,
        ),
    ] {
        for name in names {
            cases.push((
                Fixture {
                    label: "name precedes tags parsing",
                    name,
                    tags: "{".into(),
                    requests: 1,
                    ..baseline.clone()
                },
                Err(error),
            ));
        }
    }

    for (body, error) in [
        ("{", InvalidJson),
        ("null", InvalidVersion),
        ("[]", InvalidVersion),
        ("{}", InvalidVersion),
        (r#"{"version":false}"#, InvalidVersion),
        (r#"{"version":""}"#, InvalidVersion),
    ] {
        cases.push((
            Fixture {
                label: "version precedes name validation",
                name: "bad name",
                version: body.into(),
                requests: 1,
                ..baseline.clone()
            },
            Err(error),
        ));
    }
    let forty_points = format!("{}e\u{301}", "\u{1f9ea}".repeat(38));
    cases.push((
        Fixture {
            label: "version truncates by code point",
            version: json!({"version": format!("{forty_points}tail")}).to_string(),
            ..baseline.clone()
        },
        Ok((forty_points.as_str(), RESOLVED, DIGEST, 3)),
    ));
    cases.push((
        Fixture {
            label: "nonempty version can be whitespace",
            version: r#"{"version":" "}"#.into(),
            ..baseline.clone()
        },
        Ok((" ", RESOLVED, DIGEST, 3)),
    ));

    for (body, error) in [
        ("{", InvalidJson),
        ("null", InvalidTags),
        ("{}", InvalidTags),
        (r#"{"models":{}}"#, InvalidTags),
        (r#"{"models":[]}"#, ModelMissing),
        (
            r#"{"models":[0,[],{"name":"demo/embed_v1"},{"model":"Demo/embed_v1:latest"}]}"#,
            ModelMissing,
        ),
    ] {
        cases.push((
            Fixture {
                label: "listing shape and exact match",
                tags: body.into(),
                embedding: "{".into(),
                requests: 2,
                ..baseline.clone()
            },
            Err(error),
        ));
    }

    let remote_row = json!({"name": RESOLVED, "digest": DIGEST, "size": 1,
        "remote_model": "remote-fixture", "capabilities": ["completion"]});
    cases.push((
        Fixture {
            label: "first matching remote listing is final",
            tags: tags(&[remote_row.clone(), row.clone()]),
            requests: 2,
            ..baseline.clone()
        },
        Err(ModelNotLocal),
    ));
    cases.push((
        Fixture {
            label: "first local listing wins",
            tags: tags(&[row.clone(), remote_row]),
            ..baseline.clone()
        },
        accepted,
    ));

    for (key, values, error) in [
        (
            "remote_host",
            vec![
                json!(" "),
                json!(true),
                json!([null]),
                json!({"placeholder": false}),
            ],
            ModelNotLocal,
        ),
        (
            "remote_model",
            vec![json!("remote-fixture"), json!(-1)],
            ModelNotLocal,
        ),
        (
            "size",
            vec![
                json!(null),
                json!(0),
                json!(-1),
                json!(true),
                json!(1.0),
                json!("1"),
            ],
            ModelNotLocal,
        ),
        (
            "digest",
            vec![
                json!(null),
                json!(7),
                json!(&DIGEST[..63]),
                json!(DIGEST.to_uppercase()),
                json!(format!("sha256:sha256:{DIGEST}")),
            ],
            ModelNotLocal,
        ),
        (
            "capabilities",
            vec![json!([]), json!(["completion"]), json!(["Embedding", true])],
            NotEmbeddingModel,
        ),
    ] {
        for value in values {
            let mut changed = row.clone();
            changed[key] = value;
            cases.push((
                Fixture {
                    label: key,
                    tags: tags(&[changed]),
                    embedding: "{".into(),
                    requests: 2,
                    ..baseline.clone()
                },
                Err(error),
            ));
        }
    }

    for marker in [
        "null", "false", "0", "-0.0", r#""""#, "[ ]", "{ }", "1e-400",
    ] {
        cases.push((Fixture { label: "falsey remote markers and exact positive integer",
            tags: format!(r#"{{"models":[{{"name":"{RESOLVED}","digest":"{DIGEST}","size":18446744073709551616,"remote_host":{marker},"remote_model":{marker}}}]}}"#),
            ..baseline.clone() }, accepted));
    }
    cases.push((Fixture { label: "nonzero remote marker near the floating-point underflow boundary",
        tags: format!(r#"{{"models":[{{"name":"{RESOLVED}","digest":"{DIGEST}","size":1,"remote_model":2.4703282292062328e-324}}]}}"#),
        requests: 2, ..baseline.clone() }, Err(ModelNotLocal)));
    cases.push((Fixture { label: "duplicate members use the last value",
        tags: format!(r#"{{"models":[],"models":[{{"name":"{RESOLVED}","digest":"{DIGEST}","size":1,"remote_host":true,"remote_host":false,"capabilities":"completion"}}]}}"#),
        ..baseline.clone() }, accepted));

    cases.push((
        Fixture {
            label: "booleans are numeric in the first vector",
            embedding: r#"{"embeddings":[[true,false,0],null]}"#.into(),
            configured: Some(3),
            ..baseline.clone()
        },
        accepted,
    ));
    for (body, error) in [
        ("{", InvalidJson),
        ("null", InvalidEmbedding),
        ("{}", InvalidEmbedding),
        (r#"{"embeddings":{}}"#, InvalidEmbedding),
        (r#"{"embeddings":[]}"#, InvalidEmbedding),
        (r#"{"embeddings":[null,[1]]}"#, InvalidEmbedding),
        (r#"{"embeddings":[[],[1]]}"#, InvalidEmbedding),
        (r#"{"embeddings":[[0,"1"]]}"#, InvalidEmbedding),
    ] {
        cases.push((
            Fixture {
                label: "embedding shape precedes configured dimension",
                embedding: body.into(),
                configured: Some(8),
                ..baseline.clone()
            },
            Err(error),
        ));
    }
    cases.push((
        Fixture {
            label: "configured dimension mismatch",
            configured: Some(8),
            ..baseline
        },
        Err(DimensionMismatch {
            measured: 3,
            configured: 8,
        }),
    ));

    let mut replay = Vec::new();
    for (fixture, expected) in cases {
        let checked = ollama::checked_model(
            fixture.name,
            fixture.configured,
            fixture.version.as_bytes(),
            fixture.tags.as_bytes(),
            fixture.embedding.as_bytes(),
        );
        let result = match (checked, expected) {
            (Ok(model), Ok((version, resolved, digest, dimensions))) => {
                let observed = json!({"version": model.version, "name": model.model.name,
                    "resolved": model.model.resolved, "digest": model.model.digest, "dimensions": model.dimensions});
                assert_eq!(
                    observed,
                    json!({"version": version, "name": fixture.name, "resolved": resolved,
                    "digest": digest, "dimensions": dimensions}),
                    "{}",
                    fixture.label
                );
                observed
            }
            (Err(actual), Err(expected)) => {
                assert_eq!(actual, expected, "{} ({:?})", fixture.label, fixture.name);
                json!({"code": actual.code()})
            }
            (actual, expected) => panic!(
                "{} ({:?}): got {actual:?}, expected {expected:?}",
                fixture.label, fixture.name
            ),
        };
        replay.push(json!({"fixture": fixture, "rust": result}));
    }

    for body in [
        br#"{"version":"\ud800"}"#.as_slice(),
        br#"{"version":"v","extra":NaN}"#,
        br#"{"version":"v","extra":1e999}"#,
        b"{\"version\":\"\xff\"}",
    ] {
        assert_eq!(ollama::version(body), Err(InvalidJson));
    }

    if let Some(checkout) = std::env::var_os("OAH_WIKI_OLLAMA_ORACLE") {
        let driver = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/project_tools_wiki_ollama_metadata/replay_ollama_metadata.py");
        let mut child = Command::new("python3.14")
            .args(["-I", "-S", "-B"])
            .arg(driver)
            .arg(checkout)
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").expect("find python3.14 on PATH"),
            )
            .stdin(Stdio::piped())
            .spawn()
            .expect("start the pinned Python replay");
        let input = child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&replay).unwrap());
        let status = child.wait().unwrap();
        assert!(status.success(), "Python replay exited with {status}");
        input.unwrap();
    }
}
