//! Pure preset specs, request bodies, and diff against the designated version.

use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use super::select::{Filter, MAX_COMPLETION, MAX_PROMPT};

/// The only slugs this tool may write.
pub const KEPT: [&str; 13] = [
    "admech-long",
    "admech-code",
    "strongest-discount-half-light",
    "strongest-discount-volition",
    "strongest-discount-inlandempire",
    "strongest-discount-shivers",
    "halflight-free",
    "admech-code-free",
    "hermes-light",
    "hermes-review",
    "hermes-compress",
    "hermes-delegate",
    "hermes-vision",
];

const SYSTEM: &str = include_str!("../prompts/systemprompt.txt");
const HALFLIGHT: &str = include_str!("../prompts/halflight.txt");
const VOLITION: &str = include_str!("../prompts/volition.txt");
const INLANDEMPIRE: &str = include_str!("../prompts/inlandempire.txt");
const SHIVERS: &str = include_str!("../prompts/shivers.txt");

const VERBOSITY: &str = "low";
const PAID_PERSONA_TOKENS: u32 = 65536;
const FREE_PERSONA_TOKENS: u32 = 16384;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pool {
    Paid,
    Free,
}

/// Persona sampling; max_tokens varies per preset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sampling {
    pub temperature: f64,
    pub top_p: f64,
    pub frequency_penalty: f64,
    pub presence_penalty: f64,
    pub min_p: f64,
    pub max_tokens: u32,
}

const fn persona_sampling(max_tokens: u32) -> Sampling {
    Sampling {
        temperature: 1.0,
        top_p: 0.95,
        frequency_penalty: 0.0,
        presence_penalty: 0.1,
        min_p: 0.05,
        max_tokens,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub slug: &'static str,
    pub pool: Pool,
    pub filter: Filter,
    prompt: &'static str,
    effort: &'static str,
    reasoning_enabled: bool,
    verbosity: Option<&'static str>,
    sampling: Option<Sampling>,
}

const fn admech(slug: &'static str, pool: Pool, filter: Filter) -> Spec {
    Spec {
        slug,
        pool,
        filter,
        prompt: SYSTEM,
        effort: "max",
        reasoning_enabled: false,
        verbosity: Some(VERBOSITY),
        sampling: None,
    }
}

const fn persona(slug: &'static str, pool: Pool, prompt: &'static str, max_tokens: u32) -> Spec {
    Spec {
        slug,
        pool,
        filter: Filter::Persona { max_tokens },
        prompt,
        effort: "high",
        reasoning_enabled: true,
        verbosity: Some(VERBOSITY),
        sampling: Some(persona_sampling(max_tokens)),
    }
}

/// Hermes slots (referenced by `~/.hermes/config.yaml`): empty prompt, no
/// verbosity or sampling; the max_price cap doubles as the model filter.
const fn hermes(slug: &'static str, prompt_cap: f64, completion_cap: f64, effort: &'static str) -> Spec {
    hermes_with(
        slug,
        Filter::PriceCap {
            prompt: prompt_cap,
            completion: completion_cap,
        },
        effort,
    )
}

const fn hermes_with(slug: &'static str, filter: Filter, effort: &'static str) -> Spec {
    Spec {
        slug,
        pool: Pool::Paid,
        filter,
        prompt: "",
        effort,
        reasoning_enabled: false,
        verbosity: None,
        sampling: None,
    }
}

pub const SPECS: [Spec; 13] = [
    admech("admech-long", Pool::Paid, Filter::LongContext),
    admech("admech-code", Pool::Paid, Filter::Tools),
    persona(
        "strongest-discount-half-light",
        Pool::Paid,
        HALFLIGHT,
        PAID_PERSONA_TOKENS,
    ),
    persona("strongest-discount-volition", Pool::Paid, VOLITION, PAID_PERSONA_TOKENS),
    persona(
        "strongest-discount-inlandempire",
        Pool::Paid,
        INLANDEMPIRE,
        PAID_PERSONA_TOKENS,
    ),
    persona("strongest-discount-shivers", Pool::Paid, SHIVERS, PAID_PERSONA_TOKENS),
    persona("halflight-free", Pool::Free, HALFLIGHT, FREE_PERSONA_TOKENS),
    admech("admech-code-free", Pool::Free, Filter::Tools),
    // caps and efforts from the live designated versions, 2026-12-18
    hermes("hermes-light", 0.0758, 0.303, "none"),
    hermes("hermes-review", 0.1515, 0.505, "medium"),
    hermes("hermes-compress", 0.1515, 0.606, "low"),
    hermes("hermes-delegate", 0.3909, 0.7909, "medium"),
    // backs Hermes auxiliary.vision; cap from live designated version 2026-12-18 (ver 17)
    hermes_with(
        "hermes-vision",
        Filter::VisionPriceCap {
            prompt: 0.3909,
            completion: 0.7909,
        },
        "none",
    ),
];

/// Refuses any slug outside [`KEPT`].
pub fn guard(slug: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        KEPT.contains(&slug),
        "preset {slug:?} is not a kept preset: write refused"
    );
    Ok(())
}

impl Spec {
    fn prompt(&self) -> &'static str {
        self.prompt.trim()
    }

    /// (prompt, completion) max_price in USD per Mtok: the slot cap if any,
    /// else the paid pool ceiling; free presets have none.
    fn max_price(&self) -> (f64, f64) {
        match (self.filter, self.pool) {
            (Filter::PriceCap { prompt, completion } | Filter::VisionPriceCap { prompt, completion }, _) => {
                (prompt, completion)
            }
            (_, Pool::Paid) => (MAX_PROMPT, MAX_COMPLETION),
            (_, Pool::Free) => (0.0, 0.0),
        }
    }
}

/// The chat-completion-shaped body for `POST /presets/{slug}/chat/completions`.
pub fn body(spec: &Spec, models: &[String]) -> Value {
    let mut reasoning = json!({"effort": spec.effort});
    if spec.reasoning_enabled {
        reasoning["enabled"] = json!(true);
    }
    let mut b = json!({
        "messages": [{"role": "system", "content": spec.prompt()}],
        "models": models,
        "reasoning": reasoning,
    });
    if let Some(v) = spec.verbosity {
        b["verbosity"] = json!(v);
    }
    if spec.pool == Pool::Paid {
        let (p, c) = spec.max_price();
        b["provider"] = json!({"max_price": {"prompt": p, "completion": c}});
    }
    if let Some(s) = spec.sampling {
        b["temperature"] = json!(s.temperature);
        b["top_p"] = json!(s.top_p);
        b["frequency_penalty"] = json!(s.frequency_penalty);
        b["presence_penalty"] = json!(s.presence_penalty);
        b["min_p"] = json!(s.min_p);
        b["max_tokens"] = json!(s.max_tokens);
    }
    b
}

/// `GET /api/v1/presets/{slug}` response.
#[derive(Debug, Deserialize)]
pub struct PresetResponse {
    pub data: PresetData,
}

#[derive(Debug, Deserialize)]
pub struct PresetData {
    #[serde(default)]
    pub designated_version: Option<Version>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Version {
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub config: Option<Config>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub models: Option<Vec<String>>,
    #[serde(default)]
    pub provider: Option<Provider>,
    #[serde(default)]
    pub reasoning: Option<Reasoning>,
    #[serde(default)]
    pub verbosity: Option<String>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub top_p: Option<f64>,
    #[serde(default)]
    pub frequency_penalty: Option<f64>,
    #[serde(default)]
    pub presence_penalty: Option<f64>,
    #[serde(default)]
    pub min_p: Option<f64>,
    #[serde(default)]
    pub max_tokens: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Provider {
    #[serde(default)]
    pub max_price: Option<MaxPrice>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MaxPrice {
    #[serde(default, deserialize_with = "num_or_str")]
    pub prompt: Option<f64>,
    #[serde(default, deserialize_with = "num_or_str")]
    pub completion: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Reasoning {
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// Accepts `0.5`, `"0.5"`, or null.
fn num_or_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::Number(n) => Ok(n.as_f64()),
        Value::String(s) => s.trim().parse().map(Some).map_err(serde::de::Error::custom),
        other => Err(serde::de::Error::custom(format!("max_price: unexpected {other}"))),
    }
}

/// Whether the designated version differs from the desired one.
/// A missing preset (`None`) always needs a write.
pub fn needs_write(cur: Option<&Version>, spec: &Spec, models: &[String]) -> bool {
    let Some(v) = cur else { return true };
    let empty = Config::default();
    let c = v.config.as_ref().unwrap_or(&empty);
    let r = c.reasoning.as_ref();
    let mp = c.provider.as_ref().and_then(|p| p.max_price.as_ref());
    let price = |f: fn(&MaxPrice) -> Option<f64>| mp.and_then(f).unwrap_or(0.0);
    let zero = |x: Option<f64>| x.unwrap_or(0.0);
    let s = spec.sampling.unwrap_or(Sampling {
        temperature: 0.0,
        top_p: 0.0,
        frequency_penalty: 0.0,
        presence_penalty: 0.0,
        min_p: 0.0,
        max_tokens: 0,
    });
    let same = c.models.as_deref().unwrap_or_default() == models
        && v.system_prompt.as_deref().unwrap_or_default().trim() == spec.prompt()
        && r.and_then(|r| r.effort.as_deref()) == Some(spec.effort)
        && (!spec.reasoning_enabled || r.and_then(|r| r.enabled) == Some(true))
        && c.verbosity.as_deref() == spec.verbosity
        && (price(|m| m.prompt), price(|m| m.completion)) == spec.max_price()
        && zero(c.temperature) == s.temperature
        && zero(c.top_p) == s.top_p
        && zero(c.frequency_penalty) == s.frequency_penalty
        && zero(c.presence_penalty) == s.presence_penalty
        && zero(c.min_p) == s.min_p
        && zero(c.max_tokens) == f64::from(s.max_tokens);
    !same
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(slug: &str) -> Spec {
        *SPECS.iter().find(|s| s.slug == slug).unwrap()
    }

    fn models(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    fn version(v: Value) -> Version {
        serde_json::from_value(v).unwrap()
    }

    /// The designated version a fresh write of `spec` would produce, with zero
    /// sampling fields dropped as the API does.
    fn stored(spec: &Spec, ids: &[&str]) -> Value {
        let b = body(spec, &models(ids));
        let mut cfg = b.clone();
        let obj = cfg.as_object_mut().unwrap();
        obj.remove("messages");
        obj.retain(|_, v| v != &json!(0.0) && v != &json!(0));
        json!({"version": 3, "system_prompt": b["messages"][0]["content"], "config": cfg})
    }

    #[test]
    fn specs_match_kept() {
        let slugs: Vec<&str> = SPECS.iter().map(|s| s.slug).collect();
        assert_eq!(slugs, KEPT);
        for s in SPECS {
            assert_eq!(s.prompt().is_empty(), s.slug.starts_with("hermes-"), "{}", s.slug);
            assert_eq!(s.prompt(), s.prompt.trim());
        }
    }

    #[test]
    fn write_guard() {
        for slug in KEPT {
            guard(slug).unwrap();
        }
        assert_eq!(KEPT.len(), 13);
        for slug in [
            "hermes-light",
            "hermes-review",
            "hermes-compress",
            "hermes-delegate",
            "hermes-vision",
        ] {
            guard(slug).unwrap();
        }
        for slug in [
            "expensive-long",
            "admech-math",
            "admech-code-oracle",
            "hermes",
            "volition-free",
            "",
        ] {
            assert!(guard(slug).is_err(), "{slug} must be refused");
        }
    }

    #[test]
    fn body_paid_admech() {
        let b = body(&spec("admech-long"), &models(&["a/x", "b/y"]));
        assert_eq!(
            b,
            json!({
                "messages": [{"role": "system", "content": SYSTEM.trim()}],
                "models": ["a/x", "b/y"],
                "reasoning": {"effort": "max"},
                "verbosity": "low",
                "provider": {"max_price": {"prompt": 5.0, "completion": 8.0}},
            })
        );
    }

    #[test]
    fn body_free_admech() {
        let b = body(&spec("admech-code-free"), &models(&["a/x:free"]));
        assert_eq!(
            b,
            json!({
                "messages": [{"role": "system", "content": SYSTEM.trim()}],
                "models": ["a/x:free"],
                "reasoning": {"effort": "max"},
                "verbosity": "low",
            })
        );
    }

    #[test]
    fn body_personas() {
        let paid = body(&spec("strongest-discount-volition"), &models(&["a/x"]));
        assert_eq!(paid["messages"][0]["content"], VOLITION.trim());
        assert_eq!(paid["reasoning"], json!({"effort": "high", "enabled": true}));
        assert_eq!(
            paid["provider"],
            json!({"max_price": {"prompt": 5.0, "completion": 8.0}})
        );
        for (k, v) in [
            ("temperature", json!(1.0)),
            ("top_p", json!(0.95)),
            ("frequency_penalty", json!(0.0)),
            ("presence_penalty", json!(0.1)),
            ("min_p", json!(0.05)),
            ("max_tokens", json!(65536)),
            ("verbosity", json!("low")),
        ] {
            assert_eq!(paid[k], v, "{k}");
        }
        let free = body(&spec("halflight-free"), &models(&["a/x:free"]));
        assert_eq!(free["messages"][0]["content"], HALFLIGHT.trim());
        assert_eq!(free["max_tokens"], json!(16384));
        assert!(free.get("provider").is_none());
    }

    #[test]
    fn body_hermes() {
        let b = body(&spec("hermes-light"), &models(&["a/x", "b/y"]));
        assert_eq!(
            b,
            json!({
                "messages": [{"role": "system", "content": ""}],
                "models": ["a/x", "b/y"],
                "reasoning": {"effort": "none"},
                "provider": {"max_price": {"prompt": 0.0758, "completion": 0.303}},
            })
        );
        for (slug, p, c, effort) in [
            ("hermes-review", 0.1515, 0.505, "medium"),
            ("hermes-compress", 0.1515, 0.606, "low"),
            ("hermes-delegate", 0.3909, 0.7909, "medium"),
            ("hermes-vision", 0.3909, 0.7909, "none"),
        ] {
            let b = body(&spec(slug), &models(&["a/x"]));
            assert_eq!(b["messages"], json!([{"role": "system", "content": ""}]), "{slug}");
            assert_eq!(b["reasoning"], json!({"effort": effort}), "{slug}");
            assert_eq!(
                b["provider"],
                json!({"max_price": {"prompt": p, "completion": c}}),
                "{slug}"
            );
            assert!(b.get("verbosity").is_none(), "{slug}");
            assert!(b.get("max_tokens").is_none(), "{slug}");
            assert!(b.get("temperature").is_none(), "{slug}");
        }
    }

    #[test]
    fn diff_hermes() {
        let s = spec("hermes-review");
        let want = models(&["a/x", "b/y"]);
        let base = stored(&s, &["a/x", "b/y"]);
        let changed = |f: &dyn Fn(&mut Value)| {
            let mut v = base.clone();
            f(&mut v);
            needs_write(Some(&version(v)), &s, &want)
        };
        assert!(!changed(&|_| {}), "unchanged");
        assert!(!changed(&|v| v["system_prompt"] = Value::Null), "null prompt");
        assert!(!changed(&|v| v["system_prompt"] = json!("")), "empty prompt");
        assert!(
            !changed(&|v| {
                v.as_object_mut().unwrap().remove("system_prompt");
            }),
            "absent prompt"
        );
        assert!(
            !changed(&|v| v["config"]["provider"]["max_price"] = json!({"prompt": "0.1515", "completion": "0.505"})),
            "string caps"
        );
        assert!(changed(&|v| v["system_prompt"] = json!("x")));
        assert!(changed(&|v| v["config"]["verbosity"] = json!("low")), "verbosity set");
        assert!(changed(&|v| v["config"]["reasoning"]["effort"] = json!("high")));
        assert!(changed(
            &|v| v["config"]["provider"]["max_price"] = json!({"prompt": 5, "completion": 8})
        ));
        assert!(changed(&|v| v["config"]["max_tokens"] = json!(4096)));
    }

    #[test]
    fn diff_unchanged_and_missing() {
        for s in SPECS {
            let v = version(stored(&s, &["a/x", "b/y", "c/z"]));
            assert!(
                !needs_write(Some(&v), &s, &models(&["a/x", "b/y", "c/z"])),
                "{}",
                s.slug
            );
        }
        assert!(needs_write(None, &spec("admech-long"), &models(&["a/x"])));
    }

    #[test]
    fn diff_detects_changes() {
        let s = spec("strongest-discount-shivers");
        let want = models(&["a/x", "b/y"]);
        let base = stored(&s, &["a/x", "b/y"]);
        let changed = |f: &dyn Fn(&mut Value)| {
            let mut v = base.clone();
            f(&mut v);
            needs_write(Some(&version(v)), &s, &want)
        };
        assert!(changed(&|v| v["config"]["models"] = json!(["b/y", "a/x"])), "reordered");
        assert!(changed(&|v| v["system_prompt"] = json!("other")));
        assert!(
            !changed(&|v| v["system_prompt"] = json!(format!("\n{}  \n", SHIVERS))),
            "trimmed"
        );
        assert!(changed(&|v| v["config"]["reasoning"]["effort"] = json!("max")));
        assert!(changed(&|v| v["config"]["reasoning"]["enabled"] = json!(false)));
        assert!(changed(&|v| v["config"]["verbosity"] = json!("high")));
        assert!(changed(&|v| v["config"]["temperature"] = json!(0.7)));
        assert!(changed(&|v| v["config"]["frequency_penalty"] = json!(0.2)));
        assert!(
            !changed(&|v| v["config"]["frequency_penalty"] = json!(0)),
            "explicit zero"
        );
        assert!(changed(
            &|v| v["config"]["provider"]["max_price"]["completion"] = json!(9)
        ));
        assert!(changed(&|v| v["config"]["provider"] = Value::Null), "missing price = 0");
    }

    #[test]
    fn diff_max_price_string_or_number() {
        let s = spec("admech-code");
        let want = models(&["a/x"]);
        let mut v = stored(&s, &["a/x"]);
        v["config"]["provider"]["max_price"] = json!({"prompt": "5", "completion": 8});
        assert!(!needs_write(Some(&version(v.clone())), &s, &want));
        v["config"]["provider"]["max_price"] = json!({"prompt": 5.0, "completion": "8.00"});
        assert!(!needs_write(Some(&version(v.clone())), &s, &want));
        v["config"]["provider"]["max_price"] = json!({"prompt": "4.5", "completion": 8});
        assert!(needs_write(Some(&version(v)), &s, &want));
    }

    #[test]
    fn diff_free_has_no_price_and_admech_no_sampling() {
        let s = spec("admech-code-free");
        let want = models(&["a/x:free"]);
        let mut v = stored(&s, &["a/x:free"]);
        assert!(!needs_write(Some(&version(v.clone())), &s, &want));
        v["config"]["provider"] = json!({"max_price": {"prompt": 5, "completion": 8}});
        assert!(needs_write(Some(&version(v.clone())), &s, &want));
        let mut v = stored(&s, &["a/x:free"]);
        v["config"]["max_tokens"] = json!(4096);
        assert!(needs_write(Some(&version(v)), &s, &want));
    }

    #[test]
    fn parses_fixture() {
        let r: PresetResponse = serde_json::from_str(include_str!("../tests/fixtures/preset.json")).unwrap();
        let v = r.data.designated_version.unwrap();
        let p = v.config.unwrap().provider.unwrap().max_price.unwrap();
        assert_eq!((p.prompt, p.completion), (Some(5.0), Some(8.0)));
    }
}
