//! Runs `run()` against a local TcpListener stub serving the fixtures.

#[allow(dead_code)]
#[path = "../src/main.rs"]
mod app;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const KEY: &str = "sk-or-v1-test-key";
const TG_TOKEN: &str = "dummydummydummy:tok";
const TG_CHAT: &str = "@admech-report";

#[derive(Debug, Clone)]
struct Req {
    method: String,
    path: String,
    auth: Option<String>,
    body: String,
}

fn read_req(stream: &mut TcpStream) -> Option<Req> {
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_string(), parts.next()?.to_string());
    let (mut len, mut auth) = (0usize, None);
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (k, v) = h.split_once(':')?;
        match k.to_ascii_lowercase().as_str() {
            "content-length" => len = v.trim().parse().ok()?,
            "authorization" => auth = Some(v.trim().to_string()),
            _ => {}
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    Some(Req {
        method,
        path,
        auth,
        body: String::from_utf8(body).ok()?,
    })
}

fn route(req: &Req) -> (u16, String) {
    let fixture = |name: &str| std::fs::read_to_string(format!("tests/fixtures/{name}")).unwrap();
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/v1/models") => (200, fixture("models.json")),
        ("GET", "/api/frontend/v1/rankings/models") => (200, fixture("rankings.json")),
        ("GET", "/api/v1/presets/admech-code") => (200, fixture("preset.json")),
        ("GET", p) if p.starts_with("/api/v1/presets/") => (404, r#"{"error":"not found"}"#.into()),
        ("POST", "/api/v1/presets/strongest-discount-shivers/chat/completions") => {
            (500, format!(r#"{{"error":"boom for {KEY}"}}"#))
        }
        ("POST", p) if p == format!("/bot{TG_TOKEN}/sendMessage") => (200, r#"{"ok":true}"#.into()),
        ("POST", p) if p.starts_with("/api/v1/presets/") => (200, "{}".into()),
        _ => (400, "unexpected".into()),
    }
}

fn serve() -> (String, Arc<Mutex<Vec<Req>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let Some(req) = read_req(&mut stream) else { continue };
            let (status, body) = route(&req);
            seen.lock().unwrap().push(req);
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    (base, log)
}

fn posts(log: &Mutex<Vec<Req>>) -> Vec<Req> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|r| r.method == "POST")
        .cloned()
        .collect()
}

fn slug_of(r: &Req) -> &str {
    r.path
        .trim_start_matches("/api/v1/presets/")
        .trim_end_matches("/chat/completions")
}

#[test]
fn stub_run() {
    let (base, log) = serve();

    let err = app::run(&base, Some(KEY), false, None).unwrap_err();
    assert!(err.to_string().contains("strongest-discount-shivers"), "{err}");
    assert!(!format!("{err:#}").contains(KEY));

    let p = posts(&log);
    let slugs: Vec<&str> = p.iter().map(slug_of).collect();
    // admech-code matches the fixture version: no POST; every 404 gets a POST,
    // and the shivers 500 does not stop the presets after it
    assert_eq!(
        slugs,
        [
            "admech-long",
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
        ]
    );
    let expect_models = [
        ("admech-long", vec!["alpha/long-tools", "delta/long", "eta/small-out"]),
        (
            "strongest-discount-volition",
            vec!["alpha/long-tools", "gamma/persona", "theta/thinker:thinking"],
        ),
        ("halflight-free", vec!["alpha/long-tools:free"]),
        ("admech-code-free", vec!["alpha/long-tools:free", "lambda/tiny:free"]),
        // hermes text slots: first 3 of the paid pool, no extra filter
        ("hermes-light", vec!["alpha/long-tools", "iota/alias", "beta/coder"]),
        ("hermes-review", vec!["alpha/long-tools", "iota/alias", "beta/coder"]),
        ("hermes-delegate", vec!["alpha/long-tools", "iota/alias", "beta/coder"]),
        // only image-input model in the fixtures
        ("hermes-vision", vec!["nu/cheap"]),
    ];
    for (slug, models) in expect_models {
        let r = p.iter().find(|r| slug_of(r) == slug).unwrap();
        assert_eq!(r.auth.as_deref(), Some(format!("Bearer {KEY}").as_str()));
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(body["models"], serde_json::json!(models), "{slug}");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body.get("provider").is_some(), !slug.ends_with("-free"), "{slug}");
        assert_eq!(body.get("verbosity").is_none(), slug.starts_with("hermes-"), "{slug}");
    }
    for slug in ["hermes-review", "hermes-vision"] {
        let r = p.iter().find(|r| slug_of(r) == slug).unwrap();
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(body["messages"][0]["content"], "", "{slug}");
        assert_eq!(
            body["provider"],
            serde_json::json!({"max_price": {"prompt": 5.0, "completion": 8.0}}),
            "{slug}"
        );
    }
    let public = log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| !r.path.contains("/presets/") && r.auth.is_some())
        .count();
    assert_eq!(public, 0, "catalog and rankings are fetched without auth");

    // dry runs never write; without a key no preset is even read
    let before = log.lock().unwrap().len();
    app::run(&base, Some(KEY), true, None).unwrap();
    app::run(&base, None, true, None).unwrap();
    let after = log.lock().unwrap()[before..].to_vec();
    assert!(after.iter().all(|r| r.method == "GET"));
    assert_eq!(after.iter().filter(|r| r.path.contains("/presets/")).count(), 13);
}

#[test]
fn stub_run_sends_telegram_summary() {
    let (base, log) = serve();
    let target = app::telegram::Target {
        base: &base,
        token: TG_TOKEN,
        chat_id: TG_CHAT,
    };

    let err = app::run(&base, Some(KEY), false, Some(&target)).unwrap_err();
    assert!(err.to_string().contains("strongest-discount-shivers"), "{err}");

    let telegram_posts: Vec<Req> = posts(&log)
        .into_iter()
        .filter(|r| r.path == format!("/bot{TG_TOKEN}/sendMessage"))
        .collect();
    assert_eq!(telegram_posts.len(), 1, "daily report is one message");
    let payload: serde_json::Value = serde_json::from_str(&telegram_posts[0].body).unwrap();
    assert_eq!(payload["chat_id"], TG_CHAT);
    assert_eq!(payload["parse_mode"], "html");
    let text = payload["text"].as_str().unwrap();
    assert!(text.starts_with("🪙 OpenRouter presets — "), "{text}");
    assert!(text.contains("JST"));
    assert!(text.contains("admech-long: updated: alpha/long-tools, delta/long, eta/small-out"));
    assert!(text.contains("admech-code: unchanged:"));
    assert!(text.contains("strongest-discount-shivers: error:"));
    assert!(!text.contains(KEY));
    assert!(text.contains("hermes-vision: updated: nu/cheap"));
}
