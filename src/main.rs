//! Bot Telegram FC Mobile (tiếng Việt) – nhắn tự nhiên, không cần lệnh.
//!
//! Cấu trúc module:
//! - `models`   : kiểu dữ liệu dùng chung và `State`
//! - `db`       : SQLite (thẻ, Garena, history, yêu thích, offset)
//! - `text`     : chuẩn hoá tiếng Việt, log, che bí mật
//! - `intent`   : hiểu câu hỏi (vị trí, OVR, ngân sách, lối chơi)
//! - `scoring`  : chấm điểm và xếp hạng thẻ
//! - `render`   : trình bày thẻ, so sánh
//! - `answer`   : chọn thẻ và trả lời bằng logic nội bộ
//! - `fcmhub`   : đọc/ phân tích trang thẻ FCMHub
//! - `tools`    : công cụ cho AI (search_cards, search_fcmhub, get_card)
//! - `llm`      : gọi API AI, retry, circuit breaker
//! - `handler`  : xử lý tin nhắn, yêu thích, xác nhận Garena
//! - `telegram` : vòng lặp long-polling, nút bấm, giới hạn tốc độ
//! - `http`     : HTTP agent có timeout

mod answer;
mod db;
mod fcmforum;
mod fcmhub;
mod handler;
mod http;
mod intent;
mod llm;
mod models;
mod render;
mod renderz;
mod scoring;
mod telegram;
mod text;
mod tools;

#[cfg(test)]
mod testutil;

use anyhow::{anyhow, Result};
use std::env;

fn main() -> Result<()> {
    let mut state = db::load_state()?;
    let args: Vec<String> = env::args().skip(1).collect();
    if !args.is_empty() {
        if args[0] == "--ask" {
            println!("{}", handler::ai_reply(&mut state, 0, &args[1..].join(" ")));
            return Ok(());
        }
        if args[0] == "--import-url" {
            let url = args.get(1).ok_or_else(|| anyhow!("thiếu URL"))?;
            let card = fcmhub::import_card_url(url)?;
            println!("{}", serde_json::to_string_pretty(&card)?);
            return Ok(());
        }
        if args[0] == "--sync-renderz" {
            let per_pos = args.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(20);
            let n = renderz::sync_live_catalog(&mut state, per_pos)?;
            let seed_json = serde_json::to_string(&state.cards)?;
            std::fs::write("data/seed_cards.json", seed_json)?;
            println!(
                "Đã đồng bộ {} thẻ thật từ RenderZ vào SQLite và data/seed_cards.json (tổng {} thẻ).",
                n,
                state.cards.len()
            );
            return Ok(());
        }
        let text = args.join(" ");
        println!("{}", handler::handle_message(&mut state, 0, &text));
        return Ok(());
    }
    match env::var("TELEGRAM_BOT_TOKEN") {
        Ok(token) if !token.trim().is_empty() => telegram::run_telegram(&mut state, token.trim()),
        _ => {
            println!(
                "Chưa có TELEGRAM_BOT_TOKEN. Chạy thử CLI:\n cargo run -- --ask \"tien dao nao con doi manh duoc\""
            );
            println!("\n{}", answer::ai_answer(&state, "tien dao nao con doi manh duoc"));
            Ok(())
        }
    }
}
