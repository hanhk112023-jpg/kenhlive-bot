use crate::intent::Intent;
use crate::models::*;
use crate::scoring::*;
use crate::text::format_shards;

pub fn format_card(state: &State, card: &Card) -> String {
    let playstyles = if card.playstyles.is_empty() {
        "chưa rõ".to_string()
    } else {
        card.playstyles.iter().map(|p| format!("{} {}", p.name, p.level)).collect::<Vec<_>>().join(", ")
    };
    let traits = if card.traits.is_empty() { "chưa rõ".to_string() } else { card.traits.join(", ") };
    let weak = weakness(card).map(|w| format!(" ({})", w)).unwrap_or_default();
    let shards_label = if card.shards > 0 {
        format!("{} mảnh", format_shards(card.shards))
    } else {
        "chưa rõ giá mảnh".to_string()
    };
    format!(
        "{} ({}) · OVR {} · {}\n- PlayStyle: {}\n- Kỹ năng ẩn: {}\n- Sao: {}★/{}★\n- Tốc độ {} · Rê {} · Thể chất {} · Đánh đầu {} · Thể lực {}{}\n- {}",
        card.name,
        card.season,
        card.ovr,
        shards_label,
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

/// Tên hiển thị ngắn; thêm mùa khi có hai thẻ trùng tên.
fn display_names(cards: &[Card]) -> Vec<String> {
    cards
        .iter()
        .map(|c| {
            if cards.iter().filter(|o| o.name == c.name).count() > 1 {
                format!("{} ({})", c.name, c.season)
            } else {
                c.name.clone()
            }
        })
        .collect()
}

/// So sánh từng chỉ số giữa các thẻ. 🏆 cho thẻ dẫn đầu (không đánh dấu khi hoà hết),
/// 💰 cho thẻ rẻ nhất. Dạng danh sách để hiển thị tốt trên Telegram (font không đều).
pub fn render_comparison(cards: &[Card]) -> String {
    if cards.len() < 2 {
        return String::new();
    }
    type Row = (&'static str, fn(&Card) -> i64);
    let rows: [Row; 9] = [
        ("OVR", |c| c.ovr as i64),
        ("Tốc độ", |c| c.stats.pace as i64),
        ("Sút", |c| c.stats.shooting as i64),
        ("Chuyền", |c| c.stats.passing as i64),
        ("Rê bóng", |c| c.stats.dribbling as i64),
        ("Phòng ngự", |c| c.stats.defending as i64),
        ("Thể chất", |c| c.stats.physical as i64),
        ("Đánh đầu", |c| c.substats.heading as i64),
        ("Thể lực", |c| c.substats.stamina as i64),
    ];
    let names = display_names(cards);
    let mut out = String::from("So sánh chi tiết (🏆 dẫn đầu):\n");
    for (label, get) in rows {
        let max = cards.iter().map(get).max().unwrap_or(0);
        let min = cards.iter().map(get).min().unwrap_or(0);
        let parts: Vec<String> = cards
            .iter()
            .zip(&names)
            .map(|(c, n)| {
                let v = get(c);
                if max != min && v == max {
                    format!("{} {} 🏆", n, v)
                } else {
                    format!("{} {}", n, v)
                }
            })
            .collect();
        out.push_str(&format!("• {}: {}\n", label, parts.join(" · ")));
    }
    let min_shards = cards.iter().map(|c| c.shards).min().unwrap_or(0);
    let max_shards = cards.iter().map(|c| c.shards).max().unwrap_or(0);
    let parts: Vec<String> = cards
        .iter()
        .zip(&names)
        .map(|(c, n)| {
            let v = format_shards(c.shards);
            if min_shards != max_shards && c.shards == min_shards {
                format!("{} {} 💰", n, v)
            } else {
                format!("{} {}", n, v)
            }
        })
        .collect();
    out.push_str(&format!("• Giá mảnh (tham khảo): {}\n", parts.join(" · ")));
    out
}

pub fn render_ai(state: &State, cards: &[Card], intent: &Intent) -> String {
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
    if !r.is_empty() {
        out.push_str(&format!("- Rủi ro: {}.\n", r.join(", ")));
    }
    if cards.len() > 1 {
        if cards.len() <= 4 {
            out.push('\n');
            out.push_str(&render_comparison(cards));
        } else {
            let fastest = cards.iter().max_by_key(|c| c.stats.pace).unwrap();
            let strongest = cards.iter().max_by_key(|c| c.stats.physical).unwrap();
            let best_heading = cards.iter().max_by_key(|c| c.substats.heading).unwrap();
            out.push_str(&format!(
                "- So nhanh: nhanh nhất là {}, tì đè tốt nhất là {}, đánh đầu tốt nhất là {}.\n",
                fastest.name, strongest.name, best_heading.name
            ));
        }
    }
    out.push_str(&format!(
        "\nPhán: {} — {}. Giá mảnh chỉ là tham khảo; còn đổi được hay không lấy theo trạng thái Garena đã xác nhận.",
        best.name,
        verdict(state, best, intent)
    ));
    out
}

pub fn help_text() -> String {
    "Chào bạn! Bạn cứ nhắn tin trực tiếp để trò chuyện với AI hoặc gửi ảnh để hỏi bất cứ điều gì, không cần dùng lệnh.\n\n\
     Một vài ví dụ bạn có thể thử ngay:\n\
     • Nhắn chuyện, hỏi đáp, dịch thuật, giải thích bất kỳ chủ đề nào\n\
     • Gửi ảnh (hoặc ảnh dạng file) kèm câu hỏi, hoặc reply vào ảnh cũ để hỏi tiếp\n\
     • Hỏi về FC Mobile: \"tiền đạo nào còn đổi mảnh được\", \"tìm ST 122-123 thiên tốc độ\", \"Ronaldo BDR có nên lấy không\"\n\
     • Lưu thẻ: \"lưu Ronaldo vào yêu thích\", \"danh sách yêu thích\", \"so sánh yêu thích\"\n\
     • Gửi link thẻ FCMHub để nhập thẻ vào dữ liệu."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sample_card;
    use std::collections::HashMap;

    #[test]
    fn format_has_ovr_and_numeric_playstyle() {
        let state = State::for_test(vec![], HashMap::new());
        let text = format_card(&state, &sample_card());
        assert!(text.contains("OVR 123"));
        assert!(text.contains("Sát Thủ Vòng Cấm 2"));
        assert!(text.contains("60.984"));
    }

    #[test]
    fn comparison_marks_leaders_and_cheapest() {
        let a = sample_card();
        let mut b = sample_card();
        b.id = "b".into();
        b.name = "Beta".into();
        b.stats.pace = 170;
        b.shards = 3000;
        let text = render_comparison(&[a, b]);
        assert!(text.contains("Tốc độ: Test 163 · Beta 170 🏆"), "{}", text);
        assert!(text.contains("Beta 3.000 💰"), "{}", text);
        // Hoà hết thì không gắn cúp.
        assert!(text.contains("• OVR: Test 123 · Beta 123\n"), "{}", text);
    }

    #[test]
    fn comparison_disambiguates_same_name() {
        let a = sample_card();
        let mut b = sample_card();
        b.id = "b".into();
        b.season = "ICON".into();
        let text = render_comparison(&[a, b]);
        assert!(text.contains("Test (BDR)") && text.contains("Test (ICON)"), "{}", text);
    }

    #[test]
    fn comparison_needs_two_cards() {
        assert!(render_comparison(&[sample_card()]).is_empty());
    }
}
