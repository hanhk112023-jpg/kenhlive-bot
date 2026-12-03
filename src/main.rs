use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlayStyle {
    name: String,
    level: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stats {
    pace: i32,
    shooting: i32,
    passing: i32,
    dribbling: i32,
    defending: i32,
    physical: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SubStats {
    heading: i32,
    stamina: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Card {
    id: String,
    name: String,
    season: String,
    position: String,
    #[serde(default)]
    alt_positions: Vec<String>,
    ovr: i32,
    shards: i64,
    playstyles: Vec<PlayStyle>,
    #[serde(default)]
    traits: Vec<String>,
    skill_moves: u8,
    weak_foot: u8,
    stats: Stats,
    substats: SubStats,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    data_source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Availability {
    exchangeable: bool,
    #[serde(default)]
    note: String,
}

const HISTORY_TOKEN_BUDGET: usize = 100_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    content: String,
    ts: u64,
}

#[derive(Debug, Clone)]
struct AiConfig {
    api_key: Option<String>,
    base_url: String,
    model: String,
    reasoning_model: String,
}

struct State {
    cards: Vec<Card>,
    availability: HashMap<String, Availability>,
    db_path: PathBuf,
    admin_chat_id: Option<i64>,
    history: HashMap<String, Vec<ChatMessage>>,
    telegram_offset: i64,
    ai: AiConfig,
}

fn env_path(key: &str, default: &str) -> PathBuf {
    env::var(key).map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(default))
}

fn open_db(path: &PathBuf) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS cards (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            season TEXT NOT NULL,
            position TEXT NOT NULL,
            ovr INTEGER NOT NULL,
            shards INTEGER NOT NULL,
            skill_moves INTEGER NOT NULL,
            weak_foot INTEGER NOT NULL,
            pace INTEGER NOT NULL,
            shooting INTEGER NOT NULL,
            passing INTEGER NOT NULL,
            dribbling INTEGER NOT NULL,
            defending INTEGER NOT NULL,
            physical INTEGER NOT NULL,
            heading INTEGER NOT NULL,
            stamina INTEGER NOT NULL,
            source_url TEXT,
            data_source TEXT
        );
        CREATE TABLE IF NOT EXISTS playstyles (
            card_id TEXT NOT NULL,
            name TEXT NOT NULL,
            level INTEGER NOT NULL,
            PRIMARY KEY(card_id, name)
        );
        CREATE TABLE IF NOT EXISTS alt_positions (
            card_id TEXT NOT NULL,
            position TEXT NOT NULL,
            PRIMARY KEY(card_id, position)
        );
        CREATE TABLE IF NOT EXISTS traits (
            card_id TEXT NOT NULL,
            name TEXT NOT NULL,
            PRIMARY KEY(card_id, name)
        );
        CREATE TABLE IF NOT EXISTS availability (
            card_id TEXT PRIMARY KEY,
            exchangeable INTEGER NOT NULL,
            note TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            chat_id TEXT NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            ts INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_history_chat_id ON history(chat_id, id);
        CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );",
    )?;
    Ok(conn)
}

fn load_cards_db(conn: &Connection) -> Result<Vec<Card>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, season, position, ovr, shards, skill_moves, weak_foot, pace, shooting, passing, dribbling, defending, physical, heading, stamina, source_url, data_source FROM cards ORDER BY ovr DESC, name ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Card {
            id: row.get(0)?,
            name: row.get(1)?,
            season: row.get(2)?,
            position: row.get(3)?,
            alt_positions: Vec::new(),
            ovr: row.get(4)?,
            shards: row.get(5)?,
            playstyles: Vec::new(),
            traits: Vec::new(),
            skill_moves: row.get(6)?,
            weak_foot: row.get(7)?,
            stats: Stats { pace: row.get(8)?, shooting: row.get(9)?, passing: row.get(10)?, dribbling: row.get(11)?, defending: row.get(12)?, physical: row.get(13)? },
            substats: SubStats { heading: row.get(14)?, stamina: row.get(15)? },
            source_url: row.get(16)?,
            data_source: row.get(17)?,
        })
    })?;
    let mut cards = Vec::new();
    for row in rows {
        let mut card = row?;
        let mut ps_stmt = conn.prepare("SELECT name, level FROM playstyles WHERE card_id = ?1 ORDER BY level DESC, name ASC")?;
        let ps_rows = ps_stmt.query_map(params![card.id], |r| Ok(PlayStyle { name: r.get(0)?, level: r.get(1)? }))?;
        for ps in ps_rows { card.playstyles.push(ps?); }
        let mut trait_stmt = conn.prepare("SELECT name FROM traits WHERE card_id = ?1 ORDER BY name ASC")?;
        let trait_rows = trait_stmt.query_map(params![card.id], |r| r.get::<_, String>(0))?;
        for t in trait_rows { card.traits.push(t?); }
        let mut alt_stmt = conn.prepare("SELECT position FROM alt_positions WHERE card_id = ?1 ORDER BY position ASC")?;
        let alt_rows = alt_stmt.query_map(params![card.id], |r| r.get::<_, String>(0))?;
        for pos in alt_rows { card.alt_positions.push(pos?); }
        cards.push(card);
    }
    Ok(cards)
}

fn save_cards_db(conn: &mut Connection, cards: &[Card]) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM playstyles", [])?;
    tx.execute("DELETE FROM traits", [])?;
    tx.execute("DELETE FROM alt_positions", [])?;
    tx.execute("DELETE FROM cards", [])?;
    for card in cards {
        tx.execute(
            "INSERT INTO cards (id, name, season, position, ovr, shards, skill_moves, weak_foot, pace, shooting, passing, dribbling, defending, physical, heading, stamina, source_url, data_source) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![card.id, card.name, card.season, card.position, card.ovr, card.shards, card.skill_moves, card.weak_foot, card.stats.pace, card.stats.shooting, card.stats.passing, card.stats.dribbling, card.stats.defending, card.stats.physical, card.substats.heading, card.substats.stamina, card.source_url, card.data_source],
        )?;
        for ps in &card.playstyles {
            tx.execute("INSERT INTO playstyles (card_id, name, level) VALUES (?1, ?2, ?3)", params![card.id, ps.name, ps.level])?;
        }
        for t in &card.traits {
            tx.execute("INSERT INTO traits (card_id, name) VALUES (?1, ?2)", params![card.id, t])?;
        }
        for pos in &card.alt_positions {
            tx.execute("INSERT INTO alt_positions (card_id, position) VALUES (?1, ?2)", params![card.id, pos])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn load_availability_db(conn: &Connection) -> Result<HashMap<String, Availability>> {
    let mut stmt = conn.prepare("SELECT card_id, exchangeable, note FROM availability")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, Availability { exchangeable: row.get::<_, i64>(1)? != 0, note: row.get(2)? }))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, availability) = row?;
        out.insert(id, availability);
    }
    Ok(out)
}

fn save_availability_db(conn: &mut Connection, availability: &HashMap<String, Availability>) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM availability", [])?;
    for (id, item) in availability {
        tx.execute("INSERT INTO availability (card_id, exchangeable, note) VALUES (?1, ?2, ?3)", params![id, if item.exchangeable { 1 } else { 0 }, item.note])?;
    }
    tx.commit()?;
    Ok(())
}

fn load_history_db(conn: &Connection) -> Result<HashMap<String, Vec<ChatMessage>>> {
    let mut stmt = conn.prepare("SELECT chat_id, role, content, ts FROM history ORDER BY id ASC")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, ChatMessage { role: row.get(1)?, content: row.get(2)?, ts: row.get::<_, i64>(3)? as u64 }))
    })?;
    let mut out: HashMap<String, Vec<ChatMessage>> = HashMap::new();
    for row in rows {
        let (chat_id, message) = row?;
        out.entry(chat_id).or_default().push(message);
    }
    for messages in out.values_mut() {
        trim_history(messages);
    }
    Ok(out)
}

fn save_history_db(conn: &mut Connection, history: &HashMap<String, Vec<ChatMessage>>) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM history", [])?;
    for (chat_id, messages) in history {
        for message in messages {
            tx.execute("INSERT INTO history (chat_id, role, content, ts) VALUES (?1, ?2, ?3, ?4)", params![chat_id, message.role, message.content, message.ts as i64])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn load_meta_i64(conn: &Connection, key: &str) -> i64 {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |row| row.get::<_, String>(0))
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
}

fn save_telegram_offset(state: &State) -> Result<()> {
    let conn = open_db(&state.db_path)?;
    conn.execute("INSERT INTO meta (key, value) VALUES ('telegram_offset', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![state.telegram_offset.to_string()])?;
    Ok(())
}

fn seed_ronaldo_card() -> Card {
    Card {
        id: "fcmhub-30922856-ronaldo-bdr27".to_string(),
        name: "Ronaldo".to_string(),
        season: "BDR 27".to_string(),
        position: "ST".to_string(),
        alt_positions: Vec::new(),
        ovr: 123,
        shards: 60984,
        playstyles: vec![
            PlayStyle { name: "Ảo Thuật Gia".to_string(), level: 2 },
            PlayStyle { name: "Sát Thủ Vòng Cấm".to_string(), level: 1 },
        ],
        traits: vec!["Phá Bẫy Việt Vị".to_string(), "Sút Xoáy".to_string(), "Rê bóng nhanh".to_string(), "Sút Má Ngoài".to_string()],
        skill_moves: 5,
        weak_foot: 5,
        stats: Stats { pace: 163, shooting: 161, passing: 154, dribbling: 163, defending: 90, physical: 143 },
        substats: SubStats { heading: 149, stamina: 85 },
        source_url: Some("https://vn.fcmhub.com/players/30922856/ronaldo".to_string()),
        data_source: Some("FCMHub VN card page, checked 2026-12-03 (reference only, not Garena in-game data)".to_string()),
    }
}

fn load_state() -> Result<State> {
    let db_path = env_path("DB_PATH", "data/bot.sqlite3");
    let mut conn = open_db(&db_path)?;
    let mut cards = load_cards_db(&conn)?;
    let mut availability = load_availability_db(&conn)?;
    if cards.is_empty() {
        let legacy_cards_path = env_path("CARDS_PATH", "data/cards.json");
        if legacy_cards_path.exists() {
            let text = fs::read_to_string(&legacy_cards_path)?;
            cards = serde_json::from_str(&text)?;
        }
        if cards.is_empty() {
            cards = vec![seed_ronaldo_card()];
        }
        save_cards_db(&mut conn, &cards)?;
    }
    if availability.is_empty() {
        let legacy_availability_path = env_path("GARENA_PATH", "data/garena_availability.json");
        if legacy_availability_path.exists() {
            let text = fs::read_to_string(&legacy_availability_path)?;
            availability = serde_json::from_str(&text).unwrap_or_default();
        }
        if availability.is_empty() {
            availability.insert("fcmhub-30922856-ronaldo-bdr27".to_string(), Availability { exchangeable: true, note: "Người dùng xác nhận trong Garena ngày 02/12/2026: trong nhóm thẻ đã bàn chỉ còn Ronaldo BDR đổi mảnh được.".to_string() });
        }
        save_availability_db(&mut conn, &availability)?;
    }
    let history = load_history_db(&conn)?;
    let telegram_offset = load_meta_i64(&conn, "telegram_offset");
    let admin_chat_id = env::var("ADMIN_CHAT_ID").ok().and_then(|v| v.parse::<i64>().ok());
    let ai = AiConfig {
        api_key: env::var("NVIDIA_API_KEY").ok().or_else(|| env::var("AI_API_KEY").ok()).or_else(|| env::var("OPENAI_API_KEY").ok()).filter(|v| !v.trim().is_empty()),
        base_url: env::var("AI_BASE_URL").unwrap_or_else(|_| "https://integrate.api.nvidia.com/v1".to_string()),
        model: env::var("AI_MODEL").unwrap_or_else(|_| "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string()),
        reasoning_model: env::var("AI_REASONING_MODEL").unwrap_or_else(|_| "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string()),
    };
    Ok(State { cards, availability, db_path, admin_chat_id, history, telegram_offset, ai })
}

fn save_cards(state: &State) -> Result<()> {
    let mut conn = open_db(&state.db_path)?;
    save_cards_db(&mut conn, &state.cards)
}

fn save_availability(state: &State) -> Result<()> {
    let mut conn = open_db(&state.db_path)?;
    save_availability_db(&mut conn, &state.availability)
}

fn now_ts() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn estimate_tokens(text: &str) -> usize {
    let chars = text.chars().count();
    let words = text.split_whitespace().count();
    ((chars + 2) / 3).max(words).max(1)
}

fn history_tokens(messages: &[ChatMessage]) -> usize {
    messages.iter().map(|m| estimate_tokens(&m.content) + 4).sum()
}

fn trim_history(messages: &mut Vec<ChatMessage>) {
    let mut total = history_tokens(messages);
    let mut start = 0;
    while total > HISTORY_TOKEN_BUDGET && start + 1 < messages.len() {
        total -= estimate_tokens(&messages[start].content) + 4;
        start += 1;
    }
    if start > 0 {
        messages.drain(0..start);
    }
}

fn save_history(state: &State) -> Result<()> {
    let mut conn = open_db(&state.db_path)?;
    save_history_db(&mut conn, &state.history)
}

fn push_history(state: &mut State, chat_id: i64, role: &str, content: &str) {
    let key = chat_id.to_string();
    let messages = state.history.entry(key).or_default();
    messages.push(ChatMessage { role: role.to_string(), content: content.to_string(), ts: now_ts() });
    trim_history(messages);
    let _ = save_history(state);
}

fn recent_history(state: &State, chat_id: i64) -> Vec<ChatMessage> {
    let mut messages = state.history.get(&chat_id.to_string()).cloned().unwrap_or_default();
    trim_history(&mut messages);
    messages
}

fn last_mentioned_card(state: &State, chat_id: i64) -> Option<Card> {
    for msg in recent_history(state, chat_id).iter().rev() {
        let q = fold(&msg.content);
        let found = mentioned_cards(state, &q);
        if let Some(card) = found.into_iter().next() {
            return Some(card);
        }
    }
    None
}

fn fold_char(c: char) -> char {
    match c {
        'à'|'á'|'ả'|'ã'|'ạ'|'ă'|'ằ'|'ắ'|'ẳ'|'ẵ'|'ặ'|'â'|'ầ'|'ấ'|'ẩ'|'ẫ'|'ậ'|'À'|'Á'|'Ả'|'Ã'|'Ạ'|'Ă'|'Ằ'|'Ắ'|'Ẳ'|'Ẵ'|'Ặ'|'Â'|'Ầ'|'Ấ'|'Ẩ'|'Ẫ'|'Ậ' => 'a',
        'è'|'é'|'ẻ'|'ẽ'|'ẹ'|'ê'|'ề'|'ế'|'ể'|'ễ'|'ệ'|'È'|'É'|'Ẻ'|'Ẽ'|'Ẹ'|'Ê'|'Ề'|'Ế'|'Ể'|'Ễ'|'Ệ' => 'e',
        'ì'|'í'|'ỉ'|'ĩ'|'ị'|'Ì'|'Í'|'Ỉ'|'Ĩ'|'Ị' => 'i',
        'ò'|'ó'|'ỏ'|'õ'|'ọ'|'ô'|'ồ'|'ố'|'ổ'|'ỗ'|'ộ'|'ơ'|'ờ'|'ớ'|'ở'|'ỡ'|'ợ'|'Ò'|'Ó'|'Ỏ'|'Õ'|'Ọ'|'Ô'|'Ồ'|'Ố'|'Ổ'|'Ỗ'|'Ộ'|'Ơ'|'Ờ'|'Ớ'|'Ở'|'Ỡ'|'Ợ' => 'o',
        'ù'|'ú'|'ủ'|'ũ'|'ụ'|'ư'|'ừ'|'ứ'|'ử'|'ữ'|'ự'|'Ù'|'Ú'|'Ủ'|'Ũ'|'Ụ'|'Ư'|'Ừ'|'Ứ'|'Ử'|'Ữ'|'Ự' => 'u',
        'ỳ'|'ý'|'ỷ'|'ỹ'|'ỵ'|'Ỳ'|'Ý'|'Ỷ'|'Ỹ'|'Ỵ' => 'y',
        'đ'|'Đ' => 'd',
        _ => c.to_ascii_lowercase(),
    }
}

fn fold(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

fn format_shards(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 { out.push('.'); }
        out.push(ch);
    }
    if n < 0 { format!("-{}", out) } else { out }
}

fn garena_label(state: &State, card: &Card) -> String {
    match state.availability.get(&card.id) {
        Some(a) if a.exchangeable => "Garena: còn đổi mảnh được (đã xác nhận)".to_string(),
        Some(_) => "Garena: không còn đổi mảnh được (đã xác nhận)".to_string(),
        None => "Garena: chưa xác nhận còn đổi mảnh được".to_string(),
    }
}

fn weakness(card: &Card) -> Option<String> {
    let mut notes = Vec::new();
    if card.substats.stamina <= 82 { notes.push("thể lực thấp"); }
    if card.position == "ST" && card.stats.physical < 140 { notes.push("thể chất chưa cao cho ST tì đè"); }
    if card.position == "ST" && card.substats.heading < 145 { notes.push("đánh đầu không phải điểm mạnh"); }
    if card.stats.pace < 105 && matches!(card.position.as_str(), "ST"|"LW"|"RW"|"LB"|"RB") { notes.push("tốc độ hạn chế"); }
    if notes.is_empty() { None } else { Some(notes.join(", ")) }
}

fn format_card(state: &State, card: &Card) -> String {
    let playstyles = if card.playstyles.is_empty() {
        "chưa rõ".to_string()
    } else {
        card.playstyles.iter().map(|p| format!("{} {}", p.name, p.level)).collect::<Vec<_>>().join(", ")
    };
    let traits = if card.traits.is_empty() { "chưa rõ".to_string() } else { card.traits.join(", ") };
    let weak = weakness(card).map(|w| format!(" ({})", w)).unwrap_or_default();
    format!(
        "{} ({}) · OVR {} · {} mảnh\n- PlayStyle: {}\n- Kỹ năng ẩn: {}\n- Sao: {}★/{}★\n- Tốc độ {} · Rê {} · Thể chất {} · Đánh đầu {} · Thể lực {}{}\n- {}",
        card.name,
        card.season,
        card.ovr,
        format_shards(card.shards),
        playstyles,
        traits,
        card.skill_moves,
        card.weak_foot,
        card.stats.pace,
        card.stats.dribbling,
        card.stats.physical,
        card.substats.heading,
        card.substats.stamina,
        weak,
        garena_label(state, card)
    )
}

fn position_weights(position: &str) -> [f64; 8] {
    // pace, shooting, passing, dribbling, defending, physical, heading, stamina
    match position {
        "ST" | "CF" => [0.18, 0.24, 0.08, 0.18, 0.01, 0.13, 0.10, 0.08],
        "LW" | "RW" => [0.24, 0.14, 0.14, 0.24, 0.02, 0.07, 0.05, 0.10],
        "CAM" => [0.12, 0.15, 0.24, 0.24, 0.03, 0.06, 0.04, 0.12],
        "CM" => [0.10, 0.08, 0.26, 0.18, 0.14, 0.10, 0.04, 0.10],
        "CDM" => [0.08, 0.03, 0.18, 0.10, 0.28, 0.16, 0.07, 0.10],
        "LB" | "RB" | "LWB" | "RWB" => [0.20, 0.02, 0.14, 0.12, 0.26, 0.11, 0.05, 0.10],
        "CB" => [0.10, 0.01, 0.08, 0.04, 0.34, 0.20, 0.14, 0.09],
        _ => [0.14, 0.12, 0.14, 0.14, 0.14, 0.12, 0.08, 0.12],
    }
}

fn keyword_bonus(text: &str, position: &str) -> f64 {
    let t = fold(text);
    let mut bonus = 0.0;
    let has = |keys: &[&str]| keys.iter().any(|k| t.contains(k));
    match position {
        "ST" | "CF" => {
            if has(&["sat thu", "clinical", "finesse", "sut xoay"]) { bonus += 2.2; }
            if has(&["ao thuat", "trickster", "flair", "re bong nhanh", "speed dribbler"]) { bonus += 1.6; }
            if has(&["pha bay", "offside", "rapid", "sieu but toc"]) { bonus += 1.5; }
            if has(&["co bap", "power", "khong chien", "aerial", "danh dau manh"]) { bonus += 1.3; }
        }
        "LW" | "RW" => {
            if has(&["rapid", "sieu but toc", "speed dribbler", "re bong nhanh"]) { bonus += 2.0; }
            if has(&["finesse", "sut xoay", "trickster", "ao thuat"]) { bonus += 1.5; }
        }
        "CAM" | "CM" => {
            if has(&["incisive", "kien tao", "playmaker", "chuyen"]) { bonus += 2.0; }
            if has(&["finesse", "sut xoay", "flair", "tinh te"]) { bonus += 1.2; }
        }
        "CDM" | "CB" | "LB" | "RB" | "LWB" | "RWB" => {
            if has(&["block", "chan", "aerial", "khong chien", "power header", "danh dau manh"]) { bonus += 1.8; }
            if has(&["rapid", "sieu but toc", "speed dribbler"]) { bonus += 1.0; }
        }
        _ => {}
    }
    bonus
}

fn score_card(card: &Card, position: &str) -> f64 {
    let w = position_weights(position);
    let vals = [
        card.stats.pace as f64,
        card.stats.shooting as f64,
        card.stats.passing as f64,
        card.stats.dribbling as f64,
        card.stats.defending as f64,
        card.stats.physical as f64,
        card.substats.heading as f64,
        card.substats.stamina as f64,
    ];
    let mut score: f64 = vals.iter().zip(w.iter()).map(|(v, weight)| v * weight).sum();
    score += card.ovr as f64 * 0.08;
    score += (card.skill_moves as f64 + card.weak_foot as f64) * 0.35;
    for ps in &card.playstyles {
        score += ps.level as f64 * (0.7 + keyword_bonus(&ps.name, position));
    }
    for tr in &card.traits {
        score += 0.45 + keyword_bonus(tr, position) * 0.45;
    }
    if card.position != position && !card.alt_positions.iter().any(|p| p == position) {
        score -= 4.0;
    }
    score
}

fn matches_position(card: &Card, position: &str) -> bool {
    card.position == position || card.alt_positions.iter().any(|p| p == position)
}

fn recommend(state: &State, position: &str, max_shards: Option<i64>, min_ovr: Option<i32>, garena_only: bool, limit: usize) -> Vec<Card> {
    let mut cards: Vec<Card> = state.cards.iter().cloned().filter(|c| {
        matches_position(c, position)
            && max_shards.map(|m| c.shards <= m).unwrap_or(true)
            && min_ovr.map(|m| c.ovr >= m).unwrap_or(true)
            && (!garena_only || state.availability.get(&c.id).map(|a| a.exchangeable).unwrap_or(false))
    }).collect();
    cards.sort_by(|a, b| score_card(b, position).partial_cmp(&score_card(a, position)).unwrap_or(std::cmp::Ordering::Equal));
    cards.truncate(limit);
    cards
}

#[derive(Debug, Clone)]
struct Intent {
    position: String,
    max_shards: Option<i64>,
    min_ovr: Option<i32>,
    garena_only: bool,
    styles: Vec<String>,
    mentioned: Vec<Card>,
    compare: bool,
    analyze: bool,
}

fn detect_position(q: &str) -> String {
    if q.contains("hau ve phai") || q.contains(" rb") || q.contains("right back") { "RB".to_string() }
    else if q.contains("hau ve trai") || q.contains(" lb") || q.contains("left back") { "LB".to_string() }
    else if q.contains("trung ve") || q.contains(" cb") { "CB".to_string() }
    else if q.contains("tien dao") || q.contains(" st") || q.contains("striker") || q.contains("cam") && q.contains("tien dao") { "ST".to_string() }
    else if q.contains("tien ve cong") || q.contains(" cam") { "CAM".to_string() }
    else if q.contains("tien ve phong ngu") || q.contains(" cdm") { "CDM".to_string() }
    else if q.contains("tien ve") || q.contains(" cm") { "CM".to_string() }
    else if q.contains("canh trai") || q.contains(" lw") { "LW".to_string() }
    else if q.contains("canh phai") || q.contains(" rw") { "RW".to_string() }
    else { "ST".to_string() }
}

fn detect_styles(q: &str) -> Vec<String> {
    let mut styles = Vec::new();
    let mut add = |name: &str, keys: &[&str]| {
        if keys.iter().any(|k| q.contains(k)) { styles.push(name.to_string()); }
    };
    add("speed", &["toc do", "nhanh", "but toc", "chay cho", "pha bay"]);
    add("dribbling", &["re", "ky thuat", "ao thuat", "xu ly", "qua nguoi"]);
    add("physical", &["ti de", "co bap", "the chat", "lam tuong", "tranh chap"]);
    add("heading", &["danh dau", "tat bong", "khong chien", "bong bong"]);
    add("stamina", &["the luc", "chay ca tran", "ben", "khong hut hoi"]);
    add("finishing", &["dut diem", "sat thu", "sut xoay", "ghi ban", "ket lieu"]);
    add("passing", &["chuyen", "kien tao", "chia bai", "phat dong"]);
    styles
}

fn mentioned_cards(state: &State, q: &str) -> Vec<Card> {
    state.cards.iter().cloned().filter(|c| {
        q.contains(&fold(&c.id))
            || q.contains(&fold(&c.name))
            || q.contains(&format!("{} {}", fold(&c.name), fold(&c.season)))
    }).collect()
}

fn parse_number(s: &str) -> Option<i64> {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() { None } else { digits.parse::<i64>().ok() }
}

fn parse_intent(state: &State, text: &str) -> Intent {
    let q = fold(text);
    let mentioned = mentioned_cards(state, &q);
    let position = if !mentioned.is_empty() && !q.contains("tien dao") && !q.contains("hau ve") && !q.contains("tien ve") && !q.contains("trung ve") {
        mentioned[0].position.clone()
    } else {
        detect_position(&q)
    };
    let garena_only = q.contains("con doi manh") || q.contains("doi manh duoc") || q.contains("garena") || q.contains("trong hop dong");
    let mut max_shards = None;
    let mut min_ovr = None;
    for token in q.split_whitespace() {
        if let Some(n) = parse_number(token) {
            if n >= 100 && n <= 130 { min_ovr = Some(n as i32); }
            else if n >= 500 { max_shards = Some(n); }
        }
    }
    if q.contains("122") || q.contains("123") { min_ovr = Some(122); }
    let compare = q.contains("so sanh") || q.contains(" vs ") || q.contains("hon") || q.contains("chon con nao") || mentioned.len() >= 2;
    let analyze = q.contains("phan tich") || q.contains("danh gia") || q.contains("co nen") || q.contains("ngon khong") || q.contains("phan") || q.contains("the nao");
    Intent { position, max_shards, min_ovr, garena_only, styles: detect_styles(&q), mentioned, compare, analyze }
}

fn style_bonus(card: &Card, styles: &[String]) -> f64 {
    let mut bonus = 0.0;
    let ps_text = fold(&card.playstyles.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(" "));
    let trait_text = fold(&card.traits.join(" "));
    let all = format!("{} {}", ps_text, trait_text);
    for style in styles {
        bonus += match style.as_str() {
            "speed" => (card.stats.pace as f64 - 120.0) * 0.05 + if all.contains("rapid") || all.contains("sieu but toc") || all.contains("pha bay") { 2.0 } else { 0.0 },
            "dribbling" => (card.stats.dribbling as f64 - 120.0) * 0.05 + if all.contains("ao thuat") || all.contains("trickster") || all.contains("re bong nhanh") { 2.0 } else { 0.0 },
            "physical" => (card.stats.physical as f64 - 120.0) * 0.06 + if all.contains("co bap") || all.contains("power") { 1.8 } else { 0.0 },
            "heading" => (card.substats.heading as f64 - 120.0) * 0.06 + if all.contains("khong chien") || all.contains("aerial") || all.contains("danh dau manh") { 2.0 } else { 0.0 },
            "stamina" => (card.substats.stamina as f64 - 80.0) * 0.10,
            "finishing" => (card.stats.shooting as f64 - 120.0) * 0.05 + if all.contains("sat thu") || all.contains("clinical") || all.contains("sut xoay") { 2.2 } else { 0.0 },
            "passing" => (card.stats.passing as f64 - 120.0) * 0.05 + if all.contains("kien tao") || all.contains("incisive") || all.contains("playmaker") { 2.0 } else { 0.0 },
            _ => 0.0,
        };
    }
    bonus
}

fn score_ai(card: &Card, intent: &Intent) -> f64 {
    score_card(card, &intent.position) + style_bonus(card, &intent.styles)
}

fn strengths(card: &Card) -> Vec<String> {
    let mut out = Vec::new();
    if card.stats.pace >= 155 { out.push("tốc độ rất cao".to_string()); }
    if card.stats.dribbling >= 155 { out.push("rê và xử lý bóng tốt".to_string()); }
    if card.stats.shooting >= 155 { out.push("dứt điểm mạnh".to_string()); }
    if card.stats.physical >= 150 { out.push("thể chất tốt để tì đè".to_string()); }
    if card.substats.heading >= 155 { out.push("đánh đầu mạnh".to_string()); }
    if card.substats.stamina >= 88 { out.push("thể lực ổn".to_string()); }
    if card.skill_moves == 5 && card.weak_foot == 5 { out.push("5 sao kỹ thuật và 5 sao chân yếu".to_string()); }
    if !card.playstyles.is_empty() { out.push(format!("PlayStyle {}", card.playstyles.iter().map(|p| format!("{} {}", p.name, p.level)).collect::<Vec<_>>().join(", "))); }
    if out.is_empty() { out.push("chỉ số tương đối cân bằng".to_string()); }
    out
}

fn risks(state: &State, card: &Card) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(w) = weakness(card) { out.push(w); }
    match state.availability.get(&card.id) {
        Some(a) if !a.exchangeable => out.push("Garena đã xác nhận không còn đổi mảnh được".to_string()),
        None => out.push("chưa xác nhận còn đổi mảnh được ở Garena".to_string()),
        _ => {}
    }
    if card.playstyles.is_empty() { out.push("PlayStyle chưa rõ trong dữ liệu".to_string()); }
    if card.traits.is_empty() { out.push("kỹ năng ẩn chưa rõ trong dữ liệu".to_string()); }
    out
}

fn verdict(state: &State, card: &Card, intent: &Intent) -> String {
    let garena_ok = state.availability.get(&card.id).map(|a| a.exchangeable).unwrap_or(false);
    if intent.garena_only && !garena_ok {
        return "chưa nên chốt, vì chưa xác nhận còn đổi mảnh được ở Garena".to_string();
    }
    if let Some(max) = intent.max_shards {
        if card.shards > max { return "vượt ngân sách mảnh bạn đưa".to_string(); }
    }
    let score = score_ai(card, intent);
    if score >= 150.0 { "nên lấy, đây là lựa chọn mạnh theo tiêu chí đã xét".to_string() }
    else if score >= 130.0 { "đáng cân nhắc, hợp nếu đúng lối chơi bạn muốn".to_string() }
    else { "chưa ưu tiên, chỉ lấy khi thiếu lựa chọn tốt hơn".to_string() }
}

fn render_ai(state: &State, cards: &[Card], intent: &Intent) -> String {
    if cards.is_empty() {
        if intent.garena_only {
            return "Mình chưa thấy thẻ nào trong dữ liệu được xác nhận còn đổi mảnh được ở Garena cho yêu cầu này. Giá mảnh tham khảo không đủ để kết luận còn đổi được.".to_string();
        }
        return "Mình chưa tìm thấy thẻ phù hợp trong dữ liệu hiện có. Bạn nói thêm vị trí, ngân sách mảnh, OVR hoặc lối chơi như tốc độ, tì đè, đánh đầu để mình lọc sát hơn.".to_string();
    }
    let mut out = String::new();
    for card in cards {
        out.push_str(&format_card(state, card));
        out.push_str("\n\n");
    }
    let best = &cards[0];
    out.push_str("Phân tích:\n");
    out.push_str(&format!("- Điểm mạnh của {}: {}.\n", best.name, strengths(best).join(", ")));
    let r = risks(state, best);
    if !r.is_empty() { out.push_str(&format!("- Rủi ro: {}.\n", r.join(", "))); }
    if cards.len() > 1 {
        let fastest = cards.iter().max_by_key(|c| c.stats.pace).unwrap();
        let strongest = cards.iter().max_by_key(|c| c.stats.physical).unwrap();
        let best_heading = cards.iter().max_by_key(|c| c.substats.heading).unwrap();
        out.push_str(&format!("- So nhanh: nhanh nhất là {}, tì đè tốt nhất là {}, đánh đầu tốt nhất là {}.\n", fastest.name, strongest.name, best_heading.name));
    }
    out.push_str(&format!("\nPhán: {} — {}. Giá mảnh chỉ là tham khảo; còn đổi được hay không lấy theo trạng thái Garena đã xác nhận.", best.name, verdict(state, best, intent)));
    out
}

fn ai_answer(state: &State, text: &str) -> String {
    let intent = parse_intent(state, text);
    let q = fold(text);
    if q.contains("xin chao") || q.contains("chao") || q.len() < 3 {
        return help_text();
    }
    let mut cards: Vec<Card>;
    if intent.compare && !intent.mentioned.is_empty() {
        cards = intent.mentioned.clone();
    } else if intent.analyze && intent.mentioned.len() == 1 && !q.contains("thay") && !q.contains("lua chon") {
        cards = intent.mentioned.clone();
    } else if !intent.mentioned.is_empty() && !q.contains("tim") && !q.contains("chon") && !q.contains("tot nhat") && !q.contains("nao") {
        cards = intent.mentioned.clone();
    } else {
        cards = recommend(state, &intent.position, intent.max_shards, intent.min_ovr, intent.garena_only, 5);
        for m in &intent.mentioned {
            if !cards.iter().any(|c| c.id == m.id) { cards.push(m.clone()); }
        }
    }
    cards.sort_by(|a, b| score_ai(b, &intent).partial_cmp(&score_ai(a, &intent)).unwrap_or(std::cmp::Ordering::Equal));
    cards.truncate(6);
    render_ai(state, &cards, &intent)
}

fn retrieved_context(state: &State, text: &str) -> String {
    let intent = parse_intent(state, text);
    let mut cards = if !intent.mentioned.is_empty() {
        intent.mentioned.clone()
    } else {
        recommend(state, &intent.position, intent.max_shards, intent.min_ovr, intent.garena_only, 6)
    };
    cards.sort_by(|a, b| score_ai(b, &intent).partial_cmp(&score_ai(a, &intent)).unwrap_or(std::cmp::Ordering::Equal));
    if cards.is_empty() {
        return "Không có thẻ phù hợp trong dữ liệu hiện có.".to_string();
    }
    cards.iter().map(|c| format_card(state, c)).collect::<Vec<_>>().join("\n\n")
}


fn is_card_question(state: &State, text: &str) -> bool {
    let q = fold(text);
    if !mentioned_cards(state, &q).is_empty() { return true; }
    let keywords = ["fc mobile", "fcmhub", "cau thu", "ovr", "manh", "playstyle", "ky nang an", "tien dao", "hau ve", "tien ve", "trung ve", "thu mon", "garena", "doi manh", "the ", " st", " rw", " lw", " cam", " cm", " cdm", " cb", " rb", " lb", "gk", "ronaldo", "messi", "mbappe", "haaland", "kane", "salah", "son", "de bruyne"];
    keywords.iter().any(|k| q.contains(k))
}

fn card_tool_json(state: &State, card: &Card, intent: &Intent) -> Value {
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

fn search_cards_tool(state: &State, args: &Value) -> Value {
    let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let mut intent = parse_intent(state, query);
    if let Some(pos) = args.get("position").and_then(|v| v.as_str()) {
        if !pos.trim().is_empty() { intent.position = pos.trim().to_uppercase(); }
    }
    if let Some(v) = args.get("min_ovr").and_then(|v| v.as_i64()) { intent.min_ovr = Some(v as i32); }
    if let Some(v) = args.get("max_shards").and_then(|v| v.as_i64()) { intent.max_shards = Some(v); }
    if let Some(v) = args.get("garena_only").and_then(|v| v.as_bool()) { intent.garena_only = v; }
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(6).clamp(1, 10) as usize;
    let mut cards = if !intent.mentioned.is_empty() && !fold(query).contains("tim") && !fold(query).contains("chon") {
        intent.mentioned.clone()
    } else {
        recommend(state, &intent.position, intent.max_shards, intent.min_ovr, intent.garena_only, limit)
    };
    for m in &intent.mentioned {
        if !cards.iter().any(|c| c.id == m.id) { cards.push(m.clone()); }
    }
    cards.sort_by(|a, b| score_ai(b, &intent).partial_cmp(&score_ai(a, &intent)).unwrap_or(std::cmp::Ordering::Equal));
    cards.truncate(limit);
    json!({
        "ok": true,
        "source": "local_sqlite",
        "query": query,
        "position": intent.position,
        "min_ovr": intent.min_ovr,
        "max_shards": intent.max_shards,
        "garena_only": intent.garena_only,
        "cards": cards.iter().map(|c| card_tool_json(state, c, &intent)).collect::<Vec<_>>(),
        "note": "Giá mảnh là tham khảo. Trạng thái còn đổi mảnh được chỉ lấy từ trường garena đã xác nhận, không suy từ FCMHub."
    })
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn fcmhub_search_url(args: &Value) -> String {
    if let Some(url) = args.get("url").and_then(|v| v.as_str()) {
        if url.starts_with("https://vn.fcmhub.com/players/") || url.starts_with("https://fcmhub.com/players/") {
            return url.to_string();
        }
    }
    let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let intent = parse_intent(&State { cards: vec![], availability: HashMap::new(), db_path: PathBuf::from("z"), admin_chat_id: None, history: HashMap::new(), telegram_offset: 0, ai: AiConfig { api_key: None, base_url: String::new(), model: String::new(), reasoning_model: String::new() } }, query);
    let position = args.get("position").and_then(|v| v.as_str()).map(|v| v.trim().to_uppercase()).filter(|v| !v.is_empty()).unwrap_or(intent.position);
    let min_ovr = args.get("min_ovr").and_then(|v| v.as_i64()).map(|v| v as i32).or(intent.min_ovr);
    let mut params = vec!["view=table".to_string(), "pageSize=24".to_string()];
    if !position.is_empty() {
        params.push(format!("position={}", url_encode(&position)));
        params.push("mainPosition=1".to_string());
    }
    if let Some(v) = min_ovr {
        params.push(format!("minOvr={}", v));
        if fold(query).contains("123") { params.push("maxOvr=123".to_string()); }
    }
    if !query.trim().is_empty() {
        params.push(format!("search={}", url_encode(query.trim())));
    }
    format!("https://vn.fcmhub.com/players?{}", params.join("&"))
}

fn extract_player_links(html: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(idx) = rest.find("/players/") {
        let tail = &rest[idx..];
        let end = tail.find(|c: char| c == '"' || c == '\'' || c == '<' || c == ' ' || c == '&').unwrap_or(tail.len());
        let path = &tail[..end];
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        if parts.len() >= 3 && parts[0] == "players" && parts[1].chars().all(|c| c.is_ascii_digit()) {
            let url = format!("https://vn.fcmhub.com/players/{}/{}", parts[1], parts[2]);
            if !out.contains(&url) { out.push(url); }
        }
        rest = &tail[end.min(tail.len())..];
        if rest.is_empty() { break; }
    }
    out
}

fn search_fcmhub_tool(state: &mut State, args: &Value) -> Value {
    let url = fcmhub_search_url(args);
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(3).clamp(1, 5) as usize;
    let links = if url.contains("/players/") && !url.contains("?") {
        vec![url.clone()]
    } else {
        match agent().get(&url).set("User-Agent", "Mozilla/5.0").call() {
            Ok(resp) => match resp.into_string() {
                Ok(html) => extract_player_links(&html),
                Err(e) => return json!({"ok": false, "source": "fcmhub_web", "url": url, "error": e.to_string(), "note": "Không lấy được FCMHub lúc này. Không bịa chỉ số."}),
            },
            Err(e) => return json!({"ok": false, "source": "fcmhub_web", "url": url, "error": e.to_string(), "note": "Không lấy được FCMHub lúc này. Không bịa chỉ số."}),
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
                if let Some(existing) = state.cards.iter_mut().find(|c| c.id == id) { *existing = card; } else { state.cards.push(card); }
                imported.push(id);
            }
            Err(e) => errors.push(json!({"url": link, "error": e.to_string()})),
        }
    }
    if !imported.is_empty() {
        let _ = save_cards(state);
    }
    let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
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

fn execute_ai_tool(state: &mut State, name: &str, args: &Value) -> Value {
    match name {
        "search_cards" => search_cards_tool(state, args),
        "search_fcmhub" => search_fcmhub_tool(state, args),
        "get_card" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let q = fold(query);
            let intent = parse_intent(state, query);
            let cards: Vec<Card> = state.cards.iter().filter(|c| q.contains(&fold(&c.name)) || q.contains(&fold(&c.id))).cloned().collect();
            json!({"ok": !cards.is_empty(), "source": "local_sqlite", "cards": cards.iter().map(|c| card_tool_json(state, c, &intent)).collect::<Vec<_>>()})
        }
        _ => json!({"ok": false, "error": "unknown tool"}),
    }
}

fn ai_tools() -> Value {
    json!([
        {"type": "function", "function": {"name": "search_cards", "description": "Tìm thẻ trong SQLite nội bộ theo câu hỏi, vị trí, OVR tối thiểu, ngân sách mảnh và trạng thái Garena đã xác nhận. Luôn gọi trước khi trả lời về thẻ/cầu thủ.", "parameters": {"type": "object", "properties": {"query": {"type": "string"}, "position": {"type": "string"}, "min_ovr": {"type": "integer"}, "max_shards": {"type": "integer"}, "garena_only": {"type": "boolean"}, "limit": {"type": "integer"}}, "required": ["query"]}}},
        {"type": "function", "function": {"name": "search_fcmhub", "description": "Đọc trang FCMHub VN công khai để tìm/import thẻ khi SQLite thiếu dữ liệu. FCMHub không có API công khai đã xác nhận; kết quả chỉ là tham khảo và Garena phải xác nhận riêng.", "parameters": {"type": "object", "properties": {"query": {"type": "string"}, "position": {"type": "string"}, "min_ovr": {"type": "integer"}, "url": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["query"]}}},
        {"type": "function", "function": {"name": "get_card", "description": "Lấy chi tiết một thẻ đã có trong SQLite theo tên hoặc id.", "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}}}
    ])
}

fn post_llm(state: &State, body: &Value) -> Option<Value> {
    let api_key = state.ai.api_key.as_ref()?;
    let url = format!("{}/chat/completions", state.ai.base_url.trim_end_matches('/'));
    agent().post(&url).set("Authorization", &format!("Bearer {}", api_key)).send_json(body.clone()).ok()?.into_json().ok()
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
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

fn nemotron_thinking_kwargs(model: &str, deep: bool) -> Option<Value> {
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

#[allow(dead_code)]
fn llm_reply(state: &mut State, chat_id: i64, text: &str) -> Option<String> {
    llm_reply_with_image(state, chat_id, text, None)
}

fn llm_reply_with_image(state: &mut State, chat_id: i64, text: &str, image_data_url: Option<&str>) -> Option<String> {
    state.ai.api_key.as_ref()?;
    let card_q = image_data_url.is_some() || is_card_question(state, text);
    let mut messages = vec![json!({
        "role": "system",
        "content": "Bạn là trợ lý Telegram tiếng Việt. Chat thường thì trả lời trực tiếp, ngắn gọn và tự nhiên. Nếu câu hỏi về FC Mobile, thẻ, cầu thủ, FCMHub, Garena, OVR, mảnh, PlayStyle hoặc ảnh chụp thẻ, bạn bắt buộc dùng công cụ: gọi search_cards trước để lấy dữ liệu SQLite; nếu kết quả thiếu thẻ cần hỏi hoặc người dùng đưa link/tên chưa có, gọi search_fcmhub để đọc trang FCMHub VN công khai rồi dùng kết quả import. FCMHub không có API công khai đã xác nhận, nên search_fcmhub là công cụ đọc web công khai, có thể lỗi hoặc bị chặn; khi tool lỗi phải nói chưa lấy được và không bịa chỉ số. Chỉ dùng dữ liệu từ tool cho chỉ số, PlayStyle cấp 1/2/3, kỹ năng ẩn, sao, tốc độ, rê, thể chất, đánh đầu, thể lực. Giá mảnh là tham khảo; còn đổi mảnh được hay không chỉ kết luận từ trường garena đã xác nhận. Với câu hỏi thẻ, trình bày đủ OVR, mảnh, PlayStyle, kỹ năng ẩn, sao, tốc độ, rê, thể chất, đánh đầu, thể lực và kết thúc bằng Phán."
    })];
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
    let intent = parse_intent(state, text);
    let q = fold(text);
    let deep = intent.analyze || intent.compare || q.contains("phan") || q.contains("so sanh") || image_data_url.is_some();
    let model = if deep { state.ai.reasoning_model.clone() } else { state.ai.model.clone() };
    for round in 0..4 {
        let mut body = json!({"model": model, "messages": messages, "temperature": 0.6, "top_p": 0.95, "max_tokens": 1400, "tools": ai_tools(), "tool_choice": "auto"});
        if round == 0 && card_q && image_data_url.is_none() {
            body["tool_choice"] = json!({"type": "function", "function": {"name": "search_cards"}});
        }
        if let Some(kwargs) = nemotron_thinking_kwargs(&model, deep) {
            body["chat_template_kwargs"] = kwargs;
        }
        let value = match post_llm(state, &body) {
            Some(v) => v,
            None => {
                let mut fallback_messages = messages.clone();
                fallback_messages.push(json!({"role": "user", "content": format!("Ngữ cảnh thẻ đã truy xuất:\n{}", retrieved_context(state, text))}));
                let mut fallback_body = json!({"model": model, "messages": fallback_messages, "temperature": 0.6, "top_p": 0.95, "max_tokens": 1400});
                if let Some(kwargs) = nemotron_thinking_kwargs(&model, deep) { fallback_body["chat_template_kwargs"] = kwargs; }
                return post_llm(state, &fallback_body)?.get("choices")?.get(0)?.get("message")?.get("content")?.as_str().map(|s| s.to_string());
            }
        };
        let message = value.get("choices")?.get(0)?.get("message")?.clone();
        if let Some(tool_calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
            if !tool_calls.is_empty() {
                messages.push(message.clone());
                for call in tool_calls {
                    let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("tool_call");
                    let name = call.get("function").and_then(|f| f.get("name")).and_then(|v| v.as_str()).unwrap_or("");
                    let args_text = call.get("function").and_then(|f| f.get("arguments")).and_then(|v| v.as_str()).unwrap_or("{}");
                    let args: Value = serde_json::from_str(args_text).unwrap_or_else(|_| json!({"query": text}));
                    let result = execute_ai_tool(state, name, &args);
                    messages.push(json!({"role": "tool", "tool_call_id": id, "content": result.to_string()}));
                }
                continue;
            }
        }
        return message.get("content")?.as_str().map(|s| s.to_string());
    }
    None
}

fn ai_reply(state: &mut State, chat_id: i64, text: &str) -> String {
    ai_reply_with_image(state, chat_id, text, None)
}

fn ai_reply_with_image(state: &mut State, chat_id: i64, text: &str, image_data_url: Option<&str>) -> String {
    if let Some(reply) = llm_reply_with_image(state, chat_id, text, image_data_url) {
        if !reply.trim().is_empty() {
            return reply;
        }
    }
    let q = fold(text);
    let pronoun_followup = (q.contains("con do") || q.contains("the do") || q.contains("con nay") || q.contains("no co nen") || q.contains("no ngon")) && last_mentioned_card(state, chat_id).is_some();
    if image_data_url.is_none() && !is_card_question(state, text) && !pronoun_followup {
        if q.contains("xin chao") || q.contains("chao") || q.len() < 3 { return help_text(); }
        return "Mình chưa gọi được AI ngoài lúc này nên phần chat thường đang hạn chế. Bạn hỏi về FC Mobile/thẻ thì mình vẫn lọc bằng dữ liệu nội bộ; khi NVIDIA_API_KEY hoạt động, mình trả lời chat thường và gọi công cụ search thẻ/FCMHub.".to_string();
    }
    let mut intent = parse_intent(state, text);
    if intent.mentioned.is_empty() && (q.contains("con do") || q.contains("the do") || q.contains("con nay") || q.contains("no co nen") || q.contains("no ngon")) {
        if let Some(card) = last_mentioned_card(state, chat_id) {
            intent.position = card.position.clone();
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
    let mut cards: Vec<Card>;
    if intent.compare && !intent.mentioned.is_empty() {
        cards = intent.mentioned.clone();
    } else if intent.analyze && intent.mentioned.len() == 1 && !q.contains("thay") && !q.contains("lua chon") {
        cards = intent.mentioned.clone();
    } else if !intent.mentioned.is_empty() && !q.contains("tim") && !q.contains("chon") && !q.contains("tot nhat") && !q.contains("nao") {
        cards = intent.mentioned.clone();
    } else {
        cards = recommend(state, &intent.position, intent.max_shards, intent.min_ovr, intent.garena_only, 5);
        for m in &intent.mentioned {
            if !cards.iter().any(|c| c.id == m.id) { cards.push(m.clone()); }
        }
    }
    cards.sort_by(|a, b| score_ai(b, &intent).partial_cmp(&score_ai(a, &intent)).unwrap_or(std::cmp::Ordering::Equal));
    cards.truncate(6);
    render_ai(state, &cards, &intent)
}

fn help_text() -> String {
    "Cứ nhắn tự nhiên, không cần lệnh. Ví dụ: tiền đạo nào còn đổi mảnh được; tìm ST 122-123 thiên tốc độ; Ronaldo BDR có nên lấy không; hậu vệ phải tốt nhất dưới 3000 mảnh; so sánh Ronaldo với thẻ mẫu ST. Mình sẽ tự tìm trong dữ liệu, phân tích PlayStyle/kỹ năng ẩn/chỉ số rồi phán nên lấy hay không.".to_string()
}

fn extract_url(text: &str) -> Option<String> {
    text.split_whitespace().find(|w| w.starts_with("https://vn.fcmhub.com/players/") || w.starts_with("https://fcmhub.com/players/")).map(|s| s.trim_end_matches(|c| c == '.' || c == ',').to_string())
}

fn handle_message_media(state: &mut State, chat_id: i64, text: &str, image_data_url: Option<&str>) -> String {
    let reply = handle_message_inner_media(state, chat_id, text, image_data_url);
    push_history(state, chat_id, "user", if text.trim().is_empty() && image_data_url.is_some() { "[ảnh]" } else { text.trim() });
    push_history(state, chat_id, "assistant", &reply);
    reply
}

fn handle_message(state: &mut State, chat_id: i64, text: &str) -> String {
    let reply = handle_message_inner(state, chat_id, text);
    push_history(state, chat_id, "user", text.trim());
    push_history(state, chat_id, "assistant", &reply);
    reply
}

fn handle_message_inner(state: &mut State, chat_id: i64, text: &str) -> String {
    handle_message_inner_media(state, chat_id, text, None)
}

fn handle_message_inner_media(state: &mut State, chat_id: i64, text: &str, image_data_url: Option<&str>) -> String {
    let text = text.trim();
    if image_data_url.is_some() {
        return ai_reply_with_image(state, chat_id, text, image_data_url);
    }
    if let Some(url) = extract_url(text) {
        return match import_card_url(&url) {
            Ok(card) => {
                let id = card.id.clone();
                let detail = format!("{} PlayStyle, {} kỹ năng ẩn", card.playstyles.len(), card.traits.len());
                if let Some(existing) = state.cards.iter_mut().find(|c| c.id == id) { *existing = card; } else { state.cards.push(card); }
                match save_cards(state) {
                    Ok(_) => format!("Mình đã nhập thẻ {} vào dữ liệu ({}). Trạng thái đổi mảnh Garena vẫn cần bạn xác nhận trong game.", id, detail),
                    Err(e) => format!("Mình đọc được thẻ nhưng lưu lỗi: {}", e),
                }
            }
            Err(e) => format!("Mình chưa nhập được thẻ từ link này: {}. Mình không tự bịa chỉ số còn thiếu.", e),
        };
    }
    let q = fold(text);
    if q.contains("xac nhan") {
        if let Some(admin) = state.admin_chat_id {
            if chat_id != admin { return "Chỉ admin mới xác nhận trạng thái Garena được.".to_string(); }
        }
        let mentioned = mentioned_cards(state, &q);
        if let Some(card) = mentioned.first() {
            let exchangeable = !(q.contains("khong con") || q.contains("het") || q.contains("khong doi"));
            state.availability.insert(card.id.clone(), Availability { exchangeable, note: "Xác nhận qua Telegram bot".to_string() });
            return match save_availability(state) {
                Ok(_) => format!("Đã lưu trạng thái Garena cho {}: {}.", card.name, if exchangeable { "còn đổi mảnh được" } else { "không còn đổi mảnh được" }),
                Err(e) => format!("Lưu trạng thái Garena lỗi: {}", e),
            };
        }
        return "Bạn nói rõ tên thẻ cần xác nhận Garena giúp mình.".to_string();
    }
    ai_reply(state, chat_id, text)
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => { in_tag = true; out.push(' '); }
            '>' => { in_tag = false; out.push(' '); }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'")
}

fn extract_title(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    if let Some(start) = lower.find("<title") {
        if let Some(gt) = html[start..].find('>') {
            let rest = &html[start + gt + 1..];
            if let Some(end) = rest.to_ascii_lowercase().find("</title>") {
                return strip_tags(&rest[..end]).trim().to_string();
            }
        }
    }
    String::new()
}

fn first_int_in(s: &str) -> Option<i32> {
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() { cur.push(ch); }
        else if !cur.is_empty() { return cur.parse::<i32>().ok(); }
    }
    if cur.is_empty() { None } else { cur.parse::<i32>().ok() }
}

fn int_after_label(folded_text: &str, labels: &[&str]) -> Option<i32> {
    for label in labels {
        let fl = fold(label);
        if let Some(pos) = folded_text.find(&fl) {
            let start = pos + fl.len();
            let window: String = folded_text[start..].chars().take(48).collect();
            if let Some(n) = first_int_in(&window) { return Some(n); }
        }
    }
    None
}

fn int_before_word(folded_text: &str, word: &str) -> Option<i64> {
    let pos = folded_text.find(word)?;
    let before = &folded_text[..pos];
    let mut cur = String::new();
    for ch in before.chars().rev() {
        if ch.is_ascii_digit() || ch == '.' || ch == ',' { cur.push(ch); }
        else if !cur.is_empty() { break; }
    }
    let digits: String = cur.chars().rev().filter(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok()
}

fn number_after_label(folded_text: &str, label: &str) -> Option<i64> {
    let pos = folded_text.find(label)?;
    let rest = &folded_text[pos + label.len()..];
    let mut digits = String::new();
    let mut started = false;
    for ch in rest.chars().take(80) {
        if ch.is_ascii_digit() { digits.push(ch); started = true; }
        else if started && (ch == '.' || ch == ',') { continue; }
        else if started { break; }
    }
    digits.parse::<i64>().ok()
}

fn stars_after_term(folded_html: &str, term: &str) -> Option<u8> {
    let pos = folded_html.find(term)?;
    let rest = &folded_html[pos..];
    let spos = rest.find("tren 5 sao")?;
    let before = &rest[..spos];
    before.chars().rev().find(|c| c.is_ascii_digit()).and_then(|c| c.to_digit(10)).map(|n| n as u8)
}

fn parse_playstyles(text: &str) -> Vec<PlayStyle> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut out: Vec<PlayStyle> = Vec::new();
    for i in 0..tokens.len() {
        if !tokens[i].eq_ignore_ascii_case("level") { continue; }
        let level = tokens.get(i + 1).and_then(|t| t.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u8>().ok()).filter(|n| (1..=3).contains(n));
        let Some(level) = level else { continue };
        let mut j = i;
        while j > 0 && matches!(tokens[j - 1], "·" | "-" | "—" | "•") { j -= 1; }
        if j == 0 { continue; }
        j -= 1; // color token (GOLD/SILVER/...)
        let mut name_tokens: Vec<&str> = Vec::new();
        while j > 0 && name_tokens.len() < 4 {
            let tok = tokens[j - 1];
            if fold(tok) == "playstyles" { break; }
            let first = tok.chars().next().unwrap_or(' ');
            if !first.is_uppercase() { break; }
            name_tokens.push(tok);
            j -= 1;
        }
        if name_tokens.is_empty() { continue; }
        name_tokens.reverse();
        let name = name_tokens.join(" ");
        if !out.iter().any(|p: &PlayStyle| p.name == name) {
            out.push(PlayStyle { name, level });
        }
    }
    out
}

fn parse_traits(text: &str, folded: &str) -> Vec<String> {
    let chars_o: Vec<char> = text.chars().collect();
    let chars_f: Vec<char> = folded.chars().collect();
    let find_chars = |needle: &str, from: usize| -> Option<usize> {
        let n: Vec<char> = needle.chars().collect();
        if n.is_empty() || chars_f.len() < n.len() { return None; }
        (from..=chars_f.len() - n.len()).find(|&i| chars_f[i..i + n.len()] == n[..])
    };
    let Some(region) = find_chars("chi so an & dong tac dac trung", 0) else { return Vec::new() };
    let start = region + "chi so an & dong tac dac trung".chars().count();
    let end = find_chars("an mung", start).unwrap_or(chars_f.len());
    let mut out: Vec<String> = Vec::new();
    let mut from = start;
    while let Some(pos) = find_chars("chi so an", from) {
        if pos >= end { break; }
        let after = pos + "chi so an".chars().count();
        let slice: String = chars_o[after..end].iter().collect();
        let words: Vec<&str> = slice.split_whitespace().collect();
        let mut name_words: Vec<&str> = Vec::new();
        for (k, w) in words.iter().enumerate() {
            if name_words.len() >= 5 { break; }
            let fw = fold(w);
            if fw == "cau" && words.get(k + 1).map(|n| fold(n)) == Some("thu".to_string()) { break; }
            if fw == "chi" || w.chars().any(|c| c.is_ascii_digit()) { break; }
            name_words.push(w.trim_matches(|c: char| matches!(c, '·' | '•' | '-' | '—')));
        }
        let name = name_words.join(" ").trim().to_string();
        if !name.is_empty() && !out.contains(&name) { out.push(name); }
        from = after;
    }
    out
}

fn agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new();
    if let Ok(proxy_url) = env::var("HTTPS_PROXY")
        .or_else(|_| env::var("https_proxy"))
        .or_else(|_| env::var("ALL_PROXY"))
        .or_else(|_| env::var("all_proxy"))
    {
        if let Ok(proxy) = ureq::Proxy::new(&proxy_url) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build()
}

fn parse_card_html(url: &str, html: &str) -> Result<Card> {
    let title = extract_title(html);
    let text = strip_tags(html);
    let folded = fold(&text);
    let folded_html = fold(html);
    let id_part = url.trim_end_matches('/').split('/').nth_back(1).unwrap_or("card").to_string();
    let slug = url.trim_end_matches('/').split('/').last().unwrap_or("card").to_string();
    let id = format!("fcmhub-{}-{}", id_part, slug);
    let name_from_title: String = title.chars().take_while(|c| !c.is_ascii_digit()).collect();
    let name = name_from_title.trim().trim_end_matches(|c| matches!(c, '·' | '-' | '—' | '|')).trim().to_string();
    let name = if name.is_empty() { slug.replace('-', " ") } else { name };
    let season = title.split("Chỉ số").nth(1).map(|s| s.split(|c| matches!(c, '·' | '—' | '|')).next().unwrap_or("").trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "FCMHub".to_string());
    let ovr = first_int_in(&title).or_else(|| int_after_label(&folded, &["OVR"])).ok_or_else(|| anyhow!("thiếu OVR"))?;
    let positions = ["ST","CF","LW","RW","CAM","CM","CDM","LB","RB","LWB","RWB","CB","GK"];
    let position = title.split_whitespace().find(|t| positions.contains(t)).map(|t| t.to_string())
        .or_else(|| positions.iter().find(|p| folded.contains(&format!(" {} ", fold(p)))).map(|p| p.to_string()))
        .ok_or_else(|| anyhow!("thiếu vị trí"))?;
    let pace = int_after_label(&folded, &["Tốc độ", "Pace", "PAC"]).ok_or_else(|| anyhow!("thiếu tốc độ"))?;
    let shooting = int_after_label(&folded, &["Sút", "Shooting", "SHO"]).ok_or_else(|| anyhow!("thiếu sút"))?;
    let passing = int_after_label(&folded, &["Chuyền", "Passing", "PAS"]).ok_or_else(|| anyhow!("thiếu chuyền"))?;
    let dribbling = int_after_label(&folded, &["Rê bóng", "Dribbling", "DRI"]).ok_or_else(|| anyhow!("thiếu rê bóng"))?;
    let defending = int_after_label(&folded, &["Phòng ngự", "Defending", "DEF"]).ok_or_else(|| anyhow!("thiếu phòng ngự"))?;
    let physical = int_after_label(&folded, &["Thể chất", "Physical", "PHY"]).ok_or_else(|| anyhow!("thiếu thể chất"))?;
    let heading = int_after_label(&folded, &["Đánh Đầu", "Heading"]).unwrap_or(0);
    let stamina = int_after_label(&folded, &["Sức Bền", "Thể lực", "Stamina"]).unwrap_or(0);
    let shards = number_after_label(&folded, "gia mua").or_else(|| int_before_word(&folded, "manh")).unwrap_or(0);
    let skill_moves = stars_after_term(&folded_html, "dong tac ky thuat").unwrap_or(0);
    let weak_foot = stars_after_term(&folded_html, "chan khong thuan").unwrap_or(0);
    let playstyles = parse_playstyles(&text);
    let traits = parse_traits(&text, &folded);
    let parsed_detail = !playstyles.is_empty() && !traits.is_empty();
    Ok(Card {
        id,
        name,
        season,
        position,
        alt_positions: Vec::new(),
        ovr,
        shards,
        playstyles,
        traits,
        skill_moves,
        weak_foot,
        stats: Stats { pace, shooting, passing, dribbling, defending, physical },
        substats: SubStats { heading, stamina },
        source_url: Some(url.to_string()),
        data_source: Some(if parsed_detail {
            "Imported from one FCMHub card URL; stats/PlayStyle/traits parsed from the page, Garena exchange status not confirmed".to_string()
        } else {
            "Imported from one FCMHub card URL; PlayStyle/traits require verification".to_string()
        }),
    })
}

fn import_card_url(url: &str) -> Result<Card> {
    if !url.starts_with("https://vn.fcmhub.com/players/") && !url.starts_with("https://fcmhub.com/players/") {
        return Err(anyhow!("chỉ nhập link thẻ FCMHub"));
    }
    let html = agent().get(url).set("User-Agent", "Mozilla/5.0").call()?.into_string()?;
    parse_card_html(url, &html)
}

fn telegram_send(token: &str, chat_id: i64, text: &str) -> Result<()> {
    let url = format!("https://api.telegram.org/bot{}/sendMessage", token);
    let mut chunk = String::new();
    for ch in text.chars() {
        if chunk.chars().count() >= 3900 {
            agent().post(&url).send_json(json!({"chat_id": chat_id, "text": chunk}))?;
            chunk = String::new();
        }
        chunk.push(ch);
    }
    if !chunk.is_empty() {
        agent().post(&url).send_json(json!({"chat_id": chat_id, "text": chunk}))?;
    }
    Ok(())
}

fn telegram_photo_data_url(token: &str, message: &Value) -> Option<String> {
    let photos = message.get("photo")?.as_array()?;
    let file_id = photos.iter().max_by_key(|p| p.get("file_size").and_then(|v| v.as_i64()).unwrap_or(0))?.get("file_id")?.as_str()?;
    let get_file_url = format!("https://api.telegram.org/bot{}/getFile?file_id={}", token, file_id);
    let value: Value = agent().get(&get_file_url).call().ok()?.into_json().ok()?;
    let file_path = value.get("result")?.get("file_path")?.as_str()?;
    let download_url = format!("https://api.telegram.org/file/bot{}/{}", token, file_path);
    let mut reader = agent().get(&download_url).call().ok()?.into_reader();
    let mut bytes = Vec::new();
    use std::io::Read;
    reader.read_to_end(&mut bytes).ok()?;
    if bytes.len() > 8_000_000 { return None; }
    Some(format!("data:image/jpeg;base64,{}", base64_encode(&bytes)))
}

fn run_telegram(state: &mut State, token: &str) -> Result<()> {
    let delete_webhook_url = format!("https://api.telegram.org/bot{}/deleteWebhook?drop_pending_updates=false", token);
    let _ = agent().get(&delete_webhook_url).call();
    let mut offset: i64 = state.telegram_offset;
    loop {
        let url = format!("https://api.telegram.org/bot{}/getUpdates?timeout=25&offset={}&allowed_updates=%5B%22message%22%2C%22edited_message%22%5D", token, offset);
        let value: Value = match agent().get(&url).call() {
            Ok(resp) => match resp.into_json() {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("getUpdates lỗi: {}", e);
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
            },
            Err(e) => {
                eprintln!("getUpdates lỗi: {}", e);
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }
        };
        let updates = value.get("result").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        for update in updates {
            if let Some(id) = update.get("update_id").and_then(|v| v.as_i64()) {
                offset = id + 1;
                state.telegram_offset = offset;
                let _ = save_telegram_offset(state);
            }
            let message = update.get("message").or_else(|| update.get("edited_message"));
            let chat_id = message.and_then(|m| m.get("chat")).and_then(|c| c.get("id")).and_then(|v| v.as_i64());
            let text = message.and_then(|m| m.get("text").or_else(|| m.get("caption"))).and_then(|v| v.as_str()).unwrap_or("");
            if let (Some(chat_id), Some(message)) = (chat_id, message) {
                let image_data_url = telegram_photo_data_url(token, message);
                if text.trim().is_empty() && image_data_url.is_none() { continue; }
                let reply = handle_message_media(state, chat_id, text, image_data_url.as_deref());
                if let Err(e) = telegram_send(token, chat_id, &reply) {
                    eprintln!("sendMessage lỗi: {}", e);
                }
            }
        }
    }
}

fn main() -> Result<()> {
    let mut state = load_state()?;
    let args: Vec<String> = env::args().skip(1).collect();
    if !args.is_empty() {
        if args[0] == "--ask" {
            println!("{}", ai_reply(&mut state, 0, &args[1..].join(" ")));
            return Ok(());
        }
        if args[0] == "--import-url" {
            let url = args.get(1).ok_or_else(|| anyhow!("thiếu URL"))?;
            let card = import_card_url(url)?;
            println!("{}", serde_json::to_string_pretty(&card)?);
            return Ok(());
        }
        let text = args.join(" ");
        println!("{}", handle_message(&mut state, 0, &text));
        return Ok(());
    }
    match env::var("TELEGRAM_BOT_TOKEN") {
        Ok(token) if !token.trim().is_empty() => run_telegram(&mut state, token.trim()),
        _ => {
            println!("Chưa có TELEGRAM_BOT_TOKEN. Chạy thử CLI:\n cargo run -- --ask \"tien dao nao con doi manh duoc\"");
            println!("\n{}", ai_answer(&state, "tien dao nao con doi manh duoc"));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_card() -> Card {
        Card {
            id: "test-st".to_string(),
            name: "Test".to_string(),
            season: "BDR".to_string(),
            position: "ST".to_string(),
            alt_positions: vec![],
            ovr: 123,
            shards: 60984,
            playstyles: vec![PlayStyle { name: "Sát Thủ Vòng Cấm".to_string(), level: 2 }],
            traits: vec!["Sút Xoáy".to_string()],
            skill_moves: 5,
            weak_foot: 5,
            stats: Stats { pace: 163, shooting: 161, passing: 154, dribbling: 163, defending: 90, physical: 143 },
            substats: SubStats { heading: 149, stamina: 85 },
            source_url: None,
            data_source: None,
        }
    }

    #[test]
    fn fold_vietnamese() {
        assert_eq!(fold("Tiền đạo còn đổi mảnh"), "tien dao con doi manh");
    }

    #[test]
    fn format_has_ovr_and_numeric_playstyle() {
        let state = State { cards: vec![], availability: HashMap::new(), db_path: PathBuf::from("z"), admin_chat_id: None, history: HashMap::new(), telegram_offset: 0, ai: AiConfig { api_key: None, base_url: "https://integrate.api.nvidia.com/v1".to_string(), model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string(), reasoning_model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string() } };
        let text = format_card(&state, &sample_card());
        assert!(text.contains("OVR 123"));
        assert!(text.contains("Sát Thủ Vòng Cấm 2"));
        assert!(text.contains("60.984"));
    }

    #[test]
    fn playstyle_raises_score() {
        let mut weak = sample_card();
        weak.playstyles.clear();
        weak.traits.clear();
        assert!(score_card(&sample_card(), "ST") > score_card(&weak, "ST"));
    }

    #[test]
    fn history_trims_to_token_budget() {
        let mut messages = (0..3000).map(|i| ChatMessage { role: "user".to_string(), content: format!("tin {} {}", i, "abc ".repeat(100)), ts: i }).collect::<Vec<_>>();
        trim_history(&mut messages);
        assert!(history_tokens(&messages) <= HISTORY_TOKEN_BUDGET);
        assert!(messages.len() < 3000);
    }

    #[test]
    fn ai_uses_history_for_pronoun() {
        let mut availability = HashMap::new();
        availability.insert("test-st".to_string(), Availability { exchangeable: true, note: "test".to_string() });
        let mut history = HashMap::new();
        history.insert("7".to_string(), vec![ChatMessage { role: "assistant".to_string(), content: "Test (BDR) · OVR 123".to_string(), ts: 1 }]);
        let mut state = State { cards: vec![sample_card()], availability, db_path: PathBuf::from("z"), admin_chat_id: None, history, telegram_offset: 0, ai: AiConfig { api_key: None, base_url: "https://integrate.api.nvidia.com/v1".to_string(), model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string(), reasoning_model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string() } };
        let text = ai_reply(&mut state, 7, "con do co nen lay khong");
        assert!(text.contains("Test (BDR)"));
        assert!(text.contains("Phán:"));
    }

    #[test]
    fn parse_card_html_reads_playstyles_traits_stars() {
        let html = r#"<html><head><title>Ronaldo 123 FC Mobile VN: Chỉ số BDR 27 · Biểu Tượng ST — FCMHub</title></head><body>
        <div role="image" aria-label="PlayStyles: Trickster (gold · level 2), Clinical Finisher (silver · level 1). Động tác kỹ thuật 5★, chân không thuận 5★"></div>
        <section><h2>PlayStyles</h2>
        <summary>Ảo Thuật Gia GOLD · LEVEL 2</summary><p>Mô tả playstyle thứ nhất.</p>
        <summary>Sát Thủ Vòng Cấm SILVER · LEVEL 1</summary><p>Mô tả playstyle thứ hai.</p></section>
        <aside><h2>Giá mua</h2><p>60,984 Mảnh Siêu Sao</p><p>Phần thưởng bán 10,800 mảnh</p></aside>
        <dl><dt>ĐỘNG TÁC KỸ THUẬT</dt><dd><span role="image" aria-label="5 trên 5 sao">★★★★★</span></dd>
        <dt>CHÂN KHÔNG THUẬN</dt><dd><span role="image" aria-label="5 trên 5 sao">★★★★★</span></dd></dl>
        <article><h3>Tốc độ</h3><b>163</b></article>
        <article><h3>Sút</h3><b>161</b></article>
        <article><h3>Chuyền</h3><b>154</b></article>
        <article><h3>Rê bóng</h3><b>163</b></article>
        <article><h3>Phòng ngự</h3><b>90</b><ul><li>Đánh Đầu 149</li></ul></article>
        <article><h3>Thể chất</h3><b>143</b><ul><li>Sức Bền 85</li></ul></article>
        <section><h2>Chỉ số ẩn &amp; động tác đặc trưng</h2>
        <p>Chỉ số ẩn Phá Bẫy Việt Vị Cầu thủ được biết là thường xuyên phá bẫy việt vị.</p>
        <p>Chỉ số ẩn Sút Xoáy Cầu thủ có tiếng là cứa lòng khi sút.</p>
        <p>Chỉ số ẩn Rê bóng nhanh Cầu thủ thường xuyên đẩy bóng qua đối thủ.</p>
        <p>Chỉ số ẩn Sút Má Ngoài Cầu thủ có tiếng là sút bằng má ngoài.</p>
        <p>Động tác đặc trưng Roulette</p><p>Ăn mừng Trượt Gối Đấm Tay</p></section>
        </body></html>"#;
        let card = parse_card_html("https://vn.fcmhub.com/players/30922856/ronaldo", html).expect("parse");
        assert_eq!(card.name, "Ronaldo");
        assert_eq!(card.season, "BDR 27");
        assert_eq!(card.position, "ST");
        assert_eq!(card.ovr, 123);
        assert_eq!(card.shards, 60984);
        assert_eq!(card.skill_moves, 5);
        assert_eq!(card.weak_foot, 5);
        assert_eq!(card.substats.heading, 149);
        assert_eq!(card.substats.stamina, 85);
        assert_eq!(card.playstyles.len(), 2);
        assert_eq!(card.playstyles[0].name, "Ảo Thuật Gia");
        assert_eq!(card.playstyles[0].level, 2);
        assert_eq!(card.playstyles[1].name, "Sát Thủ Vòng Cấm");
        assert_eq!(card.playstyles[1].level, 1);
        assert_eq!(card.traits, vec!["Phá Bẫy Việt Vị".to_string(), "Sút Xoáy".to_string(), "Rê bóng nhanh".to_string(), "Sút Má Ngoài".to_string()]);
    }

    #[test]
    fn sqlite_roundtrip_cards_availability_history() {
        let path = std::env::temp_dir().join(format!("fcmhub-test-{}.sqlite3", now_ts()));
        let mut conn = open_db(&path).expect("open db");
        let cards = vec![sample_card()];
        save_cards_db(&mut conn, &cards).expect("save cards");
        let loaded = load_cards_db(&conn).expect("load cards");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].playstyles[0].level, 2);
        let mut availability = HashMap::new();
        availability.insert("test-st".to_string(), Availability { exchangeable: true, note: "ok".to_string() });
        save_availability_db(&mut conn, &availability).expect("save availability");
        assert!(load_availability_db(&conn).expect("load availability")["test-st"].exchangeable);
        let mut history = HashMap::new();
        history.insert("7".to_string(), vec![ChatMessage { role: "user".to_string(), content: "Ronaldo".to_string(), ts: 1 }]);
        save_history_db(&mut conn, &history).expect("save history");
        assert_eq!(load_history_db(&conn).expect("load history")["7"][0].content, "Ronaldo");
        let _ = fs::remove_file(path);
    }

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
    fn extract_player_links_dedupes() {
        let html = r#"<a href="/players/30922856/ronaldo">Ronaldo</a><a href="https://vn.fcmhub.com/players/30922856/ronaldo">again</a><a href="/players/not-a-card">bad</a>"#;
        assert_eq!(extract_player_links(html), vec!["https://vn.fcmhub.com/players/30922856/ronaldo".to_string()]);
    }

    #[test]
    fn search_cards_tool_returns_card_json() {
        let state = State { cards: vec![sample_card()], availability: HashMap::new(), db_path: PathBuf::from("z"), admin_chat_id: None, history: HashMap::new(), telegram_offset: 0, ai: AiConfig { api_key: None, base_url: "https://integrate.api.nvidia.com/v1".to_string(), model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string(), reasoning_model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string() } };
        let value = search_cards_tool(&state, &json!({"query": "tim ST 123", "position": "ST", "min_ovr": 123}));
        assert_eq!(value["ok"], true);
        assert_eq!(value["cards"][0]["name"], "Test");
        assert_eq!(value["cards"][0]["playstyles"][0]["level"], 2);
    }

    #[test]
    fn ai_answers_without_commands() {
        let mut availability = HashMap::new();
        availability.insert("test-st".to_string(), Availability { exchangeable: true, note: "test".to_string() });
        let state = State { cards: vec![sample_card()], availability, db_path: PathBuf::from("z"), admin_chat_id: None, history: HashMap::new(), telegram_offset: 0, ai: AiConfig { api_key: None, base_url: "https://integrate.api.nvidia.com/v1".to_string(), model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string(), reasoning_model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string() } };
        let text = ai_answer(&state, "tien dao nao con doi manh duoc, phan tich va phan luon");
        assert!(text.contains("Test (BDR)"));
        assert!(text.contains("Phân tích:"));
        assert!(text.contains("Phán:"));
    }
}
