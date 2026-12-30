//! Adversarial tests (half of the suite): malformed configs, hostile
//! payloads, SSRF-shaped URLs, oversized responses, misbehaving engines.
//! No test in this file calls a live upstream.
use edging::RawResult;
use edging::config::Config;
use edging::engine::{Core, EngineError, SearchEngine, parse_json_api, parse_rss, parse_xpath};
use edging::fetch::{is_public_ip, resolve_public, robots_disallows, validate_url_shape};
use edging::query::ParsedQuery;
use edging::ranking::merge_and_rank;
use std::net::IpAddr;

#[test]
fn malformed_configs_are_rejected() {
    assert!(Config::from_toml_str("this is not = = toml ][").is_err());
    assert!(Config::from_toml_str("unknown_field = 1").is_err());
    // Literal API key shape: api_key_env must be an env var NAME.
    let bad = r#"
[[engines]]
name = "x"
adapter = "json_api"
base_url = "https://example.com/api"
api_key_env = "sk-live-secret-value"
[engines.audit]
fetch_method = "api"
terms_source = "https://example.com/terms"
checked_date = "2026-12-20"
judgement = "permitted"
"#;
    let cfg = Config::from_toml_str(bad).unwrap();
    assert!(
        cfg.validate().is_err(),
        "literal key in api_key_env must fail"
    );
    // Duplicate engine names.
    let dup = r#"
[[engines]]
name = "x"
adapter = "rss"
base_url = "https://example.com/feed"
[engines.audit]
fetch_method = "rss"
terms_source = "https://example.com/terms"
checked_date = "2026-12-20"
judgement = "permitted"
[[engines]]
name = "x"
adapter = "rss"
base_url = "https://example.com/feed2"
[engines.audit]
fetch_method = "rss"
terms_source = "https://example.com/terms"
checked_date = "2026-12-20"
judgement = "permitted"
"#;
    assert!(Config::from_toml_str(dup).unwrap().validate().is_err());
    // Zero timeout is out of bounds.
    let zero = dup.replace("feed2", "feed3").replace(
        "name = \"x\"\nadapter = \"rss\"\nbase_url = \"https://example.com/feed3\"",
        "name = \"y\"\nadapter = \"rss\"\ntimeout_ms = 0\nbase_url = \"https://example.com/feed3\"",
    );
    assert!(Config::from_toml_str(&zero).unwrap().validate().is_err());
    // Missing audit record.
    let noaudit = "[[engines]]\nname=\"x\"\nadapter=\"rss\"\nbase_url=\"https://example.com/f\"\n";
    assert!(Config::from_toml_str(noaudit).is_err());
}

#[test]
fn ssrf_shaped_urls_are_rejected() {
    for bad in [
        "http://127.0.0.1/admin",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.5/internal",
        "http://192.168.1.1/router",
        "http://[::1]/admin",
        "http://0.0.0.0/x",
        "file:///etc/passwd",
        "gopher://example.com/x",
        "https://user:pass@example.com/x",
    ] {
        assert!(resolve_public(bad).is_err(), "{bad} must be rejected");
    }
    assert!(validate_url_shape("ftp://example.com/x").is_err());
    for (ip, public) in [
        ("8.8.8.8", true),
        ("1.1.1.1", true),
        ("100.64.1.1", false),
        ("172.16.0.1", false),
        ("198.18.0.1", false),
        ("224.0.0.1", false),
        ("fe80::1", false),
        ("fd00::1", false),
    ] {
        assert_eq!(is_public_ip(&ip.parse::<IpAddr>().unwrap()), public, "{ip}");
    }
}

#[test]
fn robots_disallow_is_honoured() {
    let robots =
        "User-agent: *\nDisallow: /private/\n\nUser-agent: edging-core\nDisallow: /nope/\n";
    assert!(robots_disallows(robots, "edging-core", "/private/x"));
    assert!(robots_disallows(robots, "edging-core", "/nope/y"));
    assert!(!robots_disallows(robots, "edging-core", "/public/z"));
}

#[test]
fn hostile_json_payloads_do_not_panic() {
    let cfg = Config::default();
    let eng = cfg.engines.iter().find(|e| e.name == "danbooru").unwrap();
    assert!(parse_json_api("not json at all", eng).is_err());
    assert!(parse_json_api("{\"unexpected\": true}", eng).is_err());
    assert!(parse_json_api("[null, 42, \"str\"]", eng).is_ok());
    // Deeply nested junk in a result field degrades to a string title.
    let out = parse_json_api("[{\"id\": {\"a\": [1,2,3]}}]", eng).unwrap();
    assert_eq!(out.len(), 1);
}

#[test]
fn hostile_rss_and_xpath_payloads_are_bounded() {
    let big_rss = format!(
        "<rss>{}</rss>",
        "<item><title>t</title><link>https://e.com/x</link></item>".repeat(500)
    );
    let out = parse_rss(&big_rss, "fake");
    assert!(out.len() <= 50, "rss extraction is capped");
    let cfg = Config::default();
    let eng = cfg.engines.iter().find(|e| e.name == "smutbase").unwrap();
    let big_html = "<a href=\"/project/1\">x</a>".repeat(500);
    let out = parse_xpath(&big_html, eng);
    assert!(out.len() <= 50, "xpath extraction is capped");
    // Anchors without href / unclosed tags must not panic.
    let _ = parse_xpath("<a>no href</a><a href=\"/project/2\"", eng);
    let _ = parse_rss("<item><title>unclosed", "fake");
}

struct EvilEngine {
    name: String,
    mode: u8,
}
impl SearchEngine for EvilEngine {
    fn name(&self) -> &str {
        &self.name
    }
    fn search(&self, _q: &ParsedQuery) -> Result<Vec<RawResult>, EngineError> {
        match self.mode {
            0 => Err(EngineError::AccessDenied("captcha wall".into())),
            1 => Err(EngineError::RateLimited("429".into())),
            2 => Ok((0..10_000)
                .map(|i| RawResult {
                    title: format!("spam {i}"),
                    url: format!("https://spam.example/{i}"),
                    engine: self.name.clone(),
                    position: i,
                    snippet: String::new(),
                    published_unix: None,
                    spam: 0.0,
                })
                .collect()),
            _ => Err(EngineError::Other("boom".into())),
        }
    }
}

#[test]
fn misbehaving_engines_feed_suspension_and_are_reported() {
    let cfg = Config::default();
    let mut core = Core::new(cfg);
    let engines: Vec<Box<dyn SearchEngine>> = vec![
        Box::new(EvilEngine {
            name: "danbooru".into(),
            mode: 0,
        }),
        Box::new(EvilEngine {
            name: "itch-rss".into(),
            mode: 1,
        }),
    ];
    let r = core.search_with(&engines, "alpha", false);
    assert_eq!(r.engines_failed.len(), 2);
    // Both engines are now suspended; the next search reports them as
    // suspended, never silently absent.
    let r2 = core.search_with(&engines, "beta", false);
    assert_eq!(r2.suspended.len(), 2);
    assert!(r2.engines_queried.is_empty());
}

#[test]
fn spam_flood_from_one_domain_is_diversity_capped() {
    let cfg = Config::default();
    let mut core = Core::new(cfg);
    let engines: Vec<Box<dyn SearchEngine>> = vec![Box::new(EvilEngine {
        name: "danbooru".into(),
        mode: 2,
    })];
    let r = core.search_with(&engines, "spam", false);
    assert!(!r.results.is_empty());
    // First page positions: at most 3 from the flooding domain lead.
    let lead_same = r
        .results
        .iter()
        .take(3)
        .filter(|x| x.url.contains("spam.example"))
        .count();
    assert!(lead_same <= 3);
}

#[test]
fn unknown_bang_is_never_sent_as_a_term() {
    let q = edging::query::parse_query("!nosuchengine hello", &["danbooru".into()], &[]);
    assert_eq!(q.terms, "hello");
    assert_eq!(q.engine_selectors, vec!["nosuchengine".to_string()]);
    // A search selecting a nonexistent engine returns an empty, honest
    // report rather than falling back to all engines.
    let cfg = Config::default();
    let mut core = Core::new(cfg);
    let engines = core.live_engines();
    let r = core.search_with(&engines, "!nosuchengine hello", false);
    assert!(r.results.is_empty());
    assert!(r.engines_queried.is_empty());
}

#[test]
fn ranking_handles_empty_and_garbage_input() {
    let w = edging::config::Weights::default();
    let q = edging::query::parse_query("", &[], &[]);
    let out = merge_and_rank(vec![], &q, &w, false, 0);
    assert!(out.is_empty());
    let out = merge_and_rank(
        vec![RawResult {
            title: String::new(),
            url: "not a url".into(),
            engine: "e".into(),
            position: usize::MAX / 2,
            snippet: String::new(),
            published_unix: Some(i64::MAX),
            spam: 99.0,
        }],
        &q,
        &w,
        true,
        0,
    );
    assert_eq!(out.len(), 1);
    assert!(out[0].score.is_finite());
}
