//! Registry adversarial tests: every malformed shape is a LOAD ERROR (§5.1).
use edging::registry::{CandidateRecord, Registry};

fn entry(extra: &str) -> String {
    format!(
        r#"
[[source]]
id = "x-one"
name = "X"
base = "https://x.example"
artefact_classes = ["tool"]
discovery = "api"
route = "api route"
label = "nsfw"
gates = []
default_enabled = true
{extra}
"#
    )
}

#[test]
fn unknown_fields_are_load_errors() {
    assert!(Registry::from_toml(&entry("surprise = 1")).is_err());
}

#[test]
fn duplicate_ids_are_load_errors() {
    let text = format!("{}\n{}", entry(""), entry(""));
    assert!(Registry::from_toml(&text).is_err());
}

#[test]
fn unlabelled_entries_are_load_errors() {
    let text = r#"
[[source]]
id = "x-one"
name = "X"
base = "https://x.example"
artefact_classes = ["tool"]
discovery = "api"
route = "r"
gates = []
default_enabled = true
"#;
    assert!(
        Registry::from_toml(text).is_err(),
        "missing label must fail"
    );
}

#[test]
fn bad_ids_and_empty_classes_are_load_errors() {
    assert!(Registry::from_toml(&entry("").replace("x-one", "Not Kebab!")).is_err());
    assert!(Registry::from_toml(&entry("").replace("[\"tool\"]", "[]")).is_err());
}

#[test]
fn both_entries_without_labelling_gate_are_load_errors() {
    let text = entry("").replace("\"nsfw\"", "\"both\"");
    assert!(Registry::from_toml(&text).is_err());
    let gated = text.replace("gates = []", "gates = [\"section3-screen\"]");
    assert!(Registry::from_toml(&gated).is_ok());
}

#[test]
fn candidate_wrong_schema_and_handed_off_are_rejected() {
    let base = r#"{
      "candidate_id": "01JTEST", "schema": "estate-candidate/1",
      "discovered_at": "2026-12-20T08:30:00-08:00",
      "finder": {"tool": "edging", "version": "0.1.0", "org": "ntranch"},
      "source": {"registry_id": "danbooru", "name": "Danbooru", "base": "https://danbooru.donmai.us"},
      "title": "t", "url": "https://example.com/x",
      "artefact_class": "media", "content_label": "nsfw",
      "licence_as_found": {"status": "absent"},
      "provenance": {"query": "q", "engines": [], "rank": 1, "score": 1.5},
      "triage": {"state": "new", "by": "operator"},
      "handoff": {"pipeline": "nsfw-intake", "gates": []}
    }"#;
    let wrong = base.replace("estate-candidate/1", "estate-candidate/99");
    let c: CandidateRecord = serde_json::from_str(&wrong).unwrap();
    assert!(c.validate().is_err());
    let handed = base.replace("\"new\"", "\"handed-off\"");
    let c: CandidateRecord = serde_json::from_str(&handed).unwrap();
    assert!(c.validate().is_err(), "finder must not emit handed-off");
    let wrong_org = base.replace("\"ntranch\"", "\"qompassai\"");
    let c: CandidateRecord = serde_json::from_str(&wrong_org).unwrap();
    assert!(c.validate().is_err());
}
