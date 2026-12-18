//! Blocking OpenRouter client: catalog, rankings, preset read/write.

use std::{thread, time::Duration};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use ureq::Agent;

use super::presets::{self, PresetResponse, Version};
use super::select::{Model, RankRow};

const BODY_LIMIT: u64 = 32 * 1024 * 1024;
const BACKOFF: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(4)];
const ERR_TEXT_MAX: usize = 120;

pub struct Client {
    agent: Agent,
    base: String,
    key: Option<String>,
}

#[derive(Deserialize)]
struct DataList<T> {
    data: Vec<T>,
}

/// Replaces the key with `REDACTED` and truncates to 120 chars.
pub fn redact(text: &str, key: Option<&str>) -> String {
    let text = match key {
        Some(k) if !k.is_empty() => text.replace(k, "REDACTED"),
        _ => text.to_string(),
    };
    text.chars().take(ERR_TEXT_MAX).collect()
}

impl Client {
    pub fn new(base: &str, key: Option<&str>) -> Self {
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent("model-updater")
            .build()
            .into();
        Client {
            agent,
            base: base.trim_end_matches('/').to_string(),
            key: key.map(str::to_string),
        }
    }

    fn auth(&self) -> Result<String> {
        let key = self.key.as_deref().context("OPENROUTER_MANAGEMENT_KEY not set")?;
        Ok(format!("Bearer {key}"))
    }

    fn redact(&self, text: &str) -> String {
        redact(text, self.key.as_deref())
    }

    /// GET with up to 3 attempts on network errors, 429, and 5xx.
    fn get(&self, path: &str, auth: bool) -> Result<(u16, String)> {
        let url = format!("{}{path}", self.base);
        let mut attempt = 0;
        loop {
            let mut req = self.agent.get(&url);
            if auth {
                req = req.header("Authorization", &self.auth()?);
            }
            let res = req.call().and_then(|mut r| {
                let status = r.status().as_u16();
                r.body_mut()
                    .with_config()
                    .limit(BODY_LIMIT)
                    .read_to_string()
                    .map(|b| (status, b))
            });
            let retry = match &res {
                Ok((s, _)) => *s == 429 || *s >= 500,
                Err(e) => !matches!(e, ureq::Error::BodyExceedsLimit(_)),
            };
            if !retry || attempt == BACKOFF.len() {
                return res.map_err(|e| anyhow::anyhow!("GET {path}: {}", self.redact(&e.to_string())));
            }
            thread::sleep(BACKOFF[attempt]);
            attempt += 1;
        }
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let (status, body) = self.get(path, false)?;
        if status != 200 {
            bail!("GET {path}: status {status}: {}", self.redact(&body));
        }
        serde_json::from_str(&body).with_context(|| format!("parse {path}"))
    }

    pub fn catalog(&self) -> Result<Vec<Model>> {
        Ok(self.get_json::<DataList<Model>>("/api/v1/models")?.data)
    }

    pub fn rankings(&self) -> Result<Vec<RankRow>> {
        Ok(self
            .get_json::<DataList<RankRow>>("/api/frontend/v1/rankings/models")?
            .data)
    }

    /// The designated version, or None when the preset does not exist (404).
    pub fn get_preset(&self, slug: &str) -> Result<Option<Version>> {
        let path = format!("/api/v1/presets/{slug}");
        let (status, body) = self.get(&path, true)?;
        match status {
            404 => Ok(None),
            200 => {
                let r: PresetResponse = serde_json::from_str(&body).with_context(|| format!("parse preset {slug}"))?;
                Ok(Some(r.data.designated_version.unwrap_or_default()))
            }
            s => bail!("GET preset {slug}: status {s}: {}", self.redact(&body)),
        }
    }

    /// Creates a new designated version. Refuses slugs outside the kept set.
    pub fn post_preset(&self, slug: &str, body: &Value) -> Result<()> {
        presets::guard(slug)?;
        let url = format!("{}/api/v1/presets/{slug}/chat/completions", self.base);
        let res = self
            .agent
            .post(&url)
            .header("Authorization", &self.auth()?)
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .and_then(|mut r| {
                let status = r.status().as_u16();
                r.body_mut()
                    .with_config()
                    .limit(BODY_LIMIT)
                    .read_to_string()
                    .map(|b| (status, b))
            });
        match res {
            Ok((200, _)) => Ok(()),
            Ok((s, b)) => bail!("POST preset {slug}: status {s}: {}", self.redact(&b)),
            Err(e) => bail!("POST preset {slug}: {}", self.redact(&e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_key() {
        let key = "sk-or-v1-secret";
        let msg = format!(r#"{{"error":"Invalid management key {key}"}}"#);
        let out = redact(&msg, Some(key));
        assert!(!out.contains(key));
        assert!(out.contains("REDACTED"));
        assert_eq!(redact(&"é".repeat(500), Some(key)).chars().count(), 120);
        assert_eq!(redact("plain", None), "plain");
        assert_eq!(redact("plain", Some("")), "plain");
    }

    #[test]
    fn writer_refuses_dropped_slug() {
        // unroutable base: the guard must reject before any request
        let c = Client::new("http://127.0.0.1:1", Some("k"));
        let err = c.post_preset("expensive-long", &serde_json::json!({})).unwrap_err();
        assert!(err.to_string().contains("write refused"), "{err}");
    }
}
