//! The camoufox worker: a long-lived Python process spoken to over pipes.
//!
//! Rust has no camoufox. The browser solving that took a long time to get
//! right - the IPv4 alias for the AAAA-only challenge host, the Firefox prefs,
//! the main-world script injection - stays in Python, and this module is the
//! seam. The protocol is JSON lines in both directions:
//!
//!   Rust  -> {"id": 7, "url": "https://…"}
//!   Py    -> {"id": 7, "type": "progress", "stage": "turnstile", "detail": {}}
//!   Py    -> {"id": 7, "type": "captcha", "captcha": {...}}
//!   Rust  -> {"id": 7, "type": "answer", "body": {"answer": […]}}  (or null)
//!   Py    -> {"id": 7, "type": "result", "result": {...}}
//!
//! Jobs run one at a time on purpose, so there is exactly one outstanding id
//! and no routing to get wrong.
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;

struct Inner {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    // Never read, but it must stay here: `Child` is `kill_on_drop`, so
    // dropping it would kill the worker this struct exists to keep alive.
    #[allow(dead_code)]
    child: Child,
}

pub struct Worker {
    inner: Mutex<Option<Inner>>,
    next_id: AtomicU64,
    path: String,
    ready: Mutex<Option<Value>>,
}

impl Worker {
    pub fn new(path: String) -> Self {
        Self {
            inner: Mutex::new(None),
            next_id: AtomicU64::new(1),
            path,
            ready: Mutex::new(None),
        }
    }

    async fn spawn(&self) -> Result<()> {
        let mut child = tokio::process::Command::new("python3")
            .arg(&self.path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("spawn worker {}", self.path))?;

        let stdin = child.stdin.take().ok_or_else(|| anyhow!("worker stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("worker stdout"))?;
        let mut inner = Inner {
            stdin,
            stdout: BufReader::new(stdout),
            child,
        };

        // The first line is the ready banner with version information.
        let mut line = String::new();
        let banner = tokio::time::timeout(std::time::Duration::from_secs(180), async {
            inner.stdout.read_line(&mut line).await
        })
        .await
        .context("worker did not become ready")??;

        if banner == 0 {
            return Err(anyhow!("worker exited during startup"));
        }
        let ready: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
        *self.ready.lock().await = Some(ready);
        *self.inner.lock().await = Some(inner);
        Ok(())
    }

    pub async fn start(&self) -> Result<()> {
        if self.inner.lock().await.is_none() {
            self.spawn().await?;
        }
        Ok(())
    }

    pub async fn ready_info(&self) -> Option<Value> {
        self.ready.lock().await.clone()
    }

    async fn send(&self, value: &Value) -> Result<()> {
        if self.inner.lock().await.is_none() {
            self.spawn().await?;
        }
        let mut guard = self.inner.lock().await;
        let inner = guard.as_mut().ok_or_else(|| anyhow!("worker is down"))?;
        let mut text = serde_json::to_string(value)?;
        text.push('\n');
        inner
            .stdin
            .write_all(text.as_bytes())
            .await
            .context("write to worker")?;
        inner.stdin.flush().await.context("flush worker")?;
        Ok(())
    }

    async fn read_line(&self) -> Result<String> {
        let mut guard = self.inner.lock().await;
        let inner = guard.as_mut().ok_or_else(|| anyhow!("worker is down"))?;
        let mut line = String::new();
        let n = inner
            .stdout
            .read_line(&mut line)
            .await
            .context("read from worker")?;
        if n == 0 {
            *guard = None;
            return Err(anyhow!("worker closed its output"));
        }
        Ok(line)
    }

    pub async fn restart(&self) -> Result<()> {
        self.send(&json!({"cmd": "restart"})).await?;
        let line = self.read_line().await?;
        let value: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
        if value.get("type").and_then(Value::as_str) == Some("restarted") {
            Ok(())
        } else {
            Err(anyhow!("unexpected restart reply: {value}"))
        }
    }

    /// One bypass attempt. `on_event` is called for progress lines; a captcha
    /// line is handed back to the caller, who answers it with `answer()` and
    /// then calls `next_event()` again. Keeping the loop in the caller is what
    /// lets the answer come from a Telegram chat.
    pub async fn begin(&self, url: &str) -> Result<u64> {
        if self.inner.lock().await.is_none() {
            self.spawn().await?;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.send(&json!({"id": id, "url": url})).await?;
        Ok(id)
    }

    pub async fn next_event(&self) -> Result<Value> {
        let line = self.read_line().await?;
        let value: Value = serde_json::from_str(line.trim())
            .with_context(|| format!("bad worker line: {}", line.trim()))?;
        Ok(value)
    }

    pub async fn answer(&self, id: u64, body: Option<&Value>) -> Result<()> {
        let body = body.cloned().unwrap_or(Value::Null);
        self.send(&json!({"id": id, "type": "answer", "body": body}))
            .await
    }
}
