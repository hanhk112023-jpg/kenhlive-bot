use crate::db::*;
use crate::handler::*;
use crate::http::{agent, describe_error, poll_agent};
use crate::llm::base64_encode;
use crate::models::*;
use crate::text::{now_ts, register_secret};
use crate::{log_error, log_info, log_warn};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Duration;

const MAX_CHUNK_CHARS: usize = 3400;
const MAX_PHOTO_BYTES: u64 = 8_000_000;
const MAX_CARD_BUTTON_ROWS: usize = 3;

// ───────────────────────── rate limit ─────────────────────────

#[derive(Debug, PartialEq, Eq)]
pub enum RateDecision {
    Allowed,
    /// `first` = lần vượt giới hạn đầu tiên trong cửa sổ hiện tại (chỉ báo cho người dùng một lần).
    Limited {
        first: bool,
    },
}

/// Giới hạn tốc độ cửa sổ trượt theo chat: chặn spam làm cạn quota AI/FCMHub.
pub struct RateLimiter {
    max: usize,
    window_secs: u64,
    hits: HashMap<i64, VecDeque<u64>>,
    warned_at: HashMap<i64, u64>,
}

impl RateLimiter {
    pub fn new(max: usize, window_secs: u64) -> Self {
        RateLimiter { max, window_secs, hits: HashMap::new(), warned_at: HashMap::new() }
    }

    pub fn from_env() -> Self {
        let max = std::env::var("RATE_LIMIT_PER_MIN").ok().and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(10);
        RateLimiter::new(max, 60)
    }

    pub fn check(&mut self, chat_id: i64, now: u64) -> RateDecision {
        if self.max == 0 {
            return RateDecision::Allowed; // 0 = tắt giới hạn
        }
        let window = self.window_secs;
        let q = self.hits.entry(chat_id).or_default();
        while q.front().map(|t| now.saturating_sub(*t) >= window).unwrap_or(false) {
            q.pop_front();
        }
        if q.len() >= self.max {
            let warned = self.warned_at.get(&chat_id).map(|t| now.saturating_sub(*t) < window).unwrap_or(false);
            if !warned {
                self.warned_at.insert(chat_id, now);
            }
            return RateDecision::Limited { first: !warned };
        }
        q.push_back(now);
        RateDecision::Allowed
    }
}

// ───────────────────────── Telegram API ─────────────────────────

/// Mặc định `https://api.telegram.org`; đặt `TELEGRAM_API_BASE` để trỏ tới máy chủ giả khi kiểm thử.
fn api_base() -> String {
    std::env::var("TELEGRAM_API_BASE")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "https://api.telegram.org".to_string())
}

fn api_url(token: &str, method: &str) -> String {
    format!("{}/bot{}/{}", api_base(), token, method)
}

fn tg_call(token: &str, method: &str, body: Value) -> Result<Value> {
    let resp = agent()
        .post(&api_url(token, method))
        .send_json(body)
        .map_err(|e| anyhow!("{}: {}", method, describe_error(e)))?;
    let value: Value = resp.into_json()?;
    if value.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        return Err(anyhow!(
            "{}: {}",
            method,
            value.get("description").and_then(|v| v.as_str()).unwrap_or("lỗi không rõ")
        ));
    }
    Ok(value)
}

/// Tách tin dài theo dòng (không cắt giữa dòng/từ nếu tránh được), mỗi đoạn ≤ `limit` ký tự.
pub fn split_message(text: &str, limit: usize) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for line in text.split('\n') {
        let line_len = line.chars().count();
        // +1 cho ký tự xuống dòng nối.
        if cur_len > 0 && cur_len + 1 + line_len > limit {
            chunks.push(std::mem::take(&mut cur));
            cur_len = 0;
        }
        if line_len > limit {
            // Dòng quá dài: cắt cứng theo ký tự.
            let chars: Vec<char> = line.chars().collect();
            for piece in chars.chunks(limit) {
                if cur_len > 0 {
                    chunks.push(std::mem::take(&mut cur));
                }
                cur = piece.iter().collect();
                cur_len = piece.len();
            }
            continue;
        }
        if cur_len > 0 {
            cur.push('\n');
            cur_len += 1;
        }
        cur.push_str(line);
        cur_len += line_len;
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks.retain(|c| !c.trim().is_empty());
    if chunks.is_empty() {
        chunks.push("…".to_string());
    }
    chunks
}

pub fn telegram_send(token: &str, chat_id: i64, text: &str, keyboard: Option<Value>) -> Result<()> {
    let chunks = split_message(text, MAX_CHUNK_CHARS);
    let last = chunks.len() - 1;
    for (i, chunk) in chunks.iter().enumerate() {
        let html = crate::format::markdown_to_telegram_html(chunk);
        let mut body = json!({
            "chat_id": chat_id,
            "text": html,
            "parse_mode": "HTML",
            "disable_web_page_preview": true
        });
        if i == last {
            if let Some(kb) = &keyboard {
                body["reply_markup"] = kb.clone();
            }
        }
        match tg_call(token, "sendMessage", body.clone()) {
            Ok(_) => {}
            Err(e) if e.to_string().contains("429") => {
                // Bị Telegram giới hạn: đợi ngắn rồi thử lại một lần.
                std::thread::sleep(Duration::from_secs(3));
                tg_call(token, "sendMessage", body)?;
            }
            Err(e) if e.to_string().contains("400") => {
                log_warn!("Telegram HTML parse lỗi ({}), gửi lại dạng văn bản thuần", e);
                let mut fallback = json!({"chat_id": chat_id, "text": chunk, "disable_web_page_preview": true});
                if i == last {
                    if let Some(kb) = &keyboard {
                        fallback["reply_markup"] = kb.clone();
                    }
                }
                tg_call(token, "sendMessage", fallback)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn send_typing(token: &str, chat_id: i64) {
    let _ = tg_call(token, "sendChatAction", json!({"chat_id": chat_id, "action": "typing"}));
}

/// Chọn nguồn ảnh (file_id, mime gợi ý) từ `photo` hoặc `document` (ảnh gửi dạng file).
fn extract_image_from_msg(message: &Value) -> Option<(String, Option<String>)> {
    if let Some(photos) = message.get("photo").and_then(|v| v.as_array()) {
        if let Some(file_id) = photos
            .iter()
            .max_by_key(|p| p.get("file_size").and_then(|v| v.as_i64()).unwrap_or(0))
            .and_then(|p| p.get("file_id"))
            .and_then(|v| v.as_str())
        {
            return Some((file_id.to_string(), Some("image/jpeg".to_string())));
        }
    }
    if let Some(doc) = message.get("document") {
        let mime = doc.get("mime_type").and_then(|v| v.as_str()).unwrap_or("");
        if mime.starts_with("image/") {
            if let Some(file_id) = doc.get("file_id").and_then(|v| v.as_str()) {
                return Some((file_id.to_string(), Some(mime.to_string())));
            }
        }
    }
    None
}

/// Tìm ảnh trực tiếp trong tin nhắn, hoặc trong tin nhắn ảnh mà người dùng đang reply vào.
fn extract_image_source(message: &Value) -> Option<(String, Option<String>)> {
    extract_image_from_msg(message).or_else(|| message.get("reply_to_message").and_then(extract_image_from_msg))
}

pub fn detect_image_mime(bytes: &[u8], hint: Option<&str>) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    match hint {
        Some("image/png") => "image/png",
        Some("image/webp") => "image/webp",
        Some("image/gif") => "image/gif",
        _ => "image/jpeg",
    }
}

fn download_telegram_image(token: &str, file_id: &str, hint_mime: Option<&str>) -> std::result::Result<String, String> {
    let value = tg_call(token, "getFile", json!({"file_id": file_id})).map_err(|e| {
        log_warn!("getFile lỗi: {}", e);
        "Mình chưa tải được ảnh này từ Telegram. Bạn thử gửi lại nhé.".to_string()
    })?;
    let file_path = value
        .get("result")
        .and_then(|r| r.get("file_path"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Telegram không trả đường dẫn ảnh. Bạn thử gửi lại nhé.".to_string())?;
    let download_url = format!("{}/file/bot{}/{}", api_base(), token, file_path);
    let resp = agent().get(&download_url).call().map_err(|e| {
        log_warn!("tải ảnh lỗi: {}", describe_error(e));
        "Mình không tải được ảnh lúc này. Bạn thử gửi lại sau chút nhé.".to_string()
    })?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(MAX_PHOTO_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Đọc dữ liệu ảnh bị lỗi. Bạn thử gửi lại nhé.".to_string())?;
    if bytes.len() as u64 > MAX_PHOTO_BYTES {
        log_warn!("ảnh quá lớn (>8MB), bỏ qua");
        return Err(
            "Ảnh lớn hơn 8MB nên mình chưa xử lý được. Bạn nén nhỏ lại hoặc gửi dạng ảnh thường nhé.".to_string()
        );
    }
    if bytes.is_empty() {
        return Err("Ảnh trống, bạn thử gửi lại nhé.".to_string());
    }
    let mime = detect_image_mime(&bytes, hint_mime);
    Ok(format!("data:{};base64,{}", mime, base64_encode(&bytes)))
}

// ───────────────────────── nút bấm inline ─────────────────────────

fn callback_data_ok(data: &str) -> bool {
    data.len() <= 64 // giới hạn của Telegram
}

/// Tìm các thẻ được nhắc trong câu trả lời (dạng "Tên (Mùa)") theo thứ tự xuất hiện.
fn cards_in_reply<'a>(state: &'a State, text: &str) -> Vec<&'a Card> {
    let plain = crate::format::strip_markdown(text);
    let mut found: Vec<(usize, &Card)> = state
        .cards
        .iter()
        .filter_map(|c| plain.find(&format!("{} ({})", c.name, c.season)).map(|pos| (pos, c)))
        .collect();
    found.sort_by_key(|(pos, _)| *pos);
    found.into_iter().map(|(_, c)| c).take(MAX_CARD_BUTTON_ROWS).collect()
}

/// Bàn phím inline cho các thẻ trong câu trả lời: ⭐ yêu thích / 🔎 phân tích.
pub fn keyboard_for_reply(state: &State, chat_id: i64, text: &str) -> Option<Value> {
    let mut rows = Vec::new();
    for card in cards_in_reply(state, text) {
        let fav = is_favorite(&state.conn, chat_id, &card.id);
        let fav_data = format!("{}:{}", if fav { "unfav" } else { "fav" }, card.id);
        let an_data = format!("an:{}", card.id);
        if !callback_data_ok(&fav_data) || !callback_data_ok(&an_data) {
            continue;
        }
        rows.push(json!([
            {"text": format!("{} {}", if fav { "💔 Bỏ yêu thích" } else { "⭐ Yêu thích" }, card.name), "callback_data": fav_data},
            {"text": format!("🔎 Phân tích {}", card.name), "callback_data": an_data},
        ]));
    }
    if rows.is_empty() {
        None
    } else {
        Some(json!({"inline_keyboard": rows}))
    }
}

enum CallbackAction<'a> {
    Favorite(&'a str),
    Unfavorite(&'a str),
    Analyze(&'a str),
}

fn parse_callback(data: &str) -> Option<CallbackAction<'_>> {
    let (kind, id) = data.split_once(':')?;
    match kind {
        "fav" => Some(CallbackAction::Favorite(id)),
        "unfav" => Some(CallbackAction::Unfavorite(id)),
        "an" => Some(CallbackAction::Analyze(id)),
        _ => None,
    }
}

fn answer_callback(token: &str, callback_id: &str, text: &str) {
    let _ = tg_call(token, "answerCallbackQuery", json!({"callback_query_id": callback_id, "text": text}));
}

fn handle_callback(state: &mut State, token: &str, cb: &Value, limiter: &mut RateLimiter) {
    let Some(callback_id) = cb.get("id").and_then(|v| v.as_str()) else { return };
    let data = cb.get("data").and_then(|v| v.as_str()).unwrap_or("");
    let message = cb.get("message");
    let chat_id = message
        .and_then(|m| m.get("chat"))
        .and_then(|c| c.get("id"))
        .and_then(|v| v.as_i64())
        .or_else(|| cb.get("from").and_then(|f| f.get("id")).and_then(|v| v.as_i64()));
    let Some(chat_id) = chat_id else { return };
    let Some(action) = parse_callback(data) else {
        answer_callback(token, callback_id, "Nút không hợp lệ");
        return;
    };
    let card_id = match &action {
        CallbackAction::Favorite(id) | CallbackAction::Unfavorite(id) | CallbackAction::Analyze(id) => *id,
    };
    let Some(card) = state.cards.iter().find(|c| c.id == card_id).cloned() else {
        answer_callback(token, callback_id, "Không tìm thấy thẻ này nữa");
        return;
    };
    match action {
        CallbackAction::Favorite(_) | CallbackAction::Unfavorite(_) => {
            let note = if matches!(action, CallbackAction::Favorite(_)) {
                add_favorite_card(state, chat_id, &card)
            } else {
                remove_favorite_card(state, chat_id, &card)
            };
            answer_callback(token, callback_id, &note.chars().take(180).collect::<String>());
            // Cập nhật nhãn nút trên chính tin nhắn đó.
            if let (Some(msg_id), Some(text)) = (
                message.and_then(|m| m.get("message_id")).and_then(|v| v.as_i64()),
                message.and_then(|m| m.get("text")).and_then(|v| v.as_str()),
            ) {
                let kb = keyboard_for_reply(state, chat_id, text).unwrap_or_else(|| json!({"inline_keyboard": []}));
                let _ = tg_call(
                    token,
                    "editMessageReplyMarkup",
                    json!({"chat_id": chat_id, "message_id": msg_id, "reply_markup": kb}),
                );
            }
        }
        CallbackAction::Analyze(_) => {
            if let RateDecision::Limited { .. } = limiter.check(chat_id, now_ts()) {
                answer_callback(token, callback_id, "Bạn bấm hơi nhanh, đợi chút nhé");
                return;
            }
            answer_callback(token, callback_id, "Đang phân tích…");
            send_typing(token, chat_id);
            let question = format!("phân tích {} {} có nên lấy không", card.name, card.season);
            let reply = handle_message(state, chat_id, &question);
            let kb = keyboard_for_reply(state, chat_id, &reply);
            if let Err(e) = telegram_send(token, chat_id, &reply, kb) {
                log_error!("sendMessage lỗi: {}", e);
            }
        }
    }
}

// ───────────────────────── vòng lặp chính ─────────────────────────

fn handle_message_update(
    state: &mut State,
    token: &str,
    message: &Value,
    limiter: &mut RateLimiter,
    cleared_menu: &mut HashSet<i64>,
) {
    if message.get("from").and_then(|f| f.get("is_bot")).and_then(|v| v.as_bool()) == Some(true) {
        return;
    }
    let Some(chat_id) = message.get("chat").and_then(|c| c.get("id")).and_then(|v| v.as_i64()) else { return };
    if chat_id > 0 && cleared_menu.insert(chat_id) {
        // Ghi đè nút WebApp của BotFather trong từng cuộc trò chuyện (kết hợp deleteMyCommands để ẩn nút).
        let _ = tg_call(token, "setChatMenuButton", json!({"chat_id": chat_id, "menu_button": {"type": "commands"}}));
    }
    let text = message.get("text").or_else(|| message.get("caption")).and_then(|v| v.as_str()).unwrap_or("");
    let image_src = extract_image_source(message);
    if text.trim().is_empty() && image_src.is_none() {
        return;
    }
    if state.admin_chat_id != Some(chat_id) {
        if let RateDecision::Limited { first } = limiter.check(chat_id, now_ts()) {
            log_warn!("chat {} vượt giới hạn tốc độ", chat_id);
            if first {
                let _ = telegram_send(token, chat_id, "Bạn nhắn hơi nhanh, đợi một chút rồi hỏi tiếp nhé.", None);
            }
            return;
        }
    }
    send_typing(token, chat_id);
    let image = match image_src {
        Some((file_id, hint)) => match download_telegram_image(token, &file_id, hint.as_deref()) {
            Ok(data_url) => Some(data_url),
            Err(err_msg) => {
                let _ = telegram_send(token, chat_id, &err_msg, None);
                return;
            }
        },
        None => None,
    };
    let reply = handle_message_media(state, chat_id, text, image.as_deref());
    let kb = keyboard_for_reply(state, chat_id, &reply);
    if let Err(e) = telegram_send(token, chat_id, &reply, kb) {
        log_error!("sendMessage lỗi: {}", e);
    }
}

fn process_update(
    state: &mut State,
    token: &str,
    update: &Value,
    limiter: &mut RateLimiter,
    cleared_menu: &mut HashSet<i64>,
) {
    if let Some(cb) = update.get("callback_query") {
        handle_callback(state, token, cb, limiter);
    } else if let Some(message) = update.get("message").or_else(|| update.get("edited_message")) {
        handle_message_update(state, token, message, limiter, cleared_menu);
    }
}

pub fn run_telegram(state: &mut State, token: &str) -> Result<()> {
    register_secret(token);
    let me = tg_call(token, "getMe", json!({}))
        .map_err(|e| anyhow!("Token Telegram không hợp lệ hoặc không kết nối được: {}", e))?;
    let username = me.get("result").and_then(|r| r.get("username")).and_then(|v| v.as_str()).unwrap_or("?");
    log_info!(
        "Bot @{} sẵn sàng · {} thẻ · AI {} · admin {}",
        username,
        state.cards.len(),
        if state.ai.api_key.is_some() { "bật" } else { "tắt (dùng AI nội bộ)" },
        if state.admin_chat_id.is_some() { "đã cấu hình" } else { "chưa cấu hình" }
    );
    let _ = tg_call(token, "deleteWebhook", json!({"drop_pending_updates": false}));
    // Xoá menu lệnh `/` và nút WebApp mặc định nếu từng cài trước đó.
    let _ = tg_call(token, "deleteMyCommands", json!({}));
    let _ = tg_call(token, "setChatMenuButton", json!({"menu_button": {"type": "default"}}));
    let mut limiter = RateLimiter::from_env();
    let mut cleared_menu: HashSet<i64> = HashSet::new();
    let mut offset: i64 = state.telegram_offset;
    let mut backoff = 1u64;
    loop {
        let body = json!({"timeout": 25, "offset": offset, "allowed_updates": ["message", "edited_message", "callback_query"]});
        let result = poll_agent()
            .post(&api_url(token, "getUpdates"))
            .send_json(body)
            .map_err(|e| match e {
                ureq::Error::Status(409, _) => anyhow!("409: có một phiên bot khác đang chạy cùng token"),
                other => anyhow!("{}", describe_error(other)),
            })
            .and_then(|r| r.into_json::<Value>().map_err(|e| anyhow!("{}", e)));
        let value = match result {
            Ok(v) => {
                backoff = 1;
                v
            }
            Err(e) => {
                log_warn!("getUpdates lỗi: {} (thử lại sau {}s)", e, backoff);
                std::thread::sleep(Duration::from_secs(backoff));
                backoff = (backoff * 2).min(60);
                continue;
            }
        };
        let updates = value.get("result").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        for update in updates {
            let id = update.get("update_id").and_then(|v| v.as_i64());
            // Một tin lỗi (panic) không được làm sập cả bot.
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                process_update(state, token, &update, &mut limiter, &mut cleared_menu)
            }));
            if outcome.is_err() {
                log_error!("lỗi nội bộ khi xử lý update {:?}, bỏ qua", id);
            }
            if let Some(id) = id {
                offset = id + 1;
                state.telegram_offset = offset;
                // Lưu offset SAU khi xử lý: nếu bị kill giữa chừng thì tin được xử lý lại thay vì mất.
                if let Err(e) = save_telegram_offset(state) {
                    log_warn!("không lưu được offset: {}", e);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sample_card;

    #[test]
    fn rate_limiter_sliding_window() {
        let mut rl = RateLimiter::new(3, 60);
        assert_eq!(rl.check(1, 100), RateDecision::Allowed);
        assert_eq!(rl.check(1, 101), RateDecision::Allowed);
        assert_eq!(rl.check(1, 102), RateDecision::Allowed);
        assert_eq!(rl.check(1, 103), RateDecision::Limited { first: true });
        assert_eq!(rl.check(1, 104), RateDecision::Limited { first: false });
        // Chat khác không bị ảnh hưởng.
        assert_eq!(rl.check(2, 104), RateDecision::Allowed);
        // Sau cửa sổ 60s thì được lại.
        assert_eq!(rl.check(1, 170), RateDecision::Allowed);
    }

    #[test]
    fn rate_limiter_zero_disables() {
        let mut rl = RateLimiter::new(0, 60);
        for i in 0..100 {
            assert_eq!(rl.check(1, i), RateDecision::Allowed);
        }
    }

    #[test]
    fn split_message_respects_limit_and_lines() {
        let text = (0..50).map(|i| format!("dòng {} {}", i, "x".repeat(40))).collect::<Vec<_>>().join("\n");
        let parts = split_message(&text, 200);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= 200));
        assert_eq!(parts.join("\n"), text);
    }

    #[test]
    fn split_message_hard_splits_long_line() {
        let text = "é".repeat(1000);
        let parts = split_message(&text, 300);
        assert!(parts.iter().all(|p| p.chars().count() <= 300));
        assert_eq!(parts.concat(), text);
        assert_eq!(split_message("", 100), vec!["…".to_string()]);
    }

    #[test]
    fn keyboard_lists_cards_in_reply_with_fav_state() {
        let state = State::for_test(vec![sample_card()], HashMap::new());
        let reply = "### ⚽ **Test** (BDR) — `OVR 123`\n> Chốt: ...";
        let kb = keyboard_for_reply(&state, 5, reply).expect("keyboard");
        let row = &kb["inline_keyboard"][0];
        assert_eq!(row[0]["callback_data"], "fav:test-st");
        assert_eq!(row[1]["callback_data"], "an:test-st");
        add_favorite(&state.conn, 5, "test-st").unwrap();
        let kb = keyboard_for_reply(&state, 5, reply).unwrap();
        assert_eq!(kb["inline_keyboard"][0][0]["callback_data"], "unfav:test-st");
        assert!(keyboard_for_reply(&state, 5, "chào bạn").is_none());
    }

    #[test]
    fn keyboard_skips_cards_with_oversized_callback_data() {
        let mut c = sample_card();
        c.id = "x".repeat(80);
        let state = State::for_test(vec![c], HashMap::new());
        assert!(keyboard_for_reply(&state, 1, "Test (BDR)").is_none());
    }

    #[test]
    fn callbacks_parse() {
        assert!(matches!(parse_callback("fav:abc"), Some(CallbackAction::Favorite("abc"))));
        assert!(matches!(parse_callback("an:a:b"), Some(CallbackAction::Analyze("a:b"))));
        assert!(parse_callback("zzz:abc").is_none());
        assert!(parse_callback("nocolon").is_none());
    }

    #[test]
    fn extracts_photo_document_and_replied_image() {
        let photo_msg =
            json!({"photo": [{"file_id": "small", "file_size": 100}, {"file_id": "big", "file_size": 5000}]});
        assert_eq!(extract_image_source(&photo_msg), Some(("big".to_string(), Some("image/jpeg".to_string()))));

        let img_doc = json!({"document": {"file_id": "doc_png", "mime_type": "image/png"}});
        assert_eq!(extract_image_source(&img_doc), Some(("doc_png".to_string(), Some("image/png".to_string()))));

        let pdf_doc = json!({"document": {"file_id": "doc_pdf", "mime_type": "application/pdf"}});
        assert_eq!(extract_image_source(&pdf_doc), None);

        let reply_msg = json!({
            "text": "phân tích ảnh trên giúp mình",
            "reply_to_message": {"photo": [{"file_id": "old_pic", "file_size": 2000}]}
        });
        assert_eq!(extract_image_source(&reply_msg), Some(("old_pic".to_string(), Some("image/jpeg".to_string()))));
    }

    #[test]
    fn detects_image_mime_from_magic_bytes() {
        assert_eq!(detect_image_mime(b"\x89PNG\r\n\x1a\nrest", None), "image/png");
        assert_eq!(detect_image_mime(b"RIFF1234WEBPdata", None), "image/webp");
        assert_eq!(detect_image_mime(b"GIF89adata", None), "image/gif");
        assert_eq!(detect_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0], None), "image/jpeg");
        assert_eq!(detect_image_mime(b"unknown", Some("image/png")), "image/png");
        assert_eq!(detect_image_mime(b"unknown", None), "image/jpeg");
    }
}
