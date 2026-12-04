use crate::intent::*;
use crate::models::*;
use crate::render::*;
use crate::scoring::*;
use crate::text::{has, has_any, norm};

pub fn recent_history(state: &State, chat_id: i64) -> Vec<ChatMessage> {
    state.history.get(&chat_id.to_string()).cloned().unwrap_or_default()
}

pub fn last_mentioned_card(state: &State, chat_id: i64) -> Option<Card> {
    for msg in recent_history(state, chat_id).iter().rev() {
        let q = norm(&msg.content);
        if let Some(card) = mentioned_cards(&state.cards, &q).into_iter().next() {
            return Some(card);
        }
    }
    None
}

/// Chọn danh sách thẻ sẽ trả lời cho một ý định (dùng chung cho CLI và fallback nội bộ).
pub fn select_cards(state: &State, intent: &Intent, q: &str) -> Vec<Card> {
    let mentioned_only = !intent.mentioned.is_empty();
    // Người dùng hỏi/so sánh/phân tích đúng thẻ đã nêu tên → chỉ trả lời các thẻ đó.
    let about_mentioned = mentioned_only
        && (intent.compare
            || (intent.analyze && intent.mentioned.len() == 1 && !has(q, "thay") && !has(q, "lua chon"))
            || !has_any(q, &["tim", "chon", "tot nhat", "nao"]));
    let mut cards: Vec<Card> = if about_mentioned {
        intent.mentioned.clone()
    } else {
        let mut found = recommend(state, intent, 5);
        for m in &intent.mentioned {
            if !found.iter().any(|c| c.id == m.id) {
                found.push(m.clone());
            }
        }
        found
    };
    sort_by_score(&mut cards, intent);
    cards.truncate(6);
    cards
}

/// Trả lời hoàn toàn bằng logic nội bộ, không history.
pub fn ai_answer(state: &State, text: &str) -> String {
    let intent = parse_intent(state, text);
    let q = norm(text);
    if has_any(&q, &["xin chao", "chao"]) || q.trim().chars().count() < 3 {
        return help_text();
    }
    let cards = select_cards(state, &intent, &q);
    render_ai(&cards, &intent)
}

/// Ngữ cảnh thẻ gửi kèm cho LLM khi gọi công cụ thất bại.
pub fn retrieved_context(state: &State, text: &str) -> String {
    let intent = parse_intent(state, text);
    let mut cards = if !intent.mentioned.is_empty() { intent.mentioned.clone() } else { recommend(state, &intent, 6) };
    sort_by_score(&mut cards, &intent);
    if cards.is_empty() {
        return "Không có thẻ phù hợp trong dữ liệu hiện có.".to_string();
    }
    cards.iter().map(format_card).collect::<Vec<_>>().join("\n\n")
}

/// Fallback khi không gọi được AI ngoài: dùng history để hiểu câu nối tiếp.
pub fn local_reply(state: &State, chat_id: i64, text: &str, has_image: bool) -> String {
    if has_image {
        return if state.ai.api_key.is_none() {
            "Để mình đọc và trả lời về ảnh, bạn cần cấu hình NVIDIA_API_KEY (hoặc AI_API_KEY) cho bot trước nhé."
                .to_string()
        } else {
            "Hiện mình chưa kết nối được tới AI đọc ảnh (có thể mạng/API đang bận). Bạn thử gửi lại sau chút nữa nhé."
                .to_string()
        };
    }
    let q = norm(text);
    let pronoun_followup = is_pronoun_followup(text) && last_mentioned_card(state, chat_id).is_some();
    if !is_card_question(&state.cards, text) && !pronoun_followup {
        if has_any(&q, &["xin chao", "chao"]) || q.trim().chars().count() < 3 {
            return help_text();
        }
        return if state.ai.api_key.is_none() {
            "Bot chưa cấu hình NVIDIA_API_KEY (hoặc AI_API_KEY) nên chưa thể trò chuyện AI trực tiếp. Hiện mình chỉ trả lời câu hỏi về thẻ FC Mobile từ dữ liệu nội bộ.".to_string()
        } else {
            "Hiện AI ngoài đang tạm không phản hồi nên mình chưa trả lời câu này được. Bạn thử nhắn lại sau chút nữa nhé (câu hỏi thẻ FC Mobile mình vẫn trả lời ngay từ dữ liệu nội bộ).".to_string()
        };
    }
    let mut intent = parse_intent(state, text);
    if intent.mentioned.is_empty() && is_pronoun_followup(text) {
        if let Some(card) = last_mentioned_card(state, chat_id) {
            intent.position = Some(card.position.clone());
            intent.mentioned = vec![card];
            intent.analyze = true;
        }
    }
    if intent.compare && intent.mentioned.len() == 1 {
        if let Some(card) = last_mentioned_card(state, chat_id) {
            if !intent.mentioned.iter().any(|c| c.id == card.id) {
                intent.mentioned.push(card);
            }
        }
    }
    let cards = select_cards(state, &intent, &q);
    render_ai(&cards, &intent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sample_card;
    use std::collections::HashMap;

    fn sample_state() -> State {
        State::for_test(vec![sample_card()], HashMap::new())
    }

    #[test]
    fn ai_uses_history_for_pronoun() {
        let mut state = sample_state();
        state.history.insert(
            "7".to_string(),
            vec![ChatMessage { role: "assistant".to_string(), content: "Test (BDR) · OVR 123".to_string(), ts: 1 }],
        );
        let text = local_reply(&state, 7, "con do co nen lay khong", false);
        assert!(text.contains("**Test** (BDR)"), "{}", text);
        assert!(text.contains("Chốt:"), "{}", text);
    }

    #[test]
    fn ai_answers_without_commands() {
        let state = sample_state();
        let text = ai_answer(&state, "tien dao nao ngon nhat, phan tich va chot luon");
        assert!(text.contains("**Test** (BDR)"), "{}", text);
        assert!(text.contains("Phân tích nhanh"), "{}", text);
        assert!(text.contains("Chốt:"), "{}", text);
        assert!(!text.contains("mảnh") && !text.contains("Garena"), "{}", text);
    }

    #[test]
    fn small_talk_without_card_gets_help() {
        let state = sample_state();
        assert!(ai_answer(&state, "xin chào").contains("không cần dùng lệnh"));
        assert!(local_reply(&state, 1, "hôm nay trời đẹp", false).contains("NVIDIA_API_KEY"));
    }

    #[test]
    fn image_without_ai_reports_clearly() {
        let mut state = sample_state();
        let no_key = local_reply(&state, 1, "", true);
        assert!(no_key.contains("NVIDIA_API_KEY"));
        assert!(!no_key.contains("Test"));
        state.ai.api_key = Some("k".to_string());
        let api_down = local_reply(&state, 1, "đây là ảnh gì", true);
        assert!(api_down.contains("AI đọc ảnh"));
        assert!(!api_down.contains("Test"));
    }
}
