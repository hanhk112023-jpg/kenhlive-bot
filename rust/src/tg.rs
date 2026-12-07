//! Minimal Telegram Bot API client on reqwest.
//!
//! Only the methods the bot uses. Errors come back as `anyhow::Error` with the
//! Telegram description attached, which is enough to log and move on: a failed
//! status edit must never take the job down with it.
use anyhow::{anyhow, Context, Result};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};
use serde_json::{json, Value};

/// Telegram rejects malformed HTML with this wording. The bot builds its
/// messages from user-controlled URLs, so the fallback is to resend the same
/// text without `parse_mode` rather than lose the message entirely.
fn is_parse_error(err: &anyhow::Error) -> bool {
    let text = err.to_string().to_lowercase();
    text.contains("parse entities") || text.contains("can't parse")
}

pub struct Telegram {
    client: reqwest::Client,
    base: String,
}

impl Telegram {
    pub fn new(token: &str) -> Self {
        Self {
            // Long polling asks for up to 50s; the client timeout sits above
            // that so a slow poll is not cut short locally.
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            base: format!("https://api.telegram.org/bot{token}"),
        }
    }

    async fn call(&self, method: &str, body: Value) -> Result<Value> {
        let url = format!("{}/{}", self.base, method);
        let resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await
            .context("telegram request failed")?;
        let payload: Value = resp.json().await.context("bad telegram response")?;
        if payload.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(payload.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let description = payload
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let code = payload
                .get("error_code")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            Err(anyhow!("{method}: {description} ({code})"))
        }
    }

    pub async fn get_updates(&self, offset: i64, timeout: i64) -> Result<Vec<Value>> {
        let result = self
            .call(
                "getUpdates",
                json!({
                    "offset": offset,
                    "timeout": timeout,
                    "allowed_updates": ["message", "callback_query"],
                }),
            )
            .await?;
        Ok(result.as_array().cloned().unwrap_or_default())
    }

    pub async fn send_message(
        &self,
        chat_id: i64,
        text: &str,
        markup: Option<&Value>,
    ) -> Result<Option<i64>> {
        let mut body = json!({
            "chat_id": chat_id,
            "text": text.chars().take(4096).collect::<String>(),
            "parse_mode": "HTML",
            "link_preview_options": {"is_disabled": true},
        });
        if let Some(markup) = markup {
            body["reply_markup"] = markup.clone();
        }
        let result = match self.call("sendMessage", body.clone()).await {
            Ok(result) => result,
            Err(e) if is_parse_error(&e) => {
                let mut plain = body;
                plain.as_object_mut().map(|o| o.remove("parse_mode"));
                self.call("sendMessage", plain).await?
            }
            Err(e) => return Err(e),
        };
        Ok(result.get("message_id").and_then(Value::as_i64))
    }

    pub async fn edit_message(
        &self,
        chat_id: i64,
        message_id: i64,
        text: &str,
        markup: Option<&Value>,
    ) -> Result<()> {
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text.chars().take(4096).collect::<String>(),
            "parse_mode": "HTML",
            "link_preview_options": {"is_disabled": true},
        });
        if let Some(markup) = markup {
            body["reply_markup"] = markup.clone();
        }
        match self.call("editMessageText", body.clone()).await {
            Ok(_) => Ok(()),
            Err(e) if e.to_string().contains("not modified") => Ok(()),
            Err(e) if is_parse_error(&e) => {
                let mut plain = body;
                plain.as_object_mut().map(|o| o.remove("parse_mode"));
                self.call("editMessageText", plain).await.map(|_| ())
            }
            Err(e) => Err(e),
        }
    }

    /// Send a photo. `photo` may be an http(s) URL or a data: URI; a URL is
    /// passed through and Telegram fetches it, a data URI is uploaded.
    pub async fn send_photo(&self, chat_id: i64, photo: &str, caption: &str) -> Result<()> {
        let url = format!("{}/sendPhoto", self.base);
        let mut form = reqwest::multipart::Form::new()
            .text("chat_id", chat_id.to_string())
            .text("parse_mode", "HTML");
        if !caption.is_empty() {
            form = form.text("caption", caption.chars().take(1024).collect::<String>());
        }
        if photo.starts_with("http://") || photo.starts_with("https://") {
            form = form.text("photo", photo.to_string());
        } else if let Some((mime, bytes)) = decode_data_uri(photo) {
            let part = reqwest::multipart::Part::bytes(bytes)
                .file_name("captcha.bin")
                .mime_str(&mime)
                .unwrap_or_else(|_| reqwest::multipart::Part::bytes(vec![]));
            form = form.part("photo", part);
        } else {
            return Err(anyhow!("unsupported photo reference"));
        }
        let resp = self
            .client
            .post(&url)
            .multipart(form)
            .send()
            .await
            .context("sendPhoto failed")?;
        let payload: Value = resp.json().await.context("bad sendPhoto response")?;
        if payload.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(anyhow!(
                "sendPhoto: {}",
                payload
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            ))
        }
    }

    /// Tiles arrive as separate photos. An album is nicer, but a sequence of
    /// photos with the caption on the first is honest and simpler to keep in
    /// order, which matters when the user answers by number.
    pub async fn send_photos(&self, chat_id: i64, photos: &[String], caption: &str) -> Result<()> {
        for (i, photo) in photos.iter().enumerate() {
            let cap = if i == 0 { caption } else { "" };
            self.send_photo(chat_id, photo, cap).await?;
        }
        Ok(())
    }

    pub async fn answer_callback(&self, callback_id: &str, text: &str) {
        let _ = self
            .call(
                "answerCallbackQuery",
                json!({"callback_query_id": callback_id, "text": text.chars().take(200).collect::<String>()}),
            )
            .await;
    }

    pub async fn set_commands(&self, commands: &[(String, String)]) -> Result<()> {
        let list: Vec<Value> = commands
            .iter()
            .map(|(command, description)| json!({"command": command, "description": description}))
            .collect();
        self.call("setMyCommands", json!({"commands": list}))
            .await?;
        Ok(())
    }

    pub async fn delete_commands(&self) -> Result<()> {
        self.call("deleteMyCommands", json!({})).await?;
        Ok(())
    }

    pub async fn set_description(&self, description: &str) -> Result<()> {
        self.call(
            "setMyDescription",
            json!({"description": description.chars().take(512).collect::<String>()}),
        )
        .await?;
        Ok(())
    }

    pub async fn set_short_description(&self, text: &str) -> Result<()> {
        self.call(
            "setMyShortDescription",
            json!({"short_description": text.chars().take(120).collect::<String>()}),
        )
        .await?;
        Ok(())
    }

    pub async fn set_chat_menu_button(&self, url: &str) -> Result<()> {
        self.call(
            "setChatMenuButton",
            json!({
                "menu_button": {
                    "type": "web_app",
                    "text": "Bypass link",
                    "web_app": {"url": url},
                }
            }),
        )
        .await?;
        Ok(())
    }
}

/// Decode either a full data URI (`data:image/png;base64,...`) or a bare
/// base64 payload. Captcha images come from the server in both shapes, and the
/// base64 alphabet varies, so all three engines are tried.
fn decode_data_uri(uri: &str) -> Option<(String, Vec<u8>)> {
    let (mime, data) = match uri.split_once(',') {
        Some((head, data)) if head.starts_with("data:") => {
            let mime = head
                .trim_start_matches("data:")
                .split(';')
                .next()
                .filter(|m| !m.is_empty())
                .unwrap_or("image/png");
            (mime.to_string(), data)
        }
        _ => ("image/png".to_string(), uri),
    };
    let data = data.trim();
    let bytes = STANDARD
        .decode(data)
        .or_else(|_| URL_SAFE.decode(data))
        .or_else(|_| URL_SAFE_NO_PAD.decode(data))
        .ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some((mime, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_data_uri_with_mime() {
        let (mime, bytes) = decode_data_uri("data:image/png;base64,aGVsbG8=").unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, b"hello");
    }

    #[test]
    fn decodes_bare_url_safe_base64() {
        // "??>" in URL-safe alphabet, with padding.
        let (mime, bytes) = decode_data_uri("Pz8-").unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, b"??>");
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode_data_uri("not base64!").is_none());
    }

    #[test]
    fn parse_error_is_recognised() {
        let e = anyhow!("sendMessage: Bad Request: can't parse entities: unexpected end tag (400)");
        assert!(is_parse_error(&e));
        assert!(!is_parse_error(&anyhow!(
            "sendMessage: Too Many Requests (429)"
        )));
    }
}
