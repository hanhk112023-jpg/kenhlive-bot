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
const BREAKER_THRESHOLD: u32 = 3;
const BREAKER_COOLDOWN_SECS: u64 = 60;

const SYSTEM_PROMPT: &str = "Bạn là trợ lý Telegram tiếng Việt. Chat thường thì trả lời trực tiếp, ngắn gọn và tự nhiên. Nếu câu hỏi về FC Mobile, thẻ, cầu thủ, FCMHub, Garena, OVR, mảnh, PlayStyle hoặc ảnh chụp thẻ, bạn bắt buộc dùng công cụ: gọi search_cards trước để lấy dữ liệu SQLite; nếu kết quả thiếu thẻ cần hỏi hoặc người dùng đưa link/tên chưa có, gọi search_fcmhub để đọc trang FCMHub VN công khai rồi dùng kết quả import. FCMHub không có API công khai đã xác nhận, nên search_fcmhub là công cụ đọc web công khai, có thể lỗi hoặc bị chặn; khi tool lỗi phải nói chưa lấy được và không bịa chỉ số. Chỉ dùng dữ liệu từ tool cho chỉ số, PlayStyle cấp 1/2/3, kỹ năng ẩn, sao, tốc độ, rê, thể chất, đánh đầu, thể lực. Giá mảnh là tham khảo; còn đổi mảnh được hay không chỉ kết luận từ trường garena đã xác nhận. Với câu hỏi thẻ, trình bày đủ OVR, mảnh, PlayStyle, kỹ năng ẩn, sao, tốc độ, rê, thể chất, đánh đầu, thể lực và kết thúc bằng Phán. Telegram chỉ hiển thị văn bản thuần: không dùng Markdown/HTML, bảng hay tiêu đề #; dùng gạch đầu dòng đơn giản và giữ câu trả lời dưới khoảng 3000 ký tự. Người dùng có thể lưu thẻ bằng cách nhắn \"lưu <tên thẻ> vào yêu thích\" hoặc xem \"danh sách yêu thích\".";

// Circuit breaker: khi API ngoài lỗi liên tiếp, tạm bỏ qua AI để không bắt người dùng chờ timeout cho từng tin.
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

/// Gọi chat/completions, thử lại 1 lần với lỗi tạm thời. Ghi log lý do lỗi (đã che API key).
pub fn post_llm(state: &State, body: &Value) -> Option<Value> {
    let api_key = state.ai.api_key.as_ref()?;
    let url = format!("{}/chat/completions", state.ai.base_url.trim_end_matches('/'));
    for attempt in 0..2 {
        let result =
            llm_agent().post(&url).set("Authorization", &format!("Bearer {}", api_key)).send_json(body.clone());
        match result {
            Ok(resp) => match resp.into_json::<Value>() {
                Ok(v) => {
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
                let retry = attempt == 0 && is_retryable(&e);
                log_warn!("AI gọi lỗi (lần {}): {}", attempt + 1, describe_error(e));
                if retry {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    continue;
                }
                record_failure();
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
    let card_q = image_data_url.is_some() || is_card_question(&state.cards, text);
    let mut messages = vec![json!({"role": "system", "content": SYSTEM_PROMPT})];
    for msg in recent_history(state, chat_id) {
        messages.push(json!({"role": msg.role, "content": msg.content}));
    }
    if let Some(image_url) = image_data_url {
        messages.push(json!({
            "role": "user",
            "content": [
                {"type": "text", "text": if text.trim().is_empty() { "Đọc ảnh này. Nếu là thẻ FC Mobile, trích xuất thông tin và phân tích; nếu không phải thẻ, mô tả ngắn." } else { text }},
                {"type": "image_url", "image_url": {"url": image_url}}
            ]
        }));
    } else {
        messages.push(json!({"role": "user", "content": text}));
    }
    // Bản không có tool-call dùng cho fallback.
    let base_messages = messages.clone();
    let intent = parse_intent(state, text);
    let q = norm(text);
    let deep = intent.analyze || intent.compare || has_any(&q, &["phan", "so sanh"]) || image_data_url.is_some();
    let model = if deep { state.ai.reasoning_model.clone() } else { state.ai.model.clone() };
    for round in 0..MAX_TOOL_ROUNDS {
        let mut body = json!({"model": model, "messages": messages, "temperature": 0.6, "top_p": 0.95, "max_tokens": 1400, "tools": ai_tools(), "tool_choice": "auto"});
        if round == 0 && card_q && image_data_url.is_none() {
            body["tool_choice"] = json!({"type": "function", "function": {"name": "search_cards"}});
        }
        if round == MAX_TOOL_ROUNDS - 1 {
            // Vòng cuối: bắt buộc trả lời bằng chữ thay vì gọi thêm công cụ.
            body["tool_choice"] = json!("none");
        }
        if let Some(kwargs) = nemotron_thinking_kwargs(&model, deep) {
            body["chat_template_kwargs"] = kwargs;
        }
        let value = match post_llm(state, &body) {
            Some(v) => v,
            None => {
                if !llm_enabled() {
                    return None;
                }
                let mut fallback_messages = base_messages.clone();
                fallback_messages.push(json!({"role": "user", "content": format!("Ngữ cảnh thẻ đã truy xuất:\n{}", retrieved_context(state, text))}));
                let mut fallback_body = json!({"model": model, "messages": fallback_messages, "temperature": 0.6, "top_p": 0.95, "max_tokens": 1400});
                if let Some(kwargs) = nemotron_thinking_kwargs(&model, deep) {
                    fallback_body["chat_template_kwargs"] = kwargs;
                }
                return message_content(&post_llm(state, &fallback_body)?);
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
        return message_content(&value);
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
    }

    #[test]
    fn tool_results_are_truncated() {
        let s = truncate_chars("é".repeat(20_000), 100);
        assert!(s.chars().count() < 120);
        assert!(s.ends_with("[đã cắt bớt]"));
    }
}
