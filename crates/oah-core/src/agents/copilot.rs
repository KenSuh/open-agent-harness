use super::{AgentError, Failure, Probe, Resolution, RunError, SignIn, SignInCheck, profile};
use crate::config::AgentId;
use serde_json::{Value, json};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(15);
const ARGS: &[&str] = &["--headless", "--stdio", "--no-auto-update"];

fn rpc(probe: &dyn Probe, method: &'static str) -> Result<Value, RunError> {
    let Resolution::Found(program) = super::resolve_agent_command(probe, "copilot") else {
        return Err(RunError::Launch(
            "GitHub Copilot CLI was not found".to_owned(),
        ));
    };
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": {} }).to_string();
    let input = format!("Content-Length: {}\r\n\r\n{request}", request.len());
    let result = probe.run_with_input(&program, ARGS, input.as_bytes(), TIMEOUT)?;
    if result.exit != Some(0) {
        return Err(RunError::Launch(
            "the status request did not complete".to_owned(),
        ));
    }
    result_body(&result.stdout)
        .ok_or_else(|| RunError::Launch("the status request returned no usable answer".to_owned()))
}

fn result_body(output: &str) -> Option<Value> {
    let mut remaining = output;
    while !remaining.is_empty() {
        let (header, body) = remaining.split_once("\r\n\r\n")?;
        let mut lengths = header.split("\r\n").filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("Content-Length")
                .then_some(value.trim())
        });
        let length = lengths.next()?.parse::<usize>().ok()?;
        if lengths.next().is_some() {
            return None;
        }
        let frame = body.get(..length)?;
        remaining = body.get(length..)?;
        let value: Value = serde_json::from_str(frame).ok()?;
        if value["jsonrpc"] != "2.0" || value["id"] != 1 {
            continue;
        }
        return value
            .get("result")
            .filter(|result| result.is_object() && value.get("error").is_none())
            .cloned();
    }
    None
}

pub(crate) fn sign_in(probe: &dyn Probe) -> SignInCheck {
    match rpc(probe, "auth.getStatus") {
        Ok(result) => match result["isAuthenticated"].as_bool() {
            Some(true) => SignInCheck::Checked(SignIn::SignedIn),
            Some(false) => SignInCheck::Checked(SignIn::SignedOut {
                login: profile(AgentId::Copilot).login,
            }),
            None => SignInCheck::Checked(SignIn::Unknown),
        },
        Err(error) => SignInCheck::Failed(AgentError::ProbeFailed {
            command: "copilot auth.getStatus".to_owned(),
            failure: match error {
                RunError::TimedOut => Failure::TimedOut(TIMEOUT),
                RunError::Launch(_) => {
                    Failure::Launch("the Copilot status probe returned no usable answer".to_owned())
                }
            },
        }),
    }
}

pub(crate) fn models(probe: &dyn Probe) -> Result<Vec<String>, RunError> {
    let result = rpc(probe, "models.list")?;
    let array = result["models"]
        .as_array()
        .ok_or_else(|| RunError::Launch("the Copilot model request returned no list".to_owned()))?;
    Ok(array
        .iter()
        .filter(|model| {
            model["policy"]["state"]
                .as_str()
                .is_none_or(|state| state == "enabled")
        })
        .filter_map(|model| model["id"].as_str().map(str::to_owned))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(value: &Value) -> String {
        let body = value.to_string();
        format!("Content-Length: {}\r\n\r\n{body}", body.len())
    }

    #[test]
    fn reads_the_matching_response_after_a_notification_and_rejects_invalid_framing() {
        let notice = frame(&json!({"jsonrpc":"2.0","method":"debug"}));
        let answer = frame(&json!({"jsonrpc":"2.0","id":1,"result":{"isAuthenticated":true}}));
        let error = frame(&json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602}}));
        assert_eq!(
            result_body(&(notice + &answer)),
            Some(json!({"isAuthenticated":true}))
        );
        let with_type = answer.replacen(
            "Content-Length: ",
            "Content-Type: application/json\r\ncontent-length: ",
            1,
        );
        assert_eq!(
            result_body(&with_type),
            Some(json!({"isAuthenticated":true}))
        );
        assert!(result_body(&format!("Content-Length: 1\r\n{answer}")).is_none());
        assert!(result_body(&answer[..answer.len() - 1]).is_none());
        assert!(result_body(&error).is_none());
    }
}
