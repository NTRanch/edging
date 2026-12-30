//! Validation tests (happy paths + contract shape).
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use edging_core::config::Config;
use edging_core::engine::Core;
use edging_core::{ScoreBreakdown, ScoredResult};
use edging_mcp::server::tool_definitions;
use edging_mcp::{SearchArgs, State, dispatch};
use edging_registry::{CandidateRecord, Registry};
use serde_json::json;

fn tmp_outbox(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir()
        .join(format!("edging-mcp-{tag}-{}-{nanos}", std::process::id()))
        .join("candidates.jsonl")
}

/// A state whose core has no engines: searches run locally and
/// return empty reports, with no network involved.
fn empty_state(tag: &str) -> (State, PathBuf) {
    let outbox = tmp_outbox(tag);
    let cfg = Config {
        engines: Vec::new(),
        ..Default::default()
    };
    (
        State::new(
            Core::new(cfg),
            Registry::default_registry().unwrap(),
            outbox.clone(),
        ),
        outbox,
    )
}

fn default_state(tag: &str) -> (State, PathBuf) {
    let outbox = tmp_outbox(tag);
    (
        State::new(
            Core::new(Config::default()),
            Registry::default_registry().unwrap(),
            outbox.clone(),
        ),
        outbox,
    )
}

fn fake_result(title: &str, url: &str, engine: &str, score: f64) -> ScoredResult {
    ScoredResult {
        title: title.to_string(),
        url: url.to_string(),
        engines: vec![engine.to_string()],
        score,
        merged_from: vec![url.to_string()],
        explain: Some(ScoreBreakdown {
            position: 1.0,
            relevance: 2.0,
            agreement: 0.0,
            text_match: 0.1,
            freshness: 0.0,
            spam: 0.0,
            page_factor: 1.0,
            authority: 0.0,
            language: 0.5,
            total: score,
        }),
    }
}

fn seed(state: &State, results: Vec<ScoredResult>) -> String {
    let args = SearchArgs {
        query: "seed query".to_string(),
        ..Default::default()
    };
    state.open_session_with_results(&args, results).unwrap()
}

#[test]
fn tool_definitions_shape_for_all_nine() {
    let tools = tool_definitions();
    assert_eq!(tools.len(), 9);
    let mut names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "candidate_emit",
            "engines_status",
            "result_inspect",
            "search",
            "session_close",
            "session_open",
            "session_page",
            "session_refine",
            "sources_list"
        ]
    );
    for t in &tools {
        let input = serde_json::to_value(&t.input_schema).unwrap();
        assert_eq!(input["type"], "object", "{} inputSchema type", t.name);
        assert!(
            input.get("properties").is_some(),
            "{} missing properties",
            t.name
        );
        assert!(t.output_schema.is_some(), "{} missing outputSchema", t.name);
        let ann = t
            .annotations
            .as_ref()
            .unwrap_or_else(|| panic!("{} unannotated", t.name));
        assert!(
            ann.read_only_hint.is_some(),
            "{} missing readOnlyHint",
            t.name
        );
        assert!(
            ann.destructive_hint.is_some(),
            "{} missing destructiveHint",
            t.name
        );
        assert!(
            ann.idempotent_hint.is_some(),
            "{} missing idempotentHint",
            t.name
        );
    }
    // Declared access: only session_close and candidate_emit write.
    for t in &tools {
        let ann = t.annotations.as_ref().unwrap();
        let expect_write = matches!(t.name.as_ref(), "session_close" | "candidate_emit");
        assert_eq!(
            ann.read_only_hint,
            Some(!expect_write),
            "{} readOnlyHint",
            t.name
        );
    }
}

#[test]
fn session_lifecycle_open_page_refine_inspect_emit_close() {
    let (state, outbox) = empty_state("lifecycle");
    // Open through dispatch (empty-engine core: no network).
    let opened = dispatch(&state, "session_open", &json!({"query": "alpha"})).unwrap();
    let sid = opened["session_id"].as_str().unwrap().to_string();
    assert_eq!(opened["total"], 0);
    assert_eq!(opened["turn"], 1);
    // Seed a second session with results for page/inspect/emit.
    let seeded = seed(
        &state,
        vec![
            fake_result("One", "https://danbooru.donmai.us/posts/1", "danbooru", 3.5),
            fake_result("Two", "https://example.com/2", "itch-rss", 2.5),
            fake_result("Three", "https://example.com/3", "itch-rss", 1.5),
        ],
    );
    let page = dispatch(
        &state,
        "session_page",
        &json!({"session_id": seeded, "offset": 1, "limit": 1}),
    )
    .unwrap();
    assert_eq!(page["total"], 3);
    assert_eq!(page["returned"], 1);
    assert_eq!(page["results"][0]["title"], "Two");
    assert_eq!(page["results"][0]["result_ref"], "1");
    // Refine replaces the set and increments the turn (empty core
    // returns no results).
    let refined = dispatch(
        &state,
        "session_refine",
        &json!({"session_id": seeded, "query": "beta"}),
    )
    .unwrap();
    assert_eq!(refined["turn"], 2);
    assert_eq!(refined["total"], 0);
    // Inspect + emit on a fresh seeded session.
    let seeded2 = seed(
        &state,
        vec![fake_result(
            "One",
            "https://danbooru.donmai.us/posts/1",
            "danbooru",
            3.5,
        )],
    );
    let inspected = dispatch(
        &state,
        "result_inspect",
        &json!({"session_id": seeded2, "result_ref": "0"}),
    )
    .unwrap();
    assert_eq!(inspected["title"], "One");
    assert_eq!(inspected["breakdown"]["total"], 3.5);
    assert_eq!(inspected["source"]["id"], "danbooru");
    assert_eq!(inspected["source_gates"], json!(["section3-screen"]));
    let emitted = dispatch(
        &state,
        "candidate_emit",
        &json!({"session_id": seeded2, "result_ref": "0", "artefact_class": "media", "note": "n"}),
    )
    .unwrap();
    assert_eq!(emitted["outbox_path"], outbox.to_string_lossy().as_ref());
    let closed = dispatch(&state, "session_close", &json!({"session_id": sid})).unwrap();
    assert_eq!(closed["closed"], true);
}

#[test]
fn paging_bounds_and_totals() {
    let (state, _outbox) = empty_state("paging");
    let results: Vec<ScoredResult> = (0..5)
        .map(|i| fake_result(&format!("R{i}"), "https://example.com/x", "itch-rss", 1.0))
        .collect();
    let sid = seed(&state, results);
    let page = dispatch(
        &state,
        "session_page",
        &json!({"session_id": sid, "offset": 3, "limit": 25}),
    )
    .unwrap();
    assert_eq!(page["total"], 5);
    assert_eq!(page["returned"], 2);
    let beyond = dispatch(
        &state,
        "session_page",
        &json!({"session_id": sid, "offset": 9}),
    )
    .unwrap();
    assert_eq!(beyond["returned"], 0);
    assert_eq!(beyond["total"], 5);
}

#[test]
fn emit_happy_path_writes_one_wellformed_line() {
    let (state, outbox) = empty_state("emit");
    let sid = seed(
        &state,
        vec![fake_result(
            "One",
            "https://danbooru.donmai.us/posts/1",
            "danbooru",
            3.5,
        )],
    );
    let emitted = dispatch(
        &state,
        "candidate_emit",
        &json!({"session_id": sid, "result_ref": "0", "artefact_class": "media"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&outbox).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1);
    let record: CandidateRecord = serde_json::from_str(lines[0]).unwrap();
    record.validate().unwrap();
    assert_eq!(record.schema, "estate-candidate/1");
    assert_eq!(
        record.candidate_id,
        emitted["candidate_id"].as_str().unwrap()
    );
    assert_eq!(record.triage.by, "agent");
    assert_eq!(format!("{:?}", record.triage.state), "Shortlisted");
    assert_eq!(format!("{:?}", record.content_label), "Nsfw");
    assert_eq!(record.source.registry_id, "danbooru");
    assert_eq!(record.provenance.query, "seed query");
    assert_eq!(record.provenance.rank, 1);
}

#[test]
fn sources_list_and_filters() {
    let (state, _outbox) = default_state("sources");
    let all = dispatch(&state, "sources_list", &json!({})).unwrap();
    assert!(all["returned"].as_u64().unwrap() >= 8);
    let nsfw = dispatch(&state, "sources_list", &json!({"label": "nsfw"})).unwrap();
    assert!(nsfw["returned"].as_u64().unwrap() >= 1);
    for e in nsfw["entries"].as_array().unwrap() {
        assert_eq!(e["label"], "nsfw");
    }
    let games = dispatch(&state, "sources_list", &json!({"artefact_class": "game"})).unwrap();
    assert!(games["returned"].as_u64().unwrap() >= 1);
    for e in games["entries"].as_array().unwrap() {
        assert!(
            e["artefact_classes"]
                .as_array()
                .unwrap()
                .contains(&json!("game"))
        );
    }
}

#[test]
fn engines_status_reports_config_engines() {
    let (state, _outbox) = default_state("engines");
    let out = dispatch(&state, "engines_status", &json!({})).unwrap();
    assert!(out["returned"].as_u64().unwrap() >= 4);
    for e in out["engines"].as_array().unwrap() {
        assert_eq!(e["state"], "available");
        assert!(e.get("judgement").is_some());
        assert!(e.get("enabled").is_some());
    }
}

#[test]
fn search_oneshot_empty_core() {
    let (state, _outbox) = empty_state("search");
    let out = dispatch(&state, "search", &json!({"query": "anything", "limit": 5})).unwrap();
    assert_eq!(out["returned"], 0);
    assert_eq!(out["deadline_hit"], false);
    assert_eq!(out["suspended_engines"], json!([]));
}

#[test]
fn session_close_is_idempotent_for_known_ids() {
    let (state, _outbox) = empty_state("close");
    let sid = seed(&state, vec![]);
    let first = dispatch(&state, "session_close", &json!({"session_id": sid})).unwrap();
    assert_eq!(first["already_closed"], false);
    let second = dispatch(&state, "session_close", &json!({"session_id": sid})).unwrap();
    assert_eq!(second["closed"], true);
    assert_eq!(second["already_closed"], true);
}
