use crate::db::store_card;
use crate::fcmhub::*;
use crate::intent::*;
use crate::models::*;
use crate::render::format_card;
use crate::scoring::*;
use crate::text::{fold, has_any, norm};
use serde_json::{json, Value};

pub fn card_tool_json(state: &State, card: &Card, intent: &Intent) -> Value {
    json!({
        "id": card.id,
        "name": card.name,
        "season": card.season,
        "position": card.position,
        "alt_positions": card.alt_positions,
        "ovr": card.ovr,
        "shards_reference_only": card.shards,
        "playstyles": card.playstyles.iter().map(|p| json!({"name": p.name, "level": p.level})).collect::<Vec<_>>(),
        "hidden_skills": card.traits,
        "skill_moves": card.skill_moves,
        "weak_foot": card.weak_foot,
        "stats": {"pace": card.stats.pace, "shooting": card.stats.shooting, "passing": card.stats.passing, "dribbling": card.stats.dribbling, "defending": card.stats.defending, "physical": card.stats.physical, "heading": card.substats.heading, "stamina": card.substats.stamina},
        "score": score_ai(card, intent),
        "garena": state.availability.get(&card.id).map(|a| json!({"exchangeable": a.exchangeable, "note": a.note})).unwrap_or_else(|| json!({"exchangeable": null, "note": "chưa xác nhận ở Garena"})),
        "formatted": format_card(state, card),
        "source_url": card.source_url,
        "data_source": card.data_source
    })
}

pub fn search_cards_tool(state: &State, args: &Value) -> Value {
    let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let mut intent = parse_intent(state, query);
    if let Some(pos) = args.get("position").and_then(|v| v.as_str()) {
        if !pos.trim().is_empty() {
            intent.position = Some(pos.trim().to_uppercase());
        }
    }
    if let Some(v) = args.get("min_ovr").and_then(|v| v.as_i64()) {
        intent.min_ovr = Some(v as i32);
    }
    if let Some(v) = args.get("max_ovr").and_then(|v| v.as_i64()) {
        intent.max_ovr = Some(v as i32);
    }
    if let Some(v) = args.get("max_shards").and_then(|v| v.as_i64()) {
        intent.max_shards = Some(v);
    }
    if let Some(v) = args.get("garena_only").and_then(|v| v.as_bool()) {
        intent.garena_only = v;
    }
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(6).clamp(1, 10) as usize;
    let q = norm(query);
    let mut cards = if !intent.mentioned.is_empty() && !has_any(&q, &["tim", "chon"]) {
        intent.mentioned.clone()
    } else {
        recommend(state, &intent, limit)
    };
    for m in &intent.mentioned {
        if !cards.iter().any(|c| c.id == m.id) {
            cards.push(m.clone());
        }
    }
    sort_by_score(&mut cards, &intent);
    cards.truncate(limit);
    json!({
        "ok": true,
        "source": "local_sqlite",
        "query": query,
        "position": intent.position,
        "min_ovr": intent.min_ovr,
        "max_ovr": intent.max_ovr,
        "max_shards": intent.max_shards,
        "garena_only": intent.garena_only,
        "cards": cards.iter().map(|c| card_tool_json(state, c, &intent)).collect::<Vec<_>>(),
        "note": "Giá mảnh là tham khảo. Trạng thái còn đổi mảnh được chỉ lấy từ trường garena đã xác nhận, không suy từ FCMHub."
    })
}

pub fn search_fcmhub_tool(state: &mut State, args: &Value) -> Value {
    let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(3).clamp(1, 5) as usize;
    let direct_url =
        args.get("url").and_then(|v| v.as_str()).filter(|u| is_fcmhub_player_url(u)).map(|u| u.to_string());
    let (url, links) = if let Some(url) = direct_url {
        (url.clone(), vec![url])
    } else {
        let intent = parse_intent(state, query);
        let position = args
            .get("position")
            .and_then(|v| v.as_str())
            .map(|v| v.trim().to_uppercase())
            .filter(|v| !v.is_empty())
            .or(intent.position.clone());
        let min_ovr = args.get("min_ovr").and_then(|v| v.as_i64()).map(|v| v as i32).or(intent.min_ovr);
        let url = fcmhub_search_url(query, position.as_deref(), min_ovr, intent.max_ovr);
        match fetch_player_links(&url) {
            Ok(links) => (url, links),
            Err(e) => {
                return json!({"ok": false, "source": "fcmhub_web", "url": url, "error": crate::text::redact(&e.to_string()), "note": "Không lấy được FCMHub lúc này. Không bịa chỉ số."});
            }
        }
    };
    if links.is_empty() {
        return json!({"ok": false, "source": "fcmhub_web", "url": url, "error": "không thấy link thẻ trong trang kết quả", "note": "FCMHub không có API công khai đã xác nhận; công cụ này đọc trang web công khai và có thể bị chặn."});
    }
    let mut imported = Vec::new();
    let mut errors = Vec::new();
    for link in links.iter().take(limit) {
        match import_card_url(link) {
            Ok(card) => {
                let id = card.id.clone();
                match store_card(state, card) {
                    Ok(_) => imported.push(id),
                    Err(e) => errors.push(json!({"url": link, "error": format!("lưu lỗi: {}", e)})),
                }
            }
            Err(e) => errors.push(json!({"url": link, "error": crate::text::redact(&e.to_string())})),
        }
    }
    let intent = parse_intent(state, query);
    let cards: Vec<Card> = state.cards.iter().filter(|c| imported.contains(&c.id)).cloned().collect();
    json!({
        "ok": !cards.is_empty(),
        "source": "fcmhub_web_import",
        "url": url,
        "imported_ids": imported,
        "errors": errors,
        "cards": cards.iter().map(|c| card_tool_json(state, c, &intent)).collect::<Vec<_>>(),
        "note": "Dữ liệu FCMHub là tham khảo. Garena exchangeability không suy từ FCMHub."
    })
}

pub fn execute_ai_tool(state: &mut State, name: &str, args: &Value) -> Value {
    match name {
        "search_cards" => search_cards_tool(state, args),
        "search_fcmhub" => search_fcmhub_tool(state, args),
        "get_card" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let q = norm(query);
            let intent = parse_intent(state, query);
            let cards: Vec<Card> = state
                .cards
                .iter()
                .filter(|c| {
                    crate::text::has(&q, &c.name) || crate::text::has(&q, &c.id) || fold(&c.id) == fold(query.trim())
                })
                .cloned()
                .collect();
            json!({"ok": !cards.is_empty(), "source": "local_sqlite", "cards": cards.iter().map(|c| card_tool_json(state, c, &intent)).collect::<Vec<_>>()})
        }
        _ => json!({"ok": false, "error": "unknown tool"}),
    }
}

pub fn ai_tools() -> Value {
    json!([
        {"type": "function", "function": {"name": "search_cards", "description": "Tìm thẻ trong SQLite nội bộ theo câu hỏi, vị trí, khoảng OVR, ngân sách mảnh và trạng thái Garena đã xác nhận. Luôn gọi trước khi trả lời về thẻ/cầu thủ.", "parameters": {"type": "object", "properties": {"query": {"type": "string"}, "position": {"type": "string"}, "min_ovr": {"type": "integer"}, "max_ovr": {"type": "integer"}, "max_shards": {"type": "integer"}, "garena_only": {"type": "boolean"}, "limit": {"type": "integer"}}, "required": ["query"]}}},
        {"type": "function", "function": {"name": "search_fcmhub", "description": "Đọc trang FCMHub VN công khai để tìm/import thẻ khi SQLite thiếu dữ liệu. FCMHub không có API công khai đã xác nhận; kết quả chỉ là tham khảo và Garena phải xác nhận riêng.", "parameters": {"type": "object", "properties": {"query": {"type": "string"}, "position": {"type": "string"}, "min_ovr": {"type": "integer"}, "url": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["query"]}}},
        {"type": "function", "function": {"name": "get_card", "description": "Lấy chi tiết một thẻ đã có trong SQLite theo tên hoặc id.", "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}}}
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sample_card;
    use std::collections::HashMap;

    #[test]
    fn search_cards_tool_returns_card_json() {
        let state = State::for_test(vec![sample_card()], HashMap::new());
        let value = search_cards_tool(&state, &json!({"query": "tim ST 123", "position": "ST", "min_ovr": 123}));
        assert_eq!(value["ok"], true);
        assert_eq!(value["cards"][0]["name"], "Test");
        assert_eq!(value["cards"][0]["playstyles"][0]["level"], 2);
    }

    #[test]
    fn get_card_by_name_and_unknown_tool() {
        let mut state = State::for_test(vec![sample_card()], HashMap::new());
        let v = execute_ai_tool(&mut state, "get_card", &json!({"query": "Test BDR"}));
        assert_eq!(v["ok"], true);
        let v = execute_ai_tool(&mut state, "get_card", &json!({"query": "Nobody"}));
        assert_eq!(v["ok"], false);
        assert_eq!(execute_ai_tool(&mut state, "nope", &json!({}))["ok"], false);
    }
}
