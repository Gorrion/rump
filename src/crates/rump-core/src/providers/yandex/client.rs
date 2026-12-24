use std::time::Duration;

use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, AUTHORIZATION, USER_AGENT};
use reqwest::multipart::Form;
use serde_json::Value;
use tokio::sync::OnceCell;

use crate::error::{Result, RumpError};
use crate::util::encode_path_segment;

/// Public Yandex Music API endpoint used by desktop clients (same as yaamp).
pub const API_BASE: &str = "https://api.music.yandex.net:443";

pub fn build_http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("rump/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| RumpError::Http(format!("failed to build HTTP client: {e}")))
}

/// Thin authenticated client over the Yandex Music JSON API.
/// Never logs the token and only ever sends it to the API/download-info hosts.
pub struct YandexClient {
    http: reqwest::Client,
    token: String,
    base: String,
    uid: OnceCell<String>,
}

impl YandexClient {
    pub fn new(http: reqwest::Client, token: String) -> Self {
        Self {
            http,
            token,
            base: API_BASE.to_string(),
            uid: OnceCell::new(),
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    fn with_auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        request
            .header(AUTHORIZATION, format!("OAuth {}", self.token))
            .header(ACCEPT_LANGUAGE, "ru")
            .header(ACCEPT, "application/json")
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    /// GET an API method and unwrap its `result` envelope.
    pub async fn get(&self, path: &str) -> Result<Value> {
        let response = self
            .with_auth(self.http.get(self.url(path)))
            .send()
            .await
            .map_err(|e| RumpError::Http(format!("GET {path} failed: {e}")))?;
        self.parse_envelope(response, path).await
    }

    /// GET an API method with a specific User-Agent (some Yandex endpoints require a client UA).
    pub async fn get_with_user_agent(&self, path: &str, user_agent: &str) -> Result<Value> {
        let response = self
            .with_auth(self.http.get(self.url(path)).header(USER_AGENT, user_agent))
            .send()
            .await
            .map_err(|e| RumpError::Http(format!("GET {path} failed: {e}")))?;
        self.parse_envelope(response, path).await
    }

    /// Fetch a plain-text resource from an absolute URL without sending the OAuth token.
    pub async fn get_text_unauthenticated(&self, url: &str) -> Result<String> {
        let response = self
            .http
            .get(url)
            .header(ACCEPT_LANGUAGE, "ru")
            .send()
            .await
            .map_err(|e| RumpError::Http(format!("GET {url} failed: {e}")))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| RumpError::Http(format!("failed to read response for {url}: {e}")))?;
        if !status.is_success() {
            return Err(RumpError::Provider(format!(
                "request {url} failed with HTTP {status}"
            )));
        }
        Ok(text)
    }

    /// GET an absolute URL (e.g. a `downloadInfoUrl`) returning raw JSON.
    pub async fn get_raw(&self, url: &str) -> Result<Value> {
        let response = self
            .with_auth(self.http.get(url))
            .send()
            .await
            .map_err(|e| RumpError::Http(format!("download info request failed: {e}")))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| RumpError::Http(format!("failed to read download info response: {e}")))?;
        if !status.is_success() {
            return Err(RumpError::Provider(format!(
                "download info request failed with HTTP {status}"
            )));
        }
        serde_json::from_str(&text).map_err(|e| {
            RumpError::Provider(format!("invalid download info JSON (HTTP {status}): {e}"))
        })
    }

    /// POST multipart form data (repeated keys allowed) and unwrap `result`.
    pub async fn post_form(&self, path: &str, fields: &[(&str, String)]) -> Result<Value> {
        let mut form = Form::new();
        for (name, value) in fields {
            form = form.text((*name).to_string(), value.clone());
        }
        let response = self
            .with_auth(self.http.post(self.url(path)).multipart(form))
            .send()
            .await
            .map_err(|e| RumpError::Http(format!("POST {path} failed: {e}")))?;
        self.parse_envelope(response, path).await
    }

    /// POST an application/x-www-form-urlencoded body and unwrap `result`.
    pub async fn post_urlencoded(&self, path: &str, fields: &[(&str, String)]) -> Result<Value> {
        let response = self
            .with_auth(self.http.post(self.url(path)).form(fields))
            .send()
            .await
            .map_err(|e| RumpError::Http(format!("POST {path} failed: {e}")))?;
        self.parse_envelope(response, path).await
    }

    /// POST a JSON body and unwrap `result`.
    pub async fn post_json(&self, path: &str, body: &Value) -> Result<Value> {
        let response = self
            .with_auth(self.http.post(self.url(path)).json(body))
            .send()
            .await
            .map_err(|e| RumpError::Http(format!("POST {path} failed: {e}")))?;
        self.parse_envelope(response, path).await
    }

    async fn parse_envelope(&self, response: reqwest::Response, path: &str) -> Result<Value> {
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| RumpError::Http(format!("failed to read response for {path}: {e}")))?;
        let value: Value = serde_json::from_str(&text).map_err(|e| {
            RumpError::Provider(format!(
                "invalid Yandex API response for {path} (HTTP {status}): {e}"
            ))
        })?;
        if let Some(error) = value.get("error").filter(|e| !e.is_null()) {
            let name = error.get("name").and_then(Value::as_str).unwrap_or("error");
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(RumpError::Provider(format!(
                "Yandex API error {name}: {message} (HTTP {status})"
            )));
        }
        if !status.is_success() {
            return Err(RumpError::Provider(format!(
                "Yandex API request {path} failed with HTTP {status}"
            )));
        }
        Ok(unwrap_result_envelope(value))
    }

    /// Account uid, fetched lazily once per client/token.
    pub async fn uid(&self) -> Result<&str> {
        self.uid
            .get_or_try_init(|| async {
                let value = self.get("/account/status").await?;
                let uid = value
                    .pointer("/account/uid")
                    .and_then(value_to_string)
                    .ok_or_else(|| {
                        RumpError::Provider(
                            "Yandex account/status response did not include account.uid".into(),
                        )
                    })?;
                Ok::<String, RumpError>(uid)
            })
            .await
            .map(String::as_str)
    }

    /// Builds an encoded API path with `{placeholder}` segments substituted.
    pub fn path(template: &str, params: &[(&str, &str)]) -> String {
        let mut path = template.to_string();
        for (name, value) in params {
            path = path.replace(&format!("{{{name}}}"), &encode_path_segment(value));
        }
        path
    }
}

/// Yandex ids may be JSON strings or numbers.
pub fn value_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Unwrap the usual `{"result": ...}` envelope, passing through endpoints that reply directly.
fn unwrap_result_envelope(value: Value) -> Value {
    match value {
        Value::Object(mut map) => map.remove("result").unwrap_or(Value::Object(map)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_result_envelope_and_passes_through_direct_payloads() {
        let wrapped = serde_json::json!({ "result": { "items": [] } });
        assert_eq!(
            unwrap_result_envelope(wrapped),
            serde_json::json!({ "items": [] })
        );

        let direct = serde_json::json!({ "wheelId": "abc", "items": [] });
        assert_eq!(unwrap_result_envelope(direct.clone()), direct);
    }

    #[test]
    fn substitutes_and_encodes_path_parameters() {
        let path = YandexClient::path(
            "/users/{userId}/playlists/{kind}",
            &[("userId", "42"), ("kind", "1000")],
        );
        assert_eq!(path, "/users/42/playlists/1000");
        let station = YandexClient::path(
            "/rotor/station/{stationId}/tracks",
            &[("stationId", "user:onyourwave")],
        );
        assert_eq!(station, "/rotor/station/user:onyourwave/tracks");
    }
}
