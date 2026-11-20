//! OpenRouter (<https://openrouter.ai>), the optional cloud engine for the AI jobs.
//!
//! The local model is the default. A user who wants a cloud model gives their own OpenRouter API key, which the app
//! keeps in the system's credential store and hands to `llm-worker` in the [`ENV_KEY`] environment variable, never on
//! a command line or in a file. Only text is sent; audio and video never leave the computer.
//!
//! Request building and reply parsing are pure functions, tested without a network; [`Client`] adds the HTTP calls
//! and the retries.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Version of the warning the user accepts before anything is sent. Raise it when the warning's content changes, so
/// everyone is asked again.
pub const WARNING_VERSION: u32 = 1;

/// Environment variable the app passes the key to `llm-worker` in.
pub const ENV_KEY: &str = "VIPR_OPENROUTER_KEY";
/// Environment variable that asks providers to neither store nor train on the text ("1", the default, or "0").
pub const ENV_NO_TRAINING: &str = "VIPR_OPENROUTER_NO_TRAINING";

const API: &str = "https://openrouter.ai/api/v1";
/// Sent as `X-Title`, so the user's OpenRouter activity page names the app that made the calls.
const APP_TITLE: &str = "ViPr";

/// What went wrong talking to OpenRouter, worded for the user.
#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    /// 401: the key is wrong, revoked or missing.
    BadKey,
    /// 402: the account has run out of credit.
    NoCredit,
    /// 429: too many requests; worth waiting and trying again.
    RateLimited,
    /// 404 or a model error: the model id does not exist (any more) or no provider can serve it.
    ModelUnavailable(String),
    /// 400 because the text is longer than the model takes.
    TooLong,
    /// The server answered with something we could not read, or with no text.
    BadReply(String),
    /// 5xx or a provider error: worth trying again.
    Server(String),
    /// No answer at all (offline, DNS, TLS, timeout).
    Network(String),
}

impl ApiError {
    /// Whether the same request may work if sent again a little later.
    pub fn is_temporary(&self) -> bool {
        matches!(
            self,
            ApiError::RateLimited | ApiError::Server(_) | ApiError::Network(_)
        )
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::BadKey => write!(
                f,
                "OpenRouter did not accept the API key. Check it in Settings, or make a new one on openrouter.ai."
            ),
            ApiError::NoCredit => write!(
                f,
                "Your OpenRouter account has no credit left. Add credit on openrouter.ai, or switch the task back to the local model."
            ),
            ApiError::RateLimited => write!(
                f,
                "OpenRouter is limiting how fast requests can be made. Try again in a minute."
            ),
            ApiError::ModelUnavailable(m) => write!(
                f,
                "The OpenRouter model is not available ({m}). Pick another model in Settings."
            ),
            ApiError::TooLong => write!(f, "The text was too long for the OpenRouter model."),
            ApiError::BadReply(m) => {
                write!(f, "OpenRouter sent an answer that could not be read ({m}).")
            }
            ApiError::Server(m) => {
                write!(f, "OpenRouter or the model's provider had a problem ({m}).")
            }
            ApiError::Network(m) => write!(
                f,
                "Could not reach OpenRouter ({m}). Check the internet connection."
            ),
        }
    }
}

impl std::error::Error for ApiError {}

/// The text of one answer and what it cost.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reply {
    pub text: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// In US dollars, when OpenRouter reports it.
    pub cost: Option<f64>,
}

/// A model OpenRouter offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteModel {
    pub id: String,
    pub name: String,
    pub context_length: u64,
    /// US dollars per token of input, `None` when the price is not published.
    pub prompt_price: Option<f64>,
    /// US dollars per token of output.
    pub completion_price: Option<f64>,
}

impl RemoteModel {
    /// "$0.15 / $0.60 per 1M tokens", "free", or "" when unknown.
    pub fn price_text(&self) -> String {
        match (self.prompt_price, self.completion_price) {
            (Some(p), Some(c)) if p == 0.0 && c == 0.0 => "free".to_string(),
            (Some(p), Some(c)) => format!(
                "${} in / ${} out per 1M tokens",
                dollars(p * 1e6),
                dollars(c * 1e6)
            ),
            _ => String::new(),
        }
    }
}

fn dollars(v: f64) -> String {
    if v >= 10.0 {
        format!("{v:.0}")
    } else if v >= 0.1 {
        format!("{v:.2}")
    } else {
        format!("{v:.3}")
    }
}

/// What the key is allowed to spend, from `GET /key`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeyInfo {
    pub label: String,
    /// US dollars spent with this key so far.
    pub usage: f64,
    /// US dollars left before the key's own limit, `None` when it has no limit.
    pub limit_remaining: Option<f64>,
    pub free_tier: bool,
}

/// The JSON of one chat request.
pub fn chat_body(
    model: &str,
    system: &str,
    user: &str,
    max_tokens: usize,
    no_training: bool,
) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
        "max_tokens": max_tokens,
        // the tasks want the same careful answer every time, not variety
        "temperature": 0.2,
        "usage": {"include": true},
    });
    if no_training {
        // only providers that neither store nor train on the prompts
        body["provider"] = json!({"data_collection": "deny"});
    }
    body
}

/// The error an HTTP status and body stand for, or `None` for a good answer.
fn error_of(status: u16, body: &Value) -> Option<ApiError> {
    let message = body["error"]["message"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| format!("HTTP {status}"));
    // a 200 can still carry an error object when the provider failed after accepting the request
    let code = body["error"]["code"]
        .as_u64()
        .map(|c| c as u16)
        .unwrap_or(status);
    if (200..300).contains(&status) && body.get("error").is_none() {
        return None;
    }
    let lower = message.to_lowercase();
    Some(match code {
        401 | 403 => ApiError::BadKey,
        402 => ApiError::NoCredit,
        429 => ApiError::RateLimited,
        404 => ApiError::ModelUnavailable(message),
        400 if lower.contains("context")
            || lower.contains("too long")
            || lower.contains("maximum") =>
        {
            ApiError::TooLong
        }
        400 if lower.contains("model") => ApiError::ModelUnavailable(message),
        400..=499 => ApiError::BadReply(message),
        _ => ApiError::Server(message),
    })
}

/// Reads a chat answer.
pub fn parse_reply(status: u16, body: &str) -> Result<Reply, ApiError> {
    let v: Value = serde_json::from_str(body).map_err(|_| {
        if (200..300).contains(&status) {
            ApiError::BadReply("not JSON".to_string())
        } else {
            error_of(status, &Value::Null).unwrap_or(ApiError::Server(format!("HTTP {status}")))
        }
    })?;
    if let Some(e) = error_of(status, &v) {
        return Err(e);
    }
    let text = v["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| ApiError::BadReply("no text in the answer".to_string()))?
        .to_string();
    let usage = &v["usage"];
    Ok(Reply {
        text,
        prompt_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
        completion_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
        cost: usage["cost"].as_f64(),
    })
}

/// OpenRouter sends prices as strings of dollars per token ("0.00000015").
fn price(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
    .filter(|p: &f64| *p >= 0.0)
}

/// Reads the model list, sorted by name. Models that take no text in or give no text out are left out.
pub fn parse_models(body: &str) -> Result<Vec<RemoteModel>, ApiError> {
    let v: Value =
        serde_json::from_str(body).map_err(|_| ApiError::BadReply("not JSON".to_string()))?;
    let list = v["data"]
        .as_array()
        .ok_or_else(|| ApiError::BadReply("no model list".to_string()))?;
    let text_only = |m: &Value, side: &str| {
        m["architecture"][side]
            .as_array()
            .is_none_or(|a| a.iter().any(|x| x == "text"))
    };
    let mut models: Vec<RemoteModel> = list
        .iter()
        .filter(|m| text_only(m, "input_modalities") && text_only(m, "output_modalities"))
        .filter_map(|m| {
            Some(RemoteModel {
                id: m["id"].as_str()?.to_string(),
                name: m["name"].as_str().unwrap_or_default().to_string(),
                context_length: m["context_length"].as_u64().unwrap_or(0),
                prompt_price: price(&m["pricing"]["prompt"]),
                completion_price: price(&m["pricing"]["completion"]),
            })
        })
        .collect();
    models.sort_by_key(|m| m.name.to_lowercase());
    Ok(models)
}

/// Reads `GET /key`.
pub fn parse_key_info(status: u16, body: &str) -> Result<KeyInfo, ApiError> {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if let Some(e) = error_of(status, &v) {
        return Err(e);
    }
    let d = &v["data"];
    if d.is_null() {
        return Err(ApiError::BadReply("no key details".to_string()));
    }
    Ok(KeyInfo {
        label: d["label"].as_str().unwrap_or_default().to_string(),
        usage: d["usage"].as_f64().unwrap_or(0.0),
        limit_remaining: d["limit_remaining"].as_f64(),
        free_tier: d["is_free_tier"].as_bool().unwrap_or(false),
    })
}

/// "sk-or-v1-…a1b2": enough to recognise a key, too little to use it.
pub fn masked(key: &str) -> String {
    let key = key.trim();
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let head: String = key.chars().take(8).collect();
    if key.chars().count() <= 12 {
        "…".to_string()
    } else {
        format!("{head}…{tail}")
    }
}

/// Talks to OpenRouter with one key.
pub struct Client {
    http: reqwest::blocking::Client,
    key: String,
    no_training: bool,
}

impl Client {
    pub fn new(key: &str, no_training: bool) -> Result<Client, ApiError> {
        let key = key.trim();
        if key.is_empty() {
            return Err(ApiError::BadKey);
        }
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("vipr/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            // a long answer from a slow model can take a few minutes
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|e| ApiError::Network(e.to_string()))?;
        Ok(Client {
            http,
            key: key.to_string(),
            no_training,
        })
    }

    /// From [`ENV_KEY`] and [`ENV_NO_TRAINING`], as `llm-worker` is started.
    pub fn from_env() -> Result<Client, ApiError> {
        let key = std::env::var(ENV_KEY).map_err(|_| ApiError::BadKey)?;
        let no_training = std::env::var(ENV_NO_TRAINING)
            .map(|v| v != "0")
            .unwrap_or(true);
        Client::new(&key, no_training)
    }

    fn get(&self, path: &str) -> Result<(u16, String), ApiError> {
        let resp = self
            .http
            .get(format!("{API}{path}"))
            .bearer_auth(&self.key)
            .header("X-Title", APP_TITLE)
            .send()
            .map_err(|e| ApiError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let body = resp.text().map_err(|e| ApiError::Network(e.to_string()))?;
        Ok((status, body))
    }

    /// One chat request, sent again after a pause when the failure is temporary (three tries in all).
    pub fn complete(
        &self,
        model: &str,
        system: &str,
        user: &str,
        max_tokens: usize,
    ) -> Result<Reply, ApiError> {
        let body = chat_body(model, system, user, max_tokens, self.no_training).to_string();
        let mut wait = Duration::from_secs(3);
        let mut tries = 0;
        loop {
            tries += 1;
            let result = self
                .http
                .post(format!("{API}/chat/completions"))
                .bearer_auth(&self.key)
                .header("X-Title", APP_TITLE)
                .header("Content-Type", "application/json")
                .body(body.clone())
                .send()
                .map_err(|e| ApiError::Network(e.to_string()))
                .and_then(|r| {
                    let status = r.status().as_u16();
                    let text = r.text().map_err(|e| ApiError::Network(e.to_string()))?;
                    parse_reply(status, &text)
                });
            match result {
                Err(e) if e.is_temporary() && tries < 3 => {
                    std::thread::sleep(wait);
                    wait *= 4;
                }
                other => return other,
            }
        }
    }

    /// The key's label, spend and remaining limit: a cheap way to test a key.
    pub fn key_info(&self) -> Result<KeyInfo, ApiError> {
        let (status, body) = self.get("/key")?;
        parse_key_info(status, &body)
    }

    /// Every text model OpenRouter offers, with prices.
    pub fn models(&self) -> Result<Vec<RemoteModel>, ApiError> {
        let (status, body) = self.get("/models")?;
        if let Some(e) = error_of(status, &serde_json::from_str(&body).unwrap_or(Value::Null)) {
            return Err(e);
        }
        parse_models(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_carries_both_messages_the_cap_and_the_no_training_rule() {
        let b = chat_body("openai/gpt-4o-mini", "be careful", "fix this", 800, true);
        assert_eq!(b["model"], "openai/gpt-4o-mini");
        assert_eq!(b["messages"][0]["role"], "system");
        assert_eq!(b["messages"][0]["content"], "be careful");
        assert_eq!(b["messages"][1]["content"], "fix this");
        assert_eq!(b["max_tokens"], 800);
        assert_eq!(b["provider"]["data_collection"], "deny");
        assert!(chat_body("m", "s", "u", 1, false).get("provider").is_none());
    }

    #[test]
    fn a_good_answer_gives_its_text_and_usage() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"1|Speaker 1|Hello."}}],
                       "usage":{"prompt_tokens":120,"completion_tokens":9,"cost":0.00004}}"#;
        let r = parse_reply(200, body).unwrap();
        assert_eq!(r.text, "1|Speaker 1|Hello.");
        assert_eq!((r.prompt_tokens, r.completion_tokens), (120, 9));
        assert_eq!(r.cost, Some(0.00004));
    }

    #[test]
    fn statuses_become_errors_the_user_can_act_on() {
        let err = |status, msg: &str| {
            parse_reply(
                status,
                &format!(r#"{{"error":{{"code":{status},"message":"{msg}"}}}}"#),
            )
            .unwrap_err()
        };
        assert_eq!(err(401, "No auth credentials found"), ApiError::BadKey);
        assert_eq!(err(402, "Insufficient credits"), ApiError::NoCredit);
        assert_eq!(err(429, "Rate limit exceeded"), ApiError::RateLimited);
        assert!(matches!(
            err(404, "No endpoints found"),
            ApiError::ModelUnavailable(_)
        ));
        assert_eq!(
            err(400, "This endpoint's maximum context length is 8192"),
            ApiError::TooLong
        );
        assert!(matches!(
            err(502, "Provider returned error"),
            ApiError::Server(_)
        ));
        assert!(err(429, "x").is_temporary() && !err(401, "x").is_temporary());
    }

    #[test]
    fn an_error_inside_a_200_is_still_an_error() {
        let body = r#"{"error":{"code":502,"message":"upstream failed"}}"#;
        assert!(matches!(parse_reply(200, body), Err(ApiError::Server(_))));
    }

    #[test]
    fn an_answer_without_text_or_json_is_a_bad_reply() {
        assert!(matches!(
            parse_reply(200, "<html>"),
            Err(ApiError::BadReply(_))
        ));
        assert!(matches!(
            parse_reply(200, r#"{"choices":[]}"#),
            Err(ApiError::BadReply(_))
        ));
        assert!(matches!(
            parse_reply(503, "<html>"),
            Err(ApiError::Server(_))
        ));
    }

    #[test]
    fn the_model_list_keeps_text_models_with_their_prices() {
        let body = r#"{"data":[
            {"id":"b/text","name":"Beta","context_length":128000,
             "architecture":{"input_modalities":["text"],"output_modalities":["text"]},
             "pricing":{"prompt":"0.00000015","completion":"0.0000006"}},
            {"id":"a/free","name":"alpha","context_length":32768,"pricing":{"prompt":"0","completion":"0"}},
            {"id":"c/image","name":"Painter","context_length":0,
             "architecture":{"input_modalities":["text"],"output_modalities":["image"]},"pricing":{}}
        ]}"#;
        let m = parse_models(body).unwrap();
        assert_eq!(
            m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a/free", "b/text"]
        );
        assert_eq!(m[0].price_text(), "free");
        assert_eq!(m[1].price_text(), "$0.15 in / $0.60 out per 1M tokens");
        assert_eq!(m[1].context_length, 128000);
    }

    #[test]
    fn key_details_are_read_and_a_bad_key_says_so() {
        let ok = r#"{"data":{"label":"sk-or-v1-abc...","usage":1.25,"limit_remaining":8.75,"is_free_tier":false}}"#;
        let k = parse_key_info(200, ok).unwrap();
        assert_eq!(
            (k.usage, k.limit_remaining, k.free_tier),
            (1.25, Some(8.75), false)
        );
        assert_eq!(
            parse_key_info(401, r#"{"error":{"code":401,"message":"bad"}}"#),
            Err(ApiError::BadKey)
        );
    }

    #[test]
    fn a_masked_key_shows_only_its_ends() {
        assert_eq!(masked("sk-or-v1-0123456789abcdef"), "sk-or-v1…cdef");
        assert_eq!(masked("short"), "…");
    }
}
