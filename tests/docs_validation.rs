//! Leg 4D/5D validation battery (CONTEXT7 ADDENDUM §4): the contract
//! battery on recorded fixtures (shaped from the public API guide), the
//! key/cache/profile proofs, the edging local_first proofs (no hosted
//! call by default), and the local known-truth battery.

use edging::config::Config;
use edging::docs::{
    DocsBackend, DocsError, DocsResponse, DocsService, DocsSource, DocsTransport, LibraryId,
    SnippetKind,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const OVERLAY: &str = r#"
profile = "full"
[[engines]]
name = "context7-hosted"
adapter = "docs"
backend = "hosted"
base_url = "https://docs.example.test"
categories = ["docs"]
timeout_ms = 5000
api_key_env = "EDGING_TEST_DOCS_KEY"
[engines.audit]
fetch_method = "documented public REST API"
terms_source = "https://example.test/terms"
judgement = "permitted"
checked_date = "2026-12-20"
"#;

fn hosted_cfg() -> Config {
    Config::layered(OVERLAY).expect("overlay config")
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("edging-docs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[derive(Default)]
struct FakeTransport {
    routes: Mutex<Vec<(String, DocsResponse)>>,
    calls: Mutex<Vec<(String, Option<String>)>>,
}

impl FakeTransport {
    fn route(&self, pat: &str, resp: DocsResponse) {
        self.routes.lock().unwrap().push((pat.to_string(), resp));
    }
    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
    fn calls(&self) -> Vec<(String, Option<String>)> {
        self.calls.lock().unwrap().clone()
    }
}

impl DocsTransport for FakeTransport {
    fn get(
        &self,
        url: &str,
        bearer: Option<&str>,
        _timeout: std::time::Duration,
    ) -> Result<DocsResponse, DocsError> {
        self.calls
            .lock()
            .unwrap()
            .push((url.to_string(), bearer.map(|s| s.to_string())));
        for (pat, resp) in self.routes.lock().unwrap().iter() {
            if url.contains(pat.as_str()) {
                return Ok(resp.clone());
            }
        }
        Ok(DocsResponse {
            status: 404,
            headers: vec![],
            body: "unrouted".into(),
        })
    }
}

fn resp(status: u16, body: &str) -> DocsResponse {
    DocsResponse {
        status,
        headers: vec![],
        body: body.to_string(),
    }
}

const RESOLVE_BODY: &str = r#"{"results":[
  {"id":"/vercel/next.js","title":"Next.js","description":"The React framework for the web","totalSnippets":4211,"sourceReputation":"High","benchmarkScore":91.4,"versions":["v15.1.8","v14.2.0"]},
  {"id":"/websites/nextjs","title":"Next.js Docs","description":"Documentation site","totalSnippets":900,"sourceReputation":"Medium","benchmarkScore":70.0,"versions":[]}
]}"#;

const CONTEXT_BODY: &str = r#"{
  "codeSnippets":[
    {"codeTitle":"Redirect unauthenticated users","codeDescription":"Middleware guard","codeList":[{"language":"tsx","code":"export function middleware(req) { return redirect('/login'); }"}]}
  ],
  "infoSnippets":[
    {"title":"Authentication","content":"Next.js supports multiple authentication patterns.","breadcrumb":"Docs > Authentication"}
  ]
}"#;

fn hosted_service(fake: &Arc<FakeTransport>, dir: &Path) -> DocsService {
    DocsService::with_dirs(
        hosted_cfg(),
        fake.clone(),
        Some(dir.join("cache")),
        dir.join("index"),
    )
}

#[test]
fn sha256_matches_fips_vectors() {
    assert_eq!(
        edging::docs::sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        edging::docs::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn id_grammar_accepts_documented_forms() {
    let plain = LibraryId::parse("/vercel/next.js").unwrap();
    assert_eq!(plain.base, "vercel/next.js");
    assert_eq!(plain.version, None);
    assert_eq!(plain.base_id(), "/vercel/next.js");

    let path_v = LibraryId::parse("/vercel/next.js/v15.1.8").unwrap();
    assert_eq!(path_v.version.as_deref(), Some("v15.1.8"));
    assert_eq!(path_v.base_id(), "/vercel/next.js");

    let at_v = LibraryId::parse("/vercel/next.js@v15.1.8").unwrap();
    assert_eq!(at_v.version.as_deref(), Some("v15.1.8"));
    assert_eq!(at_v.base_id(), "/vercel/next.js");

    let site = LibraryId::parse("/websites/uploadcare").unwrap();
    assert_eq!(site.base_id(), "/websites/uploadcare");
    let txt = LibraryId::parse("/llmstxt/example.com").unwrap();
    assert_eq!(txt.base_id(), "/llmstxt/example.com");
}

#[test]
fn resolve_fixture_parses_with_hosted_signals() {
    let dir = tmpdir("resolve");
    let fake = Arc::new(FakeTransport::default());
    fake.route("/api/v2/libs/search", resp(200, RESOLVE_BODY));
    let mut svc = hosted_service(&fake, &dir);
    let hits = svc.resolve("next.js", "setup ssr", None).unwrap();
    assert_eq!(hits.len(), 2);
    let top = &hits[0];
    assert_eq!(top.id, "/vercel/next.js");
    assert_eq!(top.snippets, Some(4211));
    assert_eq!(top.reputation.as_deref(), Some("High"));
    assert_eq!(top.benchmark, Some(91.4));
    assert_eq!(top.versions, vec!["v15.1.8", "v14.2.0"]);
    assert_eq!(top.backend, "hosted");
}

#[test]
fn context_fixture_parses_both_snippet_kinds() {
    let dir = tmpdir("context");
    let fake = Arc::new(FakeTransport::default());
    fake.route("/api/v2/context", resp(200, CONTEXT_BODY));
    let mut svc = hosted_service(&fake, &dir);
    let a = svc
        .query_docs(
            "/vercel/next.js",
            "redirect unauthenticated users",
            None,
            None,
        )
        .unwrap();
    assert_eq!(a.backend, "hosted");
    assert_eq!(a.snippets.len(), 2);
    let code = a
        .snippets
        .iter()
        .find(|s| s.kind == SnippetKind::Code)
        .unwrap();
    assert_eq!(code.language.as_deref(), Some("tsx"));
    assert!(code.body.contains("middleware"));
    let info = a
        .snippets
        .iter()
        .find(|s| s.kind == SnippetKind::Info)
        .unwrap();
    assert_eq!(info.breadcrumb.as_deref(), Some("Docs > Authentication"));
    // The fixture states no version: served stays honestly absent.
    assert_eq!(a.served_version, None);
    assert_eq!(a.requested_version, None);
}

#[test]
fn version_fallback_is_reported_not_hidden() {
    let dir = tmpdir("version");
    let fake = Arc::new(FakeTransport::default());
    fake.route(
        "/api/v2/context",
        resp(
            200,
            r#"{"version":{"requested":"v0.0.0","served":"v15.1.8"},"codeSnippets":[],"infoSnippets":[]}"#,
        ),
    );
    let mut svc = hosted_service(&fake, &dir);
    let a = svc
        .query_docs("/vercel/next.js/v0.0.0", "anything", None, None)
        .unwrap();
    assert_eq!(a.requested_version.as_deref(), Some("v0.0.0"));
    assert_eq!(a.served_version.as_deref(), Some("v15.1.8"));
}

#[test]
fn moved_library_redirect_is_followed_and_reported() {
    struct SeqTransport {
        responses: Mutex<VecDeque<DocsResponse>>,
        calls: Mutex<Vec<String>>,
    }
    impl DocsTransport for SeqTransport {
        fn get(
            &self,
            url: &str,
            _b: Option<&str>,
            _t: std::time::Duration,
        ) -> Result<DocsResponse, DocsError> {
            self.calls.lock().unwrap().push(url.to_string());
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .ok_or(DocsError::Transport("sequence exhausted".into()))
        }
    }
    let dir = tmpdir("redirect");
    let seq = Arc::new(SeqTransport {
        responses: Mutex::new(VecDeque::from(vec![
            resp(200, r#"{"redirectTo":"/newco/next.js"}"#),
            resp(200, CONTEXT_BODY),
        ])),
        calls: Mutex::new(vec![]),
    });
    let mut svc = DocsService::with_dirs(
        hosted_cfg(),
        seq.clone(),
        Some(dir.join("cache")),
        dir.join("index"),
    );
    let a = svc
        .query_docs("/vercel/next.js", "auth", None, None)
        .unwrap();
    assert_eq!(a.library_id, "/newco/next.js");
    assert_eq!(a.redirected_from.as_deref(), Some("/vercel/next.js"));
    assert_eq!(seq.calls.lock().unwrap().len(), 2);
}

#[test]
fn error_table_maps_statuses() {
    let cases: Vec<(u16, &str, &str)> = vec![
        (401, "", "auth"),
        (403, "", "forbidden"),
        (422, "bad libraryId", "badrequest"),
        (503, "search_failed", "service"),
        (500, "boom", "http"),
    ];
    for (status, body, tag) in cases {
        let dir = tmpdir(&format!("err{status}"));
        let fake = Arc::new(FakeTransport::default());
        fake.route("/api/v2/libs/search", resp(status, body));
        let mut svc = hosted_service(&fake, &dir);
        let err = svc.resolve("x", "y", None).unwrap_err();
        match tag {
            "auth" => assert!(matches!(err, DocsError::Auth), "{err}"),
            "forbidden" => assert!(matches!(err, DocsError::Forbidden), "{err}"),
            "badrequest" => assert!(matches!(err, DocsError::BadRequest(_)), "{err}"),
            "service" => assert!(matches!(err, DocsError::Service(_)), "{err}"),
            _ => assert!(matches!(err, DocsError::Http(500, _)), "{err}"),
        }
    }
    // 404 with the documented marker is an empty result, not an error.
    let dir = tmpdir("err404empty");
    let fake = Arc::new(FakeTransport::default());
    fake.route(
        "/api/v2/context",
        resp(404, r#"{"error":"no_documentation_found"}"#),
    );
    let mut svc = hosted_service(&fake, &dir);
    let a = svc
        .query_docs("/vercel/next.js", "obscure topic", None, None)
        .unwrap();
    assert!(a.snippets.is_empty());
    // 404 without the marker is NotFound.
    let dir = tmpdir("err404");
    let fake = Arc::new(FakeTransport::default());
    fake.route("/api/v2/context", resp(404, "no such library"));
    let mut svc = hosted_service(&fake, &dir);
    let err = svc
        .query_docs("/vercel/next.js", "q", None, None)
        .unwrap_err();
    assert!(matches!(err, DocsError::NotFound(_)), "{err}");
}

#[test]
fn cache_hit_makes_zero_transport_calls() {
    let dir = tmpdir("cache");
    let fake = Arc::new(FakeTransport::default());
    fake.route("/api/v2/context", resp(200, CONTEXT_BODY));
    let mut svc = hosted_service(&fake, &dir);
    let first = svc
        .query_docs("/vercel/next.js", "auth patterns", None, None)
        .unwrap();
    assert!(!first.from_cache);
    assert_eq!(fake.call_count(), 1);
    let second = svc
        .query_docs("/vercel/next.js", "auth patterns", None, None)
        .unwrap();
    assert!(
        second.from_cache,
        "second identical query must be a cache hit"
    );
    assert_eq!(
        fake.call_count(),
        1,
        "cache hit must make zero transport calls"
    );
}

#[test]
fn key_comes_from_env_only_and_never_touches_disk() {
    const SECRET: &str = "test-secret-value-12345";
    // SAFETY: single-threaded use of this uniquely named variable in
    // this test binary; set before any service reads it.
    unsafe { std::env::set_var("EDGING_TEST_DOCS_KEY", SECRET) };
    let dir = tmpdir("key");
    let fake = Arc::new(FakeTransport::default());
    fake.route("/api/v2/context", resp(200, CONTEXT_BODY));
    let mut svc = hosted_service(&fake, &dir);
    let _ = svc
        .query_docs("/vercel/next.js", "auth", None, None)
        .unwrap();
    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].1.as_deref(),
        Some(SECRET),
        "bearer must be the env value"
    );
    assert!(!calls[0].0.contains(SECRET), "key must never enter the URL");
    // No file under the cache root may contain the key.
    let cache_root = dir.join("cache");
    let mut stack = vec![cache_root.clone()];
    let mut files = 0;
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                files += 1;
                let content = std::fs::read_to_string(&p).unwrap();
                assert!(!content.contains(SECRET), "key leaked into {}", p.display());
            }
        }
    }
    assert!(
        files >= 1,
        "cache must actually have engaged for this proof"
    );
    unsafe { std::env::remove_var("EDGING_TEST_DOCS_KEY") };
}

#[test]
fn inline_key_config_is_refused_at_load() {
    // An unknown literal-key field fails the engine record outright.
    let bad_field = r#"
[[engines]]
name = "context7-hosted"
adapter = "docs"
base_url = "https://docs.example.test"
categories = ["docs"]
api_key = "sk-inline-literal"
[engines.audit]
fetch_method = "documented public REST API"
terms_source = "https://example.test/terms"
judgement = "permitted"
checked_date = "2026-12-20"
"#;
    assert!(Config::layered(bad_field).is_err());
    // A key-shaped value in api_key_env is not an env var name: refused.
    let bad_name = OVERLAY.replace("EDGING_TEST_DOCS_KEY", "sk-live-9f8e7d6c");
    let err = Config::layered(&bad_name).unwrap_err();
    assert!(err.contains("is not an env var name"), "{err}");
}

#[test]
fn hosted_engine_is_profile_gated() {
    let dir = tmpdir("gating");
    let fake = Arc::new(FakeTransport::default());
    let standard = DocsService::with_dirs(
        Config::default(),
        fake.clone(),
        Some(dir.join("c1")),
        dir.join("i1"),
    );
    assert!(
        !standard.hosted_available(),
        "keyed+billed docs engine must be excluded under standard"
    );
    let full = hosted_service(&fake, &dir);
    assert!(
        full.hosted_available(),
        "full profile must admit the docs engine"
    );
}

// ---------- Leg 5D: local index ----------

fn widgets_source(dir: &Path) -> PathBuf {
    let root = dir.join("widgets-src");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("README.md"),
        "# Widgets\n\nWidgets are sprocket-adjacent components. The frobnicate routine aligns the widget before use.\n\n```rust\nfn frobnicate(w: &Widget) { w.align(); }\n```\n",
    )
    .unwrap();
    std::fs::write(
        root.join("guide.md"),
        "# Guide\n\n## Tuning\n\nTuning a widget requires a calibrated spanner and patience.\n",
    )
    .unwrap();
    root
}

fn local_cfg(root: &Path, versions: Vec<String>) -> Config {
    let cfg = Config {
        docs_sources: vec![DocsSource {
            id: "/acme/widgets".into(),
            root: root.to_string_lossy().to_string(),
            label: "sfw".into(),
            versions,
            title: None,
        }],
        ..Default::default()
    };
    cfg.validate().unwrap();
    cfg
}

#[test]
fn local_known_truth_battery() {
    let dir = tmpdir("local");
    let root = widgets_source(&dir);
    let fake = Arc::new(FakeTransport::default());
    let cfg = local_cfg(&root, vec!["2.0.0".into()]);
    let mut svc = DocsService::with_dirs(
        cfg,
        fake.clone(),
        Some(dir.join("cache")),
        dir.join("index"),
    );
    let stats = svc.reindex(None).unwrap();
    assert_eq!(stats.libraries, 1);
    assert!(stats.snippets >= 3, "snippets: {}", stats.snippets);

    let hits = svc
        .resolve("widgets", "frobnicate widget", Some(DocsBackend::Local))
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "/acme/widgets");
    assert_eq!(hits[0].backend, "local");
    assert_eq!(
        hits[0].reputation, None,
        "local results carry no hosted signals"
    );
    assert_eq!(hits[0].benchmark, None);

    let a = svc
        .query_docs(
            "/acme/widgets",
            "frobnicate",
            Some("rust"),
            Some(DocsBackend::Local),
        )
        .unwrap();
    assert_eq!(a.backend, "local");
    assert!(a.indexed_at.is_some(), "local answers carry indexed_at");
    let code = a
        .snippets
        .iter()
        .find(|s| s.kind == SnippetKind::Code)
        .expect("code snippet");
    assert_eq!(code.language.as_deref(), Some("rust"));
    assert!(code.body.contains("frobnicate"));
    let info = a
        .snippets
        .iter()
        .find(|s| s.kind == SnippetKind::Info)
        .expect("info snippet");
    assert!(info.breadcrumb.as_deref().unwrap_or("").contains("Widgets"));
    assert_eq!(
        fake.call_count(),
        0,
        "local backend must make zero transport calls"
    );
}

#[test]
fn local_version_semantics_are_honest() {
    let dir = tmpdir("localver");
    let root = widgets_source(&dir);
    let fake = Arc::new(FakeTransport::default());
    let cfg = local_cfg(&root, vec!["1.0.0".into(), "2.0.0".into()]);
    let mut svc = DocsService::with_dirs(cfg, fake, Some(dir.join("cache")), dir.join("index"));
    svc.reindex(None).unwrap();
    let known = svc
        .query_docs(
            "/acme/widgets/2.0.0",
            "frobnicate",
            None,
            Some(DocsBackend::Local),
        )
        .unwrap();
    assert_eq!(known.served_version.as_deref(), Some("2.0.0"));
    let unknown = svc
        .query_docs(
            "/acme/widgets/9.9.9",
            "frobnicate",
            None,
            Some(DocsBackend::Local),
        )
        .unwrap();
    assert_eq!(unknown.requested_version.as_deref(), Some("9.9.9"));
    assert_eq!(
        unknown.served_version, None,
        "undeclared version is never claimed"
    );
}

#[test]
fn steering_excluded_folder_is_unfindable() {
    let dir = tmpdir("steering");
    let root = dir.join("src");
    std::fs::create_dir_all(root.join("internal")).unwrap();
    std::fs::write(
        root.join("context7.json"),
        r#"{"exclude_folders":["internal"]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("open.md"),
        "# Open\n\nThe public zebra calibration procedure.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("internal").join("secret.md"),
        "# Internal\n\nZEBRAUNIQUESTRING internal calibration notes.\n",
    )
    .unwrap();
    let fake = Arc::new(FakeTransport::default());
    let cfg = local_cfg(&root, vec![]);
    let mut svc = DocsService::with_dirs(cfg, fake, Some(dir.join("cache")), dir.join("index"));
    svc.reindex(None).unwrap();
    let a = svc
        .query_docs(
            "/acme/widgets",
            "ZEBRAUNIQUESTRING",
            None,
            Some(DocsBackend::Local),
        )
        .unwrap();
    assert!(
        a.snippets
            .iter()
            .all(|s| !s.body.contains("ZEBRAUNIQUESTRING")),
        "steering-excluded content must not be indexed"
    );
    let b = svc
        .query_docs(
            "/acme/widgets",
            "zebra calibration",
            None,
            Some(DocsBackend::Local),
        )
        .unwrap();
    assert!(b.snippets.iter().any(|s| s.body.contains("public zebra")));
}

// ---------- Edging routing law: local first, hosted only on an act ----------

#[test]
fn no_hosted_call_by_default_under_standard() {
    let dir = tmpdir("localfirst");
    let root = widgets_source(&dir);
    let fake = Arc::new(FakeTransport::default());
    fake.route("/api/v2/context", resp(200, CONTEXT_BODY));
    fake.route("/api/v2/libs/search", resp(200, RESOLVE_BODY));
    // Standard profile: the keyed hosted engine is not even enabled.
    let mut cfg = local_cfg(&root, vec![]);
    cfg.profile = edging::config::Profile::Standard;
    let mut svc = DocsService::with_dirs(
        cfg,
        fake.clone(),
        Some(dir.join("cache")),
        dir.join("index"),
    );
    svc.reindex(None).unwrap();
    let a = svc
        .query_docs("/acme/widgets", "frobnicate", None, None)
        .unwrap();
    assert_eq!(a.backend, "local");
    assert_eq!(
        fake.call_count(),
        0,
        "default routing must never touch the hosted transport"
    );
    // An explicit hosted choice under standard is refused, not silent.
    let err = svc
        .query_docs(
            "/acme/widgets",
            "frobnicate",
            None,
            Some(DocsBackend::Hosted),
        )
        .unwrap_err();
    assert!(matches!(err, DocsError::NoHostedEngine), "{err}");
    assert_eq!(fake.call_count(), 0);
}

#[test]
fn full_profile_still_answers_locally_first() {
    let dir = tmpdir("fullfirst");
    let root = widgets_source(&dir);
    let fake = Arc::new(FakeTransport::default());
    fake.route("/api/v2/context", resp(200, CONTEXT_BODY));
    let mut cfg = hosted_cfg();
    cfg.docs_sources = vec![DocsSource {
        id: "/acme/widgets".into(),
        root: root.to_string_lossy().to_string(),
        label: "nsfw".into(),
        versions: vec![],
        title: None,
    }];
    cfg.validate().unwrap();
    let mut svc = DocsService::with_dirs(
        cfg,
        fake.clone(),
        Some(dir.join("cache")),
        dir.join("index"),
    );
    svc.reindex(None).unwrap();
    let a = svc
        .query_docs("/acme/widgets", "frobnicate", None, None)
        .unwrap();
    assert_eq!(
        a.backend, "local",
        "local_first: the local index answers before any hosted call"
    );
    assert_eq!(fake.call_count(), 0);
    // The hosted backend is reachable only as an explicit act.
    let h = svc
        .query_docs("/vercel/next.js", "auth", None, Some(DocsBackend::Hosted))
        .unwrap();
    assert_eq!(h.backend, "hosted");
    assert_eq!(fake.call_count(), 1);
}
