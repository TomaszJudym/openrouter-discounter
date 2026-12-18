//! Telegram Bot API `sendMessage` client.
//!
//! The bot token is carried only in the request URL and the chat id only in
//! the request body. Both are redacted from every error before it is returned.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use ureq::Agent;

const BODY_LIMIT: u64 = 64 << 10;
const ERROR_BODY_MAX: usize = 500;

pub struct Target<'a> {
    pub base: &'a str,
    pub token: &'a str,
    pub chat_id: &'a str,
}

/// Posts `text` to `chat_id` with HTML parse mode.
pub fn send(target: &Target, text: &str) -> Result<()> {
    let agent: Agent = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent("model-updater")
        .build()
        .into();
    let url = format!("{}/bot{}/sendMessage", target.base.trim_end_matches('/'), target.token);
    let payload = serde_json::json!({
        "chat_id": target.chat_id,
        "text": text,
        "parse_mode": "html",
    });
    let res = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .send(payload.to_string())
        .and_then(|mut r| {
            let status = r.status().as_u16();
            r.body_mut()
                .with_config()
                .limit(BODY_LIMIT)
                .read_to_string()
                .map(|b| (status, b))
        });
    match res {
        Ok((200, body)) => {
            let parsed: Value = serde_json::from_str(&body).map_err(|e| {
                anyhow!(
                    "parse telegram response: {}",
                    redact(&format!("{e} (body: {})", truncate(&body, ERROR_BODY_MAX)), target)
                )
            })?;
            if parsed.get("ok").and_then(Value::as_bool) == Some(true) {
                Ok(())
            } else {
                let desc = parsed
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                bail!("sendMessage rejected: {}", redact(desc, target))
            }
        }
        Ok((status, body)) => bail!(
            "sendMessage: status {status}: {}",
            redact(&truncate(&body, ERROR_BODY_MAX), target)
        ),
        Err(e) => bail!("sendMessage: {}", redact(&e.to_string(), target)),
    }
}

fn redact(text: &str, target: &Target) -> String {
    let mut s = text.to_string();
    if !target.token.is_empty() {
        s = s.replace(target.token, "REDACTED");
    }
    if !target.chat_id.is_empty() {
        s = s.replace(target.chat_id, "REDACTED");
    }
    s
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    const TOKEN: &str = "dummydummydummy:tok";
    const CHAT: &str = "@admech-report";

    fn serve(status: u16, reply: &'static str) -> (String, Arc<Mutex<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let body = Arc::new(Mutex::new(String::new()));
        let seen = body.clone();
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut r = BufReader::new(&mut stream);
                let mut line = String::new();
                let _ = r.read_line(&mut line);
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim_end().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut buf = vec![0; len];
                if r.read_exact(&mut buf).is_ok() {
                    *seen.lock().unwrap() = String::from_utf8_lossy(&buf).into_owned();
                }
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (base, body)
    }

    #[test]
    fn sends_html_message() {
        let (base, seen) = serve(200, r#"{"ok":true,"result":{"message_id":1}}"#);
        let t = Target {
            base: &base,
            token: TOKEN,
            chat_id: CHAT,
        };
        send(&t, "<b>hello</b>").unwrap();
        let payload: Value = serde_json::from_str(&seen.lock().unwrap()).unwrap();
        assert_eq!(payload["chat_id"], CHAT);
        assert_eq!(payload["text"], "<b>hello</b>");
        assert_eq!(payload["parse_mode"], "html");
    }

    #[test]
    fn api_error_body_redacts_both_secrets() {
        let (base, _) = serve(
            400,
            r#"{"ok":false,"error_code":400,"description":"Bad Request: chat_id @admech-report is invalid, bot dummydummydummy:tok"}"#,
        );
        let t = Target {
            base: &base,
            token: TOKEN,
            chat_id: CHAT,
        };
        let err = send(&t, "msg").unwrap_err().to_string();
        assert!(err.contains("chat_id"), "{err}");
        assert!(!err.contains(TOKEN), "{err}");
        assert!(!err.contains(CHAT), "{err}");
        assert_eq!(err.matches("REDACTED").count(), 2, "{err}");
    }

    #[test]
    fn rejected_ok_false_redacts_chat_id() {
        let (base, _) = serve(
            200,
            r#"{"ok":false,"description":"Bad Request: chat @admech-report not found"}"#,
        );
        let t = Target {
            base: &base,
            token: TOKEN,
            chat_id: CHAT,
        };
        let err = send(&t, "msg").unwrap_err().to_string();
        assert!(err.contains("chat"), "{err}");
        assert!(!err.contains(CHAT), "{err}");
    }

    #[test]
    fn transport_error_redacts_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let t = Target {
            base: &base,
            token: TOKEN,
            chat_id: CHAT,
        };
        let err = send(&t, "msg").unwrap_err().to_string();
        assert!(!err.contains(TOKEN), "{err}");
    }
}
