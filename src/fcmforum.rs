use crate::http::{agent, describe_error};
use crate::models::*;
use crate::renderz::{map_playstyle_name, map_trait_id};
use crate::text::{fold, now_ts};
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const BASE_URL: &str = "https://fcmobileforum.com";
const USER_AGENT: &str = "kenhlive-bot/0.1";
const CACHE_TTL_SECS: u64 = 900; // 15 phút

static PAGE_CACHE: OnceLock<Mutex<HashMap<String, (u64, String)>>> = OnceLock::new();

fn fetch_public_html(url: &str) -> Result<String> {
    let now = now_ts();
    let cache = PAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((ts, body)) = guard.get(url) {
            if now.saturating_sub(*ts) < CACHE_TTL_SECS {
                return Ok(body.clone());
            }
        }
    }
    let html = agent()
        .get(url)
        .set("User-Agent", USER_AGENT)
        .set("Accept", "text/html,application/xhtml+xml")
        .call()
        .map_err(|e| anyhow!("fcmobileforum lỗi: {}", describe_error(e)))?
        .into_string()?;
    if let Ok(mut guard) = cache.lock() {
        guard.insert(url.to_string(), (now, html.clone()));
    }
    Ok(html)
}

/// Tìm hết chuỗi JSON `"..."` bắt đầu tại `open_quote`, xử lý thoát `\"` và `\\`.
fn scan_json_string_end(bytes: &[u8], open_quote: usize) -> Option<usize> {
    if bytes.get(open_quote) != Some(&b'"') {
        return None;
    }
    let mut i = open_quote + 1;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Giải mã các mảnh Next.js RSC (`self.__next_f.push([1,"..."])`) thành chuỗi nối liền.
pub fn extract_rsc_stream(html: &str) -> String {
    const NEEDLE: &str = "self.__next_f.push([1,";
    let mut out = String::new();
    let mut pos = 0usize;
    let bytes = html.as_bytes();
    while let Some(rel) = html[pos..].find(NEEDLE) {
        let mut start = pos + rel + NEEDLE.len();
        while start < bytes.len() && bytes[start].is_ascii_whitespace() {
            start += 1;
        }
        if let Some(end_quote) = scan_json_string_end(bytes, start) {
            let literal = &html[start..=end_quote];
            if let Ok(decoded) = serde_json::from_str::<String>(literal) {
                out.push_str(&decoded);
            }
            pos = end_quote + 1;
        } else {
            pos = start.saturating_add(1);
        }
    }
    out
}

/// Cắt mảng JSON `[...]` bắt đầu từ vị trí ngay sau `key` (ví dụ `"initialPlayers":`).
pub fn extract_json_array_after(stream: &str, key: &str) -> Option<Value> {
    let idx = stream.find(key)?;
    let rest = stream[idx + key.len()..].trim_start();
    if !rest.starts_with('[') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return serde_json::from_str(&rest[..=i]).ok();
                }
            }
            _ => {}
        }
    }
    None
}

fn format_event_name(raw: &str) -> String {
    let s = raw.strip_prefix("programname_").unwrap_or(raw).trim();
    match s.to_ascii_lowercase().as_str() {
        "icons" => "Icons".to_string(),
        "rv27" => "Rivals 27".to_string(),
        "bd27" => "BDR 27".to_string(),
        "uefa27" => "UCL 27".to_string(),
        "uel27" => "UEL 27".to_string(),
        "uecl27" => "UECL 27".to_string(),
        "heros8" => "Heroes".to_string(),
        "" => "FC Mobile".to_string(),
        _ => s.replace('_', " "),
    }
}

fn parse_playstyle_code(code: &str) -> Option<PlayStyle> {
    let code = code.trim();
    if code.is_empty() {
        return None;
    }
    if let Some((base, lvl)) = code.rsplit_once('_') {
        if let Ok(n) = lvl.parse::<u8>() {
            if (1..=3).contains(&n) {
                return Some(PlayStyle { name: map_playstyle_name(base), level: n });
            }
        }
    }
    Some(PlayStyle { name: map_playstyle_name(code), level: 1 })
}

fn parse_u8_field(v: Option<&Value>) -> u8 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0) as u8,
        Some(Value::String(s)) => s.trim().parse::<u8>().unwrap_or(0),
        _ => 0,
    }
}

fn parse_i32_field(v: Option<&Value>) -> i32 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(Value::String(s)) => s.trim().parse::<i32>().unwrap_or(0),
        _ => 0,
    }
}

/// Chuyển một phần tử trong `initialPlayers` của `/players` thành `Card`.
pub fn parse_forum_player(item: &Value) -> Option<Card> {
    let uid = item
        .get("uniqueId")
        .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())))?;
    let name = item.get("playerName").and_then(|v| v.as_str())?.trim().to_string();
    let position = item.get("playerPosition").and_then(|v| v.as_str())?.trim().to_uppercase();
    let ovr = parse_i32_field(item.get("rating"));
    if name.is_empty() || position.is_empty() || ovr <= 0 {
        return None;
    }

    let raw = item.get("_rawCard");
    let event_raw = item
        .get("playerItemEventName")
        .and_then(|v| v.as_str())
        .or_else(|| raw.and_then(|r| r.get("eventName")).and_then(|v| v.as_str()))
        .or_else(|| raw.and_then(|r| r.get("program")).and_then(|v| v.as_str()))
        .unwrap_or("");
    let season = format_event_name(event_raw);

    let alt_positions = item
        .get("altPositions")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_uppercase())).collect())
        .unwrap_or_default();

    let weak_foot = parse_u8_field(item.get("weakFoot"));
    let skill_moves = parse_u8_field(item.get("skillMove"));

    let mut stat_map = [0i32; 6]; // PAC, SHO, PAS, DRI, DEF, PHY
    if let Some(stats) = item.get("stats").and_then(|v| v.as_array()) {
        for entry in stats {
            let label = entry.get("label").and_then(|v| v.as_str()).unwrap_or("");
            let val = parse_i32_field(entry.get("value"));
            match label {
                "PAC" => stat_map[0] = val,
                "SHO" => stat_map[1] = val,
                "PAS" => stat_map[2] = val,
                "DRI" => stat_map[3] = val,
                "DEF" => stat_map[4] = val,
                "PHY" => stat_map[5] = val,
                _ => {}
            }
        }
    }

    let heading = raw
        .and_then(|r| r.get("attributes"))
        .and_then(|a| a.get("headingAccuracy"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let stamina = raw.and_then(|r| r.get("stamina")).and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let shards = raw.and_then(|r| r.get("starSigningBuyPrice")).and_then(|v| v.as_i64()).unwrap_or(0).max(0);

    let playstyles = item
        .get("playStyles")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().and_then(parse_playstyle_code)).collect())
        .unwrap_or_default();

    let traits = raw
        .and_then(|r| r.get("traits"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            let mut out = Vec::new();
            for t in arr {
                if let Some(s) = t.as_str() {
                    if let Some(id) = s.strip_prefix("traits_title_").and_then(|n| n.parse::<i64>().ok()) {
                        if let Some(label) = map_trait_id(id) {
                            if !out.iter().any(|x| x == label) {
                                out.push(label.to_string());
                            }
                        }
                    }
                }
            }
            out
        })
        .unwrap_or_default();

    Some(Card {
        id: format!("fcmforum-{}", uid),
        name,
        season,
        position,
        alt_positions,
        ovr,
        shards,
        playstyles,
        traits,
        skill_moves,
        weak_foot,
        stats: Stats {
            pace: stat_map[0],
            shooting: stat_map[1],
            passing: stat_map[2],
            dribbling: stat_map[3],
            defending: stat_map[4],
            physical: stat_map[5],
        },
        substats: SubStats { heading, stamina },
        source_url: Some(format!("{}/players/{}", BASE_URL, uid)),
        data_source: Some(
            "FCMobileForum.com public /players page (dữ liệu thật; giá mảnh Star Signing tham khảo, Garena cần xác nhận riêng)"
                .to_string(),
        ),
    })
}

pub fn parse_players_html(html: &str) -> Result<Vec<Card>> {
    let stream = extract_rsc_stream(html);
    let arr = extract_json_array_after(&stream, "\"initialPlayers\":")
        .and_then(|v| v.as_array().cloned())
        .ok_or_else(|| anyhow!("không thấy initialPlayers trong trang fcmobileforum.com/players"))?;

    // Khử trùng lặp cặp tradable=0 / tradable=1, ưu tiên giữ bản có giá mảnh (shards > 0).
    let mut by_key: HashMap<(String, String, i32, i32, i32, i32), Card> = HashMap::new();
    let mut order: Vec<(String, String, i32, i32, i32, i32)> = Vec::new();
    for item in &arr {
        let Some(card) = parse_forum_player(item) else { continue };
        let key = (
            fold(&card.name),
            card.position.clone(),
            card.ovr,
            card.stats.pace,
            card.stats.shooting,
            card.stats.dribbling,
        );
        match by_key.get_mut(&key) {
            Some(existing) => {
                if card.shards > existing.shards {
                    *existing = card;
                }
            }
            None => {
                order.push(key.clone());
                by_key.insert(key, card);
            }
        }
    }
    Ok(order.into_iter().filter_map(|k| by_key.remove(&k)).collect())
}

/// Lấy 60 thẻ mới nhất trực tiếp từ `https://fcmobileforum.com/players` (cho phép bởi `robots.txt`).
pub fn fetch_live_players() -> Result<Vec<Card>> {
    let html = fetch_public_html(&format!("{}/players", BASE_URL))?;
    parse_players_html(&html)
}

// ───────────────────────── Bảng xếp hạng Top 20 & Ngân sách ─────────────────────────

#[derive(Debug, Clone)]
pub struct RankedEntry {
    pub rank: i64,
    pub name: String,
    pub position: String,
    pub card_id: Option<String>,
    pub market_value: String,
    pub weak_foot: u8,
    pub skill_moves: u8,
    pub updated_date: String,
    pub season_hint: Option<String>,
}

fn season_hint_from_image(url: &str) -> Option<String> {
    // Vd: https://cdn.fcmobileforum.com/players/237064_BD27_ICON_2_fea01ca0.png -> BD27 ICON
    let file = url.rsplit('/').next()?;
    let parts: Vec<&str> = file.split('_').collect();
    if parts.len() >= 3 && parts[0].chars().all(|c| c.is_ascii_digit()) {
        let mut tags = Vec::new();
        for &part in &parts[1..parts.len() - 1] {
            if part.chars().all(|c| c.is_ascii_digit()) || part.eq_ignore_ascii_case("LIVE") {
                continue;
            }
            tags.push(part);
        }
        if !tags.is_empty() {
            return Some(tags.join(" "));
        }
    }
    None
}

pub fn parse_rankings_html(html: &str) -> Result<Vec<RankedEntry>> {
    let stream = extract_rsc_stream(html);
    let arr = extract_json_array_after(&stream, "\"initialPlayers\":")
        .and_then(|v| v.as_array().cloned())
        .ok_or_else(|| anyhow!("không thấy bảng xếp hạng trong trang fcmobileforum.com"))?;
    let mut out = Vec::new();
    for item in arr {
        let Some(name) = item.get("name").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let rank = item.get("rank").and_then(|v| v.as_i64()).unwrap_or(0);
        let position = item.get("position").and_then(|v| v.as_str()).unwrap_or("").trim().to_uppercase();
        let card_id = item
            .get("cardId")
            .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())))
            .filter(|s| !s.is_empty());
        let market_value = item.get("marketValue").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let weak_foot = parse_u8_field(item.get("weakFoot"));
        let skill_moves = parse_u8_field(item.get("skillMoves"));
        let updated_date = item.get("updatedDate").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let season_hint = item.get("image").and_then(|v| v.as_str()).and_then(season_hint_from_image);
        out.push(RankedEntry {
            rank,
            name: name.to_string(),
            position,
            card_id,
            market_value,
            weak_foot,
            skill_moves,
            updated_date,
            season_hint,
        });
    }
    out.sort_by_key(|e| e.rank);
    Ok(out)
}

pub fn normalize_ranking_position(pos: Option<&str>) -> &'static str {
    match pos.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("lw") => "lw",
        Some("rw") => "rw",
        Some("cam") => "cam",
        Some("cm") => "cm",
        Some("cdm") => "cdm",
        Some("lm") => "lm",
        Some("rm") => "rm",
        Some("lb" | "lwb") => "lb",
        Some("cb") => "cb",
        Some("rb" | "rwb") => "rb",
        Some("gk") => "gk",
        _ => "st",
    }
}

pub fn fetch_rankings(tier: &str, position: Option<&str>) -> Result<(String, Vec<RankedEntry>)> {
    let pos = normalize_ranking_position(position);
    let path = match tier.trim().to_ascii_lowercase().as_str() {
        "mid" | "mid_budget" | "tam_trung" => format!("top-5-mid-budget/{}", pos),
        "low" | "low_budget" | "gia_re" => format!("top-5-low-budget/{}", pos),
        _ => format!("top-20/{}", pos),
    };
    let url = format!("{}/{}", BASE_URL, path);
    let html = fetch_public_html(&url)?;
    let entries = parse_rankings_html(&html)?;
    Ok((url, entries))
}

/// Lấy toàn bộ cặp `(position, cardId, shards)` từ 12 trang `/top-20/{pos}` (dùng khi đồng bộ dữ liệu).
pub fn fetch_all_top20_entries() -> Result<Vec<RankedEntry>> {
    const SLUGS: [&str; 12] = ["st", "lw", "rw", "cam", "cm", "cdm", "lm", "rm", "lb", "cb", "rb", "gk"];
    let mut all = Vec::new();
    for slug in SLUGS {
        let (_, list) = fetch_rankings("top20", Some(slug))?;
        all.extend(list);
    }
    Ok(all)
}

// ───────────────────────── Redeem Codes ─────────────────────────

#[derive(Debug, Clone)]
pub struct RedeemCode {
    pub code: String,
    pub reward: String,
    pub date: String,
    pub active: bool,
}

pub fn parse_redeem_codes_html(html: &str) -> Result<Vec<RedeemCode>> {
    let stream = extract_rsc_stream(html);
    let arr = extract_json_array_after(&stream, "\"initialCodes\":")
        .and_then(|v| v.as_array().cloned())
        .ok_or_else(|| anyhow!("không thấy initialCodes trong trang fcmobileforum.com/fcmobile-redeem-codes"))?;
    let mut out = Vec::new();
    for item in arr {
        let Some(code) = item.get("code").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let reward = item.get("reward").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let date = item.get("date").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let active = item.get("isActive").and_then(|v| v.as_bool()).unwrap_or(false);
        out.push(RedeemCode { code: code.to_string(), reward, date, active });
    }
    Ok(out)
}

pub fn fetch_redeem_codes() -> Result<Vec<RedeemCode>> {
    let html = fetch_public_html(&format!("{}/fcmobile-redeem-codes", BASE_URL))?;
    parse_redeem_codes_html(&html)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rsc_players_and_dedupes_keeping_shard_price() {
        let payload = r#"0:["x"]
1:[{"initialPlayers":[{"uniqueId":"30924064","playerName":"Henry","playerPosition":"ST","playerItemEventName":"programname_icons","rating":"124","weakFoot":"4","skillMove":"4","playStyles":["PLAYSTYLE_SPEED_DRIBBLER_3","PLAYSTYLE_CLINICAL_FINISHER_1"],"altPositions":["LW"],"tradable":0,"stats":[{"label":"PAC","value":163},{"label":"SHO","value":159},{"label":"PAS","value":142},{"label":"DRI","value":156},{"label":"DEF","value":98},{"label":"PHY","value":144}],"_rawCard":{"traits":["traits_title_13","traits_title_25"],"stamina":86,"starSigningBuyPrice":66930,"attributes":{"headingAccuracy":155}}},{"uniqueId":"30924063","playerName":"Henry","playerPosition":"ST","playerItemEventName":"programname_icons","rating":"124","weakFoot":"4","skillMove":"4","playStyles":["PLAYSTYLE_SPEED_DRIBBLER_3"],"altPositions":["LW"],"tradable":1,"stats":[{"label":"PAC","value":163},{"label":"SHO","value":159},{"label":"PAS","value":142},{"label":"DRI","value":156},{"label":"DEF","value":98},{"label":"PHY","value":144}],"_rawCard":{"traits":["traits_title_13"],"stamina":86,"starSigningBuyPrice":null,"attributes":{"headingAccuracy":155}}}]}]"#;
        let escaped = serde_json::to_string(payload).unwrap();
        let html = format!("<html><body><script>self.__next_f.push([1,{}])</script></body></html>", escaped);
        let cards = parse_players_html(&html).expect("parse players");
        assert_eq!(cards.len(), 1);
        let c = &cards[0];
        assert_eq!(c.id, "fcmforum-30924064");
        assert_eq!(c.name, "Henry");
        assert_eq!(c.season, "Icons");
        assert_eq!(c.ovr, 124);
        assert_eq!(c.shards, 66930);
        assert_eq!(c.alt_positions, vec!["LW"]);
        assert_eq!(c.substats.heading, 155);
        assert_eq!(c.substats.stamina, 86);
        assert_eq!(c.playstyles[0].level, 3);
        assert_eq!(c.traits, vec!["Sút Xoáy", "Sút Má Ngoài"]);
    }

    #[test]
    fn parses_top20_rankings_and_redeem_codes() {
        let rank_payload = r#"{"initialPlayers":[{"id":"ST-top-10-2","name":"Ronaldo","image":"https://cdn.fcmobileforum.com/players/237064_BD27_ICON_2_fea01ca0.png","position":"ST","rank":2,"marketValue":"67505","weakFoot":5,"skillMoves":5,"updatedDate":"30 November 2026","cardId":"30922856"},{"id":"ST-top-10-1","name":"Dembélé","image":"https://cdn.fcmobileforum.com/players/231443_UTOTS26_LIVE_f3119ecf.png","position":"ST","rank":1,"marketValue":"150000","weakFoot":5,"skillMoves":5,"updatedDate":"30 November 2026","cardId":"24044726"}]}"#;
        let rank_html =
            format!("<script>self.__next_f.push([1,{}])</script>", serde_json::to_string(rank_payload).unwrap());
        let ranks = parse_rankings_html(&rank_html).expect("parse ranks");
        assert_eq!(ranks.len(), 2);
        assert_eq!(ranks[0].rank, 1);
        assert_eq!(ranks[0].name, "Dembélé");
        assert_eq!(ranks[0].season_hint.as_deref(), Some("UTOTS26"));
        assert_eq!(ranks[1].card_id.as_deref(), Some("30922856"));
        assert_eq!(ranks[1].season_hint.as_deref(), Some("BD27 ICON"));

        let code_payload = r#"{"initialCodes":[{"id":"190","code":"CYBERSHARDS","reward":"300 Shards","date":"1st December","isActive":true},{"id":"187","code":"OLD","reward":"Pack","date":"27th Nov","isActive":false}]}"#;
        let code_html =
            format!("<script>self.__next_f.push([1,{}])</script>", serde_json::to_string(code_payload).unwrap());
        let codes = parse_redeem_codes_html(&code_html).expect("parse codes");
        assert_eq!(codes.len(), 2);
        assert!(codes[0].active);
        assert_eq!(codes[0].code, "CYBERSHARDS");
        assert!(!codes[1].active);
    }
}
