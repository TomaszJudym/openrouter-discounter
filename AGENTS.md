# model-updater — agent notes

Rust binary that repoints 13 OpenRouter presets at the most popular models (popularity top-10, paid pool under $5/$8 per Mtok, free pool). Stateless; the host contacted is `openrouter.ai`. Behaviour spec: `README.md`.

## Commands

- `just check` — `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`. Run after every code change.
- `just fmt` — format.
- `just build` — `cargo build --release`.
- `just dry-run` — fetch + select, print plan, no writes. Hits live OpenRouter; do not run unless asked.

Toolchain: `rust-toolchain.toml` (stable + rustfmt + clippy). Edition 2024.

## Layout

- `src/main.rs` — CLI, `run()`, per-preset sync (write only when the designated version differs).
- `src/openrouter.rs` — HTTP client: models catalog, rankings feed, preset read/write.
- `src/select.rs` — catalog/rankings join, pool filters, per-preset picks.
- `src/presets.rs` — the 13 preset specs (8 admech/persona + 5 hermes-* price-capped); writer refuses any other slug.
- `prompts/` — system prompts embedded per preset.
- `tests/stub.rs` + `tests/fixtures/` — integration test against a local TCP stub (OpenRouter).
- `.github/workflows/daily.yml` — 6 h scheduled runs, push, dispatch, keepalive.
- `deploy/` — systemd user service + timer for local runs.

## Runtime

- Key: `OPENROUTER_MANAGEMENT_KEY` (read-write management key), from `~/.config/model-updater/env` under systemd; GitHub Actions uses repository secrets.
- Exit 1 on fetch or preset write failure; exit 2 on missing key for a non-dry run.
- `--dry-run` prints the plan and never writes.
- Cadence: `.github/workflows/daily.yml` runs every 6 h and on push/dispatch; `ci.yml` runs checks on push/PR. The local systemd timer is optional.
