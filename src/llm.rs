use crate::answer::{recent_history, retrieved_context};
use crate::http::{describe_error, llm_agent};
use crate::intent::{is_card_question, parse_intent};
use crate::models::*;
use crate::text::{has_any, norm, now_ts, strip_think};
use crate::tools::{ai_tools, execute_ai_tool};
use crate::{log_info, log_warn};
use serde_json::{json, Value};
use std::env;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const MAX_TOOL_ROUNDS: usize = 4;
const MAX_TOOL_RESULT_CHARS: usize = 12_000;
const DEFAULT_MAX_TOKENS: u32 = 4096;
const BREAKER_THRESHOLD: u32 = 3;
const BREAKER_COOLDOWN_SECS: u64 = 60;

const SYSTEM_PROMPT: &str = "Bạn là trợ lý AI trò chuyện trực tiếp bằng tiếng Việt trên Telegram, thân thiện, tự nhiên và có thể xem ảnh. Người dùng không cần dùng lệnh — hãy trả lời mọi câu hỏi, cuộc trò chuyện và ảnh (ảnh chụp màn hình, tài liệu, bài tập, đời thường...) một cách tự nhiên, rõ ràng và đúng trọng tâm.\n\nRiêng khi người dùng hỏi về game FC Mobile (tìm cầu thủ, top thẻ tốt nhất theo vị trí, chỉ số, OVR, PlayStyle, kỹ năng ẩn, so sánh thẻ hoặc ảnh chụp đội hình/thẻ FC Mobile):\n- LUÔN ưu tiên gọi công cụ search_live_players để lấy dữ liệu cầu thủ thật (tool tự gọi RenderZ API trực tiếp hoặc tự lấy từ kho thẻ thật FC Mobile 27 đã đồng bộ trong SQLite nếu API trực tiếp bị chặn). Ví dụ hỏi 'ST tốt nhất hiện tại' → gọi search_live_players với position='ST', limit=6; hỏi về cầu thủ cụ thể như Mbappé, Haaland, Gullit → gọi search_live_players với player_name.\n- Khi người dùng hỏi cụ thể về thẻ ĐÃ XÁC NHẬN còn đổi mảnh ở Garena hoặc ngân sách mảnh đã lưu, gọi search_cards.\n- Chỉ dùng chỉ số, PlayStyle cấp 1/2/3, kỹ năng ẩn, sao, tốc độ, rê, thể chất, đánh đầu, thể lực từ kết quả công cụ trả về; tuyệt đối không tự bịa chỉ số. Nếu công cụ vẫn trả về cards rỗng mới báo chưa tìm thấy.\n- Giá coin (market_price_coins) hay giá mảnh chỉ là tham khảo; còn đổi mảnh được ở Garena hay không chỉ kết luận từ trường garena đã xác nhận.\n- Với câu hỏi đánh giá/so sánh thẻ FC Mobile, trình bày đủ OVR, vị trí, PlayStyle, kỹ năng ẩn, sao kỹ thuật/chân yếu, tốc độ, rê, thể chất, đánh đầu, thể lực và kết thúc bằng Phán.\n\nTelegram hiển thị văn bản thuần: không dùng Markdown (**bold**, tiêu đề #, bảng |---|) hay HTML; dùng gạch đầu dòng đơn giản và trình bày gọn gàng.";

const DEFAULT_IMAGE_PROMPT: &str = "Xem ảnh này và trả lời trực tiếp, tự nhiên bằng tiếng Việt. Nếu là ảnh thẻ hoặc đội hình FC Mobile thì đọc thông tin và phân tích; nếu là ảnh khác (ảnh chụp màn hình, tài liệu, bài tập, đời thường...) thì mô tả, giải thích hoặc trả lời đúng trọng tâm nội dung trong ảnh.";

// Circuit breaker: khi API ngoài lỗi mạng/5xx liên tiếp, tạm bỏ qua để không bắt người dùng chờ timeout cho từng tin.
static FAILURES: AtomicU32 = AtomicU32::new(0);
static DISABLED_UNTIL: AtomicU64 = AtomicU64::new(0);

fn llm_enabled() -> bool {
    now_ts() >= DISABLED_UNTIL.load(Ordering::Relaxed)
}

fn record_success() {
    FAILURES.store(0, Ordering::Relaxed);
}

fn record_failure() {
    let n = FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
    if n >= BREAKER_THRESHOLD {
        FAILURES.store(0, Ordering::Relaxed);
        DISABLED_UNTIL.store(now_ts() + BREAKER_COOLDOWN_SECS, Ordering::Relaxed);
        log_warn!("AI lỗi {} lần liên tiếp, tạm dùng AI nội bộ trong {}s", n, BREAKER_COOLDOWN_SECS);
    }
}

fn is_retryable(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::Status(code, _) => *code == 429 || *code >= 500,
        ureq::Error::Transport(_) => true,
    }
}

fn is_service_failure(e: &ureq::Error) -> bool {
    match e {
        // 400/422 thường do endpoint không hỗ trợ tham số (vd: tools kèm ảnh) → cho fallback thử lại mà không đóng circuit breaker.
        ureq::Error::Status(code, _) => *code == 401 || *code == 403 || *code == 429 || *code >= 500,
        ureq::Error::Transport(_) => true,
    }
}

fn configured_max_tokens() -> u32 {
    env::var("AI_MAX_TOKENS")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|v| *v >= 256)
        .unwrap_or(DEFAULT_MAX_TOKENS)
}

fn vision_model(state: &State) -> String {
    env::var("AI_VISION_MODEL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| state.ai.reasoning_model.clone())
}

fn api_keys(state: &State) -> Vec<&str> {
    state
        .ai
        .api_key
        .as_deref()
        .map(|raw| raw.split([',', ';', '\n']).map(str::trim).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

static ACTIVE_KEY_IDX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Gọi chat/completions; nếu cấu hình nhiều key (ngăn cách bằng dấu phẩy) sẽ tự xoay sang key dự phòng khi bị 401/403/429/5xx.
pub fn post_llm(state: &State, body: &Value) -> Option<Value> {
    let keys = api_keys(state);
    if keys.is_empty() {
        return None;
    }
    let url = format!("{}/chat/completions", state.ai.base_url.trim_end_matches('/'));
    let start = ACTIVE_KEY_IDX.load(Ordering::Relaxed) % keys.len();
    let max_attempts = if keys.len() > 1 { keys.len() } else { 2 };
    for attempt in 0..max_attempts {
        let key_idx = (start + attempt) % keys.len();
        let api_key = keys[key_idx];
        let result =
            llm_agent().post(&url).set("Authorization", &format!("Bearer {}", api_key)).send_json(body.clone());
        match result {
            Ok(resp) => match resp.into_json::<Value>() {
                Ok(v) => {
                    ACTIVE_KEY_IDX.store(key_idx, Ordering::Relaxed);
                    record_success();
                    return Some(v);
                }
                Err(e) => {
                    log_warn!("AI trả về JSON lỗi: {}", e);
                    record_failure();
                    return None;
                }
            },
            Err(e) => {
                let service_err = is_service_failure(&e);
                let retry_same_key = keys.len() == 1 && attempt == 0 && is_retryable(&e);
                let try_next_key = keys.len() > 1 && attempt + 1 < keys.len() && service_err;
                log_warn!("AI gọi lỗi (key #{}, lần {}): {}", key_idx + 1, attempt + 1, describe_error(e));
                if try_next_key {
                    ACTIVE_KEY_IDX.store((key_idx + 1) % keys.len(), Ordering::Relaxed);
                    continue;
                }
                if retry_same_key {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    continue;
                }
                if service_err {
                    record_failure();
                }
                return None;
            }
        }
    }
    record_failure();
    None
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn nemotron_thinking_kwargs(model: &str, deep: bool) -> Option<Value> {
    if !model.contains("nemotron-3.5-super-vl") {
        return None;
    }
    let mode = env::var("AI_THINKING_MODE").unwrap_or_else(|_| "auto".to_string()).to_lowercase();
    match mode.as_str() {
        "off" | "none" => Some(json!({"enable_thinking": false})),
        "medium" => Some(json!({"enable_thinking": true, "medium_effort": true})),
        "high" => Some(json!({"enable_thinking": true, "medium_effort": false})),
        _ if deep => Some(json!({"enable_thinking": true, "medium_effort": false})),
        _ => Some(json!({"enable_thinking": true, "medium_effort": true})),
    }
}

fn truncate_chars(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let cut: String = s.chars().take(max).collect();
    format!("{}…[đã cắt bớt]", cut)
}

fn message_content(value: &Value) -> Option<String> {
    let text = value.get("choices")?.get(0)?.get("message")?.get("content")?.as_str()?;
    let cleaned = strip_think(text);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Gọi lại không có `tools` (và tuỳ chọn tắt thinking) — dùng khi endpoint từ chối tool calling
/// (hay gặp khi gửi kèm ảnh) hoặc khi thinking dùng hết `max_tokens`.
fn fallback_plain_call(
    state: &State,
    model: &str,
    base_messages: &[Value],
    text: &str,
    include_card_context: bool,
    deep: bool,
    disable_thinking: bool,
) -> Option<String> {
    if !llm_enabled() {
        return None;
    }
    let mut fallback_messages = base_messages.to_vec();
    if include_card_context {
        fallback_messages.push(json!({
            "role": "user",
            "content": format!("Ngữ cảnh thẻ đã truy xuất:\n{}", retrieved_context(state, text))
        }));
    }
    let mut body = json!({
        "model": model,
        "messages": fallback_messages,
        "max_tokens": configured_max_tokens(),
    });
    if disable_thinking {
        if model.contains("nemotron-3.5-super-vl") {
            body["chat_template_kwargs"] = json!({"enable_thinking": false});
        }
    } else if let Some(kwargs) = nemotron_thinking_kwargs(model, deep) {
        body["chat_template_kwargs"] = kwargs;
    }
    message_content(&post_llm(state, &body)?)
}

pub fn llm_reply_with_image(
    state: &mut State,
    chat_id: i64,
    text: &str,
    image_data_url: Option<&str>,
) -> Option<String> {
    state.ai.api_key.as_ref()?;
    if !llm_enabled() {
        return None;
    }
    let card_q = is_card_question(&state.cards, text);
    let mut messages = vec![json!({"role": "system", "content": SYSTEM_PROMPT})];
    for msg in recent_history(state, chat_id) {
        messages.push(json!({"role": msg.role, "content": msg.content}));
    }
    if let Some(image_url) = image_data_url {
        let prompt = if text.trim().is_empty() { DEFAULT_IMAGE_PROMPT } else { text };
        messages.push(json!({
            "role": "user",
            "content": [
                {"type": "text", "text": prompt},
                {"type": "image_url", "image_url": {"url": image_url}}
            ]
        }));
    } else {
        messages.push(json!({"role": "user", "content": text}));
    }
    // Bản gốc không có tool-call dùng cho fallback.
    let base_messages = messages.clone();
    let intent = parse_intent(state, text);
    let q = norm(text);
    let deep = intent.analyze || intent.compare || has_any(&q, &["phan", "so sanh"]) || image_data_url.is_some();
    let model = if image_data_url.is_some() {
        vision_model(state)
    } else if deep {
        state.ai.reasoning_model.clone()
    } else {
        state.ai.model.clone()
    };
    let max_tokens = configured_max_tokens();

    for round in 0..MAX_TOOL_ROUNDS {
        let mut body = json!({
            "model": model,
            "messages": messages,
            "temperature": 0.6,
            "top_p": 0.95,
            "max_tokens": max_tokens,
            "tools": ai_tools(),
            "tool_choice": "auto",
        });
        if round == MAX_TOOL_ROUNDS - 1 {
            // Vòng cuối: bắt buộc trả lời bằng chữ thay vì gọi thêm công cụ.
            body["tool_choice"] = json!("none");
        }
        let thinking = nemotron_thinking_kwargs(&model, deep);
        if let Some(kwargs) = &thinking {
            body["chat_template_kwargs"] = kwargs.clone();
        }
        let value = match post_llm(state, &body) {
            Some(v) => v,
            None => {
                // Fallback bỏ tools (nhiều endpoint Vision không nhận tools kèm image_url).
                // Chỉ đính kèm ngữ cảnh thẻ khi câu hỏi thực sự về FC Mobile.
                return fallback_plain_call(state, &model, &base_messages, text, card_q, deep, false);
            }
        };
        let message = value.get("choices")?.get(0)?.get("message")?.clone();
        if let Some(tool_calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
            if !tool_calls.is_empty() {
                messages.push(message.clone());
                for call in tool_calls {
                    let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("tool_call");
                    let name = call.get("function").and_then(|f| f.get("name")).and_then(|v| v.as_str()).unwrap_or("");
                    let args_text =
                        call.get("function").and_then(|f| f.get("arguments")).and_then(|v| v.as_str()).unwrap_or("{}");
                    let args: Value = serde_json::from_str(args_text).unwrap_or_else(|_| json!({"query": text}));
                    log_info!("AI gọi công cụ {} (chat {})", name, chat_id);
                    let result = execute_ai_tool(state, name, &args);
                    messages.push(json!({"role": "tool", "tool_call_id": id, "content": truncate_chars(result.to_string(), MAX_TOOL_RESULT_CHARS)}));
                }
                continue;
            }
        }
        if let Some(reply) = message_content(&value) {
            return Some(reply);
        }
        // Nếu model tiêu hết max_tokens cho phần thinking làm content bị rỗng → thử lại với thinking tắt.
        if thinking.as_ref().and_then(|k| k.get("enable_thinking")).and_then(|v| v.as_bool()) == Some(true) {
            log_warn!("AI trả về content rỗng khi bật thinking, thử lại không thinking");
            return fallback_plain_call(state, &model, &base_messages, text, card_q, false, true);
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nemotron_thinking_modes() {
        let medium = nemotron_thinking_kwargs("nvidia/nemotron-3.5-super-vl-120b-a12b", false).expect("medium");
        assert_eq!(medium["enable_thinking"], true);
        assert_eq!(medium["medium_effort"], true);
        let high = nemotron_thinking_kwargs("nvidia/nemotron-3.5-super-vl-120b-a12b", true).expect("high");
        assert_eq!(high["enable_thinking"], true);
        assert_eq!(high["medium_effort"], false);
        assert!(nemotron_thinking_kwargs("meta/llama-3.2-11b-vision-instruct", true).is_none());
    }

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn message_content_strips_think_and_rejects_empty() {
        let v = json!({"choices": [{"message": {"content": "<think>x</think>Xin chào"}}]});
        assert_eq!(message_content(&v).as_deref(), Some("Xin chào"));
        let empty = json!({"choices": [{"message": {"content": "<think>x</think>"}}]});
        assert!(message_content(&empty).is_none());
        let null_content = json!({"choices": [{"message": {"content": null, "reasoning_content": "nghĩ dài..."}}]});
        assert!(message_content(&null_content).is_none());
    }

    #[test]
    fn tool_results_are_truncated() {
        let s = truncate_chars("é".repeat(20_000), 100);
        assert!(s.chars().count() < 120);
        assert!(s.ends_with("[đã cắt bớt]"));
    }
}
