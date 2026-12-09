use super::{BridgeError, SessionAccess, active_checkout, chrome, device_file, session_access};
use crate::paths::Env;
use crate::tasks::CancelToken;
use serde::Deserialize;
use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

const LOCAL_PATH_PREFIXES: [&str; 12] = [
    "file://",
    "/users/",
    "/home/",
    "/private/",
    "/tmp/",
    "/var/",
    "/etc/",
    "/root/",
    "/volumes/",
    "/opt/",
    "~/",
    "//",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    question: String,
    #[serde(default)]
    deep_research: bool,
}

#[derive(Default)]
pub struct Planner {
    client: Option<chrome::Client>,
}

impl Planner {
    pub fn ask(
        &mut self,
        env: &Env,
        prompt: Prompt,
        cancel: &CancelToken,
    ) -> Result<String, BridgeError> {
        let (checkout, generation) = match active_checkout(env) {
            Ok(active) => active,
            Err(error) => {
                self.client = None;
                return Err(error);
            }
        };
        let access = session_access(env);
        if cancel.is_cancelled() || access == SessionAccess::Unverified {
            self.client = None;
            return Err(BridgeError::Refused(
                "OAH_BRIDGE_INTERACTIVE_REQUIRED",
                "Use a verified local terminal, or allow workers for this project and start the agent through OAH.".into(),
            ));
        }
        let question = validate_question(&prompt.question)?;
        if access == SessionAccess::Worker && !super::setup::ready(env)? {
            self.client = None;
            return Err(BridgeError::Refused(
                "OAH_BRIDGE_CHROME",
                "Finish Chrome setup in OAH Desktop before using Gemini Bridge from a worker."
                    .into(),
            ));
        }
        let device = device_file(env)?;
        if !self
            .client
            .as_mut()
            .is_some_and(|client| client.usable(&checkout, generation))
        {
            self.client = None;
            self.client = Some(chrome::Client::start(env, &checkout, generation)?);
        }
        let client = self.client.as_mut().expect("started client");
        let result = client.ask(
            chrome::Ask {
                checkout: &checkout,
                device: &device,
                generation,
                question,
                deep_research: prompt.deep_research,
            },
            cancel,
        );
        if result.is_err() || result.as_ref().is_ok_and(|answer| answer.end_connection()) {
            self.client = None;
        }
        result?.response()
    }
}

fn validate_question(question: &str) -> Result<&str, BridgeError> {
    let question = question.trim();
    if !(3..=8_000).contains(&question.chars().count())
        || question.chars().any(|character| {
            let kind = get_general_category(character);
            (kind == GeneralCategory::Control && !matches!(character, '\n' | '\r' | '\t'))
                || kind == GeneralCategory::Format
        })
    {
        return Err(BridgeError::invalid(
            "Use 3 to 8,000 characters of printable plain text.",
        ));
    }
    if contains_sensitive_data(question) {
        return Err(BridgeError::Refused(
            "OAH_BRIDGE_SENSITIVE",
            "The question contains a blocked file reference or a possible credential. Ask without private details.".into(),
        ));
    }
    Ok(question)
}

fn contains_sensitive_data(question: &str) -> bool {
    let mut forms = vec![question.to_ascii_lowercase()];
    for remaining_decodes in (0..=2).rev() {
        let mut next_forms = Vec::new();
        for literal in forms {
            let normalized = literal.nfkc().collect::<String>().to_ascii_lowercase();
            let candidates =
                std::iter::once(&literal).chain((normalized != literal).then_some(&normalized));
            for candidate in candidates {
                if sensitive_in_text(candidate) {
                    return true;
                }
                if remaining_decodes > 0 && candidate.contains('%') {
                    let decoded = percent_decode(candidate).to_ascii_lowercase();
                    if decoded != *candidate && !next_forms.contains(&decoded) {
                        next_forms.push(decoded);
                    }
                }
            }
        }
        if next_forms.is_empty() {
            break;
        }
        forms = next_forms;
    }
    false
}

fn sensitive_in_text(text: &str) -> bool {
    let tokens: Vec<_> = text
        .split(|character: char| !token_character(character))
        .filter(|token| !token.is_empty())
        .collect();
    let tokens_after_escape_prefix = text.match_indices('%').filter_map(|(index, _)| {
        let tail = &text[index + 1..];
        let first = tail.as_bytes().first()?;
        if !first.is_ascii_hexdigit() {
            return None;
        }
        tail[1..]
            .split(|character: char| !token_character(character))
            .next()
    });
    tokens
        .iter()
        .copied()
        .chain(tokens_after_escape_prefix)
        .any(sensitive_token)
        || tokens.windows(2).any(|pair| pair == ["knowledge", "raw"])
        || contains_local_reference(text)
        || contains_web_credentials(text)
        || (text.contains("-----begin ")
            && (text.contains("private key-----")
                || text.contains("private key block-----")
                || text.contains("certificate-----")))
        || text.lines().any(credential_assignment)
}

fn token_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
}

fn sensitive_token(token: &str) -> bool {
    token.starts_with(".env")
        || matches!(
            token,
            ".ssh"
                | ".aws"
                | ".gnupg"
                | ".kube"
                | ".docker"
                | ".azure"
                | ".netrc"
                | ".git-credentials"
                | ".npmrc"
                | ".pypirc"
                | ".pgpass"
                | ".multiagent"
                | ".gemini"
                | ".codex"
                | ".claude"
                | "graphify-out"
                | "memory.md"
                | "id_ed25519"
                | "id_rsa"
                | "id_ecdsa"
                | "id_dsa"
                | "gcloud"
                | "known_hosts"
                | "authorized_keys"
                | "credentials.json"
                | "secrets.json"
        )
        || [".pem", ".key", ".p12", ".pfx", ".crt", ".cer", ".der"]
            .iter()
            .any(|suffix| token.ends_with(suffix))
        || [
            "ghp_",
            "gho_",
            "ghs_",
            "ghu_",
            "github_pat_",
            "sk-",
            "xoxb-",
            "xoxp-",
            "xapp-",
            "xoxa-",
            "glpat-",
            "sk_live_",
            "rk_live_",
            "npm_",
            "akia",
            "asia",
            "aiza",
            "ya29.",
            "whsec_",
        ]
        .iter()
        .any(|prefix| token.starts_with(prefix) && token.len() >= 20)
        || (token.starts_with("eyj")
            && token.split('.').filter(|part| !part.is_empty()).count() == 3
            && token.len() >= 24)
}

fn contains_local_reference(text: &str) -> bool {
    let mut paths = text.replace('\\', "/");
    for (index, _) in text.match_indices("http") {
        if let Some(previous) = text[..index].bytes().next_back()
            && (previous.is_ascii_alphanumeric() || matches!(previous, b'_' | b'.' | b'-'))
        {
            continue;
        }
        let Some(address) =
            web_scheme_tail(&text[index..]).and_then(|tail| tail.strip_prefix("//"))
        else {
            continue;
        };
        let authority = authority_candidate(address)
            .split([
                '?', '#', '"', '\'', '`', '<', '>', '|', '{', '}', '(', ')', '[', ']', ',', ';',
                '\\',
            ])
            .next()
            .unwrap_or_default();
        let authority_start = text.len() - address.len();
        if !authority.is_empty()
            && url::Url::parse(&text[index..authority_start + authority.len()]).is_ok_and(|url| {
                url.username().is_empty()
                    && url.password().is_none()
                    && url.domain().is_some_and(|domain| {
                        let domain = domain.trim_end_matches('.');
                        domain.contains('.')
                            && !domain.ends_with(".localhost")
                            && !domain.ends_with(".local")
                    })
            })
        {
            let scheme_slash = authority_start - 2;
            paths.replace_range(scheme_slash..scheme_slash + 1, " ");
        }
    }
    LOCAL_PATH_PREFIXES
        .into_iter()
        .any(|prefix| paths.contains(prefix))
        || paths
            .as_bytes()
            .windows(3)
            .any(|part| matches!(part, [drive, b':', b'/'] if drive.is_ascii_alphabetic()))
}

fn web_scheme_tail(text: &str) -> Option<&str> {
    text.strip_prefix("https:")
        .or_else(|| text.strip_prefix("http:"))
}

fn authority_candidate(text: &str) -> &str {
    text.split(|character: char| character == '/' || character.is_whitespace())
        .next()
        .unwrap_or_default()
}

fn contains_web_credentials(text: &str) -> bool {
    text.match_indices("http").any(|(index, _)| {
        web_scheme_tail(&text[index..]).is_some_and(|address| {
            let authority = address
                .trim_start_matches(['/', '\\'])
                .split(|character: char| character == '/' || character.is_ascii_whitespace())
                .next()
                .unwrap_or_default();
            authority.contains('@')
        })
    })
}

fn hex_octet(high: u8, low: u8) -> Option<u8> {
    let high = char::from(high).to_digit(16)?;
    let low = char::from(low).to_digit(16)?;
    u8::try_from(high * 16 + low).ok()
}

fn percent_decode(input: &str) -> String {
    let mut output = Vec::with_capacity(input.len());
    let mut bytes = input.as_bytes().iter();
    while let Some(&byte) = bytes.next() {
        if byte == b'%' {
            let suffix = bytes.as_slice();
            if let [high, low, ..] = suffix
                && let Some(octet) = hex_octet(*high, *low)
            {
                output.push(octet);
                bytes.next();
                bytes.next();
                continue;
            }
        }
        output.push(byte);
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn credential_assignment(line: &str) -> bool {
    line.match_indices(['=', ':']).any(|(position, _)| {
        let prefix = line[..position]
            .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`'));
        let key = prefix
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
            .next()
            .unwrap_or_default();
        ([
            "password",
            "secret",
            "token",
            "api_key",
            "api-key",
            "apikey",
            "private_key",
            "private-key",
            "access_key",
            "access-key",
            "passwd",
        ]
        .into_iter()
        .any(|part| key.contains(part))
            || key == "authorization"
            || prefix.ends_with("api key"))
            && !line[position + 1..].trim().is_empty()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Coded;

    #[test]
    fn refusal_covers_sensitive_paths_and_credentials_before_transport() {
        let credential = ["OPENAI_API_KEY", "synthetic_test_value"].join("=");
        let key_header = ["-----BEGIN", "RSA PRIVATE KEY-----"].join(" ");
        let user_path = ["/", "Users", "/", "example", "/", "draft.txt"].concat();
        let inline_credential = format!("include this example: {credential}");
        let secret_assignment = ["AWS_SECRET_ACCESS_KEY", "synthetic"].join("=");
        let private_url = ["postgres://", "example:test", "@example.invalid/sample"].concat();
        let oauth = ["ya", "29.", "synthetic", "_token_12345"].concat();
        let webhook = ["wh", "sec_", "synthetic", "_token_12345"].concat();
        let pgp = ["-----BEGIN", "PGP PRIVATE KEY BLOCK-----"].join(" ");
        for forbidden in [
            "read C:\\vault\\knowledge\\RAW\\note.md",
            "see .ENV.example",
            "see %252essh",
            "see .ＡＷＳ",
            "from ~/.gnupg/keyring",
            "see .kube/config",
            "see .netrc",
            "see .pgpass",
            "see .docker/config.json",
            "see ~/.claude/projects/a/MEMORY.md",
            "see .multiagent/report",
            "see .gemini/config",
            "see .codex/config",
            "see graphify-out/graph.json",
            "try user.p12",
            "Authorization: bearer SECRET",
            &credential,
            &inline_credential,
            &secret_assignment,
            &private_url,
            &key_header,
            "DB_PASSWORD = sample",
            "x-api-key: test",
            &user_path,
            "look in F:\\fiction\\draft.txt",
            "look at path:/etc/service/settings",
            "look at <file:///opt/application/settings>",
            "look at {example:/root/preferences}",
            "private-key: sample string",
            "access-key: sample string",
            &oauth,
            &webhook,
            &pgp,
        ] {
            assert_eq!(
                validate_question(forbidden).unwrap_err().code(),
                "OAH_BRIDGE_SENSITIVE",
                "{forbidden}"
            );
        }
        assert!(
            validate_question(
                "Compare memoization and bounded caching using https://example.com/article."
            )
            .is_ok()
        );
    }

    #[test]
    fn files_and_workspace_are_not_valid_mcp_parameters() {
        for raw in [
            r#"{"question":"A design question","workspace":"/tmp"}"#,
            r#"{"question":"A design question","files":["README.md"]}"#,
        ] {
            assert!(serde_json::from_str::<Prompt>(raw).is_err());
        }
    }

    #[test]
    fn sensitive_path_matching_is_independent_of_shell_and_prose_punctuation() {
        let home = ["/", "Users", "/sample/report.txt"].concat();
        for prefix in LOCAL_PATH_PREFIXES.into_iter().chain(["q:/"]) {
            let reference = format!("{prefix}sample/file");
            for preceding in (0x21_u8..=0x7e)
                .map(char::from)
                .filter(char::is_ascii_punctuation)
            {
                let question =
                    format!("Inspect a command with {preceding}{reference} after its options");
                assert_eq!(
                    validate_question(&question).unwrap_err().code(),
                    "OAH_BRIDGE_SENSITIVE"
                );
            }
        }
        for question in [
            format!("Explain git -C{home} status"),
            format!("Explain curl -d @{home} https://example.com/articles"),
            format!("Review https://example.com/articles?file={home}"),
            format!("Review https://example.com/articles#{home}"),
            format!("Review https://example.com/articles>{home}"),
            "Review https:///users/sample/report.txt".into(),
            "Review http://127.0.0.1/users/sample/report.txt".into(),
        ] {
            assert_eq!(
                validate_question(&question).unwrap_err().code(),
                "OAH_BRIDGE_SENSITIVE"
            );
        }
        assert!(validate_question("Compare <https://example.com/articles/python> and https://example.com/docs/files/guide.").is_ok());
    }

    #[test]
    fn refuses_web_url_credentials_with_literal_and_encoded_punctuation() {
        for user in ["sample", "first.last"] {
            for prefix in ["", "2024", "sample"] {
                for byte in (0x21_u8..=0x7e).filter(u8::is_ascii_punctuation) {
                    let escaped = format!("%{byte:02X}");
                    let twice_escaped = format!("%25{byte:02X}");
                    let raw_userinfo_character =
                        (byte != b'/').then(|| char::from(byte).to_string());
                    for candidate in [escaped, twice_escaped]
                        .into_iter()
                        .chain(raw_userinfo_character)
                    {
                        let question = format!(
                            "Inspect https://{user}:{prefix}{candidate}sample@example.com/repo"
                        );
                        assert_eq!(
                            validate_question(&question).map_err(|error| error.code()),
                            Err("OAH_BRIDGE_SENSITIVE"),
                            "{question}"
                        );
                    }
                }
            }
        }
        for question in [
            "Inspect HTTPS:sample:example@example.com/repo",
            "Inspect https:/sample:example@example.com/repo",
            "Inspect https://example.com/repo?q=%252Fusers%252Fsample",
            "Inspect https://example.com/repo#%2Fusers%2Fsample",
            "Inspect https://example.com/repo&&/users/sample",
            "Inspect https://example.com/repo%26%26%2Fusers%2Fsample",
        ] {
            assert_eq!(
                validate_question(question).map_err(|error| error.code()),
                Err("OAH_BRIDGE_SENSITIVE"),
                "{question}"
            );
        }
        for question in [
            "Compare https://example.com:8443/articles/profile.",
            "See <HTTPS://example.com/docs/Release%20notes/guide>.",
            "Review https://example.com/guide?edition=latest#intro.",
            "Read https://example.com/articles/profile with team@example.com.",
        ] {
            assert_eq!(validate_question(question).ok(), Some(question));
        }
    }

    #[test]
    fn sensitive_paths_remain_visible_at_every_offset_in_a_web_link() {
        for prefix in LOCAL_PATH_PREFIXES.into_iter().chain(["q:/"]) {
            for position in ["https://example.com", "https://example.com/guide"] {
                for delimiter in ["", "&&", "，", "＆＆", "。", "」", "%EF%BC%8C", "%2520"] {
                    let question = format!("Review {position}{delimiter}{prefix}sample/details");
                    assert_eq!(
                        validate_question(&question).map_err(|error| error.code()),
                        Err("OAH_BRIDGE_SENSITIVE"),
                        "{question}"
                    );
                }
            }
        }
        for question in [
            "Check https://example.com/docs/%EF%BC%8Fusers%EF%BC%8Fsample",
            "Check https://example.com/docs/q%3A%5Csynthetic%5Cexample",
            "Check https://example.com/docs/a~%2Ftest",
            "Check https://example.com/docs/q%253A%255Csynthetic%255Cexample",
        ] {
            assert_eq!(
                validate_question(question).map_err(|error| error.code()),
                Err("OAH_BRIDGE_SENSITIVE"),
                "{question}"
            );
        }
    }

    #[test]
    fn escaped_url_userinfo_remains_visible_before_decoding() {
        for scheme in ["https:", "HTTP:", "https:/", "https://"] {
            for name in ["sample", "first.last"] {
                for encoded in ["%20", "%2F", "%5C", "%09", "%0A", "%252F", "%255C", "%2520"] {
                    let question =
                        format!("Check {scheme}{name}:2024{encoded}sample@example.com/guide");
                    assert_eq!(
                        validate_question(&question).map_err(|error| error.code()),
                        Err("OAH_BRIDGE_SENSITIVE"),
                        "{question}"
                    );
                }
            }
        }
    }

    #[test]
    fn unicode_normalization_never_discards_web_userinfo_evidence() {
        for joiner in ['´', '¨', '¯', '¸', '／', '\u{00a0}'] {
            let raw = joiner.to_string();
            let escaped: String = raw.bytes().map(|byte| format!("%{byte:02X}")).collect();
            let twice_escaped = escaped.replace('%', "%25");
            for scheme in ["https://", "https:", "HTTP:"] {
                for userinfo in ["first.last", "first.last:2024"] {
                    for spelling in [&raw, &escaped, &twice_escaped] {
                        let question =
                            format!("Read {scheme}{userinfo}{spelling}sample@example.com/guide");
                        assert_eq!(
                            validate_question(&question).map_err(|error| error.code()),
                            Err("OAH_BRIDGE_SENSITIVE"),
                            "{question}"
                        );
                    }
                }
            }
        }
        let ordinary = "Read 「HTTPS://example.com/guide」 and contact team@example.com.";
        assert_eq!(validate_question(ordinary).ok(), Some(ordinary));
    }

    #[test]
    fn percent_decoding_never_hides_a_visible_private_pattern() {
        for question in [
            "Review %2f:/synthetic/draft.txt",
            "Review %2credentials.json",
            "Review %2authorized_keys",
            "Review %252f:/synthetic/draft.txt",
            "Review %252credentials.json",
        ] {
            assert_eq!(
                validate_question(question).map_err(|error| error.code()),
                Err("OAH_BRIDGE_SENSITIVE"),
                "{question}"
            );
        }
    }

    #[test]
    fn mixed_normalization_and_escape_orders_preserve_web_credentials() {
        for joiner in ['／', '\u{00a0}', '\u{3000}', '´', '¸'] {
            for (colon, slash, at) in [
                ("%3A", "%2F", "%40"),
                ("%253A", "%252F", "%2540"),
                ("％3A", "%2F", "%40"),
                (":", "%2F", "%2540"),
            ] {
                let question = format!(
                    "Read https://example.net?next=https{colon}{slash}{slash}sample.user{joiner}token{at}example.com/guide"
                );
                assert_eq!(
                    validate_question(&question).map_err(|error| error.code()),
                    Err("OAH_BRIDGE_SENSITIVE"),
                    "{question}"
                );
            }
        }
        for ordinary in [
            "Read https://example.net?next=https%3A%2F%2Fexample.com%2Fguide",
            "Read https://example.net/docs/%EA%B0%80%20notes",
        ] {
            assert_eq!(validate_question(ordinary).ok(), Some(ordinary));
        }
    }

    #[test]
    fn automation_markers_cannot_borrow_the_tty() {
        let env = Env::new(std::env::temp_dir()).unwrap();
        for name in [
            "ORCA_TERMINAL_HANDLE",
            "ORCA_ORCHESTRATION_DISPATCH_ID",
            "MAH_ORCA_DISPATCH_CAPABILITY",
            "CI",
        ] {
            assert_eq!(
                session_access(&env.clone().with(name, "test")),
                SessionAccess::Unverified
            );
        }
    }
}
