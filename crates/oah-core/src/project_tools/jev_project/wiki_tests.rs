use super::*;
use crate::app::Session;
use crate::net::{NetError, RecordingTransport, Request, Response, Transport};
use crate::paths::{Env, canonical_folder};
use crate::tasks::{CancelToken, NoProgress};
use std::fs;
use std::sync::Arc;

const DOCUMENT: WikiJevDocument<'static> = WikiJevDocument {
    excerpt: "Synthetic notes about a backup",
    topic: "backup",
};

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    session: Session,
    cancel: CancelToken,
    transport: Arc<RecordingTransport>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_folder(temp.path()).unwrap();
        let project = root.join("project");
        let env = Env::new(&root)
            .unwrap()
            .with("OAH_HOME", root.join("device"));
        fs::create_dir_all(project.join(".oah")).unwrap();
        let transport = Arc::new(RecordingTransport::new());
        Self {
            _temp: temp,
            root: project,
            session: Session::with_transport(env, transport.clone()),
            cancel: CancelToken::new(),
            transport,
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        self.session.ctx(&self.cancel, &NoProgress)
    }

    fn approve(&self) {
        let ctx = self.ctx();
        let preview = run(
            &ctx,
            &self.root,
            &JevInput::Prepare { scopes: None },
            || panic!("approval preview read the key"),
        )
        .unwrap()
        .finish();
        let input = JevInput::Enable {
            token: preview.token.unwrap(),
        };
        assert!(
            run(&ctx, &self.root, &input, || panic!("enable read the key"))
                .unwrap()
                .finish()
                .ok
        );
    }

    fn config(&self, typesafe: &str) {
        fs::write(
            self.root.join(".oah/config.toml"),
            format!("[rerank.typesafe]\n{typesafe}\n"),
        )
        .unwrap();
    }

    fn call(
        &self,
        input: WikiJevInput<'_>,
        key: impl FnOnce() -> Option<Token>,
    ) -> Result<WikiJevReply, Error> {
        wiki_classification_with(&self.ctx(), &self.root, input, key)
    }

    fn judge(&self, documents: &[WikiJevDocument<'_>]) -> WikiJevReply {
        self.call(
            WikiJevInput::Judge {
                approved: true,
                documents,
            },
            fixture_key,
        )
        .unwrap()
    }
}

fn fixture_key() -> Option<Token> {
    Token::new("synthetic-device-token")
}

fn no_key_read() -> Option<Token> {
    panic!("refused request read a key")
}

#[test]
fn readiness_is_local_and_requires_current_official_consent_and_a_device_key() {
    use WikiJevState::*;
    let fixture = Fixture::new();
    let documents = [DOCUMENT];
    let judge = |approved| WikiJevInput::Judge {
        approved,
        documents: &documents,
    };
    let call = |input, key: fn() -> Option<Token>, status| {
        assert_eq!(
            fixture.call(input, key).unwrap(),
            WikiJevReply::state(status)
        );
    };
    call(WikiJevInput::Status, no_key_read, Off);
    call(judge(true), no_key_read, Off);
    fixture.approve();
    call(judge(false), no_key_read, Off);
    call(WikiJevInput::Status, || None, Unavailable);
    call(judge(true), || None, Unavailable);
    call(WikiJevInput::Status, fixture_key, Ready);
    fixture.config(r#"model = "jev-preview""#);
    call(judge(true), no_key_read, Unavailable);
    fixture.config("");

    let ctx = fixture.ctx();
    let project = Project::find(ctx.env, ctx.cancel, &fixture.root).unwrap();
    let device = project.device_folder(ctx.env).unwrap().unwrap();
    let binding = Settings::read(&fixture.root).unwrap().binding;
    let impact = by_name("impact").unwrap().digest();
    record::write(
        &device,
        &project.identity,
        json!({"state": "enabled", "destination": binding, "scopes": {
            "impact": impact, "skills": "0".repeat(64),
        }}),
    )
    .unwrap();
    call(WikiJevInput::Status, no_key_read, Unavailable);
    call(judge(true), no_key_read, Unavailable);

    fixture.config("url = \"https://provider.invalid/judge\"\nkey_name = \"CUSTOM_KEY\"");
    let custom = Settings::read(&fixture.root).unwrap().binding;
    record::write(
        &device,
        &project.identity,
        json!({"state": "enabled", "destination": custom, "scopes": {"impact": impact}}),
    )
    .unwrap();
    call(WikiJevInput::Status, no_key_read, Unavailable);
    call(judge(true), no_key_read, Unavailable);
    assert!(
        run(&ctx, &fixture.root, &JevInput::Disable, || panic!(
            "disable read the key"
        ))
        .unwrap()
        .finish()
        .ok
    );
    call(judge(true), no_key_read, Off);
    assert!(fixture.transport.requests().is_empty());
}

#[test]
fn approved_batch_sends_only_pairs_and_applies_the_threshold_in_input_order() {
    let fixture = Fixture::new();
    fixture.config(r#"model = "jev-preview""#);
    fixture.approve();
    let excerpt = "문".repeat(800);
    let topic = "주".repeat(120);
    let mut documents = [const { DOCUMENT }; 12];
    documents[0] = WikiJevDocument {
        excerpt: &excerpt,
        topic: &topic,
    };
    let answers: serde_json::Map<_, _> = (0..12)
        .rev()
        .map(|index| {
            let probability = match index {
                0 => 0.69,
                1 => 0.7,
                10 => 0.2,
                _ => 1.0,
            };
            (
                format!("d{index}"),
                json!({"type": "noul", "noul": probability}),
            )
        })
        .collect();
    fixture.transport.answer(
        wire::URL,
        Response::new(
            200,
            json!({"answers": answers, "model": "metadata"}).to_string(),
        ),
    );
    let mut expected = vec![true; 12];
    expected[0] = false;
    expected[10] = false;
    assert_eq!(
        fixture.judge(&documents),
        WikiJevReply {
            ok: true,
            status: WikiJevState::Used,
            supported: expected,
        }
    );
    let requests = fixture.transport.requests();
    let [request] = requests.as_slice() else {
        panic!("expected one request per batch");
    };
    assert_eq!(request.url, wire::URL);
    assert_eq!(request.deadline, wire::DEADLINE);
    assert_eq!(
        request.header_value("authorization"),
        Some("Bearer synthetic-device-token")
    );
    let body: Value = serde_json::from_slice(request.body().unwrap()).unwrap();
    assert_eq!(body.as_object().unwrap().len(), 3);
    assert_eq!(body["model"], "jev-preview");
    assert_eq!(body["state"], json!({"documents": documents}));
    assert_eq!(body["questions"].as_object().unwrap().len(), 12);
    for index in 0..12 {
        assert_eq!(
            body["questions"][format!("d{index}")],
            json!({
                "type": "noul",
                "instructions": format!("Does `documents[{index}].excerpt` provide clear evidence that `documents[{index}].topic` is a topic of the document?"),
            })
        );
    }
    let debug = format!("{request:?}");
    assert!(!debug.contains("synthetic-device-token"));
    assert!(!debug.contains(DOCUMENT.excerpt));
}

#[test]
fn invalid_batches_and_cancellation_prevent_transport() {
    let fixture = Fixture::new();
    fixture.approve();
    let too_many = [const { DOCUMENT }; 13];
    let long_excerpt = [WikiJevDocument {
        excerpt: &"문".repeat(801),
        ..DOCUMENT
    }];
    let long_topic = [WikiJevDocument {
        topic: &"주".repeat(121),
        ..DOCUMENT
    }];
    for documents in [&[][..], &too_many, &long_excerpt, &long_topic] {
        let result = fixture.call(
            WikiJevInput::Judge {
                approved: true,
                documents,
            },
            no_key_read,
        );
        assert!(matches!(
            result,
            Err(Error::ProjectTools(RunnerError::Request))
        ));
    }
    let result = fixture.call(
        WikiJevInput::Judge {
            approved: true,
            documents: &[DOCUMENT],
        },
        || {
            fixture.cancel.cancel();
            fixture_key()
        },
    );
    assert!(result.unwrap_err().is_cancelled());
    assert!(fixture.transport.requests().is_empty());
}

#[test]
fn cancellation_discards_the_in_flight_judgment() {
    struct StopOnSend(CancelToken);

    impl Transport for StopOnSend {
        fn send(&self, _: &Request) -> Result<Response, NetError> {
            self.0.cancel();
            Ok(Response::new(
                200,
                br#"{"answers":{"d0":{"type":"noul","noul":1}}}"#,
            ))
        }
    }

    let fixture = Fixture::new();
    fixture.approve();
    let transport = Arc::new(StopOnSend(fixture.cancel.clone()));
    let session = Session::with_transport(fixture.session.env().clone(), transport);
    let result = wiki_classification_with(
        &session.ctx(&fixture.cancel, &NoProgress),
        &fixture.root,
        WikiJevInput::Judge {
            approved: true,
            documents: &[DOCUMENT],
        },
        fixture_key,
    );
    assert!(result.unwrap_err().is_cancelled());
}

#[test]
fn unusable_provider_responses_discard_the_whole_batch() {
    let fixture = Fixture::new();
    fixture.approve();
    let docs = [DOCUMENT, DOCUMENT];
    let unavailable = WikiJevReply::state(WikiJevState::Unavailable);
    assert_eq!(fixture.judge(&docs), unavailable);
    let cases = [
        (200, "not JSON"),
        (200, r#"{"answers":{"d0":{"type":"noul","noul":1}}}"#),
        (
            200,
            r#"{"answers":{"d0":{"type":"noul","noul":1},"d2":{"type":"noul","noul":1}}}"#,
        ),
        (
            200,
            r#"{"answers":{"d0":{"type":"noul","noul":1},"d1":{"type":"choice","noul":1}}}"#,
        ),
        (
            200,
            r#"{"answers":{"d0":{"type":"noul","noul":1},"d1":{"type":"noul","noul":true}}}"#,
        ),
        (
            200,
            r#"{"answers":{"d0":{"type":"noul","noul":1},"d1":{"type":"noul","noul":1.5}}}"#,
        ),
        (
            200,
            r#"{"answers":{"d0":{"type":"noul","noul":1},"d1":{"type":"noul","noul":0.7,"extra":0}}}"#,
        ),
        (
            200,
            r#"{"answers":{"d0":{"type":"noul","noul":1},"d1":{"type":"noul","noul":0.7,"noul":1}}}"#,
        ),
        (401, "provider refused"),
        (302, "provider redirected"),
    ];
    for (status, body) in cases {
        fixture.transport.clear();
        fixture
            .transport
            .answer(wire::URL, Response::new(status, body));
        assert_eq!(fixture.judge(&docs), unavailable, "{status}: {body}");
        assert_eq!(fixture.transport.requests().len(), 1);
    }
}
