use crate::intent::Intent;
use crate::models::*;
use crate::text::fold;
use std::cmp::Ordering;

pub fn garena_label(state: &State, card: &Card) -> String {
    match state.availability.get(&card.id) {
        Some(a) if a.exchangeable => "Garena: còn đổi mảnh được (đã xác nhận)".to_string(),
        Some(_) => "Garena: không còn đổi mảnh được (đã xác nhận)".to_string(),
        None => "Garena: chưa xác nhận còn đổi mảnh được".to_string(),
    }
}

pub fn weakness(card: &Card) -> Option<String> {
    let mut notes = Vec::new();
    if card.substats.stamina <= 82 {
        notes.push("thể lực thấp");
    }
    if card.position == "ST" && card.stats.physical < 140 {
        notes.push("thể chất chưa cao cho ST tì đè");
    }
    if card.position == "ST" && card.substats.heading < 145 {
        notes.push("đánh đầu không phải điểm mạnh");
    }
    if card.stats.pace < 105 && matches!(card.position.as_str(), "ST" | "LW" | "RW" | "LB" | "RB") {
        notes.push("tốc độ hạn chế");
    }
    if notes.is_empty() {
        None
    } else {
        Some(notes.join(", "))
    }
}

pub fn position_weights(position: &str) -> [f64; 8] {
    // pace, shooting, passing, dribbling, defending, physical, heading, stamina
    match position {
        "ST" | "CF" => [0.18, 0.24, 0.08, 0.18, 0.01, 0.13, 0.10, 0.08],
        "LW" | "RW" | "LM" | "RM" => [0.24, 0.14, 0.14, 0.24, 0.02, 0.07, 0.05, 0.10],
        "CAM" => [0.12, 0.15, 0.24, 0.24, 0.03, 0.06, 0.04, 0.12],
        "CM" => [0.10, 0.08, 0.26, 0.18, 0.14, 0.10, 0.04, 0.10],
        "CDM" => [0.08, 0.03, 0.18, 0.10, 0.28, 0.16, 0.07, 0.10],
        "LB" | "RB" | "LWB" | "RWB" => [0.20, 0.02, 0.14, 0.12, 0.26, 0.11, 0.05, 0.10],
        "CB" => [0.10, 0.01, 0.08, 0.04, 0.34, 0.20, 0.14, 0.09],
        _ => [0.14, 0.12, 0.14, 0.14, 0.14, 0.12, 0.08, 0.12],
    }
}

pub fn keyword_bonus(text: &str, position: &str) -> f64 {
    let t = fold(text);
    let mut bonus = 0.0;
    let has = |keys: &[&str]| keys.iter().any(|k| t.contains(k));
    match position {
        "ST" | "CF" => {
            if has(&["sat thu", "clinical", "finesse", "sut xoay", "power shot", "sut uy luc"]) {
                bonus += 2.2;
            }
            if has(&["ao thuat", "trickster", "flair", "re bong nhanh", "speed dribbler"]) {
                bonus += 1.6;
            }
            if has(&["pha bay", "offside", "rapid", "sieu but toc", "accelerator", "tang toc"]) {
                bonus += 1.5;
            }
            if has(&["co bap", "power", "khong chien", "aerial", "danh dau manh"]) {
                bonus += 1.3;
            }
        }
        "LW" | "RW" | "LM" | "RM" => {
            if has(&["rapid", "sieu but toc", "speed dribbler", "re bong nhanh", "accelerator", "tang toc"]) {
                bonus += 2.0;
            }
            if has(&["finesse", "sut xoay", "trickster", "ao thuat", "whipped", "tat cang"]) {
                bonus += 1.5;
            }
        }
        "CAM" | "CM" => {
            if has(&["incisive", "kien tao", "playmaker", "chuyen", "tiki-taka", "tiki taka", "bullet pass"]) {
                bonus += 2.0;
            }
            if has(&["finesse", "sut xoay", "flair", "tinh te", "relentless"]) {
                bonus += 1.2;
            }
        }
        "CDM" | "CB" | "LB" | "RB" | "LWB" | "RWB" => {
            if has(&[
                "block",
                "chan",
                "aerial",
                "khong chien",
                "power header",
                "danh dau manh",
                "tackle",
                "intimidator",
                "ap dao",
            ]) {
                bonus += 1.8;
            }
            if has(&["rapid", "sieu but toc", "speed dribbler", "accelerator", "tang toc"]) {
                bonus += 1.0;
            }
        }
        _ => {}
    }
    bonus
}

pub fn score_card(card: &Card, position: &str) -> f64 {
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
    if !matches_position(card, position) {
        score -= 4.0;
    }
    score
}

pub fn matches_position(card: &Card, position: &str) -> bool {
    card.position == position || card.alt_positions.iter().any(|p| p == position)
}

pub fn style_bonus(card: &Card, styles: &[String]) -> f64 {
    let mut bonus = 0.0;
    let ps_text = fold(&card.playstyles.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(" "));
    let trait_text = fold(&card.traits.join(" "));
    let all = format!("{} {}", ps_text, trait_text);
    for style in styles {
        bonus += match style.as_str() {
            "speed" => {
                (card.stats.pace as f64 - 120.0) * 0.05
                    + if all.contains("rapid") || all.contains("sieu but toc") || all.contains("pha bay") {
                        2.0
                    } else {
                        0.0
                    }
            }
            "dribbling" => {
                (card.stats.dribbling as f64 - 120.0) * 0.05
                    + if all.contains("ao thuat") || all.contains("trickster") || all.contains("re bong nhanh") {
                        2.0
                    } else {
                        0.0
                    }
            }
            "physical" => {
                (card.stats.physical as f64 - 120.0) * 0.06
                    + if all.contains("co bap") || all.contains("power") { 1.8 } else { 0.0 }
            }
            "heading" => {
                (card.substats.heading as f64 - 120.0) * 0.06
                    + if all.contains("khong chien") || all.contains("aerial") || all.contains("danh dau manh") {
                        2.0
                    } else {
                        0.0
                    }
            }
            "stamina" => (card.substats.stamina as f64 - 80.0) * 0.10,
            "finishing" => {
                (card.stats.shooting as f64 - 120.0) * 0.05
                    + if all.contains("sat thu") || all.contains("clinical") || all.contains("sut xoay") {
                        2.2
                    } else {
                        0.0
                    }
            }
            "passing" => {
                (card.stats.passing as f64 - 120.0) * 0.05
                    + if all.contains("kien tao") || all.contains("incisive") || all.contains("playmaker") {
                        2.0
                    } else {
                        0.0
                    }
            }
            _ => 0.0,
        };
    }
    bonus
}

/// Điểm theo ý định người dùng. Nếu không nói vị trí thì chấm theo vị trí chính của thẻ.
pub fn score_ai(card: &Card, intent: &Intent) -> f64 {
    let position = intent.position.as_deref().unwrap_or(&card.position);
    score_card(card, position) + style_bonus(card, &intent.styles)
}

pub fn sort_by_score(cards: &mut [Card], intent: &Intent) {
    cards.sort_by(|a, b| score_ai(b, intent).partial_cmp(&score_ai(a, intent)).unwrap_or(Ordering::Equal));
}

pub fn passes_filters(state: &State, c: &Card, intent: &Intent) -> bool {
    intent.position.as_deref().map(|p| matches_position(c, p)).unwrap_or(true)
        && intent.max_shards.map(|m| c.shards <= m).unwrap_or(true)
        && intent.min_ovr.map(|m| c.ovr >= m).unwrap_or(true)
        && intent.max_ovr.map(|m| c.ovr <= m).unwrap_or(true)
        && (!intent.garena_only || state.availability.get(&c.id).map(|a| a.exchangeable).unwrap_or(false))
}

/// Lọc theo vị trí/OVR/ngân sách/Garena rồi xếp hạng theo `score_ai`
/// (trước đây xếp hạng bỏ qua lối chơi nên PlayStyle người dùng yêu cầu không ảnh hưởng top-N).
pub fn recommend(state: &State, intent: &Intent, limit: usize) -> Vec<Card> {
    let mut cards: Vec<Card> = state.cards.iter().filter(|c| passes_filters(state, c, intent)).cloned().collect();
    sort_by_score(&mut cards, intent);
    cards.truncate(limit);
    cards
}

pub fn strengths(card: &Card) -> Vec<String> {
    let mut out = Vec::new();
    if card.stats.pace >= 155 {
        out.push("tốc độ rất cao".to_string());
    }
    if card.stats.dribbling >= 155 {
        out.push("rê và xử lý bóng tốt".to_string());
    }
    if card.stats.shooting >= 155 {
        out.push("dứt điểm mạnh".to_string());
    }
    if card.stats.physical >= 150 {
        out.push("thể chất tốt để tì đè".to_string());
    }
    if card.substats.heading >= 155 {
        out.push("đánh đầu mạnh".to_string());
    }
    if card.substats.stamina >= 88 {
        out.push("thể lực ổn".to_string());
    }
    if card.skill_moves == 5 && card.weak_foot == 5 {
        out.push("5 sao kỹ thuật và 5 sao chân yếu".to_string());
    }
    if !card.playstyles.is_empty() {
        out.push(format!(
            "PlayStyle {}",
            card.playstyles.iter().map(|p| format!("{} {}", p.name, p.level)).collect::<Vec<_>>().join(", ")
        ));
    }
    if out.is_empty() {
        out.push("chỉ số tương đối cân bằng".to_string());
    }
    out
}

pub fn risks(state: &State, card: &Card) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(w) = weakness(card) {
        out.push(w);
    }
    match state.availability.get(&card.id) {
        Some(a) if !a.exchangeable => out.push("Garena đã xác nhận không còn đổi mảnh được".to_string()),
        None => out.push("chưa xác nhận còn đổi mảnh được ở Garena".to_string()),
        _ => {}
    }
    if card.playstyles.is_empty() {
        out.push("PlayStyle chưa rõ trong dữ liệu".to_string());
    }
    if card.traits.is_empty() {
        out.push("kỹ năng ẩn chưa rõ trong dữ liệu".to_string());
    }
    out
}

pub fn verdict(state: &State, card: &Card, intent: &Intent) -> String {
    let garena_ok = state.availability.get(&card.id).map(|a| a.exchangeable).unwrap_or(false);
    if intent.garena_only && !garena_ok {
        return "chưa nên chốt, vì chưa xác nhận còn đổi mảnh được ở Garena".to_string();
    }
    if let Some(max) = intent.max_shards {
        if card.shards > max {
            return "vượt ngân sách mảnh bạn đưa".to_string();
        }
    }
    let score = score_ai(card, intent);
    if score >= 150.0 {
        "nên lấy, đây là lựa chọn mạnh theo tiêu chí đã xét".to_string()
    } else if score >= 130.0 {
        "đáng cân nhắc, hợp nếu đúng lối chơi bạn muốn".to_string()
    } else {
        "chưa ưu tiên, chỉ lấy khi thiếu lựa chọn tốt hơn".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::parse_intent_for;
    use crate::testutil::sample_card;
    use std::collections::HashMap;

    #[test]
    fn playstyle_raises_score() {
        let mut weak = sample_card();
        weak.playstyles.clear();
        weak.traits.clear();
        assert!(score_card(&sample_card(), "ST") > score_card(&weak, "ST"));
    }

    #[test]
    fn requested_style_influences_top_n() {
        // Thẻ chậm nhưng điểm nền cao hơn vs thẻ nhanh: khi yêu cầu "tốc độ", thẻ nhanh phải lên đầu.
        let mut slow = sample_card();
        slow.id = "slow".into();
        slow.name = "Slow".into();
        slow.stats.pace = 100;
        slow.stats.shooting = 175;
        slow.ovr = 126;
        let mut fast = sample_card();
        fast.id = "fast".into();
        fast.name = "Fast".into();
        fast.stats.pace = 175;
        fast.stats.shooting = 150;
        let state = State::for_test(vec![slow, fast], HashMap::new());
        let intent = parse_intent_for(&state.cards, "tìm ST thiên tốc độ");
        let top = recommend(&state, &intent, 1);
        assert_eq!(top[0].id, "fast");
    }

    #[test]
    fn filters_apply_ovr_range_and_budget() {
        let mut cheap = sample_card();
        cheap.id = "cheap".into();
        cheap.ovr = 122;
        cheap.shards = 2500;
        let state = State::for_test(vec![sample_card(), cheap], HashMap::new());
        let intent = parse_intent_for(&state.cards, "tìm ST 122-122 dưới 3000 mảnh");
        let got = recommend(&state, &intent, 5);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "cheap");
    }

    #[test]
    fn no_position_ranks_all_cards() {
        let mut cb = sample_card();
        cb.id = "cb".into();
        cb.position = "CB".into();
        let state = State::for_test(vec![sample_card(), cb], HashMap::new());
        let intent = parse_intent_for(&state.cards, "thẻ nào tốt");
        assert_eq!(recommend(&state, &intent, 5).len(), 2);
    }
}
