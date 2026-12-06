//! The shared job inbox between the Mini App and the bot, kept in a gist.
//!
//! The Mini App cannot call the vnbypass API itself - the server only accepts
//! requests from origin https://vnbypass.com - so the app hands the link to
//! the bot and reads the outcome back. Both sides use the gist files:
//!
//!   inbox.json    app -> bot, one entry per user
//!   results.json  bot -> app, one entry per finished job
//!
//! A gist rather than a file in the repository, because every finished job
//! would otherwise add a commit to the project history. Reads need no
//! credential: the gist API returns file contents inline, so the browser can
//! poll it over plain HTTPS. Only the writer needs a token.
use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

pub const INBOX: &str = "inbox.json";
pub const RESULTS: &str = "results.json";

pub struct Mailbox {
    client: reqwest::Client,
    gist: String,
    token: String,
}

impl Mailbox {
    pub fn new(gist: String, token: String) -> Self {
        Self {
            client: reqwest::Client::new(),
            gist,
            token: token.trim().to_string(),
        }
    }

    fn api_url(&self) -> String {
        format!("https://api.github.com/gists/{}", self.gist)
    }

    async fn patch(&self, files: Value) -> Result<()> {
        let mut request = self
            .client
            .patch(self.api_url())
            .header("Accept", "application/vnd.github+json")
            .json(&json!({"files": files}));
        if !self.token.is_empty() {
            request = request.bearer_auth(&self.token);
        }
        request.send().await.context("gist write failed")?;
        Ok(())
    }

    async fn fetch(&self) -> Option<Map<String, Value>> {
        let mut request = self
            .client
            .get(self.api_url())
            .header("Accept", "application/vnd.github+json");
        if !self.token.is_empty() {
            request = request.bearer_auth(&self.token);
        }
        let resp = match request.send().await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[vnbot] gist read request failed: {e}");
                return None;
            }
        };
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            eprintln!("[vnbot] gist read HTTP {status}: {}", body.chars().take(300).collect::<String>());
            return None;
        }
        let payload: Value = match resp.json().await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[vnbot] gist read bad json: {e}");
                return None;
            }
        };
        let files = payload.get("files")?.as_object().cloned();
        eprintln!("[vnbot] gist files: {:?}", files.as_ref().map(|f| f.keys().collect::<Vec<_>>()));
        files
    }

    fn parse(content: Option<&str>) -> Map<String, Value> {
        let Some(content) = content else { return Map::new() };
        match serde_json::from_str::<Value>(content) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }

    /// Read one file as a JSON object. A missing file reads as empty.
    pub async fn read(&self, name: &str) -> Map<String, Value> {
        let Some(files) = self.fetch().await else {
            return Map::new();
        };
        let content = files
            .get(name)
            .and_then(|f| f.get("content"))
            .and_then(Value::as_str);
        Self::parse(content)
    }

    /// Replace one file. True when the write landed.
    pub async fn write(&self, name: &str, data: &Map<String, Value>) -> bool {
        let body = serde_json::to_string_pretty(&Value::Object(data.clone()))
            .unwrap_or_else(|_| "{}".to_string());
        self.patch(json!({name: {"content": body}})).await.is_ok()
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
