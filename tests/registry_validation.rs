//! Registry validation tests.
use edging::registry::{CandidateRecord, ContentLabel, Registry};

#[test]
fn default_registry_loads_and_validates() {
    let r = Registry::default_registry().unwrap();
    assert!(r.sources.len() >= 8);
    assert!(r.get("danbooru").is_some());
    assert!(r.get("skills-sh").is_some());
}

#[test]
fn valid_minimal_registry_parses() {
    let text = r#"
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
"#;
    assert!(Registry::from_toml(text).is_ok());
}

#[test]
fn candidate_unclassified_is_nsfw_side_in_edging() {
    let text = r#"{
      "candidate_id": "01JTEST", "schema": "estate-candidate/1",
      "discovered_at": "2026-12-20T08:30:00-08:00",
      "finder": {"tool": "edging", "version": "0.1.0", "org": "ntranch"},
      "source": {"registry_id": "danbooru", "name": "Danbooru", "base": "https://danbooru.donmai.us"},
      "title": "t", "url": "https://example.com/x",
      "artefact_class": "media", "content_label": "unclassified",
      "licence_as_found": {"status": "absent"},
      "provenance": {"query": "q", "engines": ["danbooru"], "rank": 1, "score": 1.5},
      "triage": {"state": "new", "by": "operator"},
      "handoff": {"pipeline": "nsfw-intake", "gates": ["section3-screen"]}
    }"#;
    let c: CandidateRecord = serde_json::from_str(text).unwrap();
    c.validate().unwrap();
    assert_eq!(c.effective_label(), ContentLabel::Nsfw);
}
