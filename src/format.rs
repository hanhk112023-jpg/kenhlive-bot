pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_emphasis(escaped: &str) -> String {
    // 1. Convert **bold** -> <b>bold</b>
    let mut after_bold = String::with_capacity(escaped.len() + 16);
    let mut rest = escaped;
    while let Some(start) = rest.find("**") {
        let prefix = &rest[..start];
        let tail = &rest[start + 2..];
        if let Some(end) = tail.find("**") {
            let inner = &tail[..end];
            if !inner.is_empty() {
                after_bold.push_str(prefix);
                after_bold.push_str("<b>");
                after_bold.push_str(inner);
                after_bold.push_str("</b>");
                rest = &tail[end + 2..];
                continue;
            }
        }
        after_bold.push_str(prefix);
        after_bold.push_str("**");
        rest = tail;
    }
    after_bold.push_str(rest);

    // 2. Convert simple *italic* -> <i>italic</i> (not touching inner spaces around *).
    let mut out = String::with_capacity(after_bold.len() + 8);
    let bytes = after_bold.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            let after_open = bytes.get(i + 1).copied();
            if after_open.map(|b| !b.is_ascii_whitespace() && b != b'*').unwrap_or(false) {
                if let Some(rel_end) = after_bold[i + 1..].find('*') {
                    let close_idx = i + 1 + rel_end;
                    let inner = &after_bold[i + 1..close_idx];
                    let before_close = inner.as_bytes().last().copied();
                    if !inner.is_empty()
                        && !inner.contains('\n')
                        && before_close.map(|b| !b.is_ascii_whitespace()).unwrap_or(false)
                    {
                        out.push_str("<i>");
                        out.push_str(inner);
                        out.push_str("</i>");
                        i = close_idx + 1;
                        continue;
                    }
                }
            }
            out.push('*');
            i += 1;
        } else {
            let ch = after_bold[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn format_inline(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 16);
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let before = &rest[..start];
        let tail = &rest[start + 1..];
        if let Some(end) = tail.find('`') {
            let code = &tail[..end];
            out.push_str(&format_emphasis(&escape_html(before)));
            out.push_str("<code>");
            out.push_str(&escape_html(code));
            out.push_str("</code>");
            rest = &tail[end + 1..];
        } else {
            out.push_str(&format_emphasis(&escape_html(before)));
            out.push('`');
            rest = tail;
        }
    }
    out.push_str(&format_emphasis(&escape_html(rest)));
    out
}

fn is_hr_line(trimmed: &str) -> bool {
    let chars: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.len() < 3 {
        return false;
    }
    let first = chars[0];
    (first == '-' || first == '*' || first == '_') && chars.iter().all(|&c| c == first)
}

fn is_table_line(trimmed: &str) -> bool {
    trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() >= 3
}

fn is_table_separator(trimmed: &str) -> bool {
    if !is_table_line(trimmed) {
        return false;
    }
    let inner = trimmed.trim_matches('|').trim();
    !inner.is_empty()
        && inner.split('|').all(|cell| {
            let c = cell.trim();
            !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')
        })
}

fn format_table_row(trimmed: &str) -> Option<String> {
    let cells: Vec<&str> = trimmed.trim_matches('|').split('|').map(str::trim).filter(|c| !c.is_empty()).collect();
    if cells.is_empty() {
        return None;
    }
    if cells.len() == 1 {
        return Some(format!("• {}", format_inline(cells[0])));
    }
    let head_plain = cells[0].replace("**", "");
    let head = format!("<b>{}</b>", format_inline(&head_plain));
    let tail: Vec<String> = cells[1..].iter().map(|c| format_inline(c)).collect();
    Some(format!("• {} — {}", head, tail.join(" · ")))
}

fn parse_heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if rest.starts_with(' ') || rest.is_empty() {
            return Some(rest.trim());
        }
    }
    None
}

/// Chuyển Markdown nhẹ sang Telegram HTML sạch sẽ, dễ đọc trên điện thoại.
pub fn markdown_to_telegram_html(input: &str) -> String {
    let mut lines_out: Vec<String> = Vec::new();
    let mut quote_buf: Vec<String> = Vec::new();

    let flush_quote = |quote_buf: &mut Vec<String>, out: &mut Vec<String>| {
        if !quote_buf.is_empty() {
            let body = std::mem::take(quote_buf).join("\n");
            out.push(format!("<blockquote>{}</blockquote>", body));
        }
    };

    for raw_line in input.lines() {
        let trimmed = raw_line.trim();
        if let Some(q) = trimmed.strip_prefix('>') {
            let q_text = q.strip_prefix(' ').unwrap_or(q).trim_end();
            quote_buf.push(format_inline(q_text));
            continue;
        }
        flush_quote(&mut quote_buf, &mut lines_out);

        if trimmed.is_empty() {
            lines_out.push(String::new());
            continue;
        }
        if is_table_separator(trimmed) {
            continue;
        }
        if is_table_line(trimmed) {
            if let Some(row) = format_table_row(trimmed) {
                lines_out.push(row);
            }
            continue;
        }
        if is_hr_line(trimmed) {
            lines_out.push("──────────".to_string());
            continue;
        }
        if let Some(h) = parse_heading(trimmed) {
            let clean = h.replace("**", "");
            if !clean.trim().is_empty() {
                lines_out.push(format!("<b>{}</b>", format_inline(clean.trim())));
            }
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let indent = raw_line.chars().take_while(|&c| c == ' ' || c == '\t').count();
            if indent >= 2 {
                lines_out.push(format!("  ◦ {}", format_inline(item.trim_start())));
            } else {
                lines_out.push(format!("• {}", format_inline(item.trim_start())));
            }
            continue;
        }
        lines_out.push(format_inline(raw_line.trim_end()));
    }
    flush_quote(&mut quote_buf, &mut lines_out);

    let joined = lines_out.join("\n");
    let mut collapsed = String::with_capacity(joined.len());
    let mut blank_run = 0usize;
    for ch in joined.chars() {
        if ch == '\n' {
            blank_run += 1;
            if blank_run <= 2 {
                collapsed.push('\n');
            }
        } else {
            blank_run = 0;
            collapsed.push(ch);
        }
    }
    collapsed.trim().to_string()
}

/// Gỡ các ký tự định dạng Markdown để đối chiếu tên thẻ `Tên (Mùa)` tìm nút inline.
pub fn strip_markdown(input: &str) -> String {
    let mut out = Vec::new();
    for line in input.lines() {
        let t = line.trim_start();
        let t = t.trim_start_matches('#').trim_start();
        let t = t.strip_prefix('>').map(str::trim_start).unwrap_or(t);
        out.push(t.replace("**", "").replace('`', ""));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_html_and_preserves_code_spans() {
        let got = markdown_to_telegram_html("Giá `a*b < c` và x < y & z > 0");
        assert_eq!(got, "Giá <code>a*b &lt; c</code> và x &lt; y &amp; z &gt; 0");
    }

    #[test]
    fn formats_headings_bold_italic_bullets_quotes() {
        let src =
            "## Điểm mạnh\n- **Mbappé** (`ST`) *rất nhanh*\n  - Xử lý gọn\n\n> Chốt: Giữ nguyên\n> Không cần thay";
        let got = markdown_to_telegram_html(src);
        assert!(got.contains("<b>Điểm mạnh</b>"), "{}", got);
        assert!(got.contains("• <b>Mbappé</b> (<code>ST</code>) <i>rất nhanh</i>"), "{}", got);
        assert!(got.contains("  ◦ Xử lý gọn"), "{}", got);
        assert!(got.contains("<blockquote>Chốt: Giữ nguyên\nKhông cần thay</blockquote>"), "{}", got);
    }

    #[test]
    fn headings_and_tables_never_emit_nested_bold_tags() {
        assert_eq!(markdown_to_telegram_html("### ⚽ **Tổng quan**"), "<b>⚽ Tổng quan</b>");
        assert_eq!(markdown_to_telegram_html("| ⚽ **ST** | Mbappé |"), "• <b>⚽ ST</b> — Mbappé");
    }

    #[test]
    fn converts_markdown_tables_to_clean_bullets() {
        let src = "| Vị trí | Cầu thủ | OVR |\n|---|---|---|\n| LB | Zé Roberto | 127 |\n| RW | Olise | 125 |";
        let got = markdown_to_telegram_html(src);
        assert!(!got.contains("---"));
        assert!(got.contains("• <b>LB</b> — Zé Roberto · 127"), "{}", got);
        assert!(got.contains("• <b>RW</b> — Olise · 125"), "{}", got);
    }

    #[test]
    fn strip_markdown_allows_card_name_matching() {
        let md = "### ⚽ **Ronaldo** (BDR 27) — `OVR 123`\n> Phán: Nên lấy";
        let stripped = strip_markdown(md);
        assert!(stripped.contains("Ronaldo (BDR 27)"), "{}", stripped);
    }
}
