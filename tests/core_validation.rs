//! Validation tests (half of the suite): documented behaviour, worked
//! examples computed by hand from the DESIGN §3.4 formula.
use edging::config::{Config, Judgement, Profile};
use edging::engine::{Core, SearchEngine};
use edging::health::{EngineHealth, Outcome};
use edging::query::{Intent, LangClass, parse_query};
use edging::ranking::{canonical_url, merge_and_rank};
use edging::{RawResult, ScoreBreakdown};
use std::collections::HashMap;

fn raw(title: &str, url: &str, engine: &str, pos: usize, snippet: &str) -> RawResult {
    RawResult {
        title: title.into(),
        url: url.into(),
        engine: engine.into(),
        position: pos,
        snippet: snippet.into(),
        published_unix: None,
        spam: 0.0,
    }
}

#[test]
fn default_config_validates_and_standard_profile_is_keyless_permitted_only() {
    let cfg = Config::default();
    cfg.validate().unwrap();
    let enabled: Vec<&str> = cfg
        .enabled_engines()
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    // standard: danbooru (json_api, permitted) + itch-rss (rss, permitted).
    assert_eq!(enabled, vec!["danbooru", "itch-rss"]);
    // e621/gelbooru are unconfirmed, smutbase restricted+xpath: all off.
    for e in &cfg.engines {
        if e.audit.judgement != Judgement::Permitted {
            assert!(!cfg.engine_enabled(e), "{} must be off by default", e.name);
        }
        if e.api_key_env.is_some() {
            assert!(!cfg.engine_enabled(e), "keyed engine in standard profile");
        }
    }
}

#[test]
fn layered_override_replaces_engine_and_scalars() {
    let user = r#"
profile = "full"
cache_ttl_secs = 60
[[engines]]
name = "danbooru"
adapter = "json_api"
shortcut = "db"
timeout_ms = 1234
base_url = "https://danbooru.donmai.us/posts.json"
[engines.audit]
fetch_method = "documented public JSON API"
terms_source = "https://danbooru.donmai.us/wiki_pages/help:api"
checked_date = "2026-12-20"
judgement = "permitted"
"#;
    let cfg = Config::layered(user).unwrap();
    assert_eq!(cfg.cache_ttl_secs, 60);
    assert_eq!(cfg.profile, Profile::Full);
    let db = cfg.engines.iter().find(|e| e.name == "danbooru").unwrap();
    assert_eq!(db.timeout_ms, 1234);
    // Untouched default engines survive layering.
    assert!(cfg.engines.iter().any(|e| e.name == "itch-rss"));
}

#[test]
fn unconfirmed_engine_needs_explicit_acknowledgement_act() {
    let user = r#"
profile = "full"
[[engines]]
name = "e621"
adapter = "json_api"
shortcut = "e6"
timeout_ms = 5000
base_url = "https://e621.net/posts.json"
acknowledge_judgement = "unconfirmed"
[engines.audit]
fetch_method = "documented public JSON API"
terms_source = "https://e621.net/help/api"
checked_date = "2026-12-20"
judgement = "unconfirmed"
"#;
    let cfg = Config::layered(user).unwrap();
    let e = cfg.engines.iter().find(|e| e.name == "e621").unwrap();
    assert!(cfg.engine_enabled(e));
}

#[test]
fn local_profile_enables_no_external_engines() {
    let cfg = Config {
        profile: Profile::Local,
        ..Default::default()
    };
    assert!(cfg.enabled_engines().is_empty());
}

#[test]
fn query_directives_parse_and_terms_are_not_rewritten() {
    let engines = vec!["danbooru".to_string(), "db".to_string()];
    let cats = vec!["images".to_string()];
    let q = parse_query("!db cat girl :en <2s", &engines, &cats);
    assert_eq!(q.terms, "cat girl");
    assert_eq!(q.engine_selectors, vec!["db".to_string()]);
    assert_eq!(q.lang.as_deref(), Some("en"));
    assert_eq!(q.timeout_ms, Some(2000));
    let q2 = parse_query("How do I fix a rust borrow error?", &engines, &cats);
    assert_eq!(q2.terms, "How do I fix a rust borrow error?");
    assert_eq!(q2.intent, Intent::Code);
    let q3 = parse_query("最新ニュース", &engines, &cats);
    assert_eq!(q3.lang_class, LangClass::Cjk);
}

#[test]
fn worked_example_two_engines_hand_computed() {
    // Query "alpha beta". Result A returned by 2 engines at rank 0.
    // position=1/(0+1)=1.0; coverage=2/2=1 -> relevance=4.0*1=4.0;
    // agreement=0.5*(2-1)=0.5; title matches both terms -> text_match=0.1*2=0.2;
    // freshness=0 (no freshness need); spam=0; page_factor=1.0;
    // authority=8.0*0.5=4.0 (example.com configured at 0.5); language=1.0.
    // total=(1.0+4.0+0.5+0.2+0-0)*1.0+4.0+1.0 = 10.7
    let mut w = edging::config::Weights::default();
    w.domain_authority.insert("example.com".into(), 0.5);
    let q = parse_query("alpha beta", &[], &[]);
    let raws = vec![
        raw(
            "Alpha beta guide",
            "https://example.com/a",
            "e1",
            0,
            "alpha beta",
        ),
        raw(
            "Alpha beta guide",
            "https://example.com/a",
            "e2",
            0,
            "alpha beta",
        ),
    ];
    let out = merge_and_rank(raws, &q, &w, true, 1_700_000_000);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].engines.len(), 2);
    let b: &ScoreBreakdown = out[0].explain.as_ref().unwrap();
    assert!((b.position - 1.0).abs() < 1e-9);
    assert!((b.relevance - 4.0).abs() < 1e-9);
    assert!((b.agreement - 0.5).abs() < 1e-9);
    assert!((b.text_match - 0.2).abs() < 1e-9);
    assert!((b.authority - 4.0).abs() < 1e-9);
    assert!((b.language - 1.0).abs() < 1e-9);
    assert!((out[0].score - 10.7).abs() < 1e-9);
}

#[test]
fn worked_example_single_engine_hand_computed() {
    // Result B alone at rank 1, title "Alpha", empty snippet.
    // position=1/2=0.5; coverage=1/2 -> relevance=2.0; agreement=0;
    // text_match=0.1*1=0.1; authority=0; language=1.0.
    // total=(0.5+2.0+0+0.1)*1.0+0+1.0 = 3.6
    let w = edging::config::Weights::default();
    let q = parse_query("alpha beta", &[], &[]);
    let out = merge_and_rank(
        vec![raw("Alpha", "https://other.org/b", "e1", 1, "")],
        &q,
        &w,
        true,
        1_700_000_000,
    );
    assert!((out[0].score - 3.6).abs() < 1e-9);
}

#[test]
fn canonical_url_folds_amp_mobile_print_and_tracking() {
    assert_eq!(
        canonical_url("http://www.example.com/story/amp?utm_source=x#frag"),
        canonical_url("https://example.com/story")
    );
    assert_eq!(
        canonical_url("https://m.example.com/story/?print=1"),
        canonical_url("https://example.com/story")
    );
    // Non-variant URLs stay distinct.
    assert_ne!(
        canonical_url("https://example.com/a"),
        canonical_url("https://example.com/b")
    );
}

#[test]
fn dedup_merges_and_records_merged_from() {
    let w = edging::config::Weights::default();
    let q = parse_query("alpha", &[], &[]);
    let out = merge_and_rank(
        vec![
            raw(
                "Alpha",
                "https://example.com/x?utm_medium=m",
                "e1",
                0,
                "alpha",
            ),
            raw("Alpha", "https://www.example.com/x", "e2", 1, "alpha"),
        ],
        &q,
        &w,
        false,
        0,
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].engines.len(), 2);
    assert_eq!(out[0].merged_from.len(), 1);
}

#[test]
fn diversity_cap_demotes_but_never_drops() {
    let w = edging::config::Weights::default();
    let q = parse_query("alpha", &[], &[]);
    let mut raws = Vec::new();
    for i in 0..5 {
        raws.push(raw(
            "Alpha",
            &format!("https://same.com/{i}"),
            "e1",
            i,
            "alpha",
        ));
    }
    raws.push(raw("Alpha", "https://other.com/z", "e1", 5, "alpha"));
    let out = merge_and_rank(raws, &q, &w, false, 0);
    assert_eq!(out.len(), 6, "demotion must never drop");
    // The other-domain result is promoted ahead of the 4th/5th same-domain.
    let pos_other = out
        .iter()
        .position(|r| r.url.contains("other.com"))
        .unwrap();
    assert!(pos_other <= 3, "other-domain result at {pos_other}");
    // Site-named queries are excepted from the cap.
    let q2 = parse_query("alpha site:same.com", &[], &[]);
    let mut raws2 = Vec::new();
    for i in 0..5 {
        raws2.push(raw(
            "Alpha",
            &format!("https://same.com/{i}"),
            "e1",
            i,
            "alpha",
        ));
    }
    let out2 = merge_and_rank(raws2, &q2, &w, false, 0);
    assert_eq!(out2.len(), 5);
    assert!(out2[3].url.contains("same.com"));
}

#[test]
fn suspension_ladder_and_rate_limit() {
    let mut h = EngineHealth::default();
    h.record(Outcome::AccessDenied);
    let (reason, remain) = h.suspension().unwrap();
    assert!(reason.contains("access denied"));
    assert!(
        remain > 3500 && remain <= 3600,
        "first hard block = 1h, got {remain}"
    );
    let mut h2 = EngineHealth::default();
    h2.record(Outcome::RateLimited);
    let (_, remain2) = h2.suspension().unwrap();
    assert!(remain2 > 250 && remain2 <= 300);
}

#[test]
fn empty_streak_rests_engine_at_limit_8() {
    let mut h = EngineHealth::default();
    for _ in 0..7 {
        h.record(Outcome::Empty);
        assert!(!h.is_suspended());
    }
    h.record(Outcome::Empty);
    assert!(h.is_suspended());
}

#[test]
fn circuit_breaker_opens_on_error_rate() {
    let mut h = EngineHealth::default();
    for _ in 0..6 {
        h.record(Outcome::Error);
    }
    for _ in 0..4 {
        h.record(Outcome::Success);
    }
    // 10 calls, 60% errors > 50% threshold -> open.
    assert!(h.is_suspended());
}

struct FakeEngine {
    name: String,
    results: Vec<RawResult>,
}
impl SearchEngine for FakeEngine {
    fn name(&self) -> &str {
        &self.name
    }
    fn search(
        &self,
        _q: &edging::query::ParsedQuery,
    ) -> Result<Vec<RawResult>, edging::engine::EngineError> {
        Ok(self.results.clone())
    }
}

#[test]
fn fanout_with_fake_engines_merges_and_caches() {
    let cfg = Config::default();
    let mut core = Core::new(cfg);
    let engines: Vec<Box<dyn SearchEngine>> = vec![
        Box::new(FakeEngine {
            name: "danbooru".into(),
            results: vec![raw("Alpha", "https://a.com/1", "danbooru", 0, "alpha")],
        }),
        Box::new(FakeEngine {
            name: "itch-rss".into(),
            results: vec![raw("Alpha", "https://a.com/1", "itch-rss", 0, "alpha")],
        }),
    ];
    let r1 = core.search_with(&engines, "alpha", false);
    assert_eq!(r1.results.len(), 1);
    assert_eq!(r1.results[0].engines.len(), 2);
    assert!(!r1.cache_hit);
    let r2 = core.search_with(&engines, "alpha", false);
    assert!(r2.cache_hit, "second identical search must be a cache hit");
}

#[test]
fn cache_is_byte_capped_and_expires_by_size() {
    let mut cache = edging::MemoryCache::new(std::time::Duration::from_secs(300), 4096);
    let report = edging::SearchReport {
        query: "x".into(),
        results: (0..50)
            .map(|i| edging::ScoredResult {
                title: format!("title number {i} with some padding text"),
                url: format!("https://e.com/{i}"),
                engines: vec!["e".into()],
                score: 1.0,
                merged_from: vec![],
                explain: None,
            })
            .collect(),
        suspended: vec![],
        engines_queried: vec![],
        engines_failed: vec![],
        cache_hit: false,
    };
    cache.put("k".into(), report);
    // 50 padded results exceed the 4 KiB cap: entry must not be cached.
    assert!(cache.is_empty());
    let _ = HashMap::<String, String>::new();
}
