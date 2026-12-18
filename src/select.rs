//! Pure selection: catalog/rankings join, pools, slot filters.

use std::collections::HashMap;

use serde::Deserialize;

/// Paid pool ceilings in USD per Mtok (strictly below).
pub const MAX_PROMPT: f64 = 5.0;
pub const MAX_COMPLETION: f64 = 8.0;
const POOL_SIZE: usize = 10;
const SLOTS: usize = 3;

#[derive(Debug, Clone, Deserialize)]
pub struct Model {
    pub id: String,
    #[serde(default)]
    pub canonical_slug: Option<String>,
    #[serde(default)]
    pub context_length: Option<f64>,
    #[serde(default)]
    pub supported_parameters: Option<Vec<String>>,
    #[serde(default)]
    pub reasoning: Option<serde_json::Value>,
    #[serde(default)]
    pub architecture: Option<Architecture>,
    #[serde(default)]
    pub top_provider: Option<TopProvider>,
    #[serde(default)]
    pub pricing: Option<Pricing>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Architecture {
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
    #[serde(default)]
    pub output_modalities: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TopProvider {
    #[serde(default)]
    pub max_completion_tokens: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Pricing {
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub completion: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RankRow {
    pub model_permaslug: String,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default, rename = "rankingMetricValue")]
    pub ranking_metric_value: Option<f64>,
    #[serde(default)]
    pub total_prompt_tokens: Option<f64>,
    #[serde(default)]
    pub total_completion_tokens: Option<f64>,
}

impl Model {
    fn supports(&self, param: &str) -> bool {
        self.supported_parameters
            .as_deref()
            .is_some_and(|p| p.iter().any(|s| s == param))
    }

    fn text_output(&self) -> bool {
        match self.architecture.as_ref().and_then(|a| a.output_modalities.as_deref()) {
            Some(m) if !m.is_empty() => m.iter().any(|s| s == "text"),
            _ => true,
        }
    }

    /// `image` listed in input_modalities; unknown counts as no.
    fn image_input(&self) -> bool {
        self.architecture
            .as_ref()
            .and_then(|a| a.input_modalities.as_deref())
            .is_some_and(|m| m.iter().any(|s| s == "image"))
    }

    /// `(canonical_slug, variant)` join key for the rankings feed.
    fn rank_key(&self) -> (String, String) {
        let (base, variant) = match self.id.split_once(':') {
            Some((b, v)) => (b, v),
            None => (self.id.as_str(), "standard"),
        };
        let slug = self.canonical_slug.as_deref().unwrap_or(base);
        (slug.to_string(), variant.to_string())
    }

    /// Prompt and completion price in USD per Mtok; None if either is
    /// missing, unparseable, or negative (router models list "-1").
    pub fn prices(&self) -> Option<(f64, f64)> {
        let p = self.pricing.as_ref()?;
        Some((
            parse_price(p.prompt.as_deref()?)?,
            parse_price(p.completion.as_deref()?)?,
        ))
    }
}

/// Parses a USD-per-token decimal string into USD per Mtok.
pub fn parse_price(s: &str) -> Option<f64> {
    let v: f64 = s.trim().parse().ok()?;
    if !v.is_finite() || v < 0.0 {
        return None;
    }
    // round away float noise so "0.000005" is exactly 5.0
    Some((v * 1e6 * 1e6).round() / 1e6)
}

impl RankRow {
    fn volume(&self) -> f64 {
        match self.ranking_metric_value {
            Some(v) if v > 0.0 => v,
            _ => self.total_prompt_tokens.unwrap_or(0.0) + self.total_completion_tokens.unwrap_or(0.0),
        }
    }
}

/// Popularity volume per catalog id, summed across ranking rows.
pub fn volumes(models: &[Model], rows: &[RankRow]) -> HashMap<String, f64> {
    let mut by_key: HashMap<(String, String), Vec<&str>> = HashMap::new();
    for m in models {
        by_key.entry(m.rank_key()).or_default().push(&m.id);
    }
    let mut out: HashMap<String, f64> = HashMap::new();
    for r in rows {
        let v = r.volume();
        if v <= 0.0 {
            continue;
        }
        let key = (
            r.model_permaslug.clone(),
            r.variant.clone().unwrap_or_else(|| "standard".into()),
        );
        for id in by_key.get(&key).into_iter().flatten() {
            *out.entry(id.to_string()).or_default() += v;
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct Candidate<'a> {
    pub model: &'a Model,
    pub volume: f64,
}

#[derive(Debug, Default)]
pub struct Pools<'a> {
    pub paid: Vec<Candidate<'a>>,
    pub free: Vec<Candidate<'a>>,
}

/// Top-10 paid and free pools. Families (dated snapshots sharing a canonical
/// base) are ranked by their most popular member; inside a family, newer
/// snapshots beat older ones. Remaining ties: volume desc, then id ascending.
pub fn pools<'a>(models: &'a [Model], vols: &HashMap<String, f64>) -> Pools<'a> {
    let mut p = Pools::default();
    for m in models {
        if m.id.ends_with(":batch") || !m.text_output() {
            continue;
        }
        let Some(&volume) = vols.get(&m.id).filter(|v| **v > 0.0) else {
            continue;
        };
        let Some((prompt, completion)) = m.prices() else {
            continue;
        };
        let c = Candidate { model: m, volume };
        if m.id.ends_with(":free") {
            if prompt == 0.0 && completion == 0.0 {
                p.free.push(c);
            }
        } else if prompt < MAX_PROMPT && completion < MAX_COMPLETION {
            p.paid.push(c);
        }
    }
    for pool in [&mut p.paid, &mut p.free] {
        let mut family_volume: HashMap<String, f64> = HashMap::new();
        for c in pool.iter() {
            let (family, _) = release_info(c.model);
            family_volume
                .entry(family)
                .and_modify(|v| *v = v.max(c.volume))
                .or_insert(c.volume);
        }
        pool.sort_by(|a, b| {
            let (family_a, date_a) = release_info(a.model);
            let (family_b, date_b) = release_info(b.model);
            let pop_a = family_volume.get(&family_a).copied().unwrap_or(0.0);
            let pop_b = family_volume.get(&family_b).copied().unwrap_or(0.0);
            pop_b
                .total_cmp(&pop_a)
                .then_with(|| date_b.cmp(&date_a))
                .then_with(|| b.volume.total_cmp(&a.volume))
                .then_with(|| a.model.id.cmp(&b.model.id))
        });
        pool.truncate(POOL_SIZE);
    }
    p
}

/// The canonical base and trailing `-YYYYMMDD` release date, or date 0.
fn release_info(model: &Model) -> (String, u32) {
    let slug = model
        .canonical_slug
        .as_deref()
        .unwrap_or_else(|| model.id.split_once(':').map_or(model.id.as_str(), |(base, _)| base));
    if let Some((family, tail)) = slug.rsplit_once('-')
        && tail.len() == 8
        && tail.bytes().all(|b| b.is_ascii_digit())
        && let Ok(date) = tail.parse::<u32>()
    {
        return (family.to_string(), date);
    }
    (slug.to_string(), 0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Filter {
    /// context_length >= 200000
    LongContext,
    /// `tools` in supported_parameters
    Tools,
    /// tools + reasoning, and max_completion_tokens (if known) >= max_tokens
    Persona { max_tokens: u32 },
    /// every pool model
    Any,
    /// `image` in input_modalities
    Vision,
}

impl Filter {
    pub fn passes(self, m: &Model) -> bool {
        match self {
            Filter::LongContext => m.context_length.is_some_and(|c| c >= 200_000.0),
            Filter::Tools => m.supports("tools"),
            Filter::Persona { max_tokens } => {
                let reasoning = m.supports("reasoning") || m.reasoning.as_ref().is_some_and(|r| !r.is_null());
                let room = m
                    .top_provider
                    .as_ref()
                    .and_then(|t| t.max_completion_tokens)
                    .is_none_or(|t| t >= f64::from(max_tokens));
                m.supports("tools") && reasoning && room
            }
            Filter::Any => true,
            Filter::Vision => m.image_input(),
        }
    }
}

/// The first 3 pool models passing the filter, in pool order.
pub fn slot(pool: &[Candidate], filter: Filter) -> Vec<String> {
    pool.iter()
        .filter(|c| filter.passes(c.model))
        .take(SLOTS)
        .map(|c| c.model.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(id: &str, prompt: &str, completion: &str, extra: serde_json::Value) -> Model {
        let mut v = json!({"id": id, "pricing": {"prompt": prompt, "completion": completion}});
        if let serde_json::Value::Object(e) = extra {
            v.as_object_mut().unwrap().extend(e);
        }
        serde_json::from_value(v).unwrap()
    }

    fn row(slug: &str, variant: &str, metric: f64) -> RankRow {
        serde_json::from_value(json!({"model_permaslug": slug, "variant": variant, "rankingMetricValue": metric}))
            .unwrap()
    }

    fn vols(pairs: &[(&str, f64)]) -> HashMap<String, f64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn ids(pool: &[Candidate]) -> Vec<String> {
        pool.iter().map(|c| c.model.id.clone()).collect()
    }

    #[test]
    fn price_parsing() {
        assert_eq!(parse_price("0.000005"), Some(5.0));
        assert_eq!(parse_price("0.000000084"), Some(0.084));
        assert_eq!(parse_price("0"), Some(0.0));
        assert_eq!(parse_price("-1"), None);
        assert_eq!(parse_price("abc"), None);
        assert_eq!(parse_price(""), None);
        assert_eq!(parse_price("NaN"), None);
        assert!(model("r/auto", "-1", "-1", json!({})).prices().is_none());
        assert!(model("x/y", "0.000001", "bogus", json!({})).prices().is_none());
    }

    #[test]
    fn strict_price_boundary() {
        let ms = vec![
            model("a/at-prompt-cap", "0.000005", "0.000001", json!({})),
            model("a/at-completion-cap", "0.000001", "0.000008", json!({})),
            model("a/below", "0.00000499", "0.00000799", json!({})),
            model("a/router", "-1", "-1", json!({})),
        ];
        let v = vols(&[
            ("a/at-prompt-cap", 1.0),
            ("a/at-completion-cap", 1.0),
            ("a/below", 1.0),
            ("a/router", 1.0),
        ]);
        assert_eq!(ids(&pools(&ms, &v).paid), ["a/below"]);
    }

    #[test]
    fn free_batch_and_modality_exclusion() {
        let ms = vec![
            model("a/m", "0.000001", "0.000001", json!({})),
            model("a/m:free", "0", "0", json!({})),
            model("a/n:free", "0.000001", "0", json!({})),
            model("a/m:batch", "0.0000005", "0.0000005", json!({})),
            model(
                "a/img",
                "0.000001",
                "0.000001",
                json!({"architecture": {"output_modalities": ["image"]}}),
            ),
            model(
                "a/both",
                "0.000001",
                "0.000001",
                json!({"architecture": {"output_modalities": ["image", "text"]}}),
            ),
            model("a/unranked", "0.000001", "0.000001", json!({})),
        ];
        let v = vols(&[
            ("a/m", 1.0),
            ("a/m:free", 1.0),
            ("a/n:free", 1.0),
            ("a/m:batch", 1.0),
            ("a/img", 1.0),
            ("a/both", 1.0),
        ]);
        let p = pools(&ms, &v);
        assert_eq!(ids(&p.paid), ["a/both", "a/m"]);
        assert_eq!(ids(&p.free), ["a/m:free"]);
    }

    #[test]
    fn rankings_join() {
        let ms = vec![
            model("a/m", "0", "0", json!({"canonical_slug": "a/m-2026"})),
            model("a/m:free", "0", "0", json!({"canonical_slug": "a/m-2026"})),
            model("a/m:thinking", "0", "0", json!({"canonical_slug": "a/m-2026"})),
            model("a/alias", "0", "0", json!({"canonical_slug": "a/m-2026"})),
            model("b/x", "0", "0", json!({"canonical_slug": "b/x-1"})),
        ];
        let rows = vec![
            row("a/m-2026", "standard", 100.0),
            row("a/m-2026", "standard", 50.0), // second day: summed
            row("a/m-2026", "free", 7.0),
            serde_json::from_value(json!({"model_permaslug": "b/x-1", "variant": "standard",
                "rankingMetricValue": 0, "total_prompt_tokens": 30, "total_completion_tokens": 12}))
            .unwrap(),
            row("a/m-2026", "thinking", -5.0), // no fallback tokens: skipped
            row("unknown/z", "standard", 999.0),
        ];
        let v = volumes(&ms, &rows);
        assert_eq!(v["a/m"], 150.0);
        assert_eq!(v["a/alias"], 150.0, "shared key gets the row volume");
        assert_eq!(v["a/m:free"], 7.0);
        assert_eq!(v["b/x"], 42.0, "token fallback");
        assert!(!v.contains_key("a/m:thinking"));
        assert_eq!(v.len(), 4);
    }

    #[test]
    fn top_ten_and_tie_break() {
        let ms: Vec<Model> = (0..12)
            .map(|i| model(&format!("m/{i:02}"), "0.000001", "0.000001", json!({})))
            .collect();
        let mut v: HashMap<String, f64> = (0..12).map(|i| (format!("m/{i:02}"), f64::from(i))).collect();
        v.insert("m/00".into(), 11.0); // ties m/11, sorts first by id
        let got = ids(&pools(&ms, &v).paid);
        assert_eq!(got.len(), 10);
        assert_eq!(&got[..3], ["m/00", "m/11", "m/10"]);
        assert_eq!(got[9], "m/03");
    }

    #[test]
    fn newer_snapshot_wins_within_family() {
        let dated = |id: &str, slug: &str| model(id, "0.000001", "0.000001", json!({"canonical_slug": slug}));
        let ms = vec![
            dated("vendor/fam-20261017", "vendor/fam-20261017"),
            dated("vendor/fam-20261214", "vendor/fam-20261214"),
            dated("vendor/fam", "vendor/fam-20260910"),
            dated("other/model-20261215", "other/model-20261215"),
            dated("third/model", "third/model"),
        ];
        let v = vols(&[
            ("vendor/fam-20261017", 100.0),
            ("vendor/fam-20261214", 50.0),
            ("vendor/fam", 10.0),
            ("other/model-20261215", 30.0),
            ("third/model", 20.0),
        ]);
        assert_eq!(
            ids(&pools(&ms, &v).paid),
            [
                "vendor/fam-20261214",
                "vendor/fam-20261017",
                "vendor/fam",
                "other/model-20261215",
                "third/model"
            ]
        );
    }

    #[test]
    fn release_info_parses_only_trailing_dates() {
        let m = |id: &str, slug: Option<&str>| Model {
            id: id.to_string(),
            canonical_slug: slug.map(str::to_string),
            context_length: None,
            supported_parameters: None,
            reasoning: None,
            architecture: None,
            top_provider: None,
            pricing: None,
        };
        assert_eq!(
            release_info(&m("x/y:free", Some("x/y-20261214"))),
            ("x/y".into(), 20261214)
        );
        assert_eq!(release_info(&m("x/y-20261214:tee", None)), ("x/y".into(), 20261214));
        assert_eq!(release_info(&m("x/y", Some("x/y-202612"))), ("x/y-202612".into(), 0));
        assert_eq!(release_info(&m("x/y-2026121x", None)), ("x/y-2026121x".into(), 0));
        assert_eq!(release_info(&m("x/y", None)), ("x/y".into(), 0));
    }

    fn filter_pool() -> Vec<Model> {
        vec![
            model("f/long", "0", "0", json!({"context_length": 200000})),
            model(
                "f/short",
                "0",
                "0",
                json!({"context_length": 199999, "supported_parameters": ["tools"]}),
            ),
            model(
                "f/persona",
                "0",
                "0",
                json!({"supported_parameters": ["tools", "reasoning"],
                "top_provider": {"max_completion_tokens": 65536}}),
            ),
            model(
                "f/reasoning-obj",
                "0",
                "0",
                json!({"supported_parameters": ["tools"],
                "reasoning": {"mandatory": false}, "top_provider": {"max_completion_tokens": null}}),
            ),
            model(
                "f/small-out",
                "0",
                "0",
                json!({"supported_parameters": ["tools", "reasoning"],
                "top_provider": {"max_completion_tokens": 16384}}),
            ),
            model(
                "f/no-tools",
                "0",
                "0",
                json!({"supported_parameters": ["reasoning"], "reasoning": null}),
            ),
        ]
    }

    #[test]
    fn slot_filters() {
        let ms = filter_pool();
        let pool: Vec<Candidate> = ms.iter().map(|m| Candidate { model: m, volume: 1.0 }).collect();
        assert_eq!(slot(&pool, Filter::LongContext), ["f/long"]);
        assert_eq!(slot(&pool, Filter::Tools), ["f/short", "f/persona", "f/reasoning-obj"]);
        assert_eq!(
            slot(&pool, Filter::Persona { max_tokens: 65536 }),
            ["f/persona", "f/reasoning-obj"]
        );
        assert_eq!(
            slot(&pool, Filter::Persona { max_tokens: 16384 }),
            ["f/persona", "f/reasoning-obj", "f/small-out"]
        );
    }

    #[test]
    fn any_takes_first_three() {
        let ms = filter_pool();
        let pool: Vec<Candidate> = ms.iter().map(|m| Candidate { model: m, volume: 1.0 }).collect();
        assert_eq!(slot(&pool, Filter::Any), ["f/long", "f/short", "f/persona"]);
    }

    #[test]
    fn vision_needs_image_input() {
        let img = |id: &str, inputs: serde_json::Value| {
            model(
                id,
                "0.000004",
                "0.000007",
                json!({"architecture": {"input_modalities": inputs}}),
            )
        };
        let ms = [
            img("v/text-only", json!(["text"])),
            model("v/unknown", "0.0000001", "0.0000001", json!({})),
            img("v/empty", json!([])),
            img("v/text-image", json!(["text", "image"])),
            img("v/image-only", json!(["image"])),
            img("v/image-text", json!(["image", "text"])),
            img("v/fourth", json!(["image"])),
        ];
        let pool: Vec<Candidate> = ms.iter().map(|m| Candidate { model: m, volume: 1.0 }).collect();
        assert_eq!(
            slot(&pool, Filter::Vision),
            ["v/text-image", "v/image-only", "v/image-text"]
        );
    }

    #[test]
    fn empty_slot() {
        let ms = [model("e/x", "0", "0", json!({"context_length": 1000}))];
        let pool: Vec<Candidate> = ms.iter().map(|m| Candidate { model: m, volume: 1.0 }).collect();
        assert!(slot(&pool, Filter::LongContext).is_empty());
        assert!(slot(&[], Filter::Tools).is_empty());
    }
}
