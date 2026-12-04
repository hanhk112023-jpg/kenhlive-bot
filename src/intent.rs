use crate::models::*;
use crate::text::{has, has_any, norm};

#[derive(Debug, Clone, Default)]
pub struct Intent {
    /// `None` = người dùng không nói vị trí: khi đó mỗi thẻ được chấm theo vị trí chính của nó.
    pub position: Option<String>,
    pub max_shards: Option<i64>,
    pub min_ovr: Option<i32>,
    pub max_ovr: Option<i32>,
    pub garena_only: bool,
    pub styles: Vec<String>,
    pub mentioned: Vec<Card>,
    pub compare: bool,
    pub analyze: bool,
}

/// `q` là câu đã qua [`norm`].
pub fn detect_position(q: &str) -> Option<&'static str> {
    if has_any(q, &["hau ve phai", "rb", "right back"]) {
        Some("RB")
    } else if has_any(q, &["hau ve trai", "lb", "left back"]) {
        Some("LB")
    } else if has_any(q, &["trung ve", "cb", "centre back", "center back"]) {
        Some("CB")
    } else if has_any(q, &["tien ve phong ngu", "cdm"]) {
        Some("CDM")
    } else if has_any(q, &["tien ve cong", "cam"]) && !has(q, "cam on") {
        Some("CAM")
    } else if has_any(q, &["tien ve canh trai", "lm"]) {
        Some("LM")
    } else if has_any(q, &["tien ve canh phai", "rm"]) {
        Some("RM")
    } else if has_any(q, &["tien ve", "cm"]) {
        Some("CM")
    } else if has_any(q, &["tien dao", "st", "striker"]) {
        Some("ST")
    } else if has_any(q, &["canh trai", "lw"]) {
        Some("LW")
    } else if has_any(q, &["canh phai", "rw"]) {
        Some("RW")
    } else if has_any(q, &["thu mon", "gk"]) {
        Some("GK")
    } else {
        None
    }
}

pub fn detect_styles(q: &str) -> Vec<String> {
    let mut styles = Vec::new();
    let mut add = |name: &str, keys: &[&str]| {
        if has_any(q, keys) {
            styles.push(name.to_string());
        }
    };
    add("speed", &["toc do", "nhanh", "but toc", "chay cho", "pha bay"]);
    add("dribbling", &["re bong", "thien re", "ky thuat", "ao thuat", "xu ly", "qua nguoi"]);
    add("physical", &["ti de", "co bap", "the chat", "lam tuong", "tranh chap"]);
    add("heading", &["danh dau", "tat bong", "khong chien", "bong bong"]);
    add("stamina", &["the luc", "chay ca tran", "ben", "khong hut hoi"]);
    add("finishing", &["dut diem", "sat thu", "sut xoay", "ghi ban", "ket lieu"]);
    add("passing", &["chuyen", "kien tao", "chia bai", "phat dong"]);
    styles
}

/// Tìm các thẻ được nhắc tới. Khi nhiều thẻ trùng tên (khác mùa) mà người dùng có nói rõ
/// mùa của một thẻ, chỉ giữ thẻ đúng mùa.
pub fn mentioned_cards(cards: &[Card], q: &str) -> Vec<Card> {
    let matched: Vec<&Card> = cards
        .iter()
        .filter(|c| has(q, &c.id) || has(q, &c.name) || has(q, &format!("{} {}", c.name, c.season)))
        .collect();
    let season_hit = |c: &Card| has(q, &c.season);
    matched
        .iter()
        .filter(|c| season_hit(c) || !matched.iter().any(|o| o.id != c.id && o.name == c.name && season_hit(o)))
        .map(|c| (*c).clone())
        .collect()
}

fn digits_only(s: &str) -> Option<i64> {
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Đọc một token số: `3000`, `3.000`, `3k`, `123ovr`, `3000manh`.
fn parse_amount(token: &str) -> Option<i64> {
    let t = token.trim_matches(|c: char| !c.is_alphanumeric());
    let t = t.strip_suffix("manh").unwrap_or(t);
    let t = t.strip_suffix("ovr").unwrap_or(t);
    if let Some(k) = t.strip_suffix('k') {
        return digits_only(k).map(|n| n * 1000);
    }
    let stripped: String = t.chars().filter(|c| *c != '.' && *c != ',').collect();
    digits_only(&stripped)
}

/// Rút min/max OVR và ngân sách mảnh từ câu (đã fold, còn nguyên dấu `-`, `.`).
/// - `123` hoặc `trên 122` → min OVR; `122-123` → khoảng OVR;
/// - `3000`, `3k`, `dưới 3.000 mảnh` → ngân sách mảnh tối đa.
pub fn parse_numeric_filters(folded: &str) -> (Option<i32>, Option<i32>, Option<i64>) {
    let (mut min_ovr, mut max_ovr, mut max_shards) = (None, None, None);
    for raw in folded.split_whitespace() {
        let token = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        if let Some((a, b)) = token.split_once('-') {
            if let (Some(a), Some(b)) = (parse_amount(a), parse_amount(b)) {
                let (lo, hi) = (a.min(b), a.max(b));
                if (100..=130).contains(&lo) && (100..=130).contains(&hi) {
                    min_ovr = Some(lo as i32);
                    max_ovr = Some(hi as i32);
                } else if lo >= 500 {
                    max_shards = Some(hi);
                }
                continue;
            }
        }
        if let Some(n) = parse_amount(token) {
            if (100..=130).contains(&n) {
                min_ovr = Some(n as i32);
            } else if n >= 500 {
                max_shards = Some(n);
            }
        }
    }
    (min_ovr, max_ovr, max_shards)
}

pub fn parse_intent_for(cards: &[Card], text: &str) -> Intent {
    let q = norm(text);
    let mentioned = mentioned_cards(cards, &q);
    let explicit = detect_position(&q).map(|p| p.to_string());
    let position = explicit.or_else(|| mentioned.first().map(|c| c.position.clone()));
    let garena_only = has_any(&q, &["con doi manh", "doi manh duoc", "garena", "trong hop dong"]);
    let (min_ovr, max_ovr, max_shards) = parse_numeric_filters(&crate::text::fold(text));
    let compare = has_any(&q, &["so sanh", "vs", "hon", "chon con nao"]) || mentioned.len() >= 2;
    let analyze = has_any(&q, &["phan tich", "danh gia", "co nen", "ngon khong", "phan", "the nao", "review"]);
    Intent {
        position,
        max_shards,
        min_ovr,
        max_ovr,
        garena_only,
        styles: detect_styles(&q),
        mentioned,
        compare,
        analyze,
    }
}

pub fn parse_intent(state: &State, text: &str) -> Intent {
    parse_intent_for(&state.cards, text)
}

pub fn is_card_question(cards: &[Card], text: &str) -> bool {
    let q = norm(text);
    if !mentioned_cards(cards, &q).is_empty() {
        return true;
    }
    let (min_ovr, _, max_shards) = parse_numeric_filters(&crate::text::fold(text));
    if has(&q, "manh") && (max_shards.is_some() || has_any(&q, &["doi manh", "gia manh", "ngan sach", "manh sieu sao"]))
    {
        return true;
    }
    if min_ovr.is_some() && has_any(&q, &["ovr", "st", "rw", "lw", "cm", "cdm", "cb", "rb", "lb", "gk", "cam"]) {
        return true;
    }
    has_any(
        &q,
        &[
            "fc mobile",
            "fcmhub",
            "cau thu",
            "ovr",
            "playstyle",
            "ky nang an",
            "tien dao",
            "hau ve",
            "tien ve",
            "trung ve",
            "thu mon",
            "garena",
            "doi manh",
            "gia manh",
            "the mau",
            "st",
            "rw",
            "lw",
            "cdm",
            "cb",
            "rb",
            "lb",
            "gk",
            "ronaldo",
            "messi",
            "mbappe",
            "haaland",
            "kane",
            "salah",
            "de bruyne",
        ],
    )
}

/// Câu hỏi nối tiếp kiểu "con đó có nên lấy không".
pub fn is_pronoun_followup(text: &str) -> bool {
    let q = norm(text);
    has_any(&q, &["con do", "the do", "con nay", "the nay", "no co nen", "no ngon"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::sample_card;

    #[test]
    fn numeric_filters_range_budget_and_k() {
        let f = |s: &str| parse_numeric_filters(&crate::text::fold(s));
        // Trước đây "122-123" bị đọc thành 122123 mảnh.
        assert_eq!(f("tìm ST 122-123 thiên tốc độ"), (Some(122), Some(123), None));
        assert_eq!(f("hậu vệ phải tốt nhất dưới 3000 mảnh"), (None, None, Some(3000)));
        assert_eq!(f("tiền đạo dưới 3k mảnh"), (None, None, Some(3000)));
        assert_eq!(f("ST 60.984 mảnh ovr 123"), (Some(123), None, Some(60984)));
        assert_eq!(f("tiền đạo nào còn đổi mảnh được"), (None, None, None));
        assert_eq!(f("tìm 2000-5000 mảnh"), (None, None, Some(5000)));
    }

    #[test]
    fn positions_match_whole_words_only() {
        let p = |s: &str| detect_position(&norm(s));
        assert_eq!(p("hậu vệ phải tốt nhất"), Some("RB"));
        assert_eq!(p("tìm ST nhanh"), Some("ST"));
        assert_eq!(p("tiền vệ công hay nhất"), Some("CAM"));
        assert_eq!(p("tiền vệ phòng ngự"), Some("CDM"));
        assert_eq!(p("trung vệ"), Some("CB"));
        // Trước đây " st" khớp trong "stamina"/"strong", " cam" khớp "cảm ơn".
        assert_eq!(p("thể lực stamina strong"), None);
        assert_eq!(p("cảm ơn bạn"), None);
        assert_eq!(p("xin chào"), None);
    }

    #[test]
    fn styles_detected() {
        let s = |t: &str| detect_styles(&norm(t));
        assert!(s("thiên tốc độ").contains(&"speed".to_string()));
        assert!(s("cần ti đè tốt").contains(&"physical".to_string()));
        assert!(s("thẻ rẻ thôi").is_empty());
    }

    #[test]
    fn mention_prefers_requested_season() {
        let mut a = sample_card();
        a.id = "a".into();
        a.season = "BDR 27".into();
        let mut b = sample_card();
        b.id = "b".into();
        b.season = "ICON".into();
        let cards = vec![a, b];
        let both = mentioned_cards(&cards, &norm("Test có nên lấy không"));
        assert_eq!(both.len(), 2);
        let one = mentioned_cards(&cards, &norm("Test ICON có nên lấy không"));
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, "b");
    }

    #[test]
    fn mention_requires_word_boundary() {
        let mut c = sample_card();
        c.name = "Son".into();
        c.id = "son-x".into();
        assert!(mentioned_cards(&[c.clone()], &norm("Con người này")).is_empty());
        assert_eq!(mentioned_cards(&[c], &norm("Son có nên lấy")).len(), 1);
    }

    #[test]
    fn no_position_when_not_stated() {
        let intent = parse_intent_for(&[sample_card()], "thẻ nào tốt nhất");
        assert_eq!(intent.position, None);
        let intent = parse_intent_for(&[sample_card()], "Test có nên lấy không");
        assert_eq!(intent.position.as_deref(), Some("ST"));
        assert!(intent.analyze);
    }

    #[test]
    fn card_question_ignores_casual_vietnamese_chat() {
        let cards = vec![sample_card()];
        assert!(!is_card_question(&cards, "bạn có thể giải thích bài này giúp mình không"));
        assert!(!is_card_question(&cards, "hôm nay mình cảm thấy hơi mệt"));
        assert!(!is_card_question(&cards, "cơn bão này mạnh quá"));
        assert!(!is_card_question(&cards, "món ăn yêu thích của bạn là gì"));
        assert!(!is_card_question(&cards, "nhà mình mới sơn lại"));
        assert!(is_card_question(&cards, "tiền đạo nào còn đổi mảnh được"));
        assert!(is_card_question(&cards, "dưới 3000 mảnh có con nào"));
        assert!(is_card_question(&cards, "Test có nên lấy không"));
    }
}
