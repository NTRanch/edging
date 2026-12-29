//! Adversarial tests (refusals, bounds, malformed input).
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use saguri_core::config::Config;
use saguri_core::engine::Core;
use saguri_core::{ScoreBreakdown, ScoredResult};
use saguri_mcp::{MAX_SESSIONS, SearchArgs, State, dispatch};
use saguri_registry::Registry;
use serde_json::json;

fn tmp_outbox(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir()
        .join(format!(
            "saguri-mcp-adv-{tag}-{}-{nanos}",
            std::process::id()
        ))
        .join("candidates.jsonl")
}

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

fn fake_result() -> ScoredResult {
    ScoredResult {
        title: "One".to_string(),
        url: "https://danbooru.donmai.us/posts/1".to_string(),
        engines: vec!["danbooru".to_string()],
        score: 1.0,
        merged_from: Vec::new(),
        explain: Some(ScoreBreakdown {
            position: 1.0,
            relevance: 0.0,
            agreement: 0.0,
            text_match: 0.0,
            freshness: 0.0,
            spam: 0.0,
            page_factor: 1.0,
            authority: 0.0,
            language: 0.5,
            total: 1.0,
        }),
    }
}

fn seed(state: &State) -> String {
    let args = SearchArgs {
        query: "seed query".to_string(),
        ..Default::default()
    };
    state
        .open_session_with_results(&args, vec![fake_result()])
        .unwrap()
}

#[test]
fn oversized_query_is_a_params_failure() {
    let (state, _o) = empty_state("bigq");
    let big = "x".repeat(513);
    let err = dispatch(&state, "search", &json!({"query": big})).unwrap_err();
    assert!(
        err.is_params,
        "oversized query must be a params failure: {err:?}"
    );
    let blank = dispatch(&state, "search", &json!({"query": "   "})).unwrap_err();
    assert!(blank.is_params);
}

#[test]
fn limit_out_of_range_is_a_params_failure() {
    let (state, _o) = empty_state("limit");
    for bad in [json!(0), json!(26), json!(-1), json!("ten")] {
        let err = dispatch(&state, "search", &json!({"query": "q", "limit": bad})).unwrap_err();
        assert!(err.is_params, "limit must be a params failure: {err:?}");
    }
}

#[test]
fn unknown_session_is_an_execution_error() {
    let (state, _o) = empty_state("unknown");
    let err = dispatch(&state, "session_page", &json!({"session_id": "no-such"})).unwrap_err();
    assert!(!err.is_params);
    assert_eq!(err.code, "SAGURI-SESSION-UNKNOWN");
    let err = dispatch(&state, "session_close", &json!({"session_id": "no-such"})).unwrap_err();
    assert_eq!(err.code, "SAGURI-SESSION-UNKNOWN");
}

#[test]
fn expired_session_is_an_execution_error() {
    let outbox = tmp_outbox("expired");
    let cfg = Config {
        engines: Vec::new(),
        ..Default::default()
    };
    let state = State::with_ttl(
        Core::new(cfg),
        Registry::default_registry().unwrap(),
        outbox,
        Duration::ZERO,
    );
    let sid = seed(&state);
    // Any measurable elapsed time exceeds a zero TTL.
    std::thread::sleep(Duration::from_millis(2));
    let err = dispatch(&state, "session_page", &json!({"session_id": sid})).unwrap_err();
    assert!(!err.is_params);
    assert_eq!(err.code, "SAGURI-SESSION-EXPIRED");
}

#[test]
fn ninth_concurrent_session_is_refused() {
    let (state, _o) = empty_state("cap");
    for _ in 0..MAX_SESSIONS {
        seed(&state);
    }
    let args = SearchArgs {
        query: "one too many".to_string(),
        ..Default::default()
    };
    let err = state.open_session_with_results(&args, vec![]).unwrap_err();
    assert!(!err.is_params);
    assert_eq!(err.code, "SAGURI-SESSION-CAP");
}

#[test]
fn emit_with_refused_classification_writes_zero_bytes() {
    let (state, outbox) = empty_state("refused");
    let sid = seed(&state);
    let err = dispatch(
        &state,
        "candidate_emit",
        &json!({"session_id": sid, "result_ref": "0", "artefact_class": "not-a-class"}),
    )
    .unwrap_err();
    assert!(!err.is_params);
    assert_eq!(err.code, "SAGURI-EMIT-REFUSED");
    // Zero bytes: the outbox file was never created.
    assert!(!outbox.exists(), "refused emit must not create the outbox");
}

#[test]
fn emit_from_a_closed_session_writes_nothing() {
    let (state, outbox) = empty_state("closedemit");
    let sid = seed(&state);
    dispatch(&state, "session_close", &json!({"session_id": sid})).unwrap();
    let err = dispatch(
        &state,
        "candidate_emit",
        &json!({"session_id": sid, "result_ref": "0", "artefact_class": "media"}),
    )
    .unwrap_err();
    assert_eq!(err.code, "SAGURI-SESSION-UNKNOWN");
    assert!(
        !outbox.exists(),
        "emit from a closed session must not write"
    );
}

#[test]
fn malformed_inputs_never_panic() {
    let (state, _o) = empty_state("malformed");
    let sid = seed(&state);
    let cases = [
        ("search", json!({"query": 123})),
        ("search", json!({})),
        ("search", json!({"query": "q", "mode": "sideways"})),
        ("search", json!({"query": "q", "profile": "mega"})),
        ("search", json!({"query": "q", "category": "Bad Category!"})),
        ("session_page", json!({"session_id": 42})),
        ("session_page", json!({"session_id": sid, "offset": -1})),
        (
            "result_inspect",
            json!({"session_id": sid, "result_ref": "abc"}),
        ),
        ("sources_list", json!({"label": "purple"})),
        ("sources_list", json!({"artefact_class": "starship"})),
        (
            "candidate_emit",
            json!({"session_id": sid, "result_ref": "0"}),
        ),
        ("no_such_tool", json!({})),
    ];
    for (name, args) in cases {
        assert!(
            dispatch(&state, name, &args).is_err(),
            "{name} {args} must fail cleanly"
        );
    }
    // Out-of-range result_ref is an execution error, not a panic.
    let err = dispatch(
        &state,
        "result_inspect",
        &json!({"session_id": sid, "result_ref": "99"}),
    )
    .unwrap_err();
    assert_eq!(err.code, "SAGURI-RESULT-UNKNOWN");
    // Non-object arguments are a params failure.
    let err = dispatch(&state, "search", &json!("just a string")).unwrap_err();
    assert!(err.is_params);
}
