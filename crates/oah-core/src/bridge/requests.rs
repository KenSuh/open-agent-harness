use super::{BridgeError, active_checkout, chrome, device_file, interactive};
use crate::paths::Env;
use crate::tasks::CancelToken;
use serde::Deserialize;
use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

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
        if !interactive(env) || cancel.is_cancelled() {
            self.client = None;
            return Err(BridgeError::Refused(
                "OAH_BRIDGE_INTERACTIVE_REQUIRED",
                "Gemini Bridge is available from a local interactive agent terminal.".into(),
            ));
        }
        let question = validate_question(&prompt.question)?;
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
    let normalized = question
        .nfkc()
        .collect::<String>()
        .to_ascii_lowercase()
        .replace('\\', "/");
    let text = percent_decode(&percent_decode(&normalized));
    let tokens: Vec<_> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        .filter(|token| !token.is_empty())
        .collect();
    let blocked = tokens.iter().any(|token| {
        token.starts_with(".env")
            || matches!(
                *token,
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
    }) || tokens.windows(2).any(|pair| pair == ["knowledge", "raw"])
        || text
            .split(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '"' | '\'' | '`' | '(' | '[' | '<' | '{' | '=' | ',' | ';'
                    )
            })
            .any(|word| {
                url_credentials(word)
                    || local_reference(word)
                    || word.match_indices(':').any(|(position, _)| {
                        let suffix = &word[position + 1..];
                        !suffix.starts_with("//") && local_reference(suffix)
                    })
            })
        || (text.contains("-----begin ")
            && (text.contains("private key-----")
                || text.contains("private key block-----")
                || text.contains("certificate-----")))
        || text.lines().any(credential_assignment);
    if blocked {
        return Err(BridgeError::Refused(
            "OAH_BRIDGE_SENSITIVE",
            "The question contains a blocked file reference or a possible credential. Ask without private details.".into(),
        ));
    }
    Ok(question)
}

fn local_reference(word: &str) -> bool {
    [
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
    ]
    .into_iter()
    .any(|prefix| word.starts_with(prefix))
        || matches!(word.as_bytes(), [drive, b':', b'/', ..] if drive.is_ascii_alphabetic())
}

fn url_credentials(word: &str) -> bool {
    word.split_once("://").is_some_and(|(_, target)| {
        target
            .split('/')
            .next()
            .is_some_and(|host| host.contains('@'))
    })
}

fn percent_decode(input: &str) -> String {
    let mut output = Vec::with_capacity(input.len());
    let mut bytes = input.as_bytes().iter();
    while let Some(&byte) = bytes.next() {
        if byte == b'%' {
            let suffix = bytes.as_slice();
            if let [high, low, ..] = suffix
                && let (Some(high), Some(low)) = (
                    char::from(*high).to_digit(16),
                    char::from(*low).to_digit(16),
                )
            {
                output.push((high * 16 + low) as u8);
                bytes.next();
                bytes.next();
                continue;
            }
        }
        output.push(byte);
    }
    String::from_utf8_lossy(&output)
        .to_ascii_lowercase()
        .replace('\\', "/")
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
    fn automation_markers_cannot_borrow_the_tty() {
        let env = Env::new(std::env::temp_dir()).unwrap();
        for name in [
            "ORCA_TERMINAL_HANDLE",
            "ORCA_ORCHESTRATION_DISPATCH_ID",
            "MAH_ORCA_DISPATCH_CAPABILITY",
            "CI",
        ] {
            assert!(!interactive(&env.clone().with(name, "test")));
        }
    }
}
