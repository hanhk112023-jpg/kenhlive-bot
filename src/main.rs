//! Bot Telegram FC Mobile (tiếng Việt) – nhắn tự nhiên, không cần lệnh.
//!
//! Cấu trúc module:
//! - `models`   : kiểu dữ liệu dùng chung và `State`
//! - `db`       : SQLite (thẻ, history, yêu thích, offset)
//! - `text`     : chuẩn hoá tiếng Việt, log, che bí mật
//! - `format`   : chuyển Markdown sang Telegram HTML dễ đọc
//! - `intent`   : hiểu câu hỏi (vị trí, OVR, lối chơi)
//! - `scoring`  : chấm điểm và xếp hạng thẻ
//! - `render`   : trình bày thẻ, so sánh
//! - `answer`   : chọn thẻ và trả lời bằng logic nội bộ
//! - `vision`   : chia vùng 2×2 độ phân giải cao cho ảnh lớn
//! - `fcmforum` : đọc bảng xếp hạng, thẻ mới & redeem code fcmobileforum.com
//! - `fcmhub`   : đọc/ phân tích trang thẻ FCMHub
//! - `renderz`  : đồng bộ dữ liệu thẻ FC Mobile
//! - `tools`    : công cụ cho AI
//! - `llm`      : gọi API AI, retry, circuit breaker
//! - `handler`  : xử lý tin nhắn, yêu thích
//! - `telegram` : vòng lặp long-polling, nút bấm, giới hạn tốc độ
//! - `http`     : HTTP agent có timeout

mod answer;
mod db;
mod fcmforum;
mod fcmhub;
mod format;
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
mod vision;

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
        if args[0] == "--ask-image" {
            let path = args.get(1).ok_or_else(|| anyhow!("thiếu đường dẫn ảnh"))?;
            let bytes = std::fs::read(path)?;
            let mime = telegram::detect_image_mime(&bytes, None);
            let data_url = format!("data:{};base64,{}", mime, llm::base64_encode(&bytes));
            let question = args.get(2..).map(|s| s.join(" ")).unwrap_or_default();
            println!("{}", handler::ai_reply_with_image(&mut state, 0, &question, Some(&data_url)));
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
            println!("Đã đồng bộ {} thẻ thật vào SQLite và data/seed_cards.json (tổng {} thẻ).", n, state.cards.len());
            return Ok(());
        }
        let text = args.join(" ");
        println!("{}", handler::handle_message(&mut state, 0, &text));
        return Ok(());
    }
    match env::var("TELEGRAM_BOT_TOKEN") {
        Ok(token) if !token.trim().is_empty() => telegram::run_telegram(&mut state, token.trim()),
        _ => {
            println!("Chưa có TELEGRAM_BOT_TOKEN. Chạy thử CLI:\n cargo run -- --ask \"ST ngon nhất hiện tại\"");
            println!("\n{}", answer::ai_answer(&state, "ST ngon nhất hiện tại"));
            Ok(())
        }
    }
}
