use crate::text::redact;
use std::env;
use std::time::Duration;

/// HTTP agent có timeout. Trước đây không có timeout nào nên một kết nối treo
/// (LLM, FCMHub, Telegram) sẽ làm đứng cả bot.
pub fn agent_with_timeout(total: Duration) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(total);
    if let Ok(proxy_url) = env::var("HTTPS_PROXY")
        .or_else(|_| env::var("https_proxy"))
        .or_else(|_| env::var("ALL_PROXY"))
        .or_else(|_| env::var("all_proxy"))
    {
        if let Ok(proxy) = ureq::Proxy::new(&proxy_url) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build()
}

/// Agent mặc định cho Telegram API gọi nhanh và FCMHub.
pub fn agent() -> ureq::Agent {
    agent_with_timeout(Duration::from_secs(30))
}

/// Agent cho long-polling `getUpdates?timeout=25`.
pub fn poll_agent() -> ureq::Agent {
    agent_with_timeout(Duration::from_secs(45))
}

/// Agent cho LLM (có thinking nên có thể chậm).
pub fn llm_agent() -> ureq::Agent {
    let secs =
        env::var("AI_TIMEOUT_SECS").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|v| *v >= 5).unwrap_or(90);
    agent_with_timeout(Duration::from_secs(secs))
}

/// Mô tả lỗi HTTP gọn, đã che bí mật. Với lỗi trạng thái, kèm một đoạn đầu thân phản hồi.
pub fn describe_error(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let snippet: String = body.chars().take(300).collect();
            redact(&format!("HTTP {} {}", code, snippet.trim()))
        }
        other => redact(&other.to_string()),
    }
}
