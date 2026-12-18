# model-updater

Each run reads the OpenRouter model catalog and the OpenRouter popularity rankings, picks the most-used models, and writes them into 13 OpenRouter presets. No state is kept between runs. The only hosts contacted are `openrouter.ai` and, on reporting runs, `api.telegram.org`.

## Selection

1. Fetch `GET /api/v1/models` and `GET /api/frontend/v1/rankings/models`. If either fails, the run exits nonzero and writes nothing.
2. Join rankings to the catalog on `(canonical_slug, variant)`. The variant is the part of the id after `:`, or `standard` if there is none. A row's volume is `rankingMetricValue`, or prompt + completion tokens when that is ≤ 0. Volumes are summed per catalog id.
3. Drop `:batch` ids, models without text output, models without popularity volume, and models with a negative or unparseable price (for example routers listing `-1`).
4. **Paid pool:** ids not ending in `:free` with prompt < $5/Mtok and completion < $8/Mtok. **Free pool:** `:free` ids whose prices are both 0. Each pool is ranked by model-family popularity (the family's highest volume), and within a family by the trailing `-YYYYMMDD` date in the canonical slug (newer first; undated last); remaining ties break by volume, then id. Each pool is cut to the top 10.
5. For each preset, walk its pool in order and take the first 3 models that pass its filter. If no model passes, the preset is left untouched (`skipped: no candidates`).

## Presets

| slug | pool | filter | prompt | reasoning | sampling |
|---|---|---|---|---|---|
| `admech-long` | paid | `context_length` ≥ 200000 | systemprompt | effort max | — |
| `admech-code` | paid | supports `tools` | systemprompt | effort max | — |
| `strongest-discount-half-light` | paid | persona | halflight | effort high, enabled | persona, max_tokens 65536 |
| `strongest-discount-volition` | paid | persona | volition | effort high, enabled | persona, max_tokens 65536 |
| `strongest-discount-inlandempire` | paid | persona | inlandempire | effort high, enabled | persona, max_tokens 65536 |
| `strongest-discount-shivers` | paid | persona | shivers | effort high, enabled | persona, max_tokens 65536 |
| `halflight-free` | free | persona | halflight | effort high, enabled | persona, max_tokens 16384 |
| `admech-code-free` | free | supports `tools` | systemprompt | effort max | — |
| `hermes-light` | paid | — | empty | effort none | — |
| `hermes-review` | paid | — | empty | effort medium | — |
| `hermes-compress` | paid | — | empty | effort low | — |
| `hermes-delegate` | paid | — | empty | effort medium | — |
| `hermes-vision` | paid | `image` in `input_modalities` | empty | effort none | — |

- **Persona filter:** the model supports `tools` and supports reasoning (`reasoning` in `supported_parameters`, or a non-null `reasoning` object). It is also excluded when `top_provider.max_completion_tokens` is known and smaller than the preset's `max_tokens`.
- **Persona sampling:** temperature 1.0, top_p 0.95, frequency_penalty 0, presence_penalty 0.1, min_p 0.05.
- **Hermes presets** exist because Hermes's `~/.hermes/config.yaml` references them; `hermes-vision` backs Hermes `auxiliary.vision`. They have no per-slot price cap: the paid pool's single < $5 / < $8 filter is the only price rule. The four text slots take the first 3 paid-pool models; `hermes-vision` takes the first 3 that accept `image` input. They get an empty system prompt, no `verbosity`, and no sampling fields.
- **All other presets** get `verbosity: low`.
- **Every paid preset** gets `provider.max_price {prompt: 5, completion: 8}`, which keeps requests off providers priced above the pool filter.
- The four paid personas always get the same models. Only their prompts differ.
- The writer refuses any slug outside these 13.

A preset is written only when its designated version differs from the desired one. The fields compared are models (order included), the trimmed system prompt (null, empty, and absent count as equal), reasoning, verbosity, max_price, and the sampling fields. A run where nothing changed sends no writes.

## Telegram report

The daily run (22:00 UTC = 07:00 JST) posts one HTML message with a JST timestamp and one `<pre>` line per preset:

```text
admech-long: updated: model/a, model/b, model/c
admech-code: unchanged: model/a, model/b, model/c
hermes-vision: skipped: no candidates
```

Statuses are `updated`, `unchanged`, `skipped`, or `error` (the error text is key-redacted and truncated). If a preset write fails, the report still goes out with its error line, then the run exits 1. Messages over 4000 runes are split with the header repeated.

`TRACKER_REPORT=false` makes a presets-only run: no Telegram request and no Telegram env needed. The report is sent when `TELEGRAM_BOT_TOKEN` and `TELEGRAM_CHANNEL_ID` are set; a missing either fails the run (exit 1). The token and chat id are redacted from every error. `--dry-run` never sends Telegram.

## Key

Writes need a read-write **management** key, created at <https://openrouter.ai/settings/management-keys>. An inference key fails with `401 Invalid management key`. The tool reads the key from `OPENROUTER_MANAGEMENT_KEY`.

```sh
mkdir -p ~/.config/model-updater
install -m 600 /dev/null ~/.config/model-updater/env
echo 'OPENROUTER_MANAGEMENT_KEY=sk-or-...' > ~/.config/model-updater/env
```

## Build, run, install

```sh
cargo build --release
OPENROUTER_MANAGEMENT_KEY=... TRACKER_REPORT=false ./target/release/model-updater
# Reporting run (Telegram secrets set):
OPENROUTER_MANAGEMENT_KEY=... TELEGRAM_BOT_TOKEN=... TELEGRAM_CHANNEL_ID=... ./target/release/model-updater
# Plan only:
./target/release/model-updater --dry-run
```

Each preset gets one output line: `<slug>: updated|unchanged|skipped: m1, m2, m3`. The run exits 1 if a fetch, any preset write, or Telegram send failed (the other presets are still written), and exits 2 if the key is missing on a non-dry run.

`--dry-run` fetches and selects, then prints the plan without writing anything. It works without a key (`<slug>: plan: ...`). With a key it also reads each preset and reports `would update` or `unchanged`.

Timer setup for local presets-only runs (systemd user units: runs 2 min after the timer starts, then every 6 h; the service sets `TRACKER_REPORT=false`, and the daily Telegram report comes from GitHub Actions):

```sh
cargo install --path .
cp deploy/model-updater.service deploy/model-updater.timer ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now model-updater.timer
journalctl --user -u model-updater.service
```

## GitHub Actions

`.github/workflows/daily.yml` runs the updater on:

- `schedule` at 22:00 UTC daily (07:00 JST): preset updates and the Telegram report.
- `schedule` at 0:07, 6:07, 12:07, 18:07 UTC: preset updates only (`TRACKER_REPORT=false`).
- `push` to `master` and `workflow_dispatch`: preset updates and the Telegram report.

It uses the repository secrets `TELEGRAM_BOT_TOKEN`, `TELEGRAM_CHANNEL_ID`, and `OPENROUTER_MANAGEMENT_KEY`. The keepalive job re-enables the schedule every 60 days; GitHub disables scheduled workflows after 60 days of inactivity.

## Rankings feed

`/api/frontend/v1/rankings/models` is an undocumented frontend endpoint. If it changes or breaks, the run fails before any write and leaves every preset as it was.

## Development

`just check` runs `cargo fmt --check`, clippy with `-D warnings`, and the tests. `just fmt` formats the code. The integration test (`tests/stub.rs`) runs `run()` against a local TCP stub that serves `tests/fixtures/` and the Telegram `sendMessage` response.
