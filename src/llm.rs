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
const DEFAULT_MAX_TOKENS: u32 = 8192;
const BREAKER_THRESHOLD: u32 = 3;
const BREAKER_COOLDOWN_SECS: u64 = 60;

const SYSTEM_PROMPT: &str = "Bạn là trợ lý AI tiếng Việt trên Telegram, thân thiện, súc tích và có thể xem ảnh. Người dùng nhắn trực tiếp không cần lệnh — hãy trả lời mọi câu hỏi, cuộc trò chuyện và ảnh một cách tự nhiên, rõ ràng và đúng trọng tâm.\n\n\
Khi tư vấn về game FC Mobile (bản Quốc tế / Global):\n\
- CHỈ phân tích cầu thủ (OVR, vị trí chính/phụ, PlayStyle cấp 1/2/3, kỹ năng ẩn, sao kỹ thuật/chân yếu, các chỉ số Tốc độ/Sút/Chuyền/Rê bóng/Phòng ngự/Thể chất/Đánh đầu/Thể lực, điểm mạnh/yếu và vai trò trong sơ đồ). Tuyệt đối KHÔNG nhắc đến mảnh đổi, giá mảnh, ngân sách mảnh hay server Garena.\n\
- Hỏi top cầu thủ ngon/meta nhất theo vị trí hoặc tầm trung/giá rẻ (vd 'ST ngon nhất hiện tại'): gọi `get_power_rankings` (nguồn live fcmobileforum.com), có thể gọi thêm `search_live_players` để đối chiếu chỉ số.\n\
- Tìm cầu thủ cụ thể hoặc kiểm tra vị trí phụ/chỉ số: gọi `search_live_players` (kết hợp fcmobileforum.com + RenderZ + kho đã đồng bộ).\n\
- Hỏi mã quà tặng / giftcode / redeem code: gọi `get_redeem_codes`.\n\
- Tuyệt đối không bịa chỉ số, PlayStyle hay kỹ năng ẩn không có trong dữ liệu công cụ.\n\n\
Quy tắc đọc ảnh đội hình / thẻ FC Mobile:\n\
- Ảnh đầu là toàn cảnh, các ảnh tiếp theo (nếu có) là ảnh phóng to từng vùng 2×2. Luôn đọc tên sơ đồ ở cột bên trái trước (vd `4-3-3 Cầm Nhịp` = 1 `GK` + 4 hậu vệ `LB-CB-CB-RB` + 3 tiền vệ `CM-CDM-CM` + 3 tiền đạo `LW-ST-RW`) và khớp đủ đúng 11 ô sân theo sơ đồ.\n\
- Nhớ rõ bố cục sân FC Mobile: thẻ thấp nhất chính giữa dưới cùng LUÔN là ô thủ môn (`GK`), ngay phía trên là hàng hậu vệ (`LB – CB – CB – RB`), tiếp đến tuyến giữa, trên cùng là hàng công. Không bao giờ nhầm thẻ ở ô `GK` dưới cùng thành `CB` hay bảo đội thiếu thủ môn khi ô `GK` vẫn có cầu thủ.\n\
- Soi kỹ ảnh phóng to để đọc TỪNG CHỮ CÁI tên cầu thủ và số OVR; KHÔNG đoán mò tên theo ngoại hình, áo đấu hay quốc tịch. Nếu tên nào quá mờ thì ghi rõ chưa đọc rõ tên.\n\
- Phân biệt rõ Ô VỊ TRÍ TRÊN SÂN (nhãn xanh/vàng nhỏ ngay dưới đáy thẻ) với VỊ TRÍ GỐC TRÊN THẺ (chữ nhỏ dưới số OVR ở góc trái thẻ): ví dụ thẻ góc trái `127 LM` đứng ở ô `LB` là cầu thủ `LM` đang đá vị trí `LB`; thẻ góc trái `125 LW` đứng ở ô `ST` là cầu thủ `LW` đang đá vị trí `ST`.\n\
- Phân biệt OVR ĐÃ NÂNG HẠNG trong ảnh đội hình (Rank vàng lv30 cộng tối đa +5 OVR so với gốc) với OVR GỐC (Base OVR) trong kết quả công cụ/bảng xếp hạng — không nhầm lẫn hai số này khi khuyên nâng cấp.\n\
- Luôn gọi `search_live_players` cho các cầu thủ đá lệch vị trí gốc hoặc tên đọc hơi mờ (vd `Zerberto`, `Kompaniy`, `Olise`, `Mbappe`) để lấy tên chuẩn, vị trí phụ `alt_positions` và chỉ số thật trước khi đánh giá; sau đó gọi `get_power_rankings` cho đúng vị trí thực sự yếu/cần nâng cấp nhất.\n\n\
Quy tắc trình bày đẹp, dễ đọc trên điện thoại Telegram:\n\
- Không dùng bảng Markdown `|---|`.\n\
- Chia mục rõ bằng tiêu đề ngắn có emoji và `**in đậm**`.\n\
- Dùng gạch đầu dòng ngắn gọn (1–2 dòng mỗi ý), dùng `` `code` `` cho OVR, vị trí hoặc mã code, và dùng `> ...` cho phần chốt/khuyến nghị cuối bài.\n\
- Viết thuần tiếng Việt chuẩn chính tả (ví dụ `4-3-3 Cầm Nhịp`), không lẫn từ ngoại ngữ thừa.";

const DEFAULT_IMAGE_PROMPT: &str = "Hãy xem ảnh này (gồm ảnh toàn cảnh và các ảnh phóng to chi tiết) rồi trả lời trực tiếp, súc tích bằng tiếng Việt. Nếu là ảnh đội hình hoặc thẻ FC Mobile bản quốc tế: đọc sơ đồ bên trái, khớp đủ 11 ô sân từ GK -> hậu vệ -> tiền vệ -> tiền đạo, đọc chính xác từng thẻ (không đoán mò tên bị mờ), gọi công cụ kiểm tra tên chuẩn/vị trí phụ/chỉ số thật rồi phân tích điểm mạnh, vị trí yếu cần nâng cấp và gợi ý thay thế phù hợp (không nhắc mảnh đổi hay Garena).";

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
        let tiles = crate::vision::prepare_vision_images_from_data_url(image_url);
        let mut parts = vec![json!({"type": "text", "text": prompt})];
        for tile in tiles {
            parts.push(json!({"type": "text", "text": tile.label}));
            parts.push(json!({"type": "image_url", "image_url": {"url": tile.data_url}}));
        }
        messages.push(json!({"role": "user", "content": parts}));
    } else {
        messages.push(json!({"role": "user", "content": text}));
    }
    // Bản gốc không có tool-call dùng cho fallback.
    let base_messages = messages.clone();
    let intent = parse_intent(state, text);
    let q = norm(text);
    // Ảnh dùng medium_effort để vừa chính xác qua 4 mảnh zoom vừa không bị cạn token/timeout.
    let deep = image_data_url.is_none() && (intent.analyze || intent.compare || has_any(&q, &["phan", "so sanh"]));
    let temp = if image_data_url.is_some() { 0.1 } else { 0.5 };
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
            "temperature": temp,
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
        // Nếu thinking dùng hết max_tokens làm content rỗng: thử tăng max_tokens trước rồi mới tắt thinking.
        if thinking.as_ref().and_then(|k| k.get("enable_thinking")).and_then(|v| v.as_bool()) == Some(true) {
            log_warn!("AI trả về content rỗng khi bật thinking, thử tăng max_tokens trước khi tắt thinking");
            let mut retry_body = json!({
                "model": model,
                "messages": messages,
                "temperature": temp,
                "top_p": 0.95,
                "max_tokens": (max_tokens * 3 / 2).min(12_288),
                "tool_choice": "none",
            });
            if model.contains("nemotron-3.5-super-vl") {
                retry_body["chat_template_kwargs"] = json!({"enable_thinking": true, "medium_effort": true});
            }
            if let Some(reply) = post_llm(state, &retry_body).and_then(|v| message_content(&v)) {
                return Some(reply);
            }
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
