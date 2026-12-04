use crate::models::*;
use crate::text::trim_history;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS cards (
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
    CREATE TABLE IF NOT EXISTS favorites (
        chat_id TEXT NOT NULL,
        card_id TEXT NOT NULL,
        added_ts INTEGER NOT NULL,
        PRIMARY KEY(chat_id, card_id)
    );
    CREATE TABLE IF NOT EXISTS meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );";

fn env_path_or(key: &str, default: &str) -> PathBuf {
    std::env::var(key).map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(default))
}

pub fn open_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let conn = Connection::open(path)?;
    init_schema(&conn)?;
    Ok(conn)
}

#[cfg(test)]
pub fn open_memory_db() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    init_schema(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> Result<()> {
    // Không bật WAL: workflow chỉ cache riêng file .sqlite3, file -wal sẽ bị mất.
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch(SCHEMA)?;
    Ok(())
}

// ───────────────────────── cards ─────────────────────────

pub fn load_cards_db(conn: &Connection) -> Result<Vec<Card>> {
    let mut playstyles: HashMap<String, Vec<PlayStyle>> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT card_id, name, level FROM playstyles ORDER BY level DESC, name ASC")?;
        let rows =
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, PlayStyle { name: r.get(1)?, level: r.get(2)? })))?;
        for row in rows {
            let (id, ps) = row?;
            playstyles.entry(id).or_default().push(ps);
        }
    }
    let mut traits: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT card_id, name FROM traits ORDER BY name ASC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (id, t) = row?;
            traits.entry(id).or_default().push(t);
        }
    }
    let mut alts: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT card_id, position FROM alt_positions ORDER BY position ASC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (id, p) = row?;
            alts.entry(id).or_default().push(p);
        }
    }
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
            stats: Stats {
                pace: row.get(8)?,
                shooting: row.get(9)?,
                passing: row.get(10)?,
                dribbling: row.get(11)?,
                defending: row.get(12)?,
                physical: row.get(13)?,
            },
            substats: SubStats { heading: row.get(14)?, stamina: row.get(15)? },
            source_url: row.get(16)?,
            data_source: row.get(17)?,
        })
    })?;
    let mut cards = Vec::new();
    for row in rows {
        let mut card = row?;
        card.playstyles = playstyles.remove(&card.id).unwrap_or_default();
        card.traits = traits.remove(&card.id).unwrap_or_default();
        card.alt_positions = alts.remove(&card.id).unwrap_or_default();
        cards.push(card);
    }
    Ok(cards)
}

/// Ghi (thêm hoặc cập nhật) MỘT thẻ trong một transaction, không đụng tới các thẻ khác.
pub fn upsert_card(conn: &Connection, card: &Card) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM playstyles WHERE card_id = ?1", params![card.id])?;
    tx.execute("DELETE FROM traits WHERE card_id = ?1", params![card.id])?;
    tx.execute("DELETE FROM alt_positions WHERE card_id = ?1", params![card.id])?;
    tx.execute(
        "INSERT INTO cards (id, name, season, position, ovr, shards, skill_moves, weak_foot, pace, shooting, passing, dribbling, defending, physical, heading, stamina, source_url, data_source)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name, season = excluded.season, position = excluded.position, ovr = excluded.ovr,
            shards = excluded.shards, skill_moves = excluded.skill_moves, weak_foot = excluded.weak_foot,
            pace = excluded.pace, shooting = excluded.shooting, passing = excluded.passing,
            dribbling = excluded.dribbling, defending = excluded.defending, physical = excluded.physical,
            heading = excluded.heading, stamina = excluded.stamina, source_url = excluded.source_url,
            data_source = excluded.data_source",
        params![
            card.id, card.name, card.season, card.position, card.ovr, card.shards, card.skill_moves, card.weak_foot,
            card.stats.pace, card.stats.shooting, card.stats.passing, card.stats.dribbling, card.stats.defending,
            card.stats.physical, card.substats.heading, card.substats.stamina, card.source_url, card.data_source
        ],
    )?;
    for ps in &card.playstyles {
        tx.execute(
            "INSERT OR REPLACE INTO playstyles (card_id, name, level) VALUES (?1, ?2, ?3)",
            params![card.id, ps.name, ps.level],
        )?;
    }
    for t in &card.traits {
        tx.execute("INSERT OR IGNORE INTO traits (card_id, name) VALUES (?1, ?2)", params![card.id, t])?;
    }
    for pos in &card.alt_positions {
        tx.execute("INSERT OR IGNORE INTO alt_positions (card_id, position) VALUES (?1, ?2)", params![card.id, pos])?;
    }
    tx.commit()?;
    Ok(())
}

/// Thêm/cập nhật thẻ vào cả bộ nhớ lẫn SQLite.
pub fn store_card(state: &mut State, card: Card) -> Result<()> {
    upsert_card(&state.conn, &card)?;
    if let Some(existing) = state.cards.iter_mut().find(|c| c.id == card.id) {
        *existing = card;
    } else {
        state.cards.push(card);
    }
    Ok(())
}

// ───────────────────────── availability ─────────────────────────

pub fn load_availability_db(conn: &Connection) -> Result<HashMap<String, Availability>> {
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

#[cfg(test)]
pub fn set_availability(state: &mut State, card_id: &str, item: Availability) -> Result<()> {
    state.conn.execute(
        "INSERT INTO availability (card_id, exchangeable, note) VALUES (?1, ?2, ?3)
         ON CONFLICT(card_id) DO UPDATE SET exchangeable = excluded.exchangeable, note = excluded.note",
        params![card_id, item.exchangeable as i64, item.note],
    )?;
    state.availability.insert(card_id.to_string(), item);
    Ok(())
}

// ───────────────────────── history ─────────────────────────

pub fn load_history_db(conn: &Connection) -> Result<HashMap<String, Vec<ChatMessage>>> {
    let mut stmt = conn.prepare("SELECT chat_id, role, content, ts FROM history ORDER BY id ASC")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            ChatMessage { role: row.get(1)?, content: row.get(2)?, ts: row.get::<_, i64>(3)? as u64 },
        ))
    })?;
    let mut out: HashMap<String, Vec<ChatMessage>> = HashMap::new();
    for row in rows {
        let (chat_id, message) = row?;
        out.entry(chat_id).or_default().push(message);
    }
    for (chat_id, messages) in out.iter_mut() {
        let dropped = trim_history(messages);
        if dropped > 0 {
            let _ = delete_oldest_history(conn, chat_id, dropped);
        }
    }
    Ok(out)
}

fn delete_oldest_history(conn: &Connection, chat_id: &str, count: usize) -> Result<()> {
    conn.execute(
        "DELETE FROM history WHERE id IN (SELECT id FROM history WHERE chat_id = ?1 ORDER BY id ASC LIMIT ?2)",
        params![chat_id, count as i64],
    )?;
    Ok(())
}

/// Thêm một tin vào history: chỉ INSERT một dòng (không xoá-ghi lại toàn bộ bảng như trước).
pub fn append_history(state: &mut State, chat_id: i64, role: &str, content: &str) -> Result<()> {
    let key = chat_id.to_string();
    let ts = crate::text::now_ts();
    state.conn.execute(
        "INSERT INTO history (chat_id, role, content, ts) VALUES (?1, ?2, ?3, ?4)",
        params![key, role, content, ts as i64],
    )?;
    let messages = state.history.entry(key.clone()).or_default();
    messages.push(ChatMessage { role: role.to_string(), content: content.to_string(), ts });
    let dropped = trim_history(messages);
    if dropped > 0 {
        delete_oldest_history(&state.conn, &key, dropped)?;
    }
    Ok(())
}

// ───────────────────────── favorites ─────────────────────────

pub fn add_favorite(conn: &Connection, chat_id: i64, card_id: &str) -> Result<bool> {
    let n = conn.execute(
        "INSERT OR IGNORE INTO favorites (chat_id, card_id, added_ts) VALUES (?1, ?2, ?3)",
        params![chat_id.to_string(), card_id, crate::text::now_ts() as i64],
    )?;
    Ok(n > 0)
}

pub fn remove_favorite(conn: &Connection, chat_id: i64, card_id: &str) -> Result<bool> {
    let n = conn
        .execute("DELETE FROM favorites WHERE chat_id = ?1 AND card_id = ?2", params![chat_id.to_string(), card_id])?;
    Ok(n > 0)
}

pub fn list_favorites(conn: &Connection, chat_id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT card_id FROM favorites WHERE chat_id = ?1 ORDER BY added_ts ASC, rowid ASC")?;
    let rows = stmt.query_map(params![chat_id.to_string()], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub fn is_favorite(conn: &Connection, chat_id: i64, card_id: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM favorites WHERE chat_id = ?1 AND card_id = ?2",
        params![chat_id.to_string(), card_id],
        |_| Ok(()),
    )
    .is_ok()
}

// ───────────────────────── meta ─────────────────────────

pub fn load_meta_i64(conn: &Connection, key: &str) -> i64 {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |row| row.get::<_, String>(0))
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
}

pub fn save_telegram_offset(state: &State) -> Result<()> {
    state.conn.execute(
        "INSERT INTO meta (key, value) VALUES ('telegram_offset', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![state.telegram_offset.to_string()],
    )?;
    Ok(())
}

// ───────────────────────── khởi tạo state ─────────────────────────

const RONALDO_ID: &str = "fcmhub-30922856-ronaldo-bdr27";

fn seed_ronaldo_card() -> Card {
    Card {
        id: RONALDO_ID.to_string(),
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
        traits: vec![
            "Phá Bẫy Việt Vị".to_string(),
            "Sút Xoáy".to_string(),
            "Rê bóng nhanh".to_string(),
            "Sút Má Ngoài".to_string(),
        ],
        skill_moves: 5,
        weak_foot: 5,
        stats: Stats { pace: 163, shooting: 161, passing: 154, dribbling: 163, defending: 90, physical: 143 },
        substats: SubStats { heading: 149, stamina: 85 },
        source_url: Some("https://vn.fcmhub.com/players/30922856/ronaldo".to_string()),
        data_source: Some(
            "FCMHub VN card page, checked 2026-12-03 (reference only, not Garena in-game data)".to_string(),
        ),
    }
}

pub fn load_state() -> Result<State> {
    let db_path = env_path_or("DB_PATH", "data/bot.sqlite3");
    let conn = open_db(&db_path)?;
    // Dọn các thẻ giả "Mẫu ..." từ bản đóng gói cũ để AI luôn tìm dữ liệu thật qua API.
    let _ = conn.execute_batch(
        "DELETE FROM playstyles WHERE card_id LIKE 'sample-%';
         DELETE FROM traits WHERE card_id LIKE 'sample-%';
         DELETE FROM alt_positions WHERE card_id LIKE 'sample-%';
         DELETE FROM availability WHERE card_id LIKE 'sample-%';
         DELETE FROM cards WHERE id LIKE 'sample-%';",
    );
    let mut cards = load_cards_db(&conn)?;
    let mut availability = load_availability_db(&conn)?;
    if cards.is_empty() {
        let legacy_cards_path = env_path_or("CARDS_PATH", "data/cards.json");
        if legacy_cards_path.exists() {
            let text = fs::read_to_string(&legacy_cards_path)?;
            cards = serde_json::from_str(&text)?;
        }
        if cards.is_empty() {
            cards = vec![seed_ronaldo_card()];
        }
        for card in &cards {
            upsert_card(&conn, card)?;
        }
    }
    let seed_path = env_path_or("SEED_CARDS_PATH", "data/seed_cards.json");
    if seed_path.exists() {
        if let Ok(text) = fs::read_to_string(&seed_path) {
            if let Ok(seed_cards) = serde_json::from_str::<Vec<Card>>(&text) {
                let existing: std::collections::HashSet<String> = cards.iter().map(|c| c.id.clone()).collect();
                let mut added = false;
                for card in seed_cards {
                    if !existing.contains(&card.id) {
                        upsert_card(&conn, &card)?;
                        added = true;
                    }
                }
                if added {
                    cards = load_cards_db(&conn)?;
                }
            }
        }
    }
    if availability.is_empty() {
        let legacy_availability_path = env_path_or("GARENA_PATH", "data/garena_availability.json");
        if legacy_availability_path.exists() {
            let text = fs::read_to_string(&legacy_availability_path)?;
            availability = serde_json::from_str(&text).unwrap_or_default();
        }
        if availability.is_empty() {
            availability.insert(
                RONALDO_ID.to_string(),
                Availability {
                    exchangeable: true,
                    note: "Người dùng xác nhận trong Garena ngày 02/12/2026: trong nhóm thẻ đã bàn chỉ còn Ronaldo BDR đổi mảnh được.".to_string(),
                },
            );
        }
        for (id, item) in &availability {
            conn.execute(
                "INSERT OR REPLACE INTO availability (card_id, exchangeable, note) VALUES (?1, ?2, ?3)",
                params![id, item.exchangeable as i64, item.note],
            )?;
        }
    }
    let history = load_history_db(&conn)?;
    let telegram_offset = load_meta_i64(&conn, "telegram_offset");
    let admin_chat_id = std::env::var("ADMIN_CHAT_ID").ok().and_then(|v| v.trim().parse::<i64>().ok());
    let env_nonempty = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let api_key = env_nonempty("NVIDIA_API_KEY")
        .or_else(|| env_nonempty("AI_API_KEY"))
        .or_else(|| env_nonempty("OPENAI_API_KEY"));
    if let Some(raw) = &api_key {
        crate::text::register_secret(raw);
        for key in raw.split([',', ';', '\n']).map(str::trim).filter(|s| !s.is_empty()) {
            crate::text::register_secret(key);
        }
    }
    let ai = AiConfig {
        api_key,
        base_url: env_nonempty("AI_BASE_URL").unwrap_or_else(|| AiConfig::DEFAULT_BASE_URL.to_string()),
        model: env_nonempty("AI_MODEL").unwrap_or_else(|| AiConfig::DEFAULT_MODEL.to_string()),
        reasoning_model: env_nonempty("AI_REASONING_MODEL").unwrap_or_else(|| AiConfig::DEFAULT_MODEL.to_string()),
    };
    Ok(State { cards, availability, conn, admin_chat_id, history, telegram_offset, ai })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sample_card;

    #[test]
    fn sqlite_roundtrip_cards_availability_history() {
        let mut state = State::for_test(vec![], HashMap::new());
        store_card(&mut state, sample_card()).expect("store card");
        let loaded = load_cards_db(&state.conn).expect("load cards");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].playstyles[0].level, 2);
        assert_eq!(loaded[0].traits, vec!["Sút Xoáy".to_string()]);

        set_availability(&mut state, "test-st", Availability { exchangeable: true, note: "ok".into() }).unwrap();
        assert!(load_availability_db(&state.conn).unwrap()["test-st"].exchangeable);

        append_history(&mut state, 7, "user", "Ronaldo").unwrap();
        assert_eq!(load_history_db(&state.conn).unwrap()["7"][0].content, "Ronaldo");
    }

    #[test]
    fn upsert_card_updates_without_touching_others() {
        let mut state = State::for_test(vec![], HashMap::new());
        let mut a = sample_card();
        let mut b = sample_card();
        b.id = "other".into();
        b.name = "Other".into();
        store_card(&mut state, a.clone()).unwrap();
        store_card(&mut state, b).unwrap();
        a.ovr = 130;
        a.playstyles.clear();
        store_card(&mut state, a).unwrap();
        let loaded = load_cards_db(&state.conn).unwrap();
        assert_eq!(loaded.len(), 2);
        let updated = loaded.iter().find(|c| c.id == "test-st").unwrap();
        assert_eq!(updated.ovr, 130);
        assert!(updated.playstyles.is_empty());
        assert_eq!(state.cards.len(), 2);
    }

    #[test]
    fn history_append_trims_db_too() {
        let mut state = State::for_test(vec![], HashMap::new());
        let big = "abc ".repeat(20_000); // ~26k token ước tính mỗi tin
        for _ in 0..8 {
            append_history(&mut state, 1, "user", &big).unwrap();
        }
        let in_mem = state.history["1"].len();
        assert!(in_mem < 8);
        let in_db: i64 =
            state.conn.query_row("SELECT COUNT(*) FROM history WHERE chat_id = '1'", [], |r| r.get(0)).unwrap();
        assert_eq!(in_db as usize, in_mem);
    }

    #[test]
    fn favorites_add_remove_list() {
        let state = State::for_test(vec![], HashMap::new());
        assert!(add_favorite(&state.conn, 5, "a").unwrap());
        assert!(!add_favorite(&state.conn, 5, "a").unwrap());
        assert!(add_favorite(&state.conn, 5, "b").unwrap());
        assert!(add_favorite(&state.conn, 6, "c").unwrap());
        assert_eq!(list_favorites(&state.conn, 5).unwrap(), vec!["a", "b"]);
        assert!(is_favorite(&state.conn, 5, "a"));
        assert!(remove_favorite(&state.conn, 5, "a").unwrap());
        assert!(!is_favorite(&state.conn, 5, "a"));
        assert_eq!(list_favorites(&state.conn, 6).unwrap(), vec!["c"]);
    }
}
