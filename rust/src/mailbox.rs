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
use serde_json::{json, Map, Value};
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

pub const INBOX: &str = "webapp/inbox.json";
pub const RESULTS: &str = "webapp/results.json";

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

    fn git(&self, args: &[&str]) -> Option<String> {
        let out = Command::new("git").args(args).output().ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).to_string())
        } else {
            eprintln!(
                "[vnbot] git {} failed: {}",
                args.first().copied().unwrap_or("?"),
                String::from_utf8_lossy(&out.stderr).trim().chars().take(200).collect::<String>()
            );
            None
        }
    }

    fn remote_url(&self) -> String {
        if self.token.is_empty() {
            format!("https://github.com/{}.git", self.repo)
        } else {
            format!("https://x-access-token:{}@github.com/{}.git", self.token, self.repo)
        }
    }

    fn fetch_main(&self) {
        let url = self.remote_url();
        let _ = Command::new("git").args(["remote", "set-url", "origin", &url]).output();
        let _ = Command::new("git")
            .args(["fetch", "--quiet", "origin", "main"])
            .output();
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
        let _ = Command::new("git").args(["config", "user.name", "vnbypass-bot"]).output();
        let _ = Command::new("git")
            .args(["config", "user.email", "bot@localhost"])
            .output();
        let _ = Command::new("git").args(["add", path]).output();
        let committed = Command::new("git")
            .args(["commit", "-q", "-m", &format!("cập nhật {path}")])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !committed {
            // Nothing staged (content unchanged) counts as written.
            return true;
        }
        // The checkout is a detached HEAD in CI; push it back to main.
        for _ in 0..2 {
            let pushed = Command::new("git")
                .args(["push", "-q", "origin", "HEAD:main"])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if pushed {
                return true;
            }
            let _ = Command::new("git")
                .args(["pull", "--rebase", "origin", "main"])
                .output();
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
