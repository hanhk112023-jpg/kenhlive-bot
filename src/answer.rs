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
    render_ai(state, &cards, &intent)
}

/// Ngữ cảnh thẻ gửi kèm cho LLM khi gọi công cụ thất bại.
pub fn retrieved_context(state: &State, text: &str) -> String {
    let intent = parse_intent(state, text);
    let mut cards = if !intent.mentioned.is_empty() { intent.mentioned.clone() } else { recommend(state, &intent, 6) };
    sort_by_score(&mut cards, &intent);
    if cards.is_empty() {
        return "Không có thẻ phù hợp trong dữ liệu hiện có.".to_string();
    }
    cards.iter().map(|c| format_card(state, c)).collect::<Vec<_>>().join("\n\n")
}

/// Fallback khi không gọi được AI ngoài: dùng history để hiểu câu nối tiếp.
pub fn local_reply(state: &State, chat_id: i64, text: &str, has_image: bool) -> String {
    let q = norm(text);
    let pronoun_followup = is_pronoun_followup(text) && last_mentioned_card(state, chat_id).is_some();
    if !has_image && !is_card_question(&state.cards, text) && !pronoun_followup {
        if has_any(&q, &["xin chao", "chao"]) || q.trim().chars().count() < 3 {
            return help_text();
        }
        return "Mình chưa gọi được AI ngoài lúc này nên phần chat thường đang hạn chế. Bạn hỏi về FC Mobile/thẻ thì mình vẫn lọc bằng dữ liệu nội bộ; khi NVIDIA_API_KEY hoạt động, mình trả lời chat thường và gọi công cụ search thẻ/FCMHub.".to_string();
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
    render_ai(state, &cards, &intent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sample_card;
    use std::collections::HashMap;

    fn state_with_availability() -> State {
        let mut availability = HashMap::new();
        availability.insert("test-st".to_string(), Availability { exchangeable: true, note: "test".to_string() });
        State::for_test(vec![sample_card()], availability)
    }

    #[test]
    fn ai_uses_history_for_pronoun() {
        let mut state = state_with_availability();
        state.history.insert(
            "7".to_string(),
            vec![ChatMessage { role: "assistant".to_string(), content: "Test (BDR) · OVR 123".to_string(), ts: 1 }],
        );
        let text = local_reply(&state, 7, "con do co nen lay khong", false);
        assert!(text.contains("Test (BDR)"));
        assert!(text.contains("Phán:"));
    }

    #[test]
    fn ai_answers_without_commands() {
        let state = state_with_availability();
        let text = ai_answer(&state, "tien dao nao con doi manh duoc, phan tich va phan luon");
        assert!(text.contains("Test (BDR)"));
        assert!(text.contains("Phân tích:"));
        assert!(text.contains("Phán:"));
    }

    #[test]
    fn small_talk_without_card_gets_help() {
        let state = state_with_availability();
        assert!(ai_answer(&state, "xin chào").contains("Cứ nhắn tự nhiên"));
        assert!(local_reply(&state, 1, "hôm nay trời đẹp", false).contains("chưa gọi được AI"));
    }

    #[test]
    fn garena_filter_excludes_unconfirmed() {
        let state = State::for_test(vec![sample_card()], HashMap::new());
        let text = ai_answer(&state, "tien dao nao con doi manh duoc");
        assert!(text.contains("chưa thấy thẻ nào"));
    }
}
