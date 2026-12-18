//! Repoints the kept OpenRouter presets at the most popular models and
//! reports the result to Telegram on daily runs.

mod openrouter;
mod presets;
mod select;
pub mod telegram;

use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};

use openrouter::Client;
use presets::{Pool, SPECS, Spec};
use telegram::Target;

const BASE_URL: &str = "https://openrouter.ai";
const TELEGRAM_BASE: &str = "https://api.telegram.org";
const KEY_VAR: &str = "OPENROUTER_MANAGEMENT_KEY";
const REPORT_VAR: &str = "TRACKER_REPORT";
const MESSAGE_LIMIT: usize = 4000;
const JST_OFFSET_SECS: u64 = 9 * 3600;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn main() -> ExitCode {
    let mut dry_run = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            other => {
                eprintln!("unknown argument {other:?}\nusage: model-updater [--dry-run]");
                return ExitCode::from(2);
            }
        }
    }
    let key = std::env::var(KEY_VAR).ok().filter(|k| !k.trim().is_empty());
    if key.is_none() && !dry_run {
        eprintln!("{KEY_VAR} is not set (a read-write management key is required; use --dry-run without one)");
        return ExitCode::from(2);
    }
    let token = std::env::var("TELEGRAM_BOT_TOKEN").unwrap_or_default();
    let chat_id = std::env::var("TELEGRAM_CHANNEL_ID").unwrap_or_default();
    let report = !dry_run && std::env::var(REPORT_VAR).map(|v| v != "false").unwrap_or(true);
    if report && (token.trim().is_empty() || chat_id.trim().is_empty()) {
        eprintln!(
            "TELEGRAM_BOT_TOKEN and TELEGRAM_CHANNEL_ID are required (set {REPORT_VAR}=false for a presets-only run)"
        );
        return ExitCode::from(1);
    }
    let target = report.then(|| Target {
        base: TELEGRAM_BASE,
        token: token.trim(),
        chat_id: chat_id.trim(),
    });
    match run(BASE_URL, key.as_deref(), dry_run, target.as_ref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// One full pass: fetch, select, sync each preset, then (when `telegram` is
/// set) send the daily summary. Without a key only the plan is printed.
/// Errors if a fetch fails, any preset write fails, or Telegram fails.
pub fn run(base_url: &str, key: Option<&str>, dry_run: bool, telegram: Option<&Target>) -> Result<()> {
    if key.is_none() && !dry_run {
        bail!("{KEY_VAR} is not set");
    }
    let client = Client::new(base_url, key);
    let models = client.catalog()?;
    let rows = client.rankings()?;
    let vols = select::volumes(&models, &rows);
    let pools = select::pools(&models, &vols);

    let mut lines = Vec::new();
    let mut failed = Vec::new();
    for spec in &SPECS {
        let pool = match spec.pool {
            Pool::Paid => &pools.paid,
            Pool::Free => &pools.free,
        };
        let picked = select::slot(pool, spec.filter);
        if picked.is_empty() {
            println!("{}: skipped: no candidates", spec.slug);
            lines.push(format!("{}: skipped: no candidates", spec.slug));
            continue;
        }
        let list = picked.join(", ");
        if key.is_none() {
            println!("{}: plan: {list}", spec.slug);
            lines.push(format!("{}: plan: {list}", spec.slug));
            continue;
        }
        match sync(&client, spec, &picked, dry_run) {
            Ok(status) => {
                println!("{}: {status}: {list}", spec.slug);
                lines.push(format!("{}: {status}: {list}", spec.slug));
            }
            Err(e) => {
                eprintln!("{}: error: {e:#}", spec.slug);
                failed.push(spec.slug);
                let detail = openrouter::redact(&format!("{e:#}"), key);
                lines.push(format!("{}: error: {detail}", spec.slug));
            }
        }
    }

    let mut errors = Vec::new();
    if let Some(target) = telegram {
        for msg in messages(&lines, SystemTime::now()) {
            if let Err(e) = telegram::send(target, &msg) {
                errors.push(format!("telegram: {e:#}"));
                break;
            }
        }
    }
    if !failed.is_empty() {
        errors.push(format!("{} preset(s) failed: {}", failed.len(), failed.join(", ")));
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("; "));
    }
    Ok(())
}

fn sync(client: &Client, spec: &Spec, models: &[String], dry_run: bool) -> Result<&'static str> {
    let current = client.get_preset(spec.slug)?;
    if !presets::needs_write(current.as_ref(), spec, models) {
        return Ok("unchanged");
    }
    if dry_run {
        return Ok("would update");
    }
    client.post_preset(spec.slug, &presets::body(spec, models))?;
    Ok("updated")
}

/// Splits the report into Telegram messages under `MESSAGE_LIMIT` runes,
/// repeating the timestamp header on each chunk.
pub fn messages(lines: &[String], now: SystemTime) -> Vec<String> {
    let header = format!("🪙 OpenRouter presets — {}", format_jst(now));
    let overhead = header.chars().count() + "\n\n<pre>\n\n</pre>".chars().count();
    let budget = MESSAGE_LIMIT.saturating_sub(overhead);
    let mut chunks: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut current_len = 0usize;
    for line in lines {
        let escaped = escape(line);
        let text = if escaped.chars().count() > budget {
            let mut cut: String = escaped.chars().take(budget.saturating_sub(1)).collect();
            cut.push('…');
            cut
        } else {
            escaped
        };
        let len = text.chars().count();
        if !current.is_empty() && current_len + 1 + len > budget {
            chunks.push(std::mem::take(&mut current));
            current_len = 0;
        }
        current_len += if current.is_empty() { len } else { 1 + len };
        current.push(text);
    }
    if !current.is_empty() || chunks.is_empty() {
        chunks.push(current);
    }
    chunks
        .into_iter()
        .map(|chunk| {
            if chunk.is_empty() {
                header.clone()
            } else {
                format!("{header}\n\n<pre>\n{}\n</pre>", chunk.join("\n"))
            }
        })
        .collect()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn format_jst(now: SystemTime) -> String {
    let utc = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let jst = utc + JST_OFFSET_SECS;
    let days = (jst / 86_400) as i64;
    let secs = jst % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = secs / 3600;
    let minute = (secs % 3600) / 60;
    format!(
        "{day} {} {year} {hour:02}:{minute:02} JST",
        MONTHS[(month - 1) as usize]
    )
}

/// Days since 1970-01-01 to `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn formats_jst_timestamp() {
        let now = UNIX_EPOCH + Duration::from_secs(1_797_544_800);
        assert_eq!(format_jst(now), "18 Dec 2026 07:00 JST");
        let leap = UNIX_EPOCH + Duration::from_secs(1_583_020_740);
        assert_eq!(format_jst(leap), "1 Mar 2020 08:59 JST");
    }

    #[test]
    fn escapes_and_splits_report() {
        let lines: Vec<String> = (0..120)
            .map(|i| format!("preset-{i}: updated: a&b<c>, model-{i}"))
            .collect();
        let now = UNIX_EPOCH + Duration::from_secs(1_797_544_800);
        let msgs = messages(&lines, now);
        assert!(msgs.len() > 1);
        for msg in &msgs {
            assert!(msg.chars().count() <= MESSAGE_LIMIT, "{}", msg.chars().count());
            assert!(msg.starts_with("🪙 OpenRouter presets — 18 Dec 2026 07:00 JST\n\n<pre>\n"));
            assert!(msg.ends_with("\n</pre>"));
            assert!(msg.contains("a&amp;b&lt;c&gt;"));
        }
        let joined: String = msgs.join("\n");
        assert!(joined.contains("preset-0: updated: a&amp;b&lt;c&gt;, model-0"));
        assert!(joined.contains("preset-119: updated: a&amp;b&lt;c&gt;, model-119"));
    }
}
