use crate::models::{ChatMessage, HISTORY_TOKEN_BUDGET};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

// ───────────────────────── thời gian & log ─────────────────────────

pub fn now_ts() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Định dạng unix timestamp thành `YYYY-MM-DD HH:MM:SS` (UTC), không cần thêm crate.
pub fn fmt_ts(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Thuật toán civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

static SECRETS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

/// Đăng ký một bí mật (token bot, API key) để mọi log đều bị che đi.
pub fn register_secret(secret: &str) {
    let secret = secret.trim();
    if secret.len() < 6 {
        return;
    }
    let list = SECRETS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = list.lock() {
        if !guard.iter().any(|s| s == secret) {
            guard.push(secret.to_string());
        }
    }
}

/// Thay các bí mật đã đăng ký bằng `***`. Lỗi của `ureq` chứa nguyên URL
/// (kể cả `bot<TOKEN>`), nên mọi thông điệp lỗi phải đi qua hàm này trước khi in.
pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    if let Some(list) = SECRETS.get() {
        if let Ok(guard) = list.lock() {
            for s in guard.iter() {
                out = out.replace(s.as_str(), "***");
            }
        }
    }
    out
}

pub fn log_line(level: &str, msg: &str) {
    eprintln!("[{}] {:<5} {}", fmt_ts(now_ts()), level, redact(msg));
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => { $crate::text::log_line("INFO", &format!($($arg)*)) };
}
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => { $crate::text::log_line("WARN", &format!($($arg)*)) };
}
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => { $crate::text::log_line("ERROR", &format!($($arg)*)) };
}

// ───────────────────────── token & history ─────────────────────────

pub fn estimate_tokens(text: &str) -> usize {
    let chars = text.chars().count();
    let words = text.split_whitespace().count();
    chars.div_ceil(3).max(words).max(1)
}

pub fn history_tokens(messages: &[ChatMessage]) -> usize {
    messages.iter().map(|m| estimate_tokens(&m.content) + 4).sum()
}

/// Cắt các tin cũ nhất cho vừa ngân sách; trả về số tin đã bị bỏ.
pub fn trim_history(messages: &mut Vec<ChatMessage>) -> usize {
    let mut total = history_tokens(messages);
    let mut start = 0;
    while total > HISTORY_TOKEN_BUDGET && start + 1 < messages.len() {
        total -= estimate_tokens(&messages[start].content) + 4;
        start += 1;
    }
    if start > 0 {
        messages.drain(0..start);
    }
    start
}

// ───────────────────────── chuẩn hoá tiếng Việt ─────────────────────────

pub fn fold_char(c: char) -> char {
    match c {
        'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ' | 'ẩ' | 'ẫ' | 'ậ' | 'ä'
        | 'å' | 'À' | 'Á' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ằ' | 'Ắ' | 'Ẳ' | 'Ẵ' | 'Ặ' | 'Â' | 'Ầ' | 'Ấ' | 'Ẩ' | 'Ẫ' | 'Ậ'
        | 'Ä' | 'Å' => 'a',
        'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'ë' | 'È' | 'É' | 'Ẻ' | 'Ẽ' | 'Ẹ' | 'Ê'
        | 'Ề' | 'Ế' | 'Ể' | 'Ễ' | 'Ệ' | 'Ë' => 'e',
        'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'ï' | 'î' | 'ı' | 'Ì' | 'Í' | 'Ỉ' | 'Ĩ' | 'Ị' | 'Ï' | 'Î' | 'İ' => {
            'i'
        }
        'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ' | 'ở' | 'ỡ' | 'ợ' | 'ö'
        | 'ø' | 'Ò' | 'Ó' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ồ' | 'Ố' | 'Ổ' | 'Ỗ' | 'Ộ' | 'Ơ' | 'Ờ' | 'Ớ' | 'Ở' | 'Ỡ' | 'Ợ'
        | 'Ö' | 'Ø' => 'o',
        'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'ü' | 'û' | 'Ù' | 'Ú' | 'Ủ' | 'Ũ' | 'Ụ'
        | 'Ư' | 'Ừ' | 'Ứ' | 'Ử' | 'Ữ' | 'Ự' | 'Ü' | 'Û' => 'u',
        'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' | 'ÿ' | 'Ỳ' | 'Ý' | 'Ỷ' | 'Ỹ' | 'Ỵ' | 'Ÿ' => 'y',
        'đ' | 'Đ' => 'd',
        'ñ' | 'Ñ' | 'ń' | 'Ń' => 'n',
        'ç' | 'Ç' | 'ć' | 'Ć' | 'č' | 'Č' => 'c',
        'š' | 'Š' | 'ś' | 'Ś' | 'ş' | 'Ş' => 's',
        'ž' | 'Ž' | 'ź' | 'Ź' | 'ż' | 'Ż' => 'z',
        'ğ' | 'Ğ' => 'g',
        'ł' | 'Ł' => 'l',
        _ => c.to_ascii_lowercase(),
    }
}

/// Bỏ dấu + hạ chữ thường, giữ nguyên độ dài theo ký tự (1 ký tự → 1 ký tự).
/// Parser FCMHub dựa vào tính chất này để map vị trí giữa bản gốc và bản đã fold.
pub fn fold(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

/// Chuẩn hoá câu hỏi của người dùng để so khớp: bỏ dấu, bỏ dấu thanh dạng tổ hợp (NFD),
/// mọi ký tự không phải chữ/số thành khoảng trắng và bao quanh bằng khoảng trắng.
/// Ví dụ `"Ronaldo-BDR, nên lấy?"` → `" ronaldo bdr nen lay "`. Dùng cùng `has` để
/// so khớp theo TỪ, tránh lỗi kiểu `"son"` khớp trong `"person"`.
pub fn norm(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push(' ');
    let mut last_space = true;
    for c in s.chars() {
        if ('\u{300}'..='\u{36f}').contains(&c) {
            continue; // dấu thanh dạng tổ hợp
        }
        let f = fold_char(c);
        if f.is_alphanumeric() {
            out.push(f);
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    if !last_space {
        out.push(' ');
    }
    out
}

/// `q` phải là kết quả của [`norm`]. Khớp nguyên cụm từ theo ranh giới từ.
pub fn has(q: &str, phrase: &str) -> bool {
    let p = norm(phrase);
    if p.trim().is_empty() {
        return false;
    }
    q.contains(p.as_str())
}

pub fn has_any(q: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| has(q, p))
}

#[cfg(test)]
pub fn format_shards(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let groups: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    let out = groups.join(".");
    if n < 0 {
        format!("-{}", out)
    } else {
        out
    }
}

/// Bỏ khối `<think>...</think>` mà một số model reasoning trả lẫn vào nội dung.
pub fn strip_think(text: &str) -> String {
    let mut out = text.to_string();
    while let Some(start) = out.find("<think>") {
        match out[start..].find("</think>") {
            Some(end) => out.replace_range(start..start + end + "</think>".len(), ""),
            None => {
                out.truncate(start);
                break;
            }
        }
    }
    if let Some(end) = out.find("</think>") {
        out.replace_range(..end + "</think>".len(), "");
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_vietnamese() {
        assert_eq!(fold("Tiền đạo còn đổi mảnh"), "tien dao con doi manh");
    }

    #[test]
    fn norm_matches_whole_words_only() {
        let q = norm("Con người này, nên lấy?");
        assert!(has(&q, "nen lay"));
        assert!(!has(&q, "son"));
        assert!(!has(&q, "ngu"));
        assert!(has(&norm("Ronaldo-BDR"), "ronaldo bdr"));
    }

    #[test]
    fn norm_handles_decomposed_diacritics() {
        // "đổi" với dấu hỏi dạng tổ hợp (o + U+0309 + ^ ...)
        let decomposed = "do\u{302}\u{309}i ma\u{309}nh";
        assert!(has(&norm(decomposed), "doi manh"));
    }

    #[test]
    fn fmt_ts_known_dates() {
        assert_eq!(fmt_ts(0), "1970-01-01 00:00:00");
        assert_eq!(fmt_ts(1_700_000_000), "2023-11-14 22:13:20");
    }

    #[test]
    fn redact_hides_registered_secrets() {
        register_secret("123456:SECRET-TOKEN");
        let msg = redact("https://api.telegram.org/bot123456:SECRET-TOKEN/getUpdates failed");
        assert!(!msg.contains("SECRET-TOKEN"));
        assert!(msg.contains("***"));
    }

    #[test]
    fn strip_think_removes_reasoning_blocks() {
        assert_eq!(strip_think("<think>nghĩ...</think>Xin chào"), "Xin chào");
        assert_eq!(strip_think("Xin chào"), "Xin chào");
        assert_eq!(strip_think("a<think>b</think>c<think>d</think>e"), "ace");
        assert_eq!(strip_think("nghĩ dở</think>Đáp án"), "Đáp án");
    }

    #[test]
    fn history_trims_to_token_budget() {
        let mut messages = (0..3000)
            .map(|i| ChatMessage {
                role: "user".to_string(),
                content: format!("tin {} {}", i, "abc ".repeat(100)),
                ts: i,
            })
            .collect::<Vec<_>>();
        let dropped = trim_history(&mut messages);
        assert!(history_tokens(&messages) <= HISTORY_TOKEN_BUDGET);
        assert_eq!(messages.len(), 3000 - dropped);
        assert!(dropped > 0);
    }

    #[test]
    fn shards_format() {
        assert_eq!(format_shards(60984), "60.984");
        assert_eq!(format_shards(999), "999");
    }
}
