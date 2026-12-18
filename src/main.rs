//! Repoints the kept OpenRouter presets at the most popular models.

mod openrouter;
mod presets;
mod select;

use std::process::ExitCode;

use anyhow::{Result, bail};

use openrouter::Client;
use presets::{Pool, SPECS, Spec};

const BASE_URL: &str = "https://openrouter.ai";
const KEY_VAR: &str = "OPENROUTER_MANAGEMENT_KEY";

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
    match run(BASE_URL, key.as_deref(), dry_run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// One full pass: fetch, select, then sync each preset. Without a key only
/// the plan is printed. Errors if a fetch fails or any preset write fails.
pub fn run(base_url: &str, key: Option<&str>, dry_run: bool) -> Result<()> {
    if key.is_none() && !dry_run {
        bail!("{KEY_VAR} is not set");
    }
    let client = Client::new(base_url, key);
    let models = client.catalog()?;
    let rows = client.rankings()?;
    let vols = select::volumes(&models, &rows);
    let pools = select::pools(&models, &vols);

    let mut failed = Vec::new();
    for spec in &SPECS {
        let pool = match spec.pool {
            Pool::Paid => &pools.paid,
            Pool::Free => &pools.free,
        };
        let picked = select::slot(pool, spec.filter);
        if picked.is_empty() {
            println!("{}: skipped: no candidates", spec.slug);
            continue;
        }
        let list = picked.join(", ");
        if key.is_none() {
            println!("{}: plan: {list}", spec.slug);
            continue;
        }
        match sync(&client, spec, &picked, dry_run) {
            Ok(status) => println!("{}: {status}: {list}", spec.slug),
            Err(e) => {
                eprintln!("{}: error: {e:#}", spec.slug);
                failed.push(spec.slug);
            }
        }
    }
    if !failed.is_empty() {
        bail!("{} preset(s) failed: {}", failed.len(), failed.join(", "));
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
