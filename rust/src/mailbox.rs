//! The shared job inbox between the Mini App and the bot.
//!
//! The Mini App cannot call the vnbypass API itself - the server only accepts
//! requests from origin https://vnbypass.com - so the app hands the link to
//! the bot and reads the outcome back. Both sides use two files in this
//! repository:
//!
//!   webapp/inbox.json     app -> bot, one entry per user
//!   webapp/results.json   bot -> app, one entry per finished job
//!
//! Access goes through `git`, not the GitHub REST API: from a runner IP the
//! API answered every reqwest request with an empty 403, while git itself
//! (the checkout step) works fine. The app still only reads, over plain
//! public raw.githubusercontent.com, so it holds no credential at all.
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

pub const INBOX: &str = "webapp/inbox.json";
pub const RESULTS: &str = "webapp/results.json";

/// Entries older than this are dropped on the next write, so the public files
/// do not become an ever-growing log of users' links.
const INBOX_TTL_SECS: u64 = 3600;
const RESULTS_TTL_SECS: u64 = 6 * 3600;

pub struct Mailbox {
    repo: String,
    token: String,
    lock: Mutex<()>,
}

impl Mailbox {
    pub fn new(repo: String, token: String) -> Self {
        Self {
            repo,
            token: token.trim().to_string(),
            lock: Mutex::new(()),
        }
    }

    /// Run git with the credential supplied through the environment, not the
    /// remote URL. Embedding the token in `.git/config` (the old way) leaked it
    /// into git error messages and persisted it in the checkout.
    fn git_command(&self) -> Command {
        let mut cmd = Command::new("git");
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        if !self.token.is_empty() {
            let basic = base64::engine::general_purpose::STANDARD
                .encode(format!("x-access-token:{}", self.token));
            // GIT_CONFIG_* is git's documented way to inject config without
            // putting it on the command line (where `ps` would show it).
            cmd.env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "http.https://github.com/.extraheader")
                .env(
                    "GIT_CONFIG_VALUE_0",
                    format!("AUTHORIZATION: basic {basic}"),
                );
        }
        cmd
    }

    fn git(&self, args: &[&str]) -> Option<String> {
        let out = self.git_command().args(args).output().ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).to_string())
        } else {
            eprintln!(
                "[vnbot] git {} failed: {}",
                args.first().copied().unwrap_or("?"),
                String::from_utf8_lossy(&out.stderr)
                    .trim()
                    .chars()
                    .take(200)
                    .collect::<String>()
            );
            None
        }
    }

    fn remote_url(&self) -> String {
        format!("https://github.com/{}.git", self.repo)
    }

    fn fetch_main(&self) {
        let url = self.remote_url();
        let _ = self.git(&["remote", "set-url", "origin", &url]);
        if !self.token.is_empty() {
            // actions/checkout persists its own token as a local extraheader.
            // Sending ours on top of it makes GitHub answer
            // 400 "Duplicate header: Authorization", so remove the old one.
            let key = "http.https://github.com/.extraheader";
            if self.git(&["config", "--local", "--get-all", key]).is_some() {
                let _ = self.git(&["config", "--local", "--unset-all", key]);
            }
        }
        let _ = self.git(&["fetch", "--quiet", "origin", "main"]);
    }

    fn read_sync(&self, path: &str) -> Map<String, Value> {
        self.fetch_main();
        match self.git(&["show", &format!("origin/main:{path}")]) {
            Some(text) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(map)) => map,
                _ => Map::new(),
            },
            None => Map::new(),
        }
    }

    fn write_sync(&self, path: &str, data: &Map<String, Value>) -> bool {
        self.fetch_main();
        let full = Path::new(path);
        if let Some(parent) = full.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = serde_json::to_string_pretty(&Value::Object(data.clone()))
            .unwrap_or_else(|_| "{}".to_string());
        if std::fs::write(full, format!("{body}\n")).is_err() {
            return false;
        }
        let _ = self.git(&["config", "user.name", "vnbypass-bot"]);
        let _ = self.git(&["config", "user.email", "bot@localhost"]);
        let _ = self.git(&["add", path]);
        // `diff --cached --quiet` exits 1 when something is staged, which
        // self.git reports as None. Without this check a failed commit would
        // be mistaken for "nothing changed".
        let staged = self.git(&["diff", "--cached", "--quiet"]).is_none();
        if !staged {
            // Content unchanged counts as written.
            return true;
        }
        if self
            .git(&["commit", "-q", "-m", &format!("cập nhật {path}")])
            .is_none()
        {
            return false;
        }
        // The checkout is a detached HEAD in CI; push it back to main.
        for _ in 0..2 {
            if self.git(&["push", "-q", "origin", "HEAD:main"]).is_some() {
                return true;
            }
            let _ = self.git(&["pull", "--rebase", "origin", "main"]);
        }
        false
    }

    /// Read one file as a JSON object. A missing file reads as empty.
    pub async fn read(&self, path: &str) -> Map<String, Value> {
        let _guard = self.lock.lock().await;
        tokio::task::spawn_blocking({
            let path = path.to_string();
            let repo = self.repo.clone();
            let token = self.token.clone();
            move || {
                let m = Mailbox {
                    repo,
                    token,
                    lock: Mutex::new(()),
                };
                m.read_sync(&path)
            }
        })
        .await
        .unwrap_or_default()
    }

    /// Replace one file. True when the write landed.
    pub async fn write(&self, path: &str, data: &Map<String, Value>) -> bool {
        let _guard = self.lock.lock().await;
        let path = path.to_string();
        let data = data.clone();
        let repo = self.repo.clone();
        let token = self.token.clone();
        tokio::task::spawn_blocking(move || {
            let m = Mailbox {
                repo,
                token,
                lock: Mutex::new(()),
            };
            m.write_sync(&path, &data)
        })
        .await
        .unwrap_or(false)
    }

    pub async fn add_request(&self, user_id: &str, url: &str) -> bool {
        for _ in 0..3 {
            let mut inbox = self.read(INBOX).await;
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let now = now_ms / 1000;
            let cutoff = now.saturating_sub(INBOX_TTL_SECS);
            inbox.retain(|_, v| v.get("ts").and_then(Value::as_u64).unwrap_or(0) >= cutoff);
            inbox.insert(
                user_id.to_string(),
                json!({
                    "url": url,
                    "ts": now,
                    "id": format!("{user_id}-{now_ms}"),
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
            entry
                .entry("id".to_string())
                .or_insert_with(|| json!(format!("{user_id}-{}", now * 1000)));
            let cutoff = now.saturating_sub(RESULTS_TTL_SECS);
            results.retain(|_, v| v.get("ts").and_then(Value::as_u64).unwrap_or(0) >= cutoff);
            results.insert(user_id.to_string(), Value::Object(entry));
            if self.write(RESULTS, &results).await {
                return true;
            }
        }
        false
    }
}
