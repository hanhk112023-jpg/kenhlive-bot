//! Telegram front end for the vnbypass API.
//!
//! One browser worker, one job at a time. The update loop only enqueues and
//! resolves captcha futures, so a long bypass never blocks incoming messages.
//! Browser solving itself stays in the Python camoufox worker (see worker.rs);
//! everything the user touches - commands, progress messages, the Mini App
//! mailbox - is here.
mod mailbox;
mod support;
mod tg;
mod worker;

use anyhow::Result;
use mailbox::{Mailbox, INBOX};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::Support;
use tg::Telegram;
use tokio::sync::{mpsc, oneshot, Mutex};
use worker::Worker;

const SUPPORTED_URL: &str = "https://vnbypass.com/supported";
const UNRENDERABLE: &[&str] = &[
    "countshapes",
    "pointclick",
    "recaptcha",
    "recaptcha_iframe",
    "audio",
];
const GRID_TYPES: &[&str] = &["grid3x3", "relational", "oddoneout", "iconrush", "spatial"];
const RETRYABLE: &[&str] = &[
    "Browser verification failed",
    "turnstile",
    "Invalid or expired request session",
    "quá thời gian",
    "Timeout",
    "timeout",
];
const MAX_HOP_ATTEMPTS: usize = 3;

const COMMANDS: &[(&str, &str)] = &[
    ("start", "Bắt đầu"),
    ("app", "Mở Mini App"),
    ("help", "Hướng dẫn sử dụng"),
    ("support", "Xem danh sách link được hỗ trợ"),
    ("check", "Kiểm tra một link có được hỗ trợ không"),
    ("ping", "Thời gian hoạt động và cấu hình máy"),
    ("status", "Trạng thái bot và hàng đợi"),
    ("id", "Lấy id Telegram của bạn"),
];
const SHORT_DESCRIPTION: &str = "Bypass link rút gọn: link4m, linkvertise, lootlabs, rekonise…";
const DESCRIPTION: &str = "Gửi một link bị khoá, bot trả về link đích. Bot kiểm tra host có nằm trong danh sách hỗ trợ trước khi chạy, và tự chạy tiếp nếu kết quả vẫn là một link rút gọn đã biết.";

// ---------------------------------------------------------------------------
// config

#[derive(Debug, Clone)]
struct Config {
    token: String,
    allowed: HashSet<i64>,
    queue_size: usize,
    max_hops: usize,
    max_runtime: Duration,
    min_interval: Duration,
    user_cooldown: Duration,
    mailbox_repo: String,
    mailbox_token: String,
    webapp_url: String,
}

fn env(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

impl Config {
    fn from_env() -> Self {
        let allowed: HashSet<i64> = env("ALLOWED_USERS", "")
            .split(',')
            .filter_map(|s| s.trim().parse::<i64>().ok())
            .collect();
        Self {
            token: env("TELEGRAM_BOT_TOKEN", ""),
            allowed,
            queue_size: env("QUEUE_SIZE", "8").parse().unwrap_or(8),
            max_hops: env("MAX_CHAIN_HOPS", "3")
                .parse::<usize>()
                .unwrap_or(3)
                .max(1),
            max_runtime: Duration::from_secs(
                env("MAX_RUNTIME_MINUTES", "340")
                    .parse::<u64>()
                    .unwrap_or(340)
                    * 60,
            ),
            min_interval: Duration::from_secs_f64(
                env("MIN_SUBMIT_INTERVAL", "6").parse().unwrap_or(6.0),
            ),
            user_cooldown: Duration::from_secs_f64(
                env("USER_COOLDOWN", "20").parse().unwrap_or(20.0),
            ),
            mailbox_repo: env("MAILBOX_REPO", ""),
            mailbox_token: env("MAILBOX_TOKEN", ""),
            webapp_url: webapp_url(),
        }
    }
}

fn webapp_url() -> String {
    if let Ok(v) = std::env::var("WEBAPP_URL") {
        let v = v.trim();
        if !v.is_empty() {
            return v.to_string();
        }
    }
    std::fs::read_to_string("webapp/URL")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// stages + formatting helpers

fn stage_label(stage: &str) -> (&'static str, &'static str) {
    match stage {
        "start" => ("◌", "Chuẩn bị"),
        "load" => ("◍", "Nạp trang"),
        "v3" => ("◇", "reCAPTCHA v3"),
        "turnstile" => ("◈", "Cloudflare Turnstile"),
        "submit" => ("↗", "Gửi yêu cầu"),
        "queued" => ("↘", "Server nhận job"),
        "poll" => ("◐", "Server đang xử lý"),
        "captcha" => ("✦", "Cần captcha"),
        "answered" => ("↩", "Đã nộp đáp án"),
        "retry" => ("⟳", "Thử lại"),
        _ => ("·", "Đang xử lý"),
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn pace(elapsed: u64) -> &'static str {
    ["·", "∙", "•", "●"][(elapsed % 4) as usize]
}

fn stage_bar(hop: usize, maximum: usize) -> String {
    let width = 10usize;
    let maximum = maximum.max(1);
    let done = (((hop as f64) / (maximum as f64)) * (width as f64)).round() as usize;
    let done = done.clamp(1, width);
    "█".repeat(done) + &"░".repeat(width - done)
}

fn flush_chunk(chunks: &mut Vec<String>, current: &mut String, length: &mut usize) {
    if !current.trim().is_empty() {
        chunks.push(current.trim_end().to_string());
    }
    current.clear();
    *length = 0;
}

fn chunk(text: &str, size: usize) -> Vec<String> {
    let size = size.max(1);
    if text.chars().count() <= size {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut length = 0usize;
    for line in text.lines() {
        let mut rest = line;
        // A single line longer than the limit must be hard-split: Telegram
        // rejects the whole message at 4096 chars, not just the line.
        while rest.chars().count() + 1 > size {
            flush_chunk(&mut chunks, &mut current, &mut length);
            let cut: String = rest.chars().take(size).collect();
            rest = &rest[cut.len()..];
            chunks.push(cut);
        }
        let n = rest.chars().count() + 1;
        if length + n > size && !current.is_empty() {
            flush_chunk(&mut chunks, &mut current, &mut length);
        }
        current.push_str(rest);
        current.push('\n');
        length += n;
    }
    flush_chunk(&mut chunks, &mut current, &mut length);
    chunks
}

fn webapp_buttons(url: &str) -> Value {
    json!({"inline_keyboard": [[{"text": "⚡ Mở Mini App", "web_app": {"url": url}}]]})
}

fn support_buttons(url: &str) -> Value {
    let url = if url.is_empty() { SUPPORTED_URL } else { url };
    json!({"inline_keyboard": [[{"text": "📖 Danh sách hỗ trợ", "url": url}]]})
}

fn help_text(support: &Support) -> String {
    format!(
        "<b>Vnbypass bot</b> · gửi link, nhận link đích\n\n\
<b>Lệnh</b>\n\
├ <code>/app</code> — mở Mini App\n\
├ <code>/support</code> [từ khoá] — danh sách link hỗ trợ\n\
├ <code>/check</code> &lt;url&gt; — kiểm tra không chạy bypass\n\
├ <code>/ping</code> — uptime và cấu hình máy\n\
├ <code>/status</code> — hàng đợi và job hiện tại\n\
└ <code>/id</code> — id Telegram\n\n\
<b>Hỗ trợ</b> {} nền tảng · {} domain. Mọi link đều được thử. Nếu kết quả vẫn là link rút gọn đã biết, bot tự chạy tiếp tối đa 3 lượt.",
        support.platform_count(),
        support.domain_count()
    )
}

// ---------------------------------------------------------------------------
// result type shared with the worker

#[derive(Debug, Clone, Default)]
struct Res {
    status: String,
    result: String,
    message: String,
    elapsed: String,
    supported_url: String,
    engine: String,
    is_url: bool,
    captcha_rounds: u64,
}

impl Res {
    fn from_json(v: &Value) -> Self {
        let get = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        Self {
            status: get("status"),
            result: get("result"),
            message: get("message"),
            elapsed: {
                let e = get("elapsed");
                if e.is_empty() {
                    "0.00".to_string()
                } else {
                    e
                }
            },
            supported_url: get("supportedUrl"),
            engine: get("engine"),
            is_url: v.get("isUrl").and_then(Value::as_bool).unwrap_or(true),
            captcha_rounds: v.get("captchaRounds").and_then(Value::as_u64).unwrap_or(0),
        }
    }
    fn is_success(&self) -> bool {
        self.status == "success" && !self.result.is_empty()
    }
    fn to_payload(&self, url: &str) -> Value {
        if self.is_success() {
            json!({
                "status": "success", "url": url, "result": self.result,
                "elapsed": self.elapsed, "engine": self.engine,
                "isUrl": self.is_url, "captchaRounds": self.captcha_rounds,
            })
        } else {
            json!({
                "status": "error", "url": url,
                "message": if self.message.is_empty() { "không bypass được".to_string() } else { self.message.clone() },
                "supportedUrl": self.supported_url,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// progress message

struct Progress {
    tg: Arc<Telegram>,
    chat_id: i64,
    max_hops: usize,
    message_id: Mutex<Option<i64>>,
    hop: Mutex<usize>,
    chain: Mutex<Vec<String>>,
    stage: Mutex<String>,
    detail: Mutex<Map<String, Value>>,
    note: Mutex<String>,
    last_render: Mutex<Instant>,
    last_text: Mutex<String>,
    started: Instant,
}

impl Progress {
    fn new(tg: Arc<Telegram>, chat_id: i64, max_hops: usize) -> Self {
        Self {
            tg,
            chat_id,
            max_hops,
            message_id: Mutex::new(None),
            hop: Mutex::new(1),
            chain: Mutex::new(Vec::new()),
            stage: Mutex::new("start".to_string()),
            detail: Mutex::new(Map::new()),
            note: Mutex::new(String::new()),
            last_render: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_text: Mutex::new(String::new()),
            started: Instant::now(),
        }
    }

    async fn start(&self, url: &str, note: &str) {
        {
            let mut chain = self.chain.lock().await;
            *chain = vec![support::short_host(url)];
        }
        *self.note.lock().await = note.to_string();
        let text = self.compose().await;
        if let Ok(mid) = self.tg.send_message(self.chat_id, &text, None).await {
            *self.message_id.lock().await = mid;
        }
        *self.last_render.lock().await = Instant::now();
        *self.last_text.lock().await = text;
    }

    async fn set_hop(&self, hop: usize, url: &str) {
        *self.hop.lock().await = hop;
        let host = support::short_host(url);
        if !host.is_empty() {
            let mut chain = self.chain.lock().await;
            if chain.last().map(|h| h.as_str()) != Some(host.as_str()) {
                chain.push(host);
            }
        }
        self.render(true).await;
    }

    async fn update(&self, stage: &str, detail: Map<String, Value>) {
        *self.stage.lock().await = stage.to_string();
        *self.detail.lock().await = detail;
        *self.note.lock().await = String::new();
        self.render(false).await;
    }

    async fn finish(&self, text: &str, markup: Option<&Value>) {
        self.edit(text, markup).await;
    }

    async fn compose(&self) -> String {
        let (icon, label) = stage_label(&self.stage.lock().await.clone());
        let detail_map = self.detail.lock().await.clone();
        let stage_name = self.stage.lock().await.clone();
        let mut detail = String::new();
        if stage_name == "turnstile" {
            if let Some(w) = detail_map.get("waited") {
                detail = format!(" ({w}s)");
            }
        } else if stage_name == "poll" {
            if let Some(e) = detail_map.get("elapsed") {
                detail = format!(" ({e}s)");
            }
        } else if stage_name == "captcha" {
            let kind = detail_map
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("?");
            detail = format!(" ({kind})");
        }
        let elapsed = self.started.elapsed().as_secs();
        let hop = *self.hop.lock().await;
        let percent = ((hop as f64 / self.max_hops.max(1) as f64) * 100.0).round() as usize;
        let chain = self.chain.lock().await.clone();
        let site = chain.first().cloned().unwrap_or_else(|| "—".to_string());
        let mut lines = vec![
            format!("⚡ <b>BYPASS</b> {} {elapsed}s", pace(elapsed)),
            format!("├ Site: <code>{}</code>", esc(&site)),
            format!(
                "├ Tiến trình: <code>{}</code> {percent}% · {hop}/{}",
                stage_bar(hop, self.max_hops),
                self.max_hops
            ),
            format!("└ Trạng thái: {icon} {}{detail}", esc(label)),
        ];
        if chain.len() > 1 {
            lines.push(String::new());
            lines.push(format!(
                "<code>{}</code>",
                chain.iter().map(|h| esc(h)).collect::<Vec<_>>().join(" → ")
            ));
        }
        let note = self.note.lock().await.clone();
        if !note.is_empty() {
            lines.push(format!("<i>{}</i>", esc(&note)));
        }
        lines.join("\n")
    }

    async fn render(&self, force: bool) {
        if !force && self.last_render.lock().await.elapsed() < Duration::from_millis(2500) {
            return;
        }
        let text = self.compose().await;
        if text == *self.last_text.lock().await {
            return;
        }
        *self.last_render.lock().await = Instant::now();
        *self.last_text.lock().await = text.clone();
        self.edit(&text, None).await;
    }

    async fn edit(&self, text: &str, markup: Option<&Value>) {
        let Some(mid) = *self.message_id.lock().await else {
            return;
        };
        if let Err(e) = self.tg.edit_message(self.chat_id, mid, text, markup).await {
            eprintln!("[vnbot] status edit failed: {e}");
        }
    }
}

// ---------------------------------------------------------------------------
// jobs

#[derive(Clone)]
enum Source {
    Chat { chat_id: i64, user_id: i64 },
    App { key: String },
}

#[derive(Clone)]
struct Job {
    source: Source,
    url: String,
    note: String,
}

struct App {
    cfg: Config,
    tg: Arc<Telegram>,
    support: Arc<Support>,
    worker: Arc<Worker>,
    mailbox: Option<Arc<Mailbox>>,
    /// Held for the whole duration of a job by both the chat and the mailbox
    /// loop. `busy` alone was check-then-set, so the two loops could race and
    /// talk to the single browser worker at the same time.
    job_lock: Arc<Mutex<()>>,
    pending_captcha: Arc<Mutex<HashMap<i64, oneshot::Sender<String>>>>,
    active: Arc<Mutex<HashSet<i64>>>,
    last_user: Arc<Mutex<HashMap<i64, Instant>>>,
    last_submit: Arc<Mutex<Option<Instant>>>,
    greeted: Arc<Mutex<HashSet<i64>>>,
    busy: Arc<AtomicBool>,
    jobs_done: Arc<AtomicU64>,
    started: Instant,
    queue_tx: mpsc::Sender<Job>,
    queue_len: Arc<AtomicUsize>,
    current: Arc<Mutex<Option<String>>>,
}

impl App {
    fn new(cfg: Config, support: Arc<Support>) -> (Arc<App>, mpsc::Receiver<Job>) {
        let (tx, rx) = mpsc::channel(cfg.queue_size.max(1));
        let tg = Arc::new(Telegram::new(&cfg.token));
        let worker = Arc::new(Worker::new(
            std::env::var("WORKER_PATH").unwrap_or_else(|_| "tools/camoufox_worker.py".to_string()),
        ));
        let mailbox = if !cfg.mailbox_repo.is_empty() && !cfg.mailbox_token.is_empty() {
            Some(Arc::new(Mailbox::new(
                cfg.mailbox_repo.clone(),
                cfg.mailbox_token.clone(),
            )))
        } else {
            None
        };
        let app = Arc::new(App {
            cfg,
            tg,
            support,
            worker,
            mailbox,
            job_lock: Arc::new(Mutex::new(())),
            pending_captcha: Arc::new(Mutex::new(HashMap::new())),
            active: Arc::new(Mutex::new(HashSet::new())),
            last_user: Arc::new(Mutex::new(HashMap::new())),
            last_submit: Arc::new(Mutex::new(None)),
            greeted: Arc::new(Mutex::new(HashSet::new())),
            busy: Arc::new(AtomicBool::new(false)),
            jobs_done: Arc::new(AtomicU64::new(0)),
            started: Instant::now(),
            queue_tx: tx,
            queue_len: Arc::new(AtomicUsize::new(0)),
            current: Arc::new(Mutex::new(None)),
        });
        (app, rx)
    }

    fn allowed(&self, user_id: i64) -> bool {
        self.cfg.allowed.is_empty() || self.cfg.allowed.contains(&user_id)
    }

    async fn throttle(&self) {
        let wait = {
            let mut last = self.last_submit.lock().await;
            let now = Instant::now();
            let wait = match *last {
                Some(t) => {
                    let elapsed = now.duration_since(t);
                    if elapsed < self.cfg.min_interval {
                        self.cfg.min_interval - elapsed
                    } else {
                        Duration::ZERO
                    }
                }
                None => Duration::ZERO,
            };
            *last = Some(now + wait);
            wait
        };
        if wait > Duration::ZERO {
            tokio::time::sleep(wait).await;
        }
    }

    // ------------------------------------------------------------- processing
    async fn process_job(self: &Arc<Self>, job: Job) {
        let is_chat = matches!(job.source, Source::Chat { .. });
        let progress: Option<Arc<Progress>> = if let Source::Chat { chat_id, .. } = job.source {
            let p = Arc::new(Progress::new(self.tg.clone(), chat_id, self.cfg.max_hops));
            p.start(&job.url, &job.note).await;
            Some(p)
        } else {
            None
        };

        let mut chain: Vec<(String, Res)> = Vec::new();
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(job.url.clone());
        let mut url = job.url.clone();
        let mut error = String::new();

        for hop in 1..=self.cfg.max_hops {
            if let Some(p) = &progress {
                p.set_hop(hop, &url).await;
            }
            let result = self.run_hop(&job, &url, progress.as_deref()).await;
            let result = match result {
                Some(r) => r,
                None => {
                    error = "không có phản hồi từ server".to_string();
                    break;
                }
            };
            chain.push((url.clone(), result.clone()));
            match self.next_hop(&result, &visited) {
                Some(nxt) => {
                    visited.insert(nxt.clone());
                    url = nxt;
                }
                None => break,
            }
        }

        match &job.source {
            Source::Chat { .. } => {
                let (text, markup) = self.format_chain(&chain, &error);
                if let Some(p) = &progress {
                    p.finish(&text, markup.as_ref()).await;
                }
            }
            Source::App { key } => {
                let payload = match chain.last() {
                    Some((_, last)) => last.to_payload(&job.url),
                    None => json!({"status": "error", "url": job.url, "message": error}),
                };
                if let Some(mb) = &self.mailbox {
                    mb.set_result(key, &payload).await;
                }
            }
        }
        let _ = is_chat;
    }

    fn next_hop(&self, result: &Res, visited: &HashSet<String>) -> Option<String> {
        if !result.is_success() || !result.is_url {
            return None;
        }
        let nxt = support::normalize(&result.result);
        if !support::valid_url(&nxt) || visited.contains(&nxt) {
            return None;
        }
        if !self.support.lookup(&nxt).known {
            return None;
        }
        Some(nxt)
    }

    async fn run_hop(&self, job: &Job, url: &str, progress: Option<&Progress>) -> Option<Res> {
        let mut last: Option<Res> = None;
        for attempt in 0..MAX_HOP_ATTEMPTS {
            self.throttle().await;
            let outcome = self.run_attempt(job, url, progress).await;
            let result = match outcome {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("[vnbot] attempt {} failed: {e}", attempt + 1);
                    Res {
                        status: "error".to_string(),
                        message: e.to_string(),
                        ..Default::default()
                    }
                }
            };
            if result.is_success() {
                return Some(result);
            }
            let retryable = RETRYABLE.iter().any(|m| result.message.contains(m));
            last = Some(result);
            if !retryable || attempt + 1 >= MAX_HOP_ATTEMPTS {
                break;
            }
            eprintln!("[vnbot] attempt {} rejected, retrying", attempt + 1);
            if let Some(p) = progress {
                p.update("retry", Map::new()).await;
            }
            if let Err(e) = self.worker.restart().await {
                eprintln!("[vnbot] browser restart failed: {e}");
            }
        }
        last
    }

    async fn run_attempt(&self, job: &Job, url: &str, progress: Option<&Progress>) -> Result<Res> {
        let id = self.worker.begin(url).await?;
        loop {
            let event = self.worker.next_event().await?;
            let etype = event.get("type").and_then(Value::as_str).unwrap_or("");
            match etype {
                "progress" => {
                    let stage = event
                        .get("stage")
                        .and_then(Value::as_str)
                        .unwrap_or("poll")
                        .to_string();
                    let detail = event
                        .get("detail")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    if let Some(p) = progress {
                        p.update(&stage, detail).await;
                    } else {
                        eprintln!("[vnbot] app job: {stage}");
                    }
                }
                "captcha" => {
                    let captcha = event.get("captcha").cloned().unwrap_or(Value::Null);
                    let body = match &job.source {
                        Source::Chat { chat_id, user_id } => {
                            self.ask_captcha(*chat_id, *user_id, &captcha).await
                        }
                        Source::App { key } => {
                            // The Mini App user is reachable in the same bot
                            // chat. Asking there is better than skipping the
                            // captcha, which used to make app jobs fail
                            // whenever the server wanted one.
                            match key.parse::<i64>() {
                                Ok(user_id) if user_id != 0 => {
                                    self.ask_captcha(user_id, user_id, &captcha).await
                                }
                                _ => None,
                            }
                        }
                    };
                    self.worker.answer(id, body.as_ref()).await?;
                }
                "result" => {
                    let result = event.get("result").cloned().unwrap_or(Value::Null);
                    return Ok(Res::from_json(&result));
                }
                _ => {
                    eprintln!("[vnbot] ignoring worker event: {event}");
                }
            }
        }
    }

    // ------------------------------------------------------------- captcha
    async fn ask_captcha(&self, chat_id: i64, user_id: i64, captcha: &Value) -> Option<Value> {
        let ctype = captcha
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if UNRENDERABLE.contains(&ctype.as_str()) {
            eprintln!("[vnbot] skipping captcha type {ctype}");
            return None;
        }
        let question = esc(captcha
            .get("question")
            .and_then(Value::as_str)
            .unwrap_or("Xác minh"));
        let ttl = captcha
            .get("ttl")
            .and_then(Value::as_i64)
            .unwrap_or(45)
            .max(1);
        let tiles: Vec<String> = captcha
            .get("tiles")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let hint = if ctype == "text_image" {
            let image = captcha.get("image").and_then(Value::as_str).unwrap_or("");
            if image.is_empty() {
                return None;
            }
            if self
                .tg
                .send_photo(
                    chat_id,
                    image,
                    &format!("🔐 {question}\nNhập nội dung trong ảnh."),
                )
                .await
                .is_err()
            {
                return None;
            }
            "Nhập chữ trong ảnh (hoặc /skip).".to_string()
        } else if GRID_TYPES.contains(&ctype.as_str()) && !tiles.is_empty() {
            let caption = format!(
                "🔐 {question}\nTrả lời bằng số thứ tự ảnh, cách nhau dấu cách (ví dụ: 1 4 7)."
            );
            if self
                .tg
                .send_photos(chat_id, &tiles, &caption)
                .await
                .is_err()
            {
                return None;
            }
            "Gửi số thứ tự ảnh (1-based), hoặc /skip.".to_string()
        } else if ctype == "order" && !tiles.is_empty() {
            let caption = format!("🔐 {question}\nGửi thứ tự đúng của các ảnh, ví dụ: 3 1 2.");
            if self
                .tg
                .send_photos(chat_id, &tiles, &caption)
                .await
                .is_err()
            {
                return None;
            }
            "Gửi thứ tự các ảnh (1-based), hoặc /skip.".to_string()
        } else {
            eprintln!("[vnbot] captcha type {ctype} not renderable here");
            return None;
        };

        let _ = self
            .tg
            .send_message(
                chat_id,
                &format!("{hint}\nHết hạn sau {ttl}s — quá giờ server tự phát challenge mới."),
                None,
            )
            .await;

        let (tx, rx) = oneshot::channel::<String>();
        self.pending_captcha.lock().await.insert(user_id, tx);
        let timeout = Duration::from_secs((ttl + 45).max(60) as u64);
        let answer = tokio::time::timeout(timeout, rx).await;
        self.pending_captcha.lock().await.remove(&user_id);

        let text = match answer {
            Ok(Ok(t)) => t,
            _ => {
                let _ = self
                    .tg
                    .send_message(chat_id, "Hết giờ chờ captcha, bỏ qua lượt này.", None)
                    .await;
                return None;
            }
        };
        let text = text.trim().to_string();
        if text.is_empty() || ["skip", "/skip", "-"].contains(&text.to_lowercase().as_str()) {
            return None;
        }
        if ctype == "text_image" {
            return Some(json!({"answer": {"text": text.chars().take(60).collect::<String>()}}));
        }
        let numbers: Vec<i64> = text
            .replace(',', " ")
            .split_whitespace()
            .filter_map(|p| p.parse::<i64>().ok())
            .collect();
        if numbers.is_empty() {
            let _ = self
                .tg
                .send_message(chat_id, "Không đọc được số. Bỏ qua captcha này.", None)
                .await;
            return None;
        }
        if numbers.iter().any(|n| *n < 1 || *n > tiles.len() as i64) {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    &format!("Số phải trong khoảng 1..{}. Bỏ qua.", tiles.len()),
                    None,
                )
                .await;
            return None;
        }
        if ctype == "order" {
            return Some(json!({"answer": numbers.iter().map(|n| n - 1).collect::<Vec<_>>()}));
        }
        let mut sorted = numbers.clone();
        sorted.sort_unstable();
        Some(json!({"answer": sorted.iter().map(|n| n - 1).collect::<Vec<_>>()}))
    }

    // ------------------------------------------------------------- formatting
    fn success_card(result: &Res, route: Option<&str>) -> String {
        let mut meta = vec![format!("⏱ {}s", esc(&result.elapsed))];
        if !result.engine.is_empty() {
            meta.push(format!("🔧 {}", esc(&result.engine)));
        }
        if result.captcha_rounds > 0 {
            meta.push(format!("🧩 captcha {}", result.captcha_rounds));
        }
        let mut lines = vec!["✅ <b>Bypass thành công</b>".to_string(), meta.join(" · ")];
        if let Some(route) = route {
            lines.push(String::new());
            lines.push(format!("🔗 <code>{}</code>", route));
        }
        lines.push(String::new());
        lines.push("<b>Kết quả</b>".to_string());
        lines.push(format!("<pre>{}</pre>", esc(&result.result)));
        lines.join("\n")
    }

    fn failure_text(message: &str) -> String {
        format!("❌ <b>Không bypass được</b>\n{}", esc(message))
    }

    fn format_chain(&self, chain: &[(String, Res)], error: &str) -> (String, Option<Value>) {
        if chain.is_empty() {
            return (
                format!(
                    "❌ Không xong.\n{}",
                    esc(if error.is_empty() {
                        "lỗi không xác định"
                    } else {
                        error
                    })
                ),
                None,
            );
        }
        if chain.len() == 1 {
            let (url, result) = &chain[0];
            return self.format_result(url, result);
        }
        let last = &chain.last().unwrap().1;
        let mut hosts: Vec<String> = Vec::new();
        for (url, _) in chain {
            let h = support::short_host(url);
            if hosts.last() != Some(&h) {
                hosts.push(h);
            }
        }
        if last.is_success() {
            let h = support::short_host(&last.result);
            if hosts.last() != Some(&h) {
                hosts.push(h);
            }
        }
        let route = hosts.iter().map(|h| esc(h)).collect::<Vec<_>>().join(" → ");
        if last.is_success() {
            (Self::success_card(last, Some(&route)), None)
        } else {
            let text = format!(
                "{}\n<code>{}</code>",
                Self::failure_text(&last.message),
                route
            );
            (text, Some(support_buttons(&last.supported_url)))
        }
    }

    fn format_result(&self, url: &str, result: &Res) -> (String, Option<Value>) {
        if result.is_success() {
            (Self::success_card(result, None), None)
        } else {
            let message = if result.message.is_empty() {
                "link này chưa được hỗ trợ.".to_string()
            } else {
                result.message.clone()
            };
            let text = format!(
                "{}\n\n<i>Link: {}</i>",
                Self::failure_text(&message),
                esc(url)
            );
            (text, Some(support_buttons(&result.supported_url)))
        }
    }

    fn check_text(&self, raw: &str) -> String {
        let url = support::normalize(raw);
        if !support::valid_url(&url) {
            return "Link không hợp lệ. Cần dạng <code>https://…</code>".to_string();
        }
        let m = self.support.lookup(&url);
        if !m.known {
            return format!(
                "❌ <code>{}</code> chưa có trong danh sách.\nVẫn có thể chạy — gửi link để thử.",
                esc(if m.host.is_empty() { raw } else { &m.host })
            );
        }
        format!(
            "✅ <code>{}</code> được hỗ trợ\nNền tảng: <b>{}</b>\nNhóm: {}",
            esc(&m.host),
            esc(&m.platforms.join(", ")),
            esc(&m.engine)
        )
    }

    fn supported_text(&self, query: &str) -> String {
        let rows = self.support.search(query, 200);
        if rows.is_empty() {
            return format!("Không có mục nào khớp <code>{}</code>.", esc(query));
        }
        let mut lines = vec![format!(
            "<b>{} nền tảng · {} domain</b>",
            self.support.platform_count(),
            self.support.domain_count()
        )];
        if !query.trim().is_empty() {
            lines.push(format!("lọc theo: <code>{}</code>", esc(query.trim())));
        }
        for (platform, domains, _family) in &rows {
            let doms = domains
                .iter()
                .map(|d| esc(d))
                .collect::<Vec<_>>()
                .join(" · ");
            lines.push(format!(
                "· <b>{}</b> — <code>{}</code>",
                esc(platform),
                doms
            ));
        }
        if query.trim().is_empty() {
            lines.push("\nHost ngoài danh sách vẫn gửi được, bot thử luôn.".to_string());
        }
        lines.join("\n")
    }

    fn ping_text(&self) -> String {
        let uptime = self.started.elapsed().as_secs();
        let mut out = String::new();
        out.push_str(&format!(
            "🏓 <b>pong</b>\n⏱ bot <b>{}</b>",
            human_duration(uptime)
        ));
        if let Some(mu) = machine_uptime() {
            out.push_str(&format!(" · máy {}", human_duration(mu)));
        }
        if let Some((total, avail)) = meminfo() {
            out.push_str(&format!(
                "\n🧠 RAM {}/{} · trống {}",
                human_bytes(total - avail),
                human_bytes(total),
                human_bytes(avail)
            ));
        }
        if let Some(load) = loadavg() {
            out.push_str(&format!("\n📈 load {load}"));
        }
        if let Some((free, total)) = disk_free("/") {
            out.push_str(&format!(
                "\n💾 đĩa trống {}/{}",
                human_bytes(free),
                human_bytes(total)
            ));
        }
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0);
        out.push_str(&format!("\n🖥 {cpus} vCPU"));
        out.push_str(&format!(
            "\n📋 hàng đợi {}/{} · đã xong {}",
            self.queue_len(),
            self.cfg.queue_size,
            self.jobs_done.load(Ordering::SeqCst)
        ));
        out.push_str(&format!(
            "\n📮 mailbox {} · webapp {}",
            if self.mailbox.is_some() {
                "bật"
            } else {
                "tắt"
            },
            if self.cfg.webapp_url.is_empty() {
                "chưa có"
            } else {
                &self.cfg.webapp_url
            }
        ));
        out
    }

    fn queue_len(&self) -> usize {
        self.queue_len.load(Ordering::SeqCst)
    }

    fn status_text(&self) -> String {
        let uptime = self.started.elapsed().as_secs();
        let mut lines = vec![
            "📊 <b>Trạng thái</b>".to_string(),
            format!(
                "⏱ uptime <code>{}h{:02}m</code>",
                uptime / 3600,
                (uptime % 3600) / 60
            ),
            format!("📋 hàng đợi tác vụ <code>{}</code>", self.queue_len()),
            format!(
                "⚙️ đang chạy <code>{}</code> · đã xong <code>{}</code>",
                if self.busy.load(Ordering::SeqCst) {
                    1
                } else {
                    0
                },
                self.jobs_done.load(Ordering::SeqCst)
            ),
        ];
        if let Ok(current) = self.current.try_lock() {
            if let Some(c) = current.as_ref() {
                lines.push(format!("▸ job hiện tại: <code>{}</code>", esc(c)));
            }
        }
        lines.join("\n")
    }

    // ------------------------------------------------------------- enqueue
    async fn submit_chat_link(&self, chat_id: i64, user_id: i64, text: &str) {
        let url = support::normalize(text);
        if !support::valid_url(&url) {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    "Link không hợp lệ. Cần dạng <code>https://…</code>",
                    None,
                )
                .await;
            return;
        }
        if !self.allowed(user_id) {
            return;
        }
        // Greet once per chat with a button to the Mini App.
        let first = {
            let mut g = self.greeted.lock().await;
            g.insert(user_id)
        };
        if first && !self.cfg.webapp_url.is_empty() {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    "⚡ Mở <b>Mini App</b> để dán link và giải captcha ngay trong app.",
                    Some(&webapp_buttons(&self.cfg.webapp_url)),
                )
                .await;
        }

        if self.active.lock().await.contains(&user_id) {
            let _ = self
                .tg
                .send_message(chat_id, "Bạn còn một link đang chạy. Đợi xong đã.", None)
                .await;
            return;
        }
        if let Some(t) = self.last_user.lock().await.get(&user_id).copied() {
            let left = self.cfg.user_cooldown.saturating_sub(t.elapsed());
            if left > Duration::ZERO {
                let _ = self
                    .tg
                    .send_message(
                        chat_id,
                        &format!("Chờ thêm {}s rồi gửi lại.", left.as_secs()),
                        None,
                    )
                    .await;
                return;
            }
        }
        let m = self.support.lookup(&url);
        let note = if m.known {
            format!(
                "{} · {}",
                m.platforms.first().cloned().unwrap_or_default(),
                m.engine
            )
        } else {
            format!("{} · ngoài danh sách", m.host)
        };
        let job = Job {
            source: Source::Chat { chat_id, user_id },
            url: url.clone(),
            note: note.clone(),
        };
        match self.queue_tx.try_send(job) {
            Ok(()) => {
                self.queue_len.fetch_add(1, Ordering::SeqCst);
                let position = self.queue_len();
                if position > 1 || self.busy.load(Ordering::SeqCst) {
                    let _ = self
                        .tg
                        .send_message(
                            chat_id,
                            &format!("Đã xếp hàng (vị trí {position}) · {note}"),
                            None,
                        )
                        .await;
                }
            }
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                let _ = self
                    .tg
                    .send_message(chat_id, "Hàng đợi đầy. Thử lại sau ít phút.", None)
                    .await;
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
        }
    }

    async fn submit_app_link(&self, user_id: i64, url: &str) {
        let Some(mb) = &self.mailbox else {
            let chat = user_id;
            let _ = self
                .tg
                .send_message(chat, "Mini App chưa sẵn sàng. Thử lại sau ít phút.", None)
                .await;
            return;
        };
        let ok = mb.add_request(&user_id.to_string(), url).await;
        if !ok {
            let _ = self
                .tg
                .send_message(user_id, "Chưa gửi được link. Thử lại sau ít phút.", None)
                .await;
        }
        eprintln!("[vnbot] app link from {user_id}: {url}");
    }

    // ------------------------------------------------------------- loops
    async fn job_loop(self: Arc<Self>, mut rx: mpsc::Receiver<Job>) {
        while let Some(job) = rx.recv().await {
            self.queue_len.fetch_sub(1, Ordering::SeqCst);
            let _browser = self.job_lock.lock().await;
            self.busy.store(true, Ordering::SeqCst);
            if let Source::Chat { user_id, .. } = job.source {
                self.active.lock().await.insert(user_id);
            }
            *self.current.lock().await = Some(job.url.clone());
            self.process_job(job.clone()).await;
            *self.current.lock().await = None;
            if let Source::Chat { user_id, .. } = job.source {
                self.active.lock().await.remove(&user_id);
                self.last_user.lock().await.insert(user_id, Instant::now());
            }
            self.jobs_done.fetch_add(1, Ordering::SeqCst);
            self.busy.store(false, Ordering::SeqCst);
        }
    }

    async fn mailbox_loop(self: Arc<Self>) {
        let Some(mb) = self.mailbox.clone() else {
            return;
        };
        let mut seen: HashMap<String, Instant> = HashMap::new();
        eprintln!("[vnbot] mailbox polling {}", self.cfg.mailbox_repo);
        loop {
            let inbox = mb.read(INBOX).await;
            if !inbox.is_empty() {
                eprintln!(
                    "[vnbot] mailbox has {} entr{}",
                    inbox.len(),
                    if inbox.len() == 1 { "y" } else { "ies" }
                );
            }
            for (key, entry) in inbox {
                let Some(url) = entry.get("url").and_then(Value::as_str).map(str::to_string) else {
                    continue;
                };
                let id = entry
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(&url)
                    .to_string();
                let marker = format!("{key}:{id}");
                if seen.contains_key(&marker) {
                    continue;
                }
                seen.insert(marker, Instant::now());
                if self.busy.load(Ordering::SeqCst) {
                    seen.remove(&format!("{key}:{id}"));
                    continue;
                }
                let job = Job {
                    source: Source::App { key: key.clone() },
                    url: url.clone(),
                    note: String::new(),
                };
                // App jobs run in this loop's task so they stay ordered and
                // never overlap a chat job; the lock makes that true even if
                // both loops check `busy` at the same moment.
                let _browser = self.job_lock.lock().await;
                self.busy.store(true, Ordering::SeqCst);
                *self.current.lock().await = Some(url.clone());
                eprintln!("[vnbot] mailbox job {key}: {url}");
                self.process_job(job).await;
                *self.current.lock().await = None;
                self.jobs_done.fetch_add(1, Ordering::SeqCst);
                self.busy.store(false, Ordering::SeqCst);
            }
            let cutoff = Instant::now() - Duration::from_secs(3600);
            seen.retain(|_, t| *t > cutoff);
            tokio::time::sleep(Duration::from_secs(8)).await;
        }
    }

    async fn updates_loop(self: Arc<Self>, stop: Arc<AtomicBool>) {
        let mut offset: i64 = 0;
        while !stop.load(Ordering::SeqCst) {
            if self.started.elapsed() > self.cfg.max_runtime {
                eprintln!("[vnbot] runtime cap reached");
                break;
            }
            let updates = match self.tg.get_updates(offset, 50).await {
                Ok(u) => u,
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("409") {
                        eprintln!("[vnbot] another poller is running for this token; backing off");
                        tokio::time::sleep(Duration::from_secs(15)).await;
                    } else {
                        eprintln!("[vnbot] getUpdates: {e}");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    continue;
                }
            };
            for update in updates {
                if let Some(id) = update.get("update_id").and_then(Value::as_i64) {
                    offset = offset.max(id + 1);
                }
                if let Err(e) = self.dispatch(&update).await {
                    eprintln!("[vnbot] update failed: {e}");
                }
            }
        }
    }

    async fn dispatch(&self, update: &Value) -> Result<()> {
        if let Some(message) = update.get("message") {
            self.on_message(message).await;
        } else if let Some(callback) = update.get("callback_query") {
            self.on_callback(callback).await;
        }
        Ok(())
    }

    async fn on_callback(&self, callback: &Value) {
        let data = callback.get("data").and_then(Value::as_str).unwrap_or("");
        let cid = callback.get("id").and_then(Value::as_str).unwrap_or("");
        if data == "app" {
            self.tg
                .answer_callback(cid, "Mở Mini App bằng nút /app")
                .await;
            return;
        }
        self.tg
            .answer_callback(
                cid,
                "Nút này không còn dùng. Gửi lại link là bot chạy luôn.",
            )
            .await;
    }

    async fn on_message(&self, message: &Value) {
        let chat_id = message
            .get("chat")
            .and_then(|c| c.get("id"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let user_id = message
            .get("from")
            .and_then(|f| f.get("id"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let from_app = message.get("web_app_data").is_some();
        let text = if from_app {
            message
                .get("web_app_data")
                .and_then(|w| w.get("data"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        } else {
            message
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };

        if !self.allowed(user_id) {
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    "Bot này không mở công khai. Gửi /id để lấy id của bạn.",
                    None,
                )
                .await;
            return;
        }
        if text.is_empty() {
            let _ = self
                .tg
                .send_message(chat_id, "Chỉ nhận link dạng văn bản.", None)
                .await;
            return;
        }

        // A pending captcha answer wins over everything else.
        {
            let mut pending = self.pending_captcha.lock().await;
            if let Some(sender) = pending.remove(&user_id) {
                let _ = sender.send(text);
                return;
            }
        }

        if text.starts_with('/') {
            self.on_command(chat_id, user_id, &text).await;
            return;
        }

        if from_app {
            self.submit_app_link(user_id, &text).await;
            return;
        }
        self.submit_chat_link(chat_id, user_id, &text).await;
    }

    async fn on_command(&self, chat_id: i64, user_id: i64, text: &str) {
        let (command, argument) = match text.split_once(' ') {
            Some((c, a)) => (c.trim(), a.trim()),
            None => (text.trim(), ""),
        };
        let command = command.split('@').next().unwrap_or(command).to_lowercase();

        match command.as_str() {
            "/app" => {
                if self.cfg.webapp_url.is_empty() {
                    let _ = self
                        .tg
                        .send_message(
                            chat_id,
                            "Mini App chưa sẵn sàng. Thử lại sau ít phút.",
                            None,
                        )
                        .await;
                } else {
                    let _ = self
                        .tg
                        .send_message(
                            chat_id,
                            "⚡ <b>Mini App</b> — dán link vào, giải captcha ngay trong app.",
                            Some(&webapp_buttons(&self.cfg.webapp_url)),
                        )
                        .await;
                }
            }
            "/start" | "/help" => {
                let markup = if self.cfg.webapp_url.is_empty() {
                    None
                } else {
                    Some(webapp_buttons(&self.cfg.webapp_url))
                };
                let _ = self
                    .tg
                    .send_message(chat_id, &help_text(&self.support), markup.as_ref())
                    .await;
            }
            "/id" => {
                let _ = self
                    .tg
                    .send_message(
                        chat_id,
                        &format!(
                            "user id: <code>{user_id}</code>\nchat id: <code>{chat_id}</code>"
                        ),
                        None,
                    )
                    .await;
            }
            "/check" => {
                if argument.is_empty() {
                    let _ = self
                        .tg
                        .send_message(
                            chat_id,
                            "Dùng: <code>/check https://link4m.org/go/xxxx</code>",
                            None,
                        )
                        .await;
                } else {
                    let t = self.check_text(argument);
                    let _ = self.tg.send_message(chat_id, &t, None).await;
                }
            }
            "/support" | "/supported" => {
                for part in chunk(&self.supported_text(argument), 3800) {
                    let _ = self.tg.send_message(chat_id, &part, None).await;
                }
            }
            "/ping" => {
                let t = self.ping_text();
                let _ = self.tg.send_message(chat_id, &t, None).await;
            }
            "/status" => {
                let t = self.status_text();
                let _ = self.tg.send_message(chat_id, &t, None).await;
            }
            _ => {
                let _ = self
                    .tg
                    .send_message(chat_id, "Không rõ lệnh. /help để xem.", None)
                    .await;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// system info (/ping), read from /proc so there is no extra dependency

fn human_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else if secs < 86400 {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}d{}h", secs / 86400, (secs % 86400) / 3600)
    }
}

fn human_bytes(n: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i]).replace(".0 ", " ")
    }
}

fn machine_uptime() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/uptime").ok()?;
    s.split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()
        .map(|f| f as u64)
}

fn loadavg() -> Option<String> {
    let s = std::fs::read_to_string("/proc/loadavg").ok()?;
    let parts: Vec<&str> = s.split_whitespace().take(3).collect();
    if parts.len() == 3 {
        Some(parts.join(" "))
    } else {
        None
    }
}

fn meminfo() -> Option<(u64, u64)> {
    let s = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total = 0u64;
    let mut avail = 0u64;
    for line in s.lines() {
        let mut it = line.split_whitespace();
        match it.next() {
            Some("MemTotal:") => total = it.next().and_then(|v| v.parse().ok()).unwrap_or(0) * 1024,
            Some("MemAvailable:") => {
                avail = it.next().and_then(|v| v.parse().ok()).unwrap_or(0) * 1024
            }
            _ => {}
        }
    }
    if total > 0 {
        Some((total, avail))
    } else {
        None
    }
}

fn disk_free(path: &str) -> Option<(u64, u64)> {
    let out = std::process::Command::new("df")
        .arg("-P")
        .arg(path)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let fields: Vec<&str> = line.split_whitespace().collect();
    // Filesystem 1024-blocks Used Available Capacity Mounted
    let total = fields.get(1)?.parse::<u64>().ok()? * 1024;
    let avail = fields.get(3)?.parse::<u64>().ok()? * 1024;
    Some((avail, total))
}

// ---------------------------------------------------------------------------
// IPv6-only challenge host pinning (port of vnbypass/hosts.py)

fn ensure_hosts() {
    use std::net::ToSocketAddrs;
    let host = "brunhild.challenges.cloudflare.com";
    let target = format!("{host}:443");
    let Ok(addrs) = target.to_socket_addrs() else {
        return;
    };
    let mut v4: Vec<String> = Vec::new();
    for addr in addrs {
        if let std::net::SocketAddr::V6(v6) = addr {
            let value = u128::from(*v6.ip());
            if value >> 32 != 0 {
                let low = (value & 0xFFFF_FFFF) as u32;
                v4.push(format!(
                    "{}.{}.{}.{}",
                    (low >> 24) & 0xff,
                    (low >> 16) & 0xff,
                    (low >> 8) & 0xff,
                    low & 0xff
                ));
            }
        }
    }
    v4.sort();
    v4.dedup();
    if v4.is_empty() {
        return;
    }
    let hosts_path = Path::new("/etc/hosts");
    let existing = std::fs::read_to_string(hosts_path).unwrap_or_default();
    if existing.lines().any(|l| {
        let l = l.trim();
        !l.is_empty() && !l.starts_with('#')
    }) && existing
        .split_whitespace()
        .any(|token| token.eq_ignore_ascii_case(host))
    {
        return;
    }
    let mut lines =
        String::from("\n# vnbypass: AAAA-only Cloudflare challenge host, pinned to IPv4\n");
    for ip in &v4 {
        lines.push_str(&format!("{ip} {host}\n"));
    }
    match std::fs::OpenOptions::new().append(true).open(hosts_path) {
        Ok(mut f) => {
            use std::io::Write;
            let _ = f.write_all(lines.as_bytes());
            eprintln!("[vnbot] pinned {host} -> {}", v4.join(", "));
        }
        Err(e) => {
            eprintln!("[vnbot] cannot write /etc/hosts ({e}); the workflow pins it with sudo")
        }
    }
}

// ---------------------------------------------------------------------------

#[tokio::main]
async fn main() {
    let cfg = Config::from_env();
    if cfg.token.is_empty() {
        eprintln!("[vnbot] TELEGRAM_BOT_TOKEN is not set");
        std::process::exit(1);
    }

    ensure_hosts();

    let support = Arc::new(Support::load());
    let (app, rx) = App::new(cfg, support);
    let tg = app.tg.clone();

    // An earlier bot on this token left its own `/` menu behind; clear it
    // before registering ours, otherwise both sets show up.
    match tg.delete_commands().await {
        Ok(()) => {
            let list: Vec<(String, String)> = COMMANDS
                .iter()
                .map(|(c, d)| (c.to_string(), d.to_string()))
                .collect();
            if let Err(e) = tg.set_commands(&list).await {
                eprintln!("[vnbot] could not register commands: {e}");
            }
            let _ = tg.set_short_description(SHORT_DESCRIPTION).await;
            let _ = tg.set_description(DESCRIPTION).await;
            if !app.cfg.webapp_url.is_empty() {
                match tg.set_chat_menu_button(&app.cfg.webapp_url).await {
                    Ok(()) => eprintln!("[vnbot] web app menu button -> {}", app.cfg.webapp_url),
                    Err(e) => eprintln!("[vnbot] menu button failed: {e}"),
                }
            }
            eprintln!(
                "[vnbot] registered {} commands and the web app menu button",
                COMMANDS.len()
            );
        }
        Err(e) => eprintln!("[vnbot] could not register commands: {e}"),
    }

    // Bring the browser up now so a broken camoufox install fails loudly at
    // startup instead of on the first user link.
    let worker = app.worker.clone();
    match worker.start().await {
        Ok(()) => {
            let info = worker.ready_info().await.unwrap_or(Value::Null);
            eprintln!("[vnbot] camoufox worker ready: {info}");
        }
        Err(e) => {
            eprintln!("[vnbot] camoufox worker failed to start: {e} (will retry on first job)")
        }
    }

    eprintln!(
        "[vnbot] bot up, queue={}, runtime cap={} min, mailbox={}",
        app.cfg.queue_size,
        app.cfg.max_runtime.as_secs() / 60,
        if app.mailbox.is_some() { "on" } else { "off" }
    );

    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        stop2.store(true, Ordering::SeqCst);
    });

    let job_loop = tokio::spawn(app.clone().job_loop(rx));
    let mailbox_loop = tokio::spawn(app.clone().mailbox_loop());
    let updates = app.clone().updates_loop(stop.clone());

    tokio::select! {
        _ = updates => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    stop.store(true, Ordering::SeqCst);
    job_loop.abort();
    mailbox_loop.abort();
    eprintln!(
        "[vnbot] stopped after {} jobs",
        app.jobs_done.load(Ordering::SeqCst)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_keeps_short_text_whole() {
        assert_eq!(chunk("a\nb", 100), vec!["a\nb"]);
    }

    #[test]
    fn chunk_splits_on_lines_and_respects_limit() {
        let text = (0..10)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let chunks = chunk(&text, 20);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.chars().count() <= 20, "{c:?}");
        }
    }

    #[test]
    fn chunk_hard_splits_an_overlong_line() {
        let text = "x".repeat(25);
        assert_eq!(chunk(&text, 10), vec!["xxxxxxxxxx", "xxxxxxxxxx", "xxxxx"]);
    }

    #[test]
    fn esc_escapes_html() {
        assert_eq!(esc("<b>&"), "&lt;b&gt;&amp;");
    }

    #[test]
    fn stage_bar_is_ten_cells_and_never_empty() {
        for (hop, max) in [(1, 3), (2, 3), (3, 3), (0, 3), (1, 1)] {
            let bar = stage_bar(hop, max);
            assert_eq!(bar.chars().count(), 10);
            assert!(bar.contains('█'));
        }
    }

    #[test]
    fn human_duration_units() {
        assert_eq!(human_duration(59), "59s");
        assert_eq!(human_duration(60), "1m00s");
        assert_eq!(human_duration(3600), "1h00m");
        assert_eq!(human_duration(86400), "1d0h");
    }

    #[test]
    fn human_bytes_units() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(1024 * 1024), "1 MB");
    }

    #[test]
    fn res_from_json_reads_both_shapes() {
        let ok = Res::from_json(&json!({
            "status": "success", "result": "https://x", "elapsed": "1.20",
            "engine": "link4m", "isUrl": true, "captchaRounds": 2
        }));
        assert!(ok.is_success());
        assert_eq!(ok.engine, "link4m");
        assert_eq!(ok.captcha_rounds, 2);
        assert_eq!(ok.to_payload("https://short")["status"], "success");

        let err = Res::from_json(&json!({"status": "error", "message": "nope"}));
        assert!(!err.is_success());
        assert_eq!(err.elapsed, "0.00");
        assert_eq!(err.to_payload("https://short")["status"], "error");
    }

    #[test]
    fn support_buttons_falls_back_to_the_supported_page() {
        let b = support_buttons("");
        assert_eq!(b["inline_keyboard"][0][0]["url"], SUPPORTED_URL);
    }
}
