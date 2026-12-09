//! OpenRouter client (gametl/provider.py): JSON requests with the key, errors in the same words as Python's
//! ProviderError. GAMETL_OPENROUTER_BASE replaces the address (tests run a fake OpenRouter).
use crate::secrets::redact;
use serde_json::Value;
use std::time::Duration;

pub const BASE_URL: &str = "https://openrouter.ai/api/v1";

pub fn base_url() -> String {
    std::env::var("GAMETL_OPENROUTER_BASE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| BASE_URL.into())
}

#[derive(Debug, Clone)]
pub struct ProviderError {
    pub message: String,
    pub status: Option<u16>,
    /// worth trying again: a timeout, a network error, HTTP 408/409/425/429/5xx, an answer that isn't JSON
    pub retryable: bool,
    /// the request certainly did not create anything remotely (refused with 4xx, or never connected)
    pub definitive: bool,
}

impl ProviderError {
    /// The account can't make requests at all (key refused, no credit, budget used up): every retry fails too.
    /// A plain 403 can also be one request's text flagged by moderation, so 403 counts only with such wording.
    pub fn account_blocked(&self) -> bool {
        if matches!(self.status, Some(401 | 402)) {
            return true;
        }
        let t = self.message.to_lowercase();
        self.status == Some(403) && ["budget", "credit", "limit exceeded", "api key"].iter().any(|w| t.contains(w))
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn error(message: String, status: Option<u16>) -> ProviderError {
    let retryable = match status {
        None => true,
        Some(s) => matches!(s, 408 | 409 | 425 | 429) || s >= 500,
    };
    let definitive = status.is_some_and(|s| (400..500).contains(&s) && !matches!(s, 408 | 409 | 425 | 429));
    ProviderError { message: redact(&message), status, retryable, definitive }
}

fn agent(timeout: f64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs_f64(timeout)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// One answer: (status, body text), or the network/timeout error in Python's words. `a` keeps its connections open
/// for the next request, like Python's httpx client.
fn send(
    a: &ureq::Agent,
    method: &str,
    url: &str,
    path: &str,
    key: Option<&str>,
    payload: Option<&Value>,
    timeout: f64,
) -> Result<(u16, String), ProviderError> {
    let _ = timeout;
    let auth = key.map(|k| format!("Bearer {k}"));
    let result = match payload {
        Some(body) => {
            let mut r = a.post(url).header("Content-Type", "application/json").header("X-Title", "GameTL Studio");
            if let Some(h) = &auth {
                r = r.header("Authorization", h);
            }
            r.send(serde_json::to_vec(body).unwrap_or_default())
        }
        None => {
            let mut r = if method == "DELETE" { a.delete(url) } else { a.get(url) };
            r = r.header("Content-Type", "application/json").header("X-Title", "GameTL Studio");
            if let Some(h) = &auth {
                r = r.header("Authorization", h);
            }
            r.call()
        }
    };
    match result {
        Ok(mut resp) => {
            let status = resp.status().as_u16();
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            Ok((status, text))
        }
        Err(ureq::Error::Timeout(t)) => Err(error(format!("{method} {path}: timeout ({t})"), None)),
        Err(e) => {
            // httpx.ConnectError: the request never reached OpenRouter
            let connect = matches!(e, ureq::Error::ConnectionFailed | ureq::Error::HostNotFound);
            Err(ProviderError { definitive: connect, ..error(format!("{method} {path}: network error ({e})"), None) })
        }
    }
}

#[derive(Clone)]
pub struct Client {
    key: String,
    base: String,
    timeout: f64,
    /// shared by the clones (the request threads of one translation)
    agent: ureq::Agent,
}

impl Client {
    pub fn new(key: Option<String>, timeout: f64) -> Result<Client, ProviderError> {
        match key.filter(|k| !k.is_empty()) {
            Some(key) => Ok(Client { key, base: base_url(), timeout, agent: agent(timeout) }),
            None => Err(ProviderError {
                retryable: false,
                definitive: true,
                ..error(
                    "OpenRouter API key is not configured (set OPENROUTER_API_KEY or save it in Settings)".into(),
                    None,
                )
            }),
        }
    }

    /// OpenRouterClient.request: the JSON answer; an HTTP error, an error body or a non-JSON answer is an error.
    pub fn request(&self, method: &str, path: &str, payload: Option<&Value>) -> Result<Value, ProviderError> {
        let url = format!("{}{path}", self.base.trim_end_matches('/'));
        let path = path.split('?').next().unwrap_or(path); // messages name the path without its query, like httpx's
        let (status, text) = send(&self.agent, method, &url, path, Some(&self.key), payload, self.timeout)?;
        let body: Option<Value> = serde_json::from_str(&text).ok();
        let error_body = body.as_ref().and_then(Value::as_object).is_some_and(|b| {
            b.get("error").is_some_and(crate::library::truthy) && !b.contains_key("choices") && !b.contains_key("id")
        });
        if status >= 400 || error_body {
            let msg = match body.as_ref().and_then(Value::as_object) {
                Some(b) => match b.get("error") {
                    Some(Value::Object(e)) => match e.get("message").filter(|m| crate::library::truthy(m)) {
                        Some(Value::String(m)) => m.clone(),
                        Some(m) => crate::pyjson::dumps(m, true),
                        None => crate::pyjson::dumps(&Value::Object(e.clone()), true).chars().take(300).collect(),
                    },
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Null) | None => "None".into(),
                    Some(other) => crate::pyjson::dumps(other, true),
                },
                None => text.chars().take(300).collect(),
            };
            let msg: String = msg.chars().take(300).collect();
            return Err(error(format!("{method} {path}: HTTP {status}: {msg}"), Some(status)));
        }
        body.ok_or_else(|| ProviderError {
            retryable: true,
            ..error(format!("{method} {path}: non-JSON response HTTP {status}"), Some(status))
        })
    }

    pub fn chat(&self, body: &Value) -> Result<Value, ProviderError> {
        self.request("POST", "/chat/completions", Some(body))
    }

    pub fn models(&self) -> Result<Vec<Value>, ProviderError> {
        Ok(self.request("GET", "/models", None)?.get("data").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    pub fn create_batch(
        &self,
        model: &str,
        requests: &[Value],
        metadata: Option<Value>,
    ) -> Result<Value, ProviderError> {
        let mut payload = serde_json::json!({"endpoint": "/v1/chat/completions", "model": model, "requests": requests});
        if let Some(m) = metadata.filter(crate::library::truthy) {
            payload["metadata"] = m;
        }
        self.request("POST", "/batches", Some(&payload))
    }

    pub fn get_batch(&self, id: &str) -> Result<Value, ProviderError> {
        self.request("GET", &format!("/batches/{id}"), None)
    }

    pub fn list_batches(&self, limit: u32) -> Result<Vec<Value>, ProviderError> {
        let body = self.request("GET", &format!("/batches?limit={limit}"), None)?;
        let list = body.get("data").or_else(|| body.get("batches"));
        Ok(list.and_then(Value::as_array).cloned().unwrap_or_default())
    }

    /// GET /key: what OpenRouter says about the key (401 when it doesn't accept it).
    pub fn key_info(&self) -> Result<Value, ProviderError> {
        let d = self.request("GET", "/key", None)?;
        Ok(d.get("data").filter(|v| crate::library::truthy(v)).cloned().unwrap_or(Value::Object(Default::default())))
    }
}

/// {model id: pricing} for every OpenRouter model. The model list is public: no key needed (sent when given).
pub fn catalog_prices(key: Option<&str>) -> Result<serde_json::Map<String, Value>, ProviderError> {
    let base = base_url();
    let url = format!("{}/models", base.trim_end_matches('/'));
    let (status, text) = send(&agent(20.0), "GET", &url, "/models", key, None, 20.0)?;
    if status >= 400 {
        return Err(error(format!("GET /models: HTTP {status}"), Some(status)));
    }
    let body: Value = serde_json::from_str(&text).map_err(|e| error(format!("GET /models: {e}"), Some(status)))?;
    let mut out = serde_json::Map::new();
    for m in body.get("data").and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = m.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.insert(id.to_string(), m.get("pricing").cloned().unwrap_or(Value::Null));
        }
    }
    Ok(out)
}
