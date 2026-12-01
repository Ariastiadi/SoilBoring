//! The optional AI server: an Ollama chat endpoint set with `OLLAMA_URL` (port of
//! `ollama_client.py`).
//!
//! Settings are read on every call (`OLLAMA_URL`, `OLLAMA_MODEL`, `OLLAMA_API_KEY`), so the test
//! suite can point the server at a fake endpoint. The calls block; run them on the blocking pool.

use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};

use crate::config;
use crate::py;

pub const DEFAULT_MODEL: &str = "gpt-oss:120b-cloud";

pub const DEFAULT_SYSTEM_PROMPT: &str =
    "You analyze soil boring logs and geotechnical data to answer questions accurately.";

pub const UNAVAILABLE_MSG: &str = "AI service unavailable: cannot reach Ollama. \
Set OLLAMA_URL (e.g., http://localhost:11434/api/chat) or disable AI features.";
pub const NOT_CONFIGURED_MSG: &str = "AI service unavailable: OLLAMA_URL is not configured.";
pub const UNEXPECTED_MSG: &str = "AI service returned an unexpected response.";

/// Largest answer read from the AI server; a longer one is treated as unreachable.
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

/// The AI backend is not configured or cannot be reached (`AIUnavailableError`).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct AiUnavailable(pub String);

/// One earlier turn of the conversation (`role` is "user" or "assistant").
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub role: String,
    pub content: String,
}

/// True when the server itself can answer AI questions (`OLLAMA_URL` is set).
pub fn ai_server_configured() -> bool {
    config::ai_server_configured()
}

fn client() -> Option<&'static reqwest::blocking::Client> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| match reqwest::blocking::Client::builder().build() {
            Ok(c) => Some(c),
            Err(err) => {
                tracing::warn!("Ollama client could not be created: {err}");
                None
            }
        })
        .as_ref()
}

/// The chat messages sent to the model: system prompt, optional data context, the earlier turns
/// (only non-empty user/assistant turns) and the question.
pub fn messages(
    question: &str,
    context: Option<&str>,
    history: &[Turn],
    system: Option<&str>,
) -> Vec<Value> {
    let system_text = match system {
        Some(s) if !s.is_empty() => s,
        _ => DEFAULT_SYSTEM_PROMPT,
    };
    let mut out = vec![json!({"role": "system", "content": system_text})];
    if let Some(ctx) = context.filter(|c| !c.is_empty()) {
        out.push(json!({"role": "user", "content": ctx}));
    }
    for turn in history {
        if (turn.role == "user" || turn.role == "assistant") && !turn.content.is_empty() {
            out.push(json!({"role": turn.role, "content": turn.content}));
        }
    }
    out.push(json!({"role": "user", "content": question}));
    out
}

/// The reply text of an Ollama chat answer (`{"message": {"content": "..."}}`).
fn answer_of(data: &Value) -> Result<String, AiUnavailable> {
    match data.get("message").and_then(|m| m.get("content")) {
        Some(Value::String(text)) if data.get("message").is_some_and(Value::is_object) => {
            Ok(py::strip(text).to_string())
        }
        _ => {
            let shown: String = data.to_string().chars().take(200).collect();
            tracing::warn!("Unexpected Ollama response shape: {shown}");
            Err(AiUnavailable(UNEXPECTED_MSG.into()))
        }
    }
}

fn post(url: &str, body: &Value, timeout_secs: u64) -> Result<Value, String> {
    let client = client().ok_or_else(|| "no HTTP client".to_string())?;
    let mut request = client
        .post(url)
        .timeout(Duration::from_secs(timeout_secs))
        .json(body);
    let key = config::env_str("OLLAMA_API_KEY");
    if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    response
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_RESPONSE_BYTES {
        return Err("response too large".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// Asks the model; an error instead of an error text when the AI is unavailable (`ask_strict`).
pub fn ask_strict(
    question: &str,
    context: Option<&str>,
    history: &[Turn],
    timeout_secs: u64,
    system: Option<&str>,
) -> Result<String, AiUnavailable> {
    let url = config::env_str("OLLAMA_URL");
    if url.is_empty() {
        return Err(AiUnavailable(NOT_CONFIGURED_MSG.into()));
    }
    let model = config::env("OLLAMA_MODEL").unwrap_or_else(|| DEFAULT_MODEL.to_string());
    let body = json!({
        "model": model,
        "messages": messages(question, context, history, system),
        "stream": false,
    });
    let data = post(&url, &body, timeout_secs).map_err(|err| {
        tracing::warn!("Ollama request failed: {err}");
        AiUnavailable(UNAVAILABLE_MSG.into())
    })?;
    answer_of(&data)
}

/// Friendly variant: the readable error text when the AI is unavailable (`ask`).
pub fn ask(
    question: &str,
    context: Option<&str>,
    history: &[Turn],
    timeout_secs: u64,
    system: Option<&str>,
) -> String {
    ask_strict(question, context, history, timeout_secs, system).unwrap_or_else(|e| e.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_only_user_and_assistant_turns() {
        let history = vec![
            Turn {
                role: "user".into(),
                content: "hello".into(),
            },
            Turn {
                role: "system".into(),
                content: "ignore".into(),
            },
            Turn {
                role: "assistant".into(),
                content: String::new(),
            },
        ];
        let out = messages("q?", Some("ctx"), &history, None);
        assert_eq!(
            Value::Array(out),
            json!([
                {"role": "system", "content": DEFAULT_SYSTEM_PROMPT},
                {"role": "user", "content": "ctx"},
                {"role": "user", "content": "hello"},
                {"role": "user", "content": "q?"},
            ])
        );
        let out = messages("q", Some(""), &[], Some("guard"));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["content"], "guard");
    }

    #[test]
    fn answer_shapes() {
        assert_eq!(
            answer_of(&json!({"message": {"content": "  hi \n"}})),
            Ok("hi".into())
        );
        for bad in [
            json!([]),
            json!({"message": "x"}),
            json!({"message": {"content": 5}}),
        ] {
            assert_eq!(answer_of(&bad), Err(AiUnavailable(UNEXPECTED_MSG.into())));
        }
    }

    #[test]
    fn unreachable_server_gives_the_friendly_text() {
        // Nothing listens on port 9 of the loopback address.
        let err = post("http://127.0.0.1:9/api/chat", &json!({}), 5);
        assert!(err.is_err());
        let err = post("not a url", &json!({}), 5);
        assert!(err.is_err());
    }
}
