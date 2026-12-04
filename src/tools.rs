use crate::db::store_card;
use crate::fcmhub::*;
use crate::intent::*;
use crate::models::*;
use crate::render::format_card;
use crate::scoring::*;
use crate::text::{fold, has_any, norm};
use serde_json::{json, Value};

pub fn card_tool_json(card: &Card, intent: &Intent) -> Value {
    json!({
        "id": card.id,
        "name": card.name,
        "season": card.season,
        "position": card.position,
        "alt_positions": card.alt_positions,
        "ovr": card.ovr,
        "playstyles": card.playstyles.iter().map(|p| json!({"name": p.name, "level": p.level})).collect::<Vec<_>>(),
        "hidden_skills": card.traits,
        "skill_moves": card.skill_moves,
        "weak_foot": card.weak_foot,
        "stats": {"pace": card.stats.pace, "shooting": card.stats.shooting, "passing": card.stats.passing, "dribbling": card.stats.dribbling, "defending": card.stats.defending, "physical": card.stats.physical, "heading": card.substats.heading, "stamina": card.substats.stamina},
        "score": score_ai(card, intent),
        "formatted": format_card(card),
        "source_url": card.source_url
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
        "cards": cards.iter().map(|c| card_tool_json(c, &intent)).collect::<Vec<_>>(),
        "note": "Dữ liệu từ kho SQLite đã đồng bộ (bản FC Mobile quốc tế, OVR gốc chưa tính nâng hạng)."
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
        return json!({"ok": false, "source": "fcmhub_web", "url": url, "error": "không thấy link thẻ trong trang kết quả", "note": "Không lấy được thẻ từ link FCMHub này; hãy dùng search_live_players."});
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
        "cards": cards.iter().map(|c| card_tool_json(c, &intent)).collect::<Vec<_>>(),
    })
}

fn merge_live_card(state: &mut State, card: Card) {
    let f_name = fold(&card.name);
    if let Some(existing) = state.cards.iter().find(|c| {
        c.id == card.id
            || (fold(&c.name) == f_name
                && c.position == card.position
                && c.ovr == card.ovr
                && c.stats.pace == card.stats.pace
                && c.stats.shooting == card.stats.shooting)
    }) {
        let mut merged = existing.clone();
        let mut changed = false;
        if merged.alt_positions.len() < card.alt_positions.len() {
            merged.alt_positions = card.alt_positions;
            changed = true;
        }
        if merged.playstyles.len() < card.playstyles.len() {
            merged.playstyles = card.playstyles;
            changed = true;
        }
        if merged.traits.len() < card.traits.len() {
            merged.traits = card.traits;
            changed = true;
        }
        if merged.substats.heading == 0 && card.substats.heading > 0 {
            merged.substats.heading = card.substats.heading;
            changed = true;
        }
        if merged.substats.stamina == 0 && card.substats.stamina > 0 {
            merged.substats.stamina = card.substats.stamina;
            changed = true;
        }
        if changed {
            let _ = store_card(state, merged);
        }
    } else {
        let _ = store_card(state, card);
    }
}

fn card_richness(c: &Card) -> usize {
    c.playstyles.len() * 2 + c.traits.len() + c.alt_positions.len() + usize::from(c.substats.heading > 0)
}

fn dedupe_cards(cards: Vec<Card>) -> Vec<Card> {
    let mut out: Vec<Card> = Vec::new();
    for c in cards {
        let f_name = fold(&c.name);
        if let Some(pos) = out.iter().position(|e| {
            fold(&e.name) == f_name
                && e.position == c.position
                && e.ovr == c.ovr
                && e.stats.pace == c.stats.pace
                && e.stats.shooting == c.stats.shooting
        }) {
            if card_richness(&c) > card_richness(&out[pos]) {
                out[pos] = c;
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[derive(Default)]
struct LiveQuery<'a> {
    player_name: Option<&'a str>,
    position: Option<&'a str>,
    min_ovr: Option<i32>,
    max_ovr: Option<i32>,
    sort_by: Option<&'a str>,
    limit: usize,
}

fn levenshtein(a: &str, b: &str) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.is_empty() {
        return bc.len();
    }
    if bc.is_empty() {
        return ac.len();
    }
    let mut prev: Vec<usize> = (0..=bc.len()).collect();
    let mut cur = vec![0usize; bc.len() + 1];
    for (i, &ca) in ac.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in bc.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[bc.len()]
}

fn fallback_sqlite_search(state: &State, q: &LiveQuery<'_>) -> Vec<Card> {
    let name_q = q.player_name.map(fold).filter(|s| !s.is_empty());
    let name_q_compact = name_q.as_ref().map(|s| s.replace(' ', ""));
    let intent_query = format!("{} {}", q.player_name.unwrap_or(""), q.position.unwrap_or(""));
    let intent = parse_intent(state, &intent_query);
    let mut filtered: Vec<Card> = state
        .cards
        .iter()
        .filter(|c| {
            let name_ok = match (&name_q, &name_q_compact) {
                (Some(nq), Some(nqc)) => {
                    let full = fold(&format!("{} {}", c.name, c.season));
                    full.contains(nq)
                        || fold(&c.id).contains(nq)
                        || (nqc.len() >= 4 && full.replace(' ', "").contains(nqc))
                }
                _ => true,
            };
            let pos_ok = q.position.map(|p| matches_position(c, p)).unwrap_or(true);
            let min_ok = q.min_ovr.map(|m| c.ovr >= m).unwrap_or(true);
            let max_ok = q.max_ovr.map(|m| c.ovr <= m).unwrap_or(true);
            name_ok && pos_ok && min_ok && max_ok
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        if let Some(nqc) = name_q_compact.as_deref() {
            if nqc.chars().count() >= 4 {
                filtered = state
                    .cards
                    .iter()
                    .filter(|c| {
                        let pos_ok = q.position.map(|p| matches_position(c, p)).unwrap_or(true);
                        let min_ok = q.min_ovr.map(|m| c.ovr >= m).unwrap_or(true);
                        let max_ok = q.max_ovr.map(|m| c.ovr <= m).unwrap_or(true);
                        if !(pos_ok && min_ok && max_ok) {
                            return false;
                        }
                        let folded_name = fold(&c.name);
                        let compact_name = folded_name.replace(' ', "");
                        levenshtein(&compact_name, nqc) <= 2
                            || folded_name
                                .split_whitespace()
                                .any(|w| w.chars().count() >= 5 && levenshtein(w, nqc) <= 1)
                    })
                    .cloned()
                    .collect();
            }
        }
    }
    let mut matches = dedupe_cards(filtered);

    matches.sort_by(|a, b| {
        let primary = match q.sort_by.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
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
    matches.truncate(q.limit);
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

    let mut sources = Vec::new();
    if let Ok(forum_cards) = crate::fcmforum::fetch_live_players() {
        sources.push("fcmobileforum_live");
        for card in forum_cards {
            merge_live_card(state, card);
        }
    }
    match crate::renderz::search_live_players(player_name, position.as_deref(), min_ovr, max_ovr, sort_by, limit) {
        Ok(live_cards) => {
            sources.push("renderz_live_api");
            for live in live_cards {
                merge_live_card(state, live.card);
            }
        }
        Err(e) => {
            crate::log_warn!(
                "RenderZ API bỏ qua ({}), dùng fcmobileforum + SQLite",
                crate::text::redact(&e.to_string())
            );
        }
    }
    if sources.is_empty() {
        sources.push("local_sqlite_synced");
    }

    let query = LiveQuery { player_name, position: position.as_deref(), min_ovr, max_ovr, sort_by, limit };
    let cards = fallback_sqlite_search(state, &query);
    let out_cards: Vec<Value> = cards.iter().map(|c| card_tool_json(c, &intent)).collect();

    json!({
        "ok": !out_cards.is_empty(),
        "sources": sources,
        "player_name": player_name,
        "position": position,
        "min_ovr": min_ovr,
        "max_ovr": max_ovr,
        "sort_by": sort_by.unwrap_or("ovr"),
        "cards": out_cards,
        "note": "Dữ liệu thẻ FC Mobile bản quốc tế (Global) từ fcmobileforum.com / RenderZ kết hợp kho đồng bộ; OVR hiển thị là OVR gốc (chưa nâng hạng)."
    })
}

fn find_card_for_ranking<'a>(state: &'a State, entry: &crate::fcmforum::RankedEntry) -> Option<&'a Card> {
    if let Some(cid) = &entry.card_id {
        let rz = format!("renderz-{}", cid);
        let ff = format!("fcmforum-{}", cid);
        let fh_prefix = format!("fcmhub-{}-", cid);
        if let Some(c) = state.cards.iter().find(|c| c.id == rz || c.id == ff || c.id.starts_with(&fh_prefix)) {
            return Some(c);
        }
    }
    let f_name = fold(&entry.name);
    state
        .cards
        .iter()
        .filter(|c| fold(&c.name) == f_name && (entry.position.is_empty() || matches_position(c, &entry.position)))
        .max_by_key(|c| c.ovr)
}

pub fn get_power_rankings_tool(state: &State, args: &Value) -> Value {
    let position = args.get("position").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let tier = args.get("tier").and_then(|v| v.as_str()).unwrap_or("top20");
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10).clamp(1, 20) as usize;
    let pos_label = crate::fcmforum::normalize_ranking_position(position).to_uppercase();
    let intent = parse_intent(state, &pos_label);

    match crate::fcmforum::fetch_rankings(tier, position) {
        Ok((url, entries)) => {
            let updated_date = entries.first().map(|e| e.updated_date.clone()).unwrap_or_default();
            let rankings: Vec<Value> = entries
                .iter()
                .take(limit)
                .map(|e| {
                    let matched = find_card_for_ranking(state, e).map(|c| card_tool_json(c, &intent));
                    json!({
                        "rank": e.rank,
                        "name": e.name,
                        "position": e.position,
                        "season_hint": e.season_hint,
                        "card_id": e.card_id,
                        "skill_moves": e.skill_moves,
                        "weak_foot": e.weak_foot,
                        "card_details": matched,
                    })
                })
                .collect();
            json!({
                "ok": !rankings.is_empty(),
                "source": "fcmobileforum_live_ranking",
                "url": url,
                "tier": tier,
                "position": pos_label,
                "updated_date": updated_date,
                "rankings": rankings,
                "note": "Bảng xếp hạng thực chiến FC Mobile bản quốc tế từ fcmobileforum.com; card_details chứa OVR gốc và chỉ số chi tiết để phân tích cầu thủ."
            })
        }
        Err(e) => {
            json!({
                "ok": false,
                "source": "fcmobileforum_live_ranking",
                "error": crate::text::redact(&e.to_string()),
                "note": "Không tải được bảng xếp hạng lúc này; có thể dùng search_live_players để tìm từ kho đã đồng bộ."
            })
        }
    }
}

pub fn get_redeem_codes_tool() -> Value {
    match crate::fcmforum::fetch_redeem_codes() {
        Ok(codes) => {
            let active: Vec<Value> = codes
                .iter()
                .filter(|c| c.active)
                .map(|c| json!({"code": c.code, "reward": c.reward, "date": c.date}))
                .collect();
            let recent_expired: Vec<Value> = codes
                .iter()
                .filter(|c| !c.active)
                .take(5)
                .map(|c| json!({"code": c.code, "reward": c.reward, "date": c.date}))
                .collect();
            json!({
                "ok": true,
                "source": "fcmobileforum_redeem_codes",
                "redeem_url": "https://redeem.fcm.ea.com",
                "active_codes": active,
                "recent_expired_codes": recent_expired,
            })
        }
        Err(e) => {
            json!({"ok": false, "source": "fcmobileforum_redeem_codes", "error": crate::text::redact(&e.to_string())})
        }
    }
}

pub fn execute_ai_tool(state: &mut State, name: &str, args: &Value) -> Value {
    match name {
        "search_live_players" => search_live_players_tool(state, args),
        "get_power_rankings" => get_power_rankings_tool(state, args),
        "get_redeem_codes" => get_redeem_codes_tool(),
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
            json!({"ok": !cards.is_empty(), "source": "local_sqlite", "cards": cards.iter().map(|c| card_tool_json(c, &intent)).collect::<Vec<_>>()})
        }
        _ => json!({"ok": false, "error": "unknown tool"}),
    }
}

pub fn ai_tools() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "get_power_rankings",
                "description": "Lấy bảng xếp hạng sức mạnh thực chiến (Top 20, Top 5 tầm trung, hoặc Top 5 giá rẻ) trực tiếp từ fcmobileforum.com theo vị trí (ST, LW, RW, CAM, CM, CDM, LM, RM, LB, CB, RB, GK), kèm chỉ số chi tiết. Rất phù hợp khi tư vấn nâng cấp đội hình hoặc hỏi 'ST ngon nhất / top meta hiện tại theo vị trí'.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "position": {"type": "string", "description": "Vị trí: ST, LW, RW, CAM, CM, CDM, LM, RM, LB, CB, RB, GK."},
                        "tier": {"type": "string", "enum": ["top20", "mid_budget", "low_budget"], "description": "top20 (mặc định), mid_budget (tầm trung), hoặc low_budget (giá rẻ)."},
                        "limit": {"type": "integer", "description": "Số lượng hạng cần lấy (1-20, mặc định 10)."}
                    },
                    "required": ["position"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_live_players",
                "description": "Tìm thẻ FC Mobile bản quốc tế (kết hợp fcmobileforum.com + RenderZ + kho đồng bộ) theo tên (vd: 'Ze Roberto', 'Olise', 'Mbappe', 'Ronaldo'), vị trí, khoảng OVR gốc và tiêu chí sắp xếp (ovr, pace, shooting, passing, dribbling, defending, physical). Trả về cả vị trí phụ alt_positions, PlayStyle, kỹ năng ẩn và sao chân yếu.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "player_name": {"type": "string", "description": "Tên cầu thủ cần tìm (để trống nếu chỉ lọc theo vị trí/OVR)."},
                        "position": {"type": "string", "description": "Vị trí: ST, CF, LW, RW, CAM, CM, CDM, LM, RM, CB, LB, RB, GK."},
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
                "name": "get_redeem_codes",
                "description": "Lấy danh sách mã giftcode / redeem code FC Mobile bản quốc tế đang hoạt động trực tiếp từ fcmobileforum.com.",
                "parameters": {"type": "object", "properties": {}}
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_cards",
                "description": "Tìm thẻ đã lưu trong SQLite nội bộ theo truy vấn, vị trí và khoảng OVR gốc.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "position": {"type": "string"},
                        "min_ovr": {"type": "integer"},
                        "max_ovr": {"type": "integer"},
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
    fn card_tool_json_omits_shards_garena_and_data_source() {
        let intent = Intent::default();
        let mut c = sample_card();
        c.data_source = Some("legacy Garena".into());
        let v = card_tool_json(&c, &intent);
        assert!(v.get("shards_reference_only").is_none());
        assert!(v.get("garena").is_none());
        assert!(v.get("data_source").is_none());
        assert_eq!(v["ovr"], 123);
    }

    #[test]
    fn search_cards_tool_returns_card_json() {
        let state = State::for_test(vec![sample_card()], HashMap::new());
        let value = search_cards_tool(&state, &json!({"query": "tim ST 123", "position": "ST", "min_ovr": 123}));
        assert_eq!(value["ok"], true);
        assert_eq!(value["cards"][0]["name"], "Test");
        assert_eq!(value["cards"][0]["playstyles"][0]["level"], 2);
        assert!(value["cards"][0].get("shards_reference_only").is_none());
        assert!(value["cards"][0].get("garena").is_none());
        assert!(value["cards"][0].get("data_source").is_none());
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
    fn fallback_sqlite_search_filters_sorts_and_matches_fuzzy_ocr_names() {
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

        let mut lm = sample_card();
        lm.id = "ze".into();
        lm.name = "Zé Roberto".into();
        lm.position = "LM".into();
        lm.alt_positions = vec!["CM".into(), "LB".into()];
        lm.ovr = 121;

        let mut cb = sample_card();
        cb.id = "kompany".into();
        cb.name = "Kompany".into();
        cb.position = "CB".into();
        cb.ovr = 122;

        let mut rw = sample_card();
        rw.id = "olise".into();
        rw.name = "Olise".into();
        rw.position = "RM".into();
        rw.alt_positions = vec!["CAM".into(), "RW".into()];
        rw.ovr = 123;

        let state = State::for_test(vec![fast, strong, lm, cb, rw], HashMap::new());
        let st_top =
            fallback_sqlite_search(&state, &LiveQuery { position: Some("ST"), limit: 5, ..Default::default() });
        assert_eq!(st_top.len(), 2);
        assert_eq!(st_top[0].id, "strong");

        let st_fast = fallback_sqlite_search(
            &state,
            &LiveQuery { position: Some("ST"), sort_by: Some("pace"), limit: 5, ..Default::default() },
        );
        assert_eq!(st_fast[0].id, "fast");

        let mbappe =
            fallback_sqlite_search(&state, &LiveQuery { player_name: Some("Mbappe"), limit: 5, ..Default::default() });
        assert_eq!(mbappe.len(), 1);
        assert_eq!(mbappe[0].id, "fast");

        for (ocr, expected_id) in [("Zeroberto", "ze"), ("Zerberto", "ze"), ("Kompaniy", "kompany"), ("Olse", "olise")]
        {
            let got =
                fallback_sqlite_search(&state, &LiveQuery { player_name: Some(ocr), limit: 5, ..Default::default() });
            assert_eq!(got.len(), 1, "ocr={} got={:?}", ocr, got);
            assert_eq!(got[0].id, expected_id, "ocr={}", ocr);
        }
    }

    #[test]
    fn dedupe_and_ranking_lookup_work() {
        let mut a = sample_card();
        a.id = "renderz-30922856".into();
        a.playstyles.clear();
        let mut b = sample_card();
        b.id = "fcmforum-30922856".into();
        let state = State::for_test(vec![a.clone(), b.clone()], HashMap::new());
        let deduped = dedupe_cards(vec![a, b]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].id, "fcmforum-30922856");

        let entry = crate::fcmforum::RankedEntry {
            rank: 2,
            name: "Test".into(),
            position: "ST".into(),
            card_id: Some("30922856".into()),
            market_value: "".into(),
            weak_foot: 5,
            skill_moves: 5,
            updated_date: "30 November 2026".into(),
            season_hint: Some("BD27 ICON".into()),
        };
        assert_eq!(find_card_for_ranking(&state, &entry).unwrap().id, "renderz-30922856");
    }
}
