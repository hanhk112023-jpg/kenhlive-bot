//! The shared job inbox between the Mini App and the bot.
//!
//! The Mini App cannot call the vnbypass API itself - the server only accepts
//! requests from origin https://vnbypass.com - so the app hands the link to
//! the bot and reads the outcome back. Both sides use two files in this
//! repository, through the GitHub contents API:
//!
//!   webapp/inbox.json     app -> bot, one entry per user
//!   webapp/results.json   bot -> app, one entry per finished job
//!
//! The app reads results.json over plain public raw.githubusercontent.com, so
//! it needs no credential at all; only the bot's writes need the token. (A
//! gist was tried first: the gist API answers 403 from runner IPs, while the
//! contents API on the same token works.)
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

pub const INBOX: &str = "webapp/inbox.json";
pub const RESULTS: &str = "webapp/results.json";

pub struct Mailbox {
    client: reqwest::Client,
    repo: String,
    branch: String,
    token: String,
}

impl Mailbox {
    pub fn new(repo: String, token: String) -> Self {
        Self {
            client: reqwest::Client::new(),
            repo,
            branch: "main".to_string(),
            token: token.trim().to_string(),
        }
    }

    fn contents_url(&self, path: &str) -> String {
        format!("https://api.github.com/repos/{}/contents/{}", self.repo, path)
    }

    fn authed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.token.is_empty() {
            request
        } else {
            request.bearer_auth(&self.token)
        }
    }

    async fn get_file(&self, path: &str) -> Option<(Map<String, Value>, String)> {
        let url = format!("{}?ref={}", self.contents_url(path), self.branch);
        let resp = self
            .authed(
                self.client
                    .get(&url)
                    .header("Accept", "application/vnd.github+json"),
            )
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            eprintln!("[vnbot] read {path} HTTP {}", resp.status());
            return None;
        }
        let payload: Value = resp.json().await.ok()?;
        let sha = payload.get("sha").and_then(Value::as_str).unwrap_or("").to_string();
        let content_b64 = payload.get("content").and_then(Value::as_str).unwrap_or("");
        let bytes = STANDARD.decode(content_b64.trim()).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        let data = match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        };
        Some((data, sha))
    }

    /// Read one file as a JSON object. A missing file reads as empty.
    pub async fn read(&self, path: &str) -> Map<String, Value> {
        self.get_file(path).await.map(|(d, _)| d).unwrap_or_default()
    }

    /// Replace one file. True when the write landed. Retries on a sha race.
    pub async fn write(&self, path: &str, data: &Map<String, Value>) -> bool {
        for _ in 0..3 {
            let sha = self.get_file(path).await.map(|(_, s)| s).unwrap_or_default();
            let body = serde_json::to_string_pretty(&Value::Object(data.clone()))
                .unwrap_or_else(|_| "{}".to_string());
            let mut payload = json!({
                "message": format!("cập nhật {path}"),
                "content": STANDARD.encode(body.as_bytes()),
                "branch": self.branch,
            });
            if !sha.is_empty() {
                payload["sha"] = json!(sha);
            }
            let resp = self
                .authed(
                    self.client
                        .put(self.contents_url(path))
                        .header("Accept", "application/vnd.github+json")
                        .json(&payload),
                )
                .send()
                .await;
            match resp {
                Ok(r) if r.status().is_success() => return true,
                Ok(r) => eprintln!("[vnbot] write {path} HTTP {}", r.status()),
                Err(e) => eprintln!("[vnbot] write {path} failed: {e}"),
            }
        }
        false
    }

    pub async fn add_request(&self, user_id: &str, url: &str) -> bool {
        for _ in 0..3 {
            let mut inbox = self.read(INBOX).await;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            inbox.insert(
                user_id.to_string(),
                json!({
                    "url": url,
                    "ts": now / 1000,
                    "id": format!("{user_id}-{now}"),
                }),
            );
            if self.write(INBOX, &inbox).await {
                return true;
            }
        }
        false
    }

    pub async fn set_result(&self, user_id: &str, payload: &Value) -> bool {
        for _ in 0..3 {
            let mut results = self.read(RESULTS).await;
            let mut entry = payload.as_object().cloned().unwrap_or_default();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            entry.insert("ts".to_string(), json!(now));
            results.insert(user_id.to_string(), Value::Object(entry));
            if self.write(RESULTS, &results).await {
                return true;
            }
        }
        false
    }
}

#[allow(dead_code)]
fn _ctx(e: anyhow::Error) -> anyhow::Error {
    e.context("mailbox")
}
