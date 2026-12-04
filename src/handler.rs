use crate::answer::{last_mentioned_card, local_reply};
use crate::db::*;
use crate::fcmhub::{extract_url, import_card_url};
use crate::intent::{is_pronoun_followup, mentioned_cards};
use crate::llm::llm_reply_with_image;
use crate::models::*;
use crate::render::help_text;
use crate::text::{has, has_any, norm};

pub fn ai_reply(state: &mut State, chat_id: i64, text: &str) -> String {
    ai_reply_with_image(state, chat_id, text, None)
}

pub fn ai_reply_with_image(state: &mut State, chat_id: i64, text: &str, image_data_url: Option<&str>) -> String {
    if let Some(reply) = llm_reply_with_image(state, chat_id, text, image_data_url) {
        if !reply.trim().is_empty() {
            return reply;
        }
    }
    local_reply(state, chat_id, text, image_data_url.is_some())
}

/// Xử lý một tin nhắn và ghi vào history (cả tin người dùng lẫn câu trả lời).
pub fn handle_message_media(state: &mut State, chat_id: i64, text: &str, image_data_url: Option<&str>) -> String {
    let reply = handle_message_inner(state, chat_id, text, image_data_url);
    let trimmed = text.trim();
    let user_text = match (image_data_url.is_some(), trimmed.is_empty()) {
        (true, true) => "[ảnh]".to_string(),
        (true, false) => format!("[ảnh] {}", trimmed),
        (false, _) => trimmed.to_string(),
    };
    for (role, content) in [("user", user_text.as_str()), ("assistant", reply.as_str())] {
        if let Err(e) = append_history(state, chat_id, role, content) {
            crate::log_warn!("không lưu được history: {}", e);
        }
    }
    reply
}

pub fn handle_message(state: &mut State, chat_id: i64, text: &str) -> String {
    handle_message_media(state, chat_id, text, None)
}

fn is_chat_id_request(q: &str) -> bool {
    has_any(
        q,
        &["chat id cua minh", "chat id cua toi", "id chat cua minh", "id chat cua toi", "xem chat id", "lay chat id"],
    ) || q.trim() == "chat id"
}

fn is_favorites_action(q: &str) -> bool {
    if !has(q, "yeu thich") {
        return false;
    }
    has_any(
        q,
        &[
            "danh sach yeu thich",
            "xem yeu thich",
            "the yeu thich",
            "so sanh yeu thich",
            "luu",
            "them",
            "danh dau",
            "bo yeu thich",
            "bo khoi yeu thich",
            "xoa yeu thich",
            "xoa khoi yeu thich",
            "huy yeu thich",
            "go yeu thich",
        ],
    )
}

fn handle_message_inner(state: &mut State, chat_id: i64, text: &str, image_data_url: Option<&str>) -> String {
    let text = text.trim();
    if image_data_url.is_some() {
        return ai_reply_with_image(state, chat_id, text, image_data_url);
    }
    if let Some(url) = extract_url(text) {
        let rest = text.replace(&url, "").trim().to_string();
        let import_note = import_from_url(state, &url);
        if rest.is_empty() {
            return import_note;
        }
        // Người dùng gửi link kèm câu hỏi → nhập thẻ rồi trả lời luôn câu hỏi đó.
        let answer = ai_reply(state, chat_id, &rest);
        return format!("{}\n\n{}", import_note, answer);
    }

    // Telegram tự gửi `/start` khi người dùng lần đầu bấm nút bắt đầu chat.
    // Không hỗ trợ lệnh `/` nào khác để người dùng trò chuyện hoàn toàn tự nhiên.
    if text.split_whitespace().next().unwrap_or("").split('@').next() == Some("/start") {
        return help_text();
    }

    let q = norm(text);
    if is_chat_id_request(&q) {
        return format!("Chat ID của bạn là: {}", chat_id);
    }
    if is_favorites_action(&q) {
        return handle_favorites(state, chat_id, text, &q);
    }
    ai_reply(state, chat_id, text)
}

fn import_from_url(state: &mut State, url: &str) -> String {
    match import_card_url(url) {
        Ok(card) => {
            let id = card.id.clone();
            let detail = format!("{} PlayStyle, {} kỹ năng ẩn", card.playstyles.len(), card.traits.len());
            match store_card(state, card) {
                Ok(_) => format!("Mình đã nhập thẻ {} vào dữ liệu ({}).", id, detail),
                Err(e) => format!("Mình đọc được thẻ nhưng lưu lỗi: {}", e),
            }
        }
        Err(e) => format!(
            "Mình chưa nhập được thẻ từ link này: {}. Mình không tự bịa chỉ số còn thiếu.",
            crate::text::redact(&e.to_string())
        ),
    }
}

// ───────────────────────── yêu thích ─────────────────────────

pub fn favorites_list(state: &State, chat_id: i64) -> String {
    let ids = match list_favorites(&state.conn, chat_id) {
        Ok(ids) => ids,
        Err(e) => return format!("Không đọc được danh sách yêu thích: {}", e),
    };
    let cards: Vec<&Card> = ids.iter().filter_map(|id| state.cards.iter().find(|c| &c.id == id)).collect();
    if cards.is_empty() {
        return "Danh sách yêu thích đang trống. Nhắn \"lưu Ronaldo vào yêu thích\" để thêm thẻ.".to_string();
    }
    let mut out = format!("⭐ **Thẻ yêu thích của bạn** ({})\n", cards.len());
    for c in cards {
        out.push_str(&format!("• **{}** ({}) — `OVR {}` · `{}`\n", c.name, c.season, c.ovr, c.position));
    }
    out.push_str("\nNhắn `so sánh yêu thích` để so các thẻ này với nhau.");
    out
}

fn compare_favorites(state: &State, chat_id: i64) -> String {
    let ids = list_favorites(&state.conn, chat_id).unwrap_or_default();
    let cards: Vec<Card> =
        ids.iter().filter_map(|id| state.cards.iter().find(|c| &c.id == id).cloned()).take(4).collect();
    if cards.len() < 2 {
        return "Cần ít nhất 2 thẻ trong danh sách yêu thích để so sánh.".to_string();
    }
    crate::render::render_comparison(&cards)
}

pub fn add_favorite_card(state: &State, chat_id: i64, card: &Card) -> String {
    match add_favorite(&state.conn, chat_id, &card.id) {
        Ok(true) => format!("⭐ Đã lưu {} ({}) vào yêu thích.", card.name, card.season),
        Ok(false) => format!("{} ({}) đã có trong yêu thích rồi.", card.name, card.season),
        Err(e) => format!("Lưu yêu thích lỗi: {}", e),
    }
}

pub fn remove_favorite_card(state: &State, chat_id: i64, card: &Card) -> String {
    match remove_favorite(&state.conn, chat_id, &card.id) {
        Ok(true) => format!("Đã bỏ {} ({}) khỏi yêu thích.", card.name, card.season),
        Ok(false) => format!("{} ({}) không có trong yêu thích.", card.name, card.season),
        Err(e) => format!("Bỏ yêu thích lỗi: {}", e),
    }
}

fn handle_favorites(state: &mut State, chat_id: i64, text: &str, q: &str) -> String {
    if has(q, "so sanh") {
        return compare_favorites(state, chat_id);
    }
    let mut targets = mentioned_cards(&state.cards, q);
    if targets.is_empty() && is_pronoun_followup(text) {
        targets.extend(last_mentioned_card(state, chat_id));
    }
    let wants_remove = has_any(q, &["bo", "xoa", "huy", "go"]);
    let wants_list = has_any(q, &["danh sach", "xem", "list", "cua toi", "nhung the nao"]);
    if targets.is_empty() {
        if wants_list || !has_any(q, &["luu", "them", "danh dau", "bo", "xoa", "huy", "go"]) {
            return favorites_list(state, chat_id);
        }
        return "Bạn nói rõ tên thẻ giúp mình, ví dụ: \"lưu Ronaldo vào yêu thích\".".to_string();
    }
    if wants_list && !wants_remove && !has_any(q, &["luu", "them", "danh dau"]) {
        return favorites_list(state, chat_id);
    }
    targets
        .iter()
        .map(
            |c| {
                if wants_remove {
                    remove_favorite_card(state, chat_id, c)
                } else {
                    add_favorite_card(state, chat_id, c)
                }
            },
        )
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sample_card;
    use std::collections::HashMap;

    fn state() -> State {
        State::for_test(vec![sample_card()], HashMap::new())
    }

    #[test]
    fn favorites_natural_language_flow() {
        let mut s = state();
        assert!(handle_message(&mut s, 5, "danh sách yêu thích").contains("trống"));
        assert!(handle_message(&mut s, 5, "lưu Test vào yêu thích").contains("Đã lưu Test (BDR)"));
        assert!(handle_message(&mut s, 5, "lưu Test vào yêu thích").contains("đã có"));
        let list = handle_message(&mut s, 5, "danh sách yêu thích");
        assert!(list.contains("**Test** (BDR)") && list.contains("OVR 123"), "{}", list);
        assert!(!list.contains("mảnh") && !list.contains("Garena"), "{}", list);
        // Chat khác không thấy.
        assert!(handle_message(&mut s, 6, "danh sách yêu thích").contains("trống"));
        assert!(handle_message(&mut s, 5, "bỏ yêu thích Test").contains("Đã bỏ"));
        assert!(handle_message(&mut s, 5, "xem yêu thích").contains("trống"));
    }

    #[test]
    fn casual_chat_with_yeu_thich_or_xac_nhan_is_not_hijacked() {
        let mut s = state();
        s.admin_chat_id = Some(99);
        // Câu chuyện thường không bị chặn bởi handler yêu thích / xác nhận.
        let r1 = handle_message(&mut s, 5, "món ăn yêu thích của bạn là gì?");
        assert!(!r1.contains("Thẻ yêu thích"), "{}", r1);
        let r2 = handle_message(&mut s, 5, "xác nhận giúp mình câu tiếng Anh này đúng chưa");
        assert!(!r2.contains("ADMIN_CHAT_ID") && !r2.contains("Garena"), "{}", r2);
        let r3 = handle_message(&mut s, 5, "xác nhận Test có đá ST ổn không");
        assert!(!r3.contains("ADMIN_CHAT_ID") && !r3.contains("Chỉ admin"), "{}", r3);
    }

    #[test]
    fn favorites_pronoun_uses_history() {
        let mut s = state();
        handle_message(&mut s, 9, "Test có nên lấy không");
        assert!(handle_message(&mut s, 9, "lưu con đó vào yêu thích").contains("Đã lưu Test"));
    }

    #[test]
    fn compare_favorites_needs_two() {
        let mut s = state();
        handle_message(&mut s, 5, "lưu Test vào yêu thích");
        assert!(handle_message(&mut s, 5, "so sánh yêu thích").contains("ít nhất 2"));
    }

    #[test]
    fn natural_chat_id_and_start_greeting_without_slash_commands() {
        let mut s = state();
        assert!(handle_message(&mut s, 42, "/start").contains("không cần dùng lệnh"));
        assert_eq!(handle_message(&mut s, 42, "chat id của mình là gì"), "Chat ID của bạn là: 42");
        // Không còn các lệnh /id, /help, /favorites.
        assert_ne!(handle_message(&mut s, 42, "/id"), "Chat ID của bạn: 42");
        assert!(!handle_message(&mut s, 42, "/favorites").contains("Thẻ yêu thích"));
    }

    #[test]
    fn history_is_persisted_after_message_and_media() {
        let mut s = state();
        handle_message(&mut s, 3, "Test có nên lấy không");
        assert_eq!(s.history["3"].len(), 2);
        assert_eq!(load_history_db(&s.conn).unwrap()["3"].len(), 2);

        handle_message_media(&mut s, 4, "giải thích ảnh này", Some("data:image/png;base64,AAAA"));
        assert_eq!(s.history["4"][0].content, "[ảnh] giải thích ảnh này");
    }

    #[test]
    fn foreign_url_is_not_imported() {
        let mut s = state();
        let reply = handle_message(&mut s, 1, "https://example.com/players/1/x");
        assert!(!reply.contains("Mình đã nhập thẻ"), "{}", reply);
    }
}
