use crate::http::{agent, describe_error};
use crate::models::*;
use anyhow::{anyhow, Result};
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;

const RENDERZ_SEARCH_URL: &str = "https://renderz.app/api/search/23";

#[derive(Debug, Clone)]
pub struct LiveCard {
    pub card: Card,
    pub market_price_coins: Option<i64>,
}

/// Mã hoá URL-safe Base64 không padding (`=`), dùng cho tham số `q` của RenderZ.
fn base64url_no_pad(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        }
    }
    out
}

/// Nén JSON truy vấn bằng deflate-raw rồi mã hoá base64url theo đúng chuẩn API RenderZ.
pub fn encode_query(body: &Value) -> Result<String> {
    let raw = serde_json::to_vec(body)?;
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw)?;
    let deflated = encoder.finish()?;
    Ok(base64url_no_pad(&deflated))
}

fn sanitize_query_term(term: &str) -> String {
    // Tránh ký tự đặc biệt làm lỗi query_string của Elasticsearch.
    term.chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn sort_field(sort_by: Option<&str>) -> &'static str {
    match sort_by.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("pace" | "speed" | "toc do") => "avgStats.avg1",
        Some("shooting" | "finishing" | "sut") => "avgStats.avg2",
        Some("passing" | "chuyen") => "avgStats.avg3",
        Some("dribbling" | "re") => "avgStats.avg4",
        Some("defending" | "phong ngu") => "avgStats.avg5",
        Some("physical" | "the chat") => "avgStats.avg6",
        _ => "rating",
    }
}

pub fn build_search_body(
    player_name: Option<&str>,
    position: Option<&str>,
    min_ovr: Option<i32>,
    max_ovr: Option<i32>,
    sort_by: Option<&str>,
    size: usize,
) -> Value {
    let mut must: Vec<Value> = Vec::new();
    if let Some(name) = player_name.map(sanitize_query_term).filter(|s| !s.is_empty()) {
        must.push(json!({
            "query_string": {
                "fields": ["cardName", "commonName", "firstName", "lastName"],
                "query": format!("*{}*", name)
            }
        }));
    }
    if let Some(pos) = position.map(|p| p.trim().to_uppercase()).filter(|p| !p.is_empty()) {
        must.push(json!({"terms": {"position.keyword": [pos]}}));
    }
    if min_ovr.is_some() || max_ovr.is_some() {
        let mut range = serde_json::Map::new();
        if let Some(v) = min_ovr {
            range.insert("gte".to_string(), json!(v));
        }
        if let Some(v) = max_ovr {
            range.insert("lte".to_string(), json!(v));
        }
        must.push(json!({"range": {"rating": range}}));
    }
    if must.is_empty() {
        must.push(json!({"match_all": {}}));
    }
    let primary_sort = sort_field(sort_by);
    let mut sort = vec![json!({primary_sort: {"order": "desc"}})];
    if primary_sort != "rating" {
        sort.push(json!({"rating": {"order": "desc"}}));
    }
    sort.push(json!({"assetId": {"order": "desc"}}));
    json!({
        "query": {"bool": {"must": must, "should": [], "must_not": []}},
        "sort": sort,
        "_source": [],
        "from": 0,
        "size": size
    })
}

pub(crate) fn map_playstyle_name(raw: &str) -> String {
    match raw {
        "PLAYSTYLE_TRICKSTER" => "Ảo Thuật Gia (Trickster)".to_string(),
        "PLAYSTYLE_CLINICAL_FINISHER" => "Sát Thủ Vòng Cấm (Clinical Finisher)".to_string(),
        "PLAYSTYLE_SPEED_DRIBBLER" => "Rê Bóng Nhanh (Speed Dribbler)".to_string(),
        "PLAYSTYLE_POWER_SHOT" => "Sút Uy Lực (Power Shot)".to_string(),
        "PLAYSTYLE_FINESSE_SHOT" => "Sút Xoáy (Finesse Shot)".to_string(),
        "PLAYSTYLE_RAPID" => "Siêu Bứt Tốc (Rapid)".to_string(),
        "PLAYSTYLE_ACCELERATOR" => "Tăng Tốc (Accelerator)".to_string(),
        "PLAYSTYLE_RELENTLESS_STAMINA" => "Thể Lực Bền Bỉ (Relentless)".to_string(),
        "PLAYSTYLE_INCISIVE_PASS" => "Chuyền Sắc Bén (Incisive Pass)".to_string(),
        "PLAYSTYLE_INCISIVE_THROUGH" => "Chọc Khe Sắc Bén (Incisive Through)".to_string(),
        "PLAYSTYLE_BULLET_PASS" => "Chuyền Đạn (Bullet Pass)".to_string(),
        "PLAYSTYLE_DRIVEN_LOB_THROUGH" => "Chọc Khe Bổng (Driven Lob Through)".to_string(),
        "PLAYSTYLE_TIKI_TAKA" => "Tiki-Taka".to_string(),
        "PLAYSTYLE_WHIPPED_CROSSER" => "Tạt Căng (Whipped Crosser)".to_string(),
        "PLAYSTYLE_CHIP_MASTER" => "Bấm Bóng (Chip Master)".to_string(),
        "PLAYSTYLE_AERIAL" => "Không Chiến (Aerial)".to_string(),
        "PLAYSTYLE_AERIAL_DEFENSE" => "Không Chiến Phòng Ngự (Aerial Defense)".to_string(),
        "PLAYSTYLE_INTIMIDATOR" => "Áp Đảo (Intimidator)".to_string(),
        "PLAYSTYLE_BLOCK" => "Chặn Bóng (Block)".to_string(),
        "PLAYSTYLE_INTERCEPT" => "Cắt Bóng (Intercept)".to_string(),
        "PLAYSTYLE_SLIDE_TACKLE" => "Xoạc Bóng (Slide Tackle)".to_string(),
        "PLAYSTYLE_HARD_TACKLE_MASTER" => "Xoạc Mạnh (Hard Tackle Master)".to_string(),
        "PLAYSTYLE_STAND_TACKLE_MASTER" => "Cắt Bóng Đứng (Stand Tackle Master)".to_string(),
        "PLAYSTYLE_LONG_BALL_PASS" => "Chuyền Dài (Long Ball)".to_string(),
        "PLAYSTYLE_DEAD_BALL" => "Bóng Chết (Dead Ball)".to_string(),
        "PLAYSTYLE_SUPER_RUSH" => "Băng Ra Nhanh (Super Rush)".to_string(),
        "PLAYSTYLE_DEFLECTOR" => "Cản Phá (Deflector)".to_string(),
        other => other
            .strip_prefix("PLAYSTYLE_")
            .unwrap_or(other)
            .split('_')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let mut chars = w.chars();
                match chars.next() {
                    Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str().to_ascii_lowercase()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub(crate) fn map_trait_id(id: i64) -> Option<&'static str> {
    match id {
        1 => Some("Ném Biên Xa (Long Throw)"),
        2 => Some("Chuyên Gia Đá Phạt"),
        3 => Some("Tạt Bóng Sớm"),
        4 => Some("Ném Biên Xa"),
        6 => Some("Đánh Đầu Mạnh"),
        7 => Some("Lãnh Đạo"),
        8 => Some("Phá Bẫy Việt Vị"),
        9 => Some("Sút Xa Chính Xác"),
        10 => Some("Tự Lập"),
        11 => Some("Cứng Rắn"),
        12 => Some("Chuyền Dài"),
        13 => Some("Sút Xoáy"),
        14 => Some("Kỹ Thuật (Flair)"),
        15 => Some("Đánh Đầu Mạnh"),
        16 => Some("Sút Xa"),
        17 => Some("Rê Bóng Nhanh"),
        18 => Some("Kiến Tạo (Playmaker)"),
        19 => Some("Xoạc Bóng"),
        20 => Some("Bắt Phạt Đền"),
        21 => Some("Băng Ra Nhanh"),
        22 => Some("Ném Bóng Xa (GK)"),
        23 => Some("Đấm Bóng (GK)"),
        24 => Some("Cầu Thủ Một CLB"),
        25 => Some("Sút Má Ngoài"),
        26 => Some("Chơi Đồng Đội"),
        27 => Some("Sút Bấm Bóng"),
        28 => Some("Kỹ Thuật Rê Bóng"),
        29 => Some("Phá Bóng Nhào Lộn"),
        30 => Some("Sút Mạnh"),
        _ => None,
    }
}

fn format_season(source: &str, binding_xml: &str) -> String {
    // Ưu tiên tên sự kiện cụ thể trong bindingXml (vd: PlayerCardUI_Ballondor27_Icon_spcial → Ballondor27).
    if let Some(rest) = binding_xml.strip_prefix("PlayerCardUI_") {
        let raw = rest.split('_').next().unwrap_or("").trim();
        if !raw.is_empty() && !raw.eq_ignore_ascii_case("Base") {
            if raw.eq_ignore_ascii_case("Ballondor27") {
                return "BDR 27".to_string();
            }
            return raw.to_string();
        }
    }
    let s = source.strip_prefix("PROGRAM_").unwrap_or(source).replace('_', " ");
    if s.trim().is_empty() {
        "FC Mobile".to_string()
    } else {
        s
    }
}

pub fn parse_renderz_player(p: &Value) -> Option<LiveCard> {
    let asset_id = p.get("assetId")?.as_i64()?;
    let card_name = p
        .get("cardName")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let f = p.get("firstName").and_then(|v| v.as_str()).unwrap_or("");
            let l = p.get("lastName").and_then(|v| v.as_str()).unwrap_or("");
            let full = format!("{} {}", f, l).trim().to_string();
            if full.is_empty() {
                None
            } else {
                Some(full)
            }
        })?;
    let position = p.get("position")?.as_str()?.trim().to_uppercase();
    let ovr = p.get("rating")?.as_i64()? as i32;
    let source = p.get("source").and_then(|v| v.as_str()).unwrap_or("");
    let binding_xml = p.get("bindingXml").and_then(|v| v.as_str()).unwrap_or("");
    let season = format_season(source, binding_xml);

    let alt_positions = p
        .get("potentialPositions")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_uppercase())).collect())
        .unwrap_or_default();

    let avg = if position == "GK" { p.get("avgGkStats").or_else(|| p.get("avgStats")) } else { p.get("avgStats") };
    let stat = |k: &str| avg.and_then(|a| a.get(k)).and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let sub = p.get("stats");
    let sub_stat = |k: &str| sub.and_then(|s| s.get(k)).and_then(|v| v.as_i64()).unwrap_or(0) as i32;

    let playstyles = p
        .get("playStyles")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|ps| {
                    let raw_name = ps.get("name")?.as_str()?;
                    let level = ps.get("level").and_then(|v| v.as_u64()).unwrap_or(1).clamp(1, 3) as u8;
                    Some(PlayStyle { name: map_playstyle_name(raw_name), level })
                })
                .collect()
        })
        .unwrap_or_default();

    let traits = p
        .get("traits")
        .and_then(|v| v.as_array())
        .map(|arr| {
            let mut out = Vec::new();
            for t in arr {
                if let Some(id) = t.get("id").and_then(|v| v.as_i64()) {
                    if let Some(label) = map_trait_id(id) {
                        if !out.iter().any(|x| x == label) {
                            out.push(label.to_string());
                        }
                    }
                }
            }
            out
        })
        .unwrap_or_default();

    let skill_moves = p.get("skillMovesLevel").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
    let weak_foot = p.get("weakFoot").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
    let market_price_coins = p
        .get("priceData")
        .and_then(|pd| pd.get("0"))
        .and_then(|p0| p0.get("basePrice"))
        .and_then(|v| v.as_i64())
        .filter(|v| *v > 0);

    let card = Card {
        id: format!("renderz-{}", asset_id),
        name: card_name,
        season,
        position,
        alt_positions,
        ovr,
        shards: 0,
        playstyles,
        traits,
        skill_moves,
        weak_foot,
        stats: Stats {
            pace: stat("avg1"),
            shooting: stat("avg2"),
            passing: stat("avg3"),
            dribbling: stat("avg4"),
            defending: stat("avg5"),
            physical: stat("avg6"),
        },
        substats: SubStats { heading: sub_stat("hea"), stamina: sub_stat("sta") },
        source_url: Some(format!("https://renderz.app/player/{}", asset_id)),
        data_source: Some(
            "RenderZ FC Mobile live API (chỉ số thật cập nhật trực tiếp; giá mảnh và trạng thái Garena không lấy từ RenderZ)"
                .to_string(),
        ),
    };
    Some(LiveCard { card, market_price_coins })
}

/// Tìm thẻ FC Mobile trực tiếp từ RenderZ API (có khử trùng lặp biến thể tradeable/untradeable).
pub fn search_live_players(
    player_name: Option<&str>,
    position: Option<&str>,
    min_ovr: Option<i32>,
    max_ovr: Option<i32>,
    sort_by: Option<&str>,
    limit: usize,
) -> Result<Vec<LiveCard>> {
    search_live_players_capped(player_name, position, min_ovr, max_ovr, sort_by, limit.clamp(1, 10))
}

fn search_live_players_capped(
    player_name: Option<&str>,
    position: Option<&str>,
    min_ovr: Option<i32>,
    max_ovr: Option<i32>,
    sort_by: Option<&str>,
    limit: usize,
) -> Result<Vec<LiveCard>> {
    // Lấy nhiều hơn để khử các bản trùng (tradeable / untradeable cùng cầu thủ, OVR, chỉ số).
    let fetch_size = (limit * 3).clamp(12, 80);
    let body = build_search_body(player_name, position, min_ovr, max_ovr, sort_by, fetch_size);
    let encoded = encode_query(&body)?;
    let url = format!("{}?v=1&q={}", RENDERZ_SEARCH_URL, encoded);
    let resp = agent()
        .get(&url)
        .set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        )
        .set("Accept", "application/json")
        .set("Referer", "https://renderz.app/players")
        .call()
        .map_err(|e| anyhow!("RenderZ API lỗi: {}", describe_error(e)))?;
    let value: Value = resp.into_json()?;
    let players =
        value.get("players").and_then(|v| v.as_array()).ok_or_else(|| anyhow!("RenderZ trả về thiếu mảng players"))?;

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in players {
        let Some(live) = parse_renderz_player(p) else { continue };
        let dedupe_key = (
            live.card.name.to_lowercase(),
            live.card.position.clone(),
            live.card.ovr,
            live.card.stats.pace,
            live.card.stats.shooting,
            live.card.stats.dribbling,
        );
        if seen.insert(dedupe_key) {
            out.push(live);
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok(out)
}

fn fetch_players_by_ids(asset_ids: &[i64]) -> Result<Vec<LiveCard>> {
    if asset_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for chunk in asset_ids.chunks(25) {
        let body = json!({
            "query": {"bool": {"must": [{"terms": {"assetId": chunk}}], "should": [], "must_not": []}},
            "sort": [{"rating": {"order": "desc"}}, {"assetId": {"order": "desc"}}],
            "_source": [],
            "from": 0,
            "size": 50
        });
        let encoded = encode_query(&body)?;
        let url = format!("{}?v=1&q={}", RENDERZ_SEARCH_URL, encoded);
        let resp = agent()
            .get(&url)
            .set(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            )
            .set("Accept", "application/json")
            .set("Referer", "https://renderz.app/players")
            .call()
            .map_err(|e| anyhow!("RenderZ API lỗi: {}", describe_error(e)))?;
        let value: Value = resp.into_json()?;
        let players = value.get("players").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        for p in &players {
            let Some(live) = parse_renderz_player(p) else { continue };
            let key = (
                live.card.name.to_lowercase(),
                live.card.position.clone(),
                live.card.ovr,
                live.card.stats.pace,
                live.card.stats.shooting,
                live.card.stats.dribbling,
            );
            if seen.insert(key) {
                out.push(live);
            }
        }
    }
    Ok(out)
}

/// Đồng bộ hàng loạt thẻ FC Mobile thật (đủ 13 vị trí + Top 20 fcmobileforum.com + giá mảnh) vào SQLite.
pub fn sync_live_catalog(state: &mut State, per_position: usize) -> Result<usize> {
    const POSITIONS: [&str; 13] = ["ST", "CF", "LW", "RW", "CAM", "CM", "CDM", "LM", "RM", "CB", "LB", "RB", "GK"];
    let mut total = 0usize;
    for pos in POSITIONS {
        let list = search_live_players_capped(None, Some(pos), Some(115), None, None, per_position.clamp(1, 30))?;
        for live in list {
            crate::db::store_card(state, live.card)?;
            total += 1;
        }
    }
    if let Ok(forum_cards) = crate::fcmforum::fetch_live_players() {
        for card in forum_cards {
            // Giữ trạng thái Garena nếu trùng thẻ; cập nhật bản có shards từ Star Signing.
            if let Some(existing) = state.cards.iter().find(|c| {
                c.name.eq_ignore_ascii_case(&card.name)
                    && c.position == card.position
                    && c.ovr == card.ovr
                    && c.stats.pace == card.stats.pace
            }) {
                let mut merged = existing.clone();
                if card.shards > 0 && merged.shards == 0 {
                    merged.shards = card.shards;
                    crate::db::store_card(state, merged)?;
                }
            } else {
                crate::db::store_card(state, card)?;
                total += 1;
            }
        }
    }
    if let Ok(top20) = crate::fcmforum::fetch_all_top20_entries() {
        let mut shard_by_id: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
        let mut ids: Vec<i64> = Vec::new();
        for entry in &top20 {
            if let Some(cid) = &entry.card_id {
                if let Ok(num) = cid.parse::<i64>() {
                    if !ids.contains(&num) {
                        ids.push(num);
                    }
                }
                if let Ok(mv) = entry.market_value.replace(',', "").parse::<i64>() {
                    if mv > 0 {
                        shard_by_id.insert(cid.clone(), mv);
                    }
                }
            }
        }
        if let Ok(extra) = fetch_players_by_ids(&ids) {
            for mut live in extra {
                let raw_id = live.card.id.strip_prefix("renderz-").unwrap_or("");
                if live.card.shards == 0 {
                    if let Some(&sh) = shard_by_id.get(raw_id) {
                        live.card.shards = sh;
                    }
                }
                if !state.cards.iter().any(|c| {
                    c.id == live.card.id
                        || (c.name.eq_ignore_ascii_case(&live.card.name)
                            && c.position == live.card.position
                            && c.ovr == live.card.ovr
                            && c.stats.pace == live.card.stats.pace)
                }) {
                    crate::db::store_card(state, live.card)?;
                    total += 1;
                }
            }
        }
        // Cập nhật giá mảnh cho thẻ đã có nếu shards đang bằng 0.
        let updates: Vec<Card> = state
            .cards
            .iter()
            .filter_map(|c| {
                if c.shards > 0 {
                    return None;
                }
                let raw_id = c.id.strip_prefix("renderz-").or_else(|| c.id.strip_prefix("fcmforum-"))?;
                shard_by_id.get(raw_id).map(|&sh| {
                    let mut u = c.clone();
                    u.shards = sh;
                    u
                })
            })
            .collect();
        for u in updates {
            crate::db::store_card(state, u)?;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_query_produces_url_safe_base64() {
        let body = build_search_body(Some("Mbappe"), Some("ST"), Some(122), Some(125), Some("pace"), 10);
        let q = encode_query(&body).expect("encode");
        assert!(!q.is_empty());
        assert!(!q.contains('+') && !q.contains('/') && !q.contains('='));
    }

    #[test]
    fn parse_renderz_player_extracts_full_card() {
        let sample = json!({
            "assetId": 24053810,
            "cardName": "Mbappé",
            "position": "ST",
            "potentialPositions": ["LW"],
            "rating": 123,
            "source": "PROGRAM_BD27",
            "bindingXml": "PlayerCardUI_Ballondor27_Live",
            "playStyles": [
                {"name": "PLAYSTYLE_POWER_SHOT", "level": 1},
                {"name": "PLAYSTYLE_TRICKSTER", "level": 2}
            ],
            "traits": [{"id": 13}, {"id": 16}],
            "skillMovesLevel": 5,
            "weakFoot": 4,
            "avgStats": {"avg1": 161, "avg2": 156, "avg3": 141, "avg4": 153, "avg5": 90, "avg6": 139},
            "stats": {"hea": 146, "sta": 88},
            "priceData": {"0": {"basePrice": 2140000000}}
        });
        let live = parse_renderz_player(&sample).expect("parse");
        assert_eq!(live.card.id, "renderz-24053810");
        assert_eq!(live.card.name, "Mbappé");
        assert_eq!(live.card.season, "BDR 27");
        assert_eq!(live.card.position, "ST");
        assert_eq!(live.card.alt_positions, vec!["LW"]);
        assert_eq!(live.card.ovr, 123);
        assert_eq!(live.card.stats.pace, 161);
        assert_eq!(live.card.substats.heading, 146);
        assert_eq!(live.card.substats.stamina, 88);
        assert_eq!(live.card.playstyles.len(), 2);
        assert_eq!(live.card.playstyles[1].level, 2);
        assert_eq!(live.card.traits, vec!["Sút Xoáy", "Sút Xa"]);
        assert_eq!(live.market_price_coins, Some(2_140_000_000));
    }
}
