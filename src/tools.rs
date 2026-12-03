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
        "note": "Dữ liệu FCMHub là tham khảo. Nếu FCMHub bị chặn, hãy gọi search_live_players để tìm dữ liệu trực tiếp từ RenderZ API."
    })
}

fn fallback_sqlite_search(
    state: &State,
    player_name: Option<&str>,
    position: Option<&str>,
    min_ovr: Option<i32>,
    max_ovr: Option<i32>,
    sort_by: Option<&str>,
    limit: usize,
) -> Vec<Card> {
    let name_q = player_name.map(fold).filter(|s| !s.is_empty());
    let intent_query = format!("{} {}", player_name.unwrap_or(""), position.unwrap_or(""));
    let intent = parse_intent(state, &intent_query);
    let mut matches: Vec<Card> = state
        .cards
        .iter()
        .filter(|c| {
            let name_ok = match &name_q {
                Some(q) => {
                    let full = fold(&format!("{} {}", c.name, c.season));
                    full.contains(q) || fold(&c.id).contains(q)
                }
                None => true,
            };
            let pos_ok = position.map(|p| matches_position(c, p)).unwrap_or(true);
            let min_ok = min_ovr.map(|m| c.ovr >= m).unwrap_or(true);
            let max_ok = max_ovr.map(|m| c.ovr <= m).unwrap_or(true);
            name_ok && pos_ok && min_ok && max_ok
        })
        .cloned()
        .collect();

    matches.sort_by(|a, b| {
        let primary = match sort_by.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("pace" | "speed") => b.stats.pace.cmp(&a.stats.pace),
            Some("shooting" | "finishing") => b.stats.shooting.cmp(&a.stats.shooting),
            Some("passing") => b.stats.passing.cmp(&a.stats.passing),
            Some("dribbling") => b.stats.dribbling.cmp(&a.stats.dribbling),
            Some("defending") => b.stats.defending.cmp(&a.stats.defending),
            Some("physical") => b.stats.physical.cmp(&a.stats.physical),
            _ => b.ovr.cmp(&a.ovr),
        };
        primary
            .then_with(|| b.ovr.cmp(&a.ovr))
            .then_with(|| score_ai(b, &intent).partial_cmp(&score_ai(a, &intent)).unwrap_or(std::cmp::Ordering::Equal))
    });
    matches.truncate(limit);
    matches
}

pub fn search_live_players_tool(state: &mut State, args: &Value) -> Value {
    let player_name = args.get("player_name").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let position =
        args.get("position").and_then(|v| v.as_str()).map(|s| s.trim().to_uppercase()).filter(|s| !s.is_empty());
    let min_ovr = args.get("min_ovr").and_then(|v| v.as_i64()).map(|v| v as i32);
    let max_ovr = args.get("max_ovr").and_then(|v| v.as_i64()).map(|v| v as i32);
    let sort_by = args.get("sort_by").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(6).clamp(1, 10) as usize;
    let intent_query = format!("{} {}", player_name.unwrap_or(""), position.as_deref().unwrap_or(""));
    let intent = parse_intent(state, &intent_query);

    match crate::renderz::search_live_players(player_name, position.as_deref(), min_ovr, max_ovr, sort_by, limit) {
        Ok(live_cards) => {
            let mut out_cards = Vec::new();
            for live in live_cards {
                let _ = store_card(state, live.card.clone());
                let mut item = card_tool_json(state, &live.card, &intent);
                if let Some(coins) = live.market_price_coins {
                    item["market_price_coins"] = json!(coins);
                }
                out_cards.push(item);
            }
            json!({
                "ok": !out_cards.is_empty(),
                "source": "renderz_live_api",
                "player_name": player_name,
                "position": position,
                "min_ovr": min_ovr,
                "max_ovr": max_ovr,
                "sort_by": sort_by.unwrap_or("ovr"),
                "cards": out_cards,
                "note": "Dữ liệu lấy trực tiếp từ RenderZ FC Mobile API (chỉ số thật mới nhất). Giá market_price_coins là coin thị trường tham khảo; còn đổi mảnh được ở Garena hay không chỉ kết luận từ trường garena đã xác nhận."
            })
        }
        Err(e) => {
            let err_str = crate::text::redact(&e.to_string());
            crate::log_warn!("search_live_players API lỗi ({}), chuyển sang kho SQLite đã đồng bộ", err_str);
            let cached =
                fallback_sqlite_search(state, player_name, position.as_deref(), min_ovr, max_ovr, sort_by, limit);
            let out_cards: Vec<Value> = cached.iter().map(|c| card_tool_json(state, c, &intent)).collect();
            json!({
                "ok": !out_cards.is_empty(),
                "fallback": true,
                "source": "local_sqlite_synced",
                "live_api_error": err_str,
                "player_name": player_name,
                "position": position,
                "min_ovr": min_ovr,
                "max_ovr": max_ovr,
                "sort_by": sort_by.unwrap_or("ovr"),
                "cards": out_cards,
                "note": "RenderZ API trực tiếp bị chặn trên máy chủ hiện tại nên kết quả lấy từ kho thẻ thật FC Mobile 27 đã đồng bộ trong SQLite. Chỉ số là dữ liệu thật từ RenderZ; trạng thái đổi mảnh Garena chỉ kết luận theo trường garena."
            })
        }
    }
}

pub fn execute_ai_tool(state: &mut State, name: &str, args: &Value) -> Value {
    match name {
        "search_live_players" => search_live_players_tool(state, args),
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
        {
            "type": "function",
            "function": {
                "name": "search_live_players",
                "description": "Gọi API RenderZ FC Mobile trực tiếp (dữ liệu thật mới nhất) để tìm cầu thủ/thẻ theo tên (tiếng Anh/không dấu, vd: 'Mbappe', 'Ronaldo', 'Gullit'), vị trí (ST, LW, RW, CAM, CM, CDM, CB, LB, RB, GK), khoảng OVR, và tiêu chí sắp xếp (ovr, pace, shooting, passing, dribbling, defending, physical). LUÔN ưu tiên gọi công cụ này khi người dùng hỏi top thẻ hiện tại, tìm cầu thủ bất kỳ hoặc so sánh thẻ mới.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "player_name": {"type": "string", "description": "Tên cầu thủ cần tìm (để trống nếu chỉ lọc theo vị trí/OVR)."},
                        "position": {"type": "string", "description": "Vị trí: ST, CF, LW, RW, CAM, CM, CDM, CB, LB, RB, GK."},
                        "min_ovr": {"type": "integer"},
                        "max_ovr": {"type": "integer"},
                        "sort_by": {"type": "string", "enum": ["ovr", "pace", "shooting", "passing", "dribbling", "defending", "physical"]},
                        "limit": {"type": "integer", "description": "Số lượng thẻ cần lấy (1-10, mặc định 6)."}
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_cards",
                "description": "Tìm thẻ đã lưu trong SQLite nội bộ (đặc biệt khi người dùng hỏi thẻ đã xác nhận còn đổi mảnh ở Garena hoặc lọc theo ngân sách mảnh đã nhập).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "position": {"type": "string"},
                        "min_ovr": {"type": "integer"},
                        "max_ovr": {"type": "integer"},
                        "max_shards": {"type": "integer"},
                        "garena_only": {"type": "boolean"},
                        "limit": {"type": "integer"}
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_fcmhub",
                "description": "Đọc một trang link thẻ FCMHub VN cụ thể khi người dùng đưa URL vn.fcmhub.com (có thể bị Cloudflare chặn; nếu lỗi hãy dùng search_live_players).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "url": {"type": "string"},
                        "limit": {"type": "integer"}
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_card",
                "description": "Lấy chi tiết một thẻ đã có trong SQLite nội bộ theo tên hoặc id.",
                "parameters": {
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                    "required": ["query"]
                }
            }
        }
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

    #[test]
    fn fallback_sqlite_search_filters_and_sorts() {
        let mut fast = sample_card();
        fast.id = "fast".into();
        fast.name = "Mbappé".into();
        fast.ovr = 123;
        fast.stats.pace = 170;

        let mut strong = sample_card();
        strong.id = "strong".into();
        strong.name = "Haaland".into();
        strong.ovr = 124;
        strong.stats.pace = 155;

        let mut cb = sample_card();
        cb.id = "cb".into();
        cb.name = "Maldini".into();
        cb.position = "CB".into();
        cb.ovr = 124;

        let state = State::for_test(vec![fast, strong, cb], HashMap::new());
        let st_top = fallback_sqlite_search(&state, None, Some("ST"), None, None, None, 5);
        assert_eq!(st_top.len(), 2);
        assert_eq!(st_top[0].id, "strong");

        let st_fast = fallback_sqlite_search(&state, None, Some("ST"), None, None, Some("pace"), 5);
        assert_eq!(st_fast[0].id, "fast");

        let mbappe = fallback_sqlite_search(&state, Some("Mbappe"), None, None, None, None, 5);
        assert_eq!(mbappe.len(), 1);
        assert_eq!(mbappe[0].id, "fast");
    }
}
