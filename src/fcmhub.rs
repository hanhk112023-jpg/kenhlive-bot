use crate::http::agent;
use crate::models::*;
use crate::text::fold;
use anyhow::{anyhow, Result};

pub(crate) fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'")
}

pub(crate) fn extract_title(html: &str) -> String {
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

pub(crate) fn first_int_in(s: &str) -> Option<i32> {
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            return cur.parse::<i32>().ok();
        }
    }
    if cur.is_empty() {
        None
    } else {
        cur.parse::<i32>().ok()
    }
}

pub(crate) fn int_after_label(folded_text: &str, labels: &[&str]) -> Option<i32> {
    for label in labels {
        let fl = fold(label);
        if let Some(pos) = folded_text.find(&fl) {
            let start = pos + fl.len();
            let window: String = folded_text[start..].chars().take(48).collect();
            if let Some(n) = first_int_in(&window) {
                return Some(n);
            }
        }
    }
    None
}

pub(crate) fn int_before_word(folded_text: &str, word: &str) -> Option<i64> {
    let pos = folded_text.find(word)?;
    let before = &folded_text[..pos];
    let mut cur = String::new();
    for ch in before.chars().rev() {
        if ch.is_ascii_digit() || ch == '.' || ch == ',' {
            cur.push(ch);
        } else if !cur.is_empty() {
            break;
        }
    }
    let digits: String = cur.chars().rev().filter(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok()
}

pub(crate) fn number_after_label(folded_text: &str, label: &str) -> Option<i64> {
    let pos = folded_text.find(label)?;
    let rest = &folded_text[pos + label.len()..];
    let mut digits = String::new();
    let mut started = false;
    for ch in rest.chars().take(80) {
        if ch.is_ascii_digit() {
            digits.push(ch);
            started = true;
        } else if started && (ch == '.' || ch == ',') {
            continue;
        } else if started {
            break;
        }
    }
    digits.parse::<i64>().ok()
}

pub(crate) fn stars_after_term(folded_html: &str, term: &str) -> Option<u8> {
    let pos = folded_html.find(term)?;
    let rest = &folded_html[pos..];
    let spos = rest.find("tren 5 sao")?;
    let before = &rest[..spos];
    before.chars().rev().find(|c| c.is_ascii_digit()).and_then(|c| c.to_digit(10)).map(|n| n as u8)
}

pub(crate) fn parse_playstyles(text: &str) -> Vec<PlayStyle> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut out: Vec<PlayStyle> = Vec::new();
    for i in 0..tokens.len() {
        if !tokens[i].eq_ignore_ascii_case("level") {
            continue;
        }
        let level = tokens
            .get(i + 1)
            .and_then(|t| t.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u8>().ok())
            .filter(|n| (1..=3).contains(n));
        let Some(level) = level else { continue };
        let mut j = i;
        while j > 0 && matches!(tokens[j - 1], "·" | "-" | "—" | "•") {
            j -= 1;
        }
        if j == 0 {
            continue;
        }
        j -= 1; // color token (GOLD/SILVER/...)
        let mut name_tokens: Vec<&str> = Vec::new();
        while j > 0 && name_tokens.len() < 4 {
            let tok = tokens[j - 1];
            if fold(tok) == "playstyles" {
                break;
            }
            let first = tok.chars().next().unwrap_or(' ');
            if !first.is_uppercase() {
                break;
            }
            name_tokens.push(tok);
            j -= 1;
        }
        if name_tokens.is_empty() {
            continue;
        }
        name_tokens.reverse();
        let name = name_tokens.join(" ");
        if !out.iter().any(|p: &PlayStyle| p.name == name) {
            out.push(PlayStyle { name, level });
        }
    }
    out
}

pub(crate) fn parse_traits(text: &str, folded: &str) -> Vec<String> {
    let chars_o: Vec<char> = text.chars().collect();
    let chars_f: Vec<char> = folded.chars().collect();
    let find_chars = |needle: &str, from: usize| -> Option<usize> {
        let n: Vec<char> = needle.chars().collect();
        if n.is_empty() || chars_f.len() < n.len() {
            return None;
        }
        (from..=chars_f.len() - n.len()).find(|&i| chars_f[i..i + n.len()] == n[..])
    };
    let Some(region) = find_chars("chi so an & dong tac dac trung", 0) else { return Vec::new() };
    let start = region + "chi so an & dong tac dac trung".chars().count();
    let end = find_chars("an mung", start).unwrap_or(chars_f.len());
    let mut out: Vec<String> = Vec::new();
    let mut from = start;
    while let Some(pos) = find_chars("chi so an", from) {
        if pos >= end {
            break;
        }
        let after = pos + "chi so an".chars().count();
        let slice: String = chars_o[after..end].iter().collect();
        let words: Vec<&str> = slice.split_whitespace().collect();
        let mut name_words: Vec<&str> = Vec::new();
        for (k, w) in words.iter().enumerate() {
            if name_words.len() >= 5 {
                break;
            }
            let fw = fold(w);
            if fw == "cau" && words.get(k + 1).map(|n| fold(n)) == Some("thu".to_string()) {
                break;
            }
            if fw == "chi" || w.chars().any(|c| c.is_ascii_digit()) {
                break;
            }
            name_words.push(w.trim_matches(|c: char| matches!(c, '·' | '•' | '-' | '—')));
        }
        let name = name_words.join(" ").trim().to_string();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
        from = after;
    }
    out
}

pub(crate) fn parse_card_html(url: &str, html: &str) -> Result<Card> {
    let title = extract_title(html);
    let text = strip_tags(html);
    let folded = fold(&text);
    let folded_html = fold(html);
    let id_part = url.trim_end_matches('/').split('/').nth_back(1).unwrap_or("card").to_string();
    let slug = url.trim_end_matches('/').split('/').next_back().unwrap_or("card").to_string();
    let id = format!("fcmhub-{}-{}", id_part, slug);
    let name_from_title: String = title.chars().take_while(|c| !c.is_ascii_digit()).collect();
    let name = name_from_title.trim().trim_end_matches(['·', '-', '—', '|']).trim().to_string();
    let name = if name.is_empty() { slug.replace('-', " ") } else { name };
    let season = title
        .split("Chỉ số")
        .nth(1)
        .map(|s| s.split(['·', '—', '|']).next().unwrap_or("").trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "FCMHub".to_string());
    let ovr =
        first_int_in(&title).or_else(|| int_after_label(&folded, &["OVR"])).ok_or_else(|| anyhow!("thiếu OVR"))?;
    let positions = ["ST", "CF", "LW", "RW", "CAM", "CM", "CDM", "LB", "RB", "LWB", "RWB", "CB", "GK"];
    let position = title
        .split_whitespace()
        .find(|t| positions.contains(t))
        .map(|t| t.to_string())
        .or_else(|| positions.iter().find(|p| folded.contains(&format!(" {} ", fold(p)))).map(|p| p.to_string()))
        .ok_or_else(|| anyhow!("thiếu vị trí"))?;
    let pace = int_after_label(&folded, &["Tốc độ", "Pace", "PAC"]).ok_or_else(|| anyhow!("thiếu tốc độ"))?;
    let shooting = int_after_label(&folded, &["Sút", "Shooting", "SHO"]).ok_or_else(|| anyhow!("thiếu sút"))?;
    let passing = int_after_label(&folded, &["Chuyền", "Passing", "PAS"]).ok_or_else(|| anyhow!("thiếu chuyền"))?;
    let dribbling =
        int_after_label(&folded, &["Rê bóng", "Dribbling", "DRI"]).ok_or_else(|| anyhow!("thiếu rê bóng"))?;
    let defending =
        int_after_label(&folded, &["Phòng ngự", "Defending", "DEF"]).ok_or_else(|| anyhow!("thiếu phòng ngự"))?;
    let physical =
        int_after_label(&folded, &["Thể chất", "Physical", "PHY"]).ok_or_else(|| anyhow!("thiếu thể chất"))?;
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

pub(crate) fn extract_player_links(html: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(idx) = rest.find("/players/") {
        let tail = &rest[idx..];
        let end = tail.find(['"', '\'', '<', ' ', '&']).unwrap_or(tail.len());
        let path = &tail[..end];
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        if parts.len() >= 3 && parts[0] == "players" && parts[1].chars().all(|c| c.is_ascii_digit()) {
            let url = format!("https://vn.fcmhub.com/players/{}/{}", parts[1], parts[2]);
            if !out.contains(&url) {
                out.push(url);
            }
        }
        rest = &tail[end.min(tail.len())..];
        if rest.is_empty() {
            break;
        }
    }
    out
}

pub(crate) fn url_encode(s: &str) -> String {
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

const PLAYER_URL_PREFIXES: [&str; 2] = ["https://vn.fcmhub.com/players/", "https://fcmhub.com/players/"];

pub(crate) fn is_fcmhub_player_url(url: &str) -> bool {
    PLAYER_URL_PREFIXES.iter().any(|p| url.starts_with(p))
}

/// Tìm link thẻ FCMHub đầu tiên trong tin nhắn.
pub(crate) fn extract_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| is_fcmhub_player_url(w))
        .map(|s| s.trim_end_matches(['.', ',', ')', '!', '?']).to_string())
}

pub(crate) fn import_card_url(url: &str) -> Result<Card> {
    if !is_fcmhub_player_url(url) {
        return Err(anyhow!("chỉ nhập link thẻ FCMHub"));
    }
    let html = agent()
        .get(url)
        .set("User-Agent", "Mozilla/5.0")
        .call()
        .map_err(|e| anyhow!("{}", crate::http::describe_error(e)))?
        .into_string()?;
    parse_card_html(url, &html)
}

/// Dựng URL tìm kiếm trang danh sách FCMHub VN.
pub(crate) fn fcmhub_search_url(
    query: &str,
    position: Option<&str>,
    min_ovr: Option<i32>,
    max_ovr: Option<i32>,
) -> String {
    let mut params = vec!["view=table".to_string(), "pageSize=24".to_string()];
    if let Some(position) = position.filter(|p| !p.is_empty()) {
        params.push(format!("position={}", url_encode(position)));
        params.push("mainPosition=1".to_string());
    }
    if let Some(v) = min_ovr {
        params.push(format!("minOvr={}", v));
    }
    if let Some(v) = max_ovr {
        params.push(format!("maxOvr={}", v));
    }
    if !query.trim().is_empty() {
        params.push(format!("search={}", url_encode(query.trim())));
    }
    format!("https://vn.fcmhub.com/players?{}", params.join("&"))
}

/// Tải một trang danh sách FCMHub và trả về các link thẻ (đã khử trùng lặp).
pub(crate) fn fetch_player_links(url: &str) -> Result<Vec<String>> {
    let html = agent()
        .get(url)
        .set("User-Agent", "Mozilla/5.0")
        .call()
        .map_err(|e| anyhow!("{}", crate::http::describe_error(e)))?
        .into_string()?;
    Ok(extract_player_links(&html))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            card.traits,
            vec![
                "Phá Bẫy Việt Vị".to_string(),
                "Sút Xoáy".to_string(),
                "Rê bóng nhanh".to_string(),
                "Sút Má Ngoài".to_string()
            ]
        );
    }

    #[test]
    fn extract_player_links_dedupes() {
        let html = r#"<a href="/players/30922856/ronaldo">Ronaldo</a><a href="https://vn.fcmhub.com/players/30922856/ronaldo">again</a><a href="/players/not-a-card">bad</a>"#;
        assert_eq!(extract_player_links(html), vec!["https://vn.fcmhub.com/players/30922856/ronaldo".to_string()]);
    }

    #[test]
    fn url_validation_and_extraction() {
        assert!(is_fcmhub_player_url("https://vn.fcmhub.com/players/1/a"));
        assert!(!is_fcmhub_player_url("https://evil.com/?https://vn.fcmhub.com/players/1/a"));
        assert!(!is_fcmhub_player_url("http://vn.fcmhub.com/players/1/a"));
        assert_eq!(
            extract_url("xem https://vn.fcmhub.com/players/1/a). nhé").as_deref(),
            Some("https://vn.fcmhub.com/players/1/a")
        );
        assert!(import_card_url("https://example.com/players/1/a").is_err());
    }

    #[test]
    fn search_url_builds_encoded_query() {
        let url = fcmhub_search_url("Lê Văn", Some("ST"), Some(122), Some(123));
        assert!(url.starts_with("https://vn.fcmhub.com/players?view=table"));
        assert!(url.contains("position=ST&mainPosition=1"));
        assert!(url.contains("minOvr=122&maxOvr=123"));
        assert!(url.contains("search=L%C3%AA%20V%C4%83n"));
    }
}
