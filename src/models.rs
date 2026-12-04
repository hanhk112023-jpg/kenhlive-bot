use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayStyle {
    pub name: String,
    pub level: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stats {
    pub pace: i32,
    pub shooting: i32,
    pub passing: i32,
    pub dribbling: i32,
    pub defending: i32,
    pub physical: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubStats {
    pub heading: i32,
    pub stamina: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub name: String,
    pub season: String,
    pub position: String,
    #[serde(default)]
    pub alt_positions: Vec<String>,
    pub ovr: i32,
    pub shards: i64,
    pub playstyles: Vec<PlayStyle>,
    #[serde(default)]
    pub traits: Vec<String>,
    pub skill_moves: u8,
    pub weak_foot: u8,
    pub stats: Stats,
    pub substats: SubStats,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub data_source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct Availability {
    pub exchangeable: bool,
    #[serde(default)]
    pub note: String,
}

/// Ngân sách token ước tính cho history của mỗi chat.
pub const HISTORY_TOKEN_BUDGET: usize = 100_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    pub ts: u64,
}

#[derive(Debug, Clone)]
pub struct AiConfig {
    pub api_key: Option<String>,
    pub base_url: String,
    pub model: String,
    pub reasoning_model: String,
}

impl AiConfig {
    pub const DEFAULT_BASE_URL: &'static str = "https://integrate.api.nvidia.com/v1";
    pub const DEFAULT_MODEL: &'static str = "nvidia/nemotron-3.5-super-vl-120b-a12b";
}

pub struct State {
    pub cards: Vec<Card>,
    #[allow(dead_code)]
    pub availability: HashMap<String, Availability>,
    /// Kết nối SQLite dùng chung cho cả vòng đời bot (không mở lại mỗi lần ghi).
    pub conn: Connection,
    pub admin_chat_id: Option<i64>,
    pub history: HashMap<String, Vec<ChatMessage>>,
    pub telegram_offset: i64,
    pub ai: AiConfig,
}

#[cfg(test)]
impl State {
    /// State in-memory cho unit test.
    pub fn for_test(cards: Vec<Card>, availability: HashMap<String, Availability>) -> State {
        let conn = crate::db::open_memory_db().expect("memory db");
        for card in &cards {
            crate::db::upsert_card(&conn, card).expect("seed card");
        }
        State {
            cards,
            availability,
            conn,
            admin_chat_id: None,
            history: HashMap::new(),
            telegram_offset: 0,
            ai: AiConfig {
                api_key: None,
                base_url: AiConfig::DEFAULT_BASE_URL.to_string(),
                model: AiConfig::DEFAULT_MODEL.to_string(),
                reasoning_model: AiConfig::DEFAULT_MODEL.to_string(),
            },
        }
    }
}
