//! edging-mcp: the MCP surface over edging-core + edging-registry.
//!
//! One domain (DESIGN-EDGING §1): NSFW source-material discovery and
//! triage for NTRanch. Nine tools over one `edging_core::Core` plus a
//! bounded session table. This module is the transport-free core of
//! the server: `dispatch` takes a tool name and a JSON argument
//! object and returns a JSON payload or a typed [`Failure`], so the
//! same surface is testable without a protocol client. The rmcp
//! handler lives in `server.rs`; the binary in `main.rs`.
//!
//! Error split (Tiger Style Rule 6, DESIGN-EDGING §3): malformed
//! input (wrong types, missing required fields, values outside the
//! schema bounds) is a params failure — the handler maps it to a
//! protocol error. Execution failure (unknown/expired session, cap
//! reached, emit refusal, outbox I/O) returns a [`Failure`] with
//! `is_params == false` and a stable `code`; the handler maps it to
//! an `isError` tool result carrying that code. Nothing here panics
//! on caller input.

pub mod server;

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use edging_core::ScoredResult;
use edging_core::config::{Config, Mode, Profile};
use edging_core::engine::Core;
use edging_registry::{
    ArtefactClass, CandidateRecord, CandidateSource, ContentLabel, FinderInfo, Handoff, Label,
    LicenceAsFound, LicenceStatus, Provenance, Registry, SourceEntry, Triage, TriageState,
};
use serde_json::{Value, json};

pub const MAX_SESSIONS: usize = 8;
pub const MAX_RESULTS_PER_SESSION: usize = 100;
pub const SESSION_TTL: Duration = Duration::from_secs(30 * 60);
pub const MAX_QUERY_CHARS: usize = 512;
pub const DEFAULT_LIMIT: usize = 10;
pub const MAX_LIMIT: usize = 25;
const MAX_TOMBSTONES: usize = 1024;

/// A typed tool failure. `is_params` selects the protocol-error
/// mapping; otherwise `code` is the stable execution-error code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
    pub is_params: bool,
}

impl Failure {
    fn params(message: impl Into<String>) -> Self {
        Self {
            code: "EDGING-PARAMS",
            message: message.into(),
            is_params: true,
        }
    }
    fn exec(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            is_params: false,
        }
    }
}

/// The search-shaped arguments shared by `search`, `session_open`,
/// and `session_refine`.
#[derive(Debug, Clone)]
pub struct SearchArgs {
    pub query: String,
    pub mode: Mode,
    pub profile: Profile,
    pub category: Option<String>,
    pub limit: usize,
    pub explain: bool,
}

impl Default for SearchArgs {
    fn default() -> Self {
        Self {
            query: String::new(),
            mode: Mode::Hybrid,
            profile: Profile::Standard,
            category: None,
            limit: DEFAULT_LIMIT,
            explain: false,
        }
    }
}

struct Session {
    query: String,
    args: SearchArgs,
    results: Vec<ScoredResult>,
    total_available: usize,
    turn: u32,
    last_access: Instant,
}

struct Inner {
    core: Core,
    registry: Registry,
    sessions: HashMap<String, Session>,
    closed: HashSet<String>,
    closed_order: Vec<String>,
    outbox: PathBuf,
    ttl: Duration,
}

/// Server state shared by the rmcp handler (behind an `Arc`).
pub struct State {
    inner: Mutex<Inner>,
}

impl State {
    pub fn new(core: Core, registry: Registry, outbox: PathBuf) -> Self {
        Self::with_ttl(core, registry, outbox, SESSION_TTL)
    }

    pub fn with_ttl(core: Core, registry: Registry, outbox: PathBuf, ttl: Duration) -> Self {
        Self {
            inner: Mutex::new(Inner {
                core,
                registry,
                sessions: HashMap::new(),
                closed: HashSet::new(),
                closed_order: Vec::new(),
                outbox,
                ttl,
            }),
        }
    }

    /// Store a finished result set as a session, enforcing the
    /// session cap and the per-session result cap. Used by the
    /// search-bearing tools after a core search, and by tests to
    /// seed a session without a network search.
    pub fn open_session_with_results(
        &self,
        args: &SearchArgs,
        results: Vec<ScoredResult>,
    ) -> Result<String, Failure> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.purge_expired();
        if inner.sessions.len() >= MAX_SESSIONS {
            return Err(Failure::exec(
                "EDGING-SESSION-CAP",
                format!("session cap reached: at most {MAX_SESSIONS} concurrent sessions"),
            ));
        }
        let total_available = results.len();
        let stored: Vec<ScoredResult> = results.into_iter().take(MAX_RESULTS_PER_SESSION).collect();
        let id = new_uuid();
        inner.sessions.insert(
            id.clone(),
            Session {
                query: args.query.clone(),
                args: args.clone(),
                results: stored,
                total_available,
                turn: 1,
                last_access: Instant::now(),
            },
        );
        Ok(id)
    }
}

impl Inner {
    fn purge_expired(&mut self) {
        let ttl = self.ttl;
        self.sessions.retain(|_, s| s.last_access.elapsed() <= ttl);
    }

    /// Fetch a live session, distinguishing never-existed (or
    /// already-closed) ids from expired ones.
    fn session_mut(&mut self, id: &str) -> Result<&mut Session, Failure> {
        match self.sessions.get(id) {
            None => Err(Failure::exec(
                "EDGING-SESSION-UNKNOWN",
                format!("unknown session: {id}"),
            )),
            Some(s) if s.last_access.elapsed() > self.ttl => {
                self.sessions.remove(id);
                Err(Failure::exec(
                    "EDGING-SESSION-EXPIRED",
                    format!("session expired after 30 idle minutes: {id}"),
                ))
            }
            Some(_) => Ok(self.sessions.get_mut(id).expect("session checked present")),
        }
    }
}

// ---------------------------------------------------------------------------
// Argument parsing (params failures: malformed input, never a panic)

fn req_str(args: &Value, key: &str) -> Result<String, Failure> {
    match args.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(Failure::params(format!("{key} must be a string"))),
        None => Err(Failure::params(format!("{key} is required"))),
    }
}

fn opt_str(args: &Value, key: &str) -> Result<Option<String>, Failure> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(Failure::params(format!("{key} must be a string"))),
    }
}

fn opt_bool(args: &Value, key: &str, default: bool) -> Result<bool, Failure> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(Failure::params(format!("{key} must be a boolean"))),
    }
}

fn opt_limit(args: &Value, default: usize) -> Result<usize, Failure> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => {
            let v = n
                .as_u64()
                .ok_or_else(|| Failure::params("limit must be an integer in 1..=25"))?;
            if v == 0 || v > MAX_LIMIT as u64 {
                return Err(Failure::params("limit must be in 1..=25"));
            }
            Ok(v as usize)
        }
        Some(_) => Err(Failure::params("limit must be an integer in 1..=25")),
    }
}

fn parse_search_args(args: &Value, base: Option<&SearchArgs>) -> Result<SearchArgs, Failure> {
    let mut out = base.cloned().unwrap_or_default();
    if base.is_none() || args.get("query").is_some() {
        out.query = req_str(args, "query")?;
    }
    if out.query.trim().is_empty() {
        return Err(Failure::params("query must be non-empty"));
    }
    if out.query.chars().count() > MAX_QUERY_CHARS {
        return Err(Failure::params(format!(
            "query exceeds {MAX_QUERY_CHARS} chars"
        )));
    }
    if let Some(m) = opt_str(args, "mode")? {
        out.mode = match m.as_str() {
            "hybrid" => Mode::Hybrid,
            "local_first" => Mode::LocalFirst,
            "local_only" => Mode::LocalOnly,
            "external_only" => Mode::ExternalOnly,
            _ => return Err(Failure::params(format!("unknown mode: {m}"))),
        };
    }
    if let Some(p) = opt_str(args, "profile")? {
        out.profile = match p.as_str() {
            "standard" => Profile::Standard,
            "local" => Profile::Local,
            "full" => Profile::Full,
            _ => return Err(Failure::params(format!("unknown profile: {p}"))),
        };
    }
    if let Some(c) = opt_str(args, "category")? {
        if c.is_empty()
            || !c
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            return Err(Failure::params(format!("invalid category: {c}")));
        }
        out.category = Some(c);
    }
    out.limit = opt_limit(args, out.limit)?;
    out.explain = opt_bool(args, "explain", out.explain)?;
    Ok(out)
}

fn parse_result_ref(args: &Value, total: usize) -> Result<usize, Failure> {
    let idx = match args.get("result_ref") {
        Some(Value::String(s)) => s
            .parse::<usize>()
            .map_err(|_| Failure::params(format!("result_ref is not an index: {s}")))?,
        Some(Value::Number(n)) => n
            .as_u64()
            .ok_or_else(|| Failure::params("result_ref must be an index string"))?
            as usize,
        Some(_) => return Err(Failure::params("result_ref must be an index string")),
        None => return Err(Failure::params("result_ref is required")),
    };
    if idx >= total {
        return Err(Failure::exec(
            "EDGING-RESULT-UNKNOWN",
            format!("result_ref {idx} out of range: session holds {total} results"),
        ));
    }
    Ok(idx)
}

// ---------------------------------------------------------------------------
// Search + result shaping

fn run_search(inner: &mut Inner, args: &SearchArgs) -> (edging_core::SearchReport, bool) {
    // The core consumes profile for engine enablement; `local_only`
    // is the one mode it can honour exactly (the local profile
    // enables no external engines). Other modes are set on the
    // config the core holds; this build of the core ranks
    // mode-agnostically, which the build record names.
    inner.core.config.profile = if args.mode == Mode::LocalOnly {
        Profile::Local
    } else {
        args.profile
    };
    inner.core.config.mode = args.mode;
    let query = match &args.category {
        Some(c) => format!("{} !{c}", args.query),
        None => args.query.clone(),
    };
    let engines = inner.core.live_engines();
    let deadline_ms = inner.core.config.global_deadline_ms;
    let started = Instant::now();
    // Always explain=true against the core so sessions store the
    // full breakdown that result_inspect promises; the caller's
    // `explain` flag shapes only what search-shaped outputs show.
    let report = inner.core.search_with(&engines, &query, true);
    let deadline_hit = started.elapsed() >= Duration::from_millis(deadline_ms);
    (report, deadline_hit)
}

fn result_json(r: &ScoredResult, idx: usize, explain: bool) -> Value {
    let mut v = json!({
        "result_ref": idx.to_string(),
        "title": r.title,
        "url": r.url,
        "engines": r.engines,
        "score": r.score,
    });
    if explain {
        v["breakdown"] = json!(r.explain);
    }
    v
}

fn page_json(
    session_id: &str,
    results: &[ScoredResult],
    offset: usize,
    limit: usize,
    explain: bool,
) -> Value {
    let total = results.len();
    let slice: &[ScoredResult] = if offset >= total {
        &[]
    } else {
        &results[offset..(offset + limit).min(total)]
    };
    json!({
        "session_id": session_id,
        "total": total,
        "offset": offset,
        "returned": slice.len(),
        "results": slice.iter().enumerate()
            .map(|(i, r)| result_json(r, offset + i, explain)).collect::<Vec<_>>(),
    })
}

fn suspended_json(report: &edging_core::SearchReport) -> Value {
    json!(
        report
            .suspended
            .iter()
            .map(|s| s.engine.clone())
            .collect::<Vec<_>>()
    )
}

/// Match a result to its registry source: by engine name first,
/// then by URL host against the source base.
fn match_source<'r>(registry: &'r Registry, r: &ScoredResult) -> Option<&'r SourceEntry> {
    for e in &r.engines {
        if let Some(s) = registry.get(e) {
            return Some(s);
        }
    }
    let host = url::Url::parse(&r.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string));
    host.and_then(|h| {
        registry.sources.iter().find(|s| {
            url::Url::parse(&s.base)
                .ok()
                .and_then(|u| {
                    u.host_str()
                        .map(|bh| bh == h || h.ends_with(&format!(".{bh}")))
                })
                .unwrap_or(false)
        })
    })
}

fn source_summary(s: &SourceEntry) -> Value {
    json!({
        "id": s.id,
        "name": s.name,
        "base": s.base,
        "artefact_classes": s.artefact_classes,
        "label": s.label,
        "discovery": s.discovery,
        "default_enabled": s.default_enabled,
        "gates": s.gates,
        "notes": s.notes,
    })
}

// ---------------------------------------------------------------------------
// Tool implementations

fn tool_search(state: &State, args: &Value) -> Result<Value, Failure> {
    let parsed = parse_search_args(args, None)?;
    let mut inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    let (report, deadline_hit) = run_search(&mut inner, &parsed);
    let total = report.results.len();
    let shown: Vec<Value> = report
        .results
        .iter()
        .take(parsed.limit)
        .enumerate()
        .map(|(i, r)| result_json(r, i, parsed.explain))
        .collect();
    Ok(json!({
        "results": shown,
        "suspended_engines": suspended_json(&report),
        "returned": shown.len(),
        "total": total,
        "deadline_hit": deadline_hit,
    }))
}

fn tool_session_open(state: &State, args: &Value) -> Result<Value, Failure> {
    let parsed = parse_search_args(args, None)?;
    let (report, deadline_hit) = {
        let mut inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.purge_expired();
        if inner.sessions.len() >= MAX_SESSIONS {
            return Err(Failure::exec(
                "EDGING-SESSION-CAP",
                format!("session cap reached: at most {MAX_SESSIONS} concurrent sessions"),
            ));
        }
        run_search(&mut inner, &parsed)
    };
    let suspended = suspended_json(&report);
    let total_available = report.results.len();
    let id = state.open_session_with_results(&parsed, report.results)?;
    let inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    let session = inner.sessions.get(&id).expect("session just inserted");
    let mut page = page_json(&id, &session.results, 0, parsed.limit, parsed.explain);
    page["turn"] = json!(session.turn);
    page["total_available"] = json!(total_available);
    page["results_truncated"] = json!(total_available > MAX_RESULTS_PER_SESSION);
    page["suspended_engines"] = suspended;
    page["deadline_hit"] = json!(deadline_hit);
    Ok(page)
}

fn tool_session_page(state: &State, args: &Value) -> Result<Value, Failure> {
    let id = req_str(args, "session_id")?;
    let offset = match args.get("offset") {
        None | Some(Value::Null) => 0usize,
        Some(Value::Number(n)) => n
            .as_u64()
            .ok_or_else(|| Failure::params("offset must be an integer >= 0"))?
            as usize,
        Some(_) => return Err(Failure::params("offset must be an integer >= 0")),
    };
    let limit = opt_limit(args, DEFAULT_LIMIT)?;
    let mut inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    let session = inner.session_mut(&id)?;
    session.last_access = Instant::now();
    Ok(page_json(
        &id,
        &session.results,
        offset,
        limit,
        session.args.explain,
    ))
}

fn tool_session_refine(state: &State, args: &Value) -> Result<Value, Failure> {
    let id = req_str(args, "session_id")?;
    let (parsed, deadline_hit, suspended) = {
        let mut inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
        let base = {
            let s = inner.session_mut(&id)?;
            s.args.clone()
        };
        let parsed = parse_search_args(args, Some(&base))?;
        let (report, deadline_hit) = run_search(&mut inner, &parsed);
        let suspended = suspended_json(&report);
        let total_available = report.results.len();
        let session = inner.session_mut(&id)?;
        session.query = parsed.query.clone();
        session.args = parsed.clone();
        session.total_available = total_available;
        session.results = report
            .results
            .into_iter()
            .take(MAX_RESULTS_PER_SESSION)
            .collect();
        session.turn += 1;
        session.last_access = Instant::now();
        (parsed, deadline_hit, suspended)
    };
    let inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    let session = inner.sessions.get(&id).expect("session refined in place");
    let mut page = page_json(&id, &session.results, 0, parsed.limit, parsed.explain);
    page["turn"] = json!(session.turn);
    page["total_available"] = json!(session.total_available);
    page["results_truncated"] = json!(session.total_available > MAX_RESULTS_PER_SESSION);
    page["suspended_engines"] = suspended;
    page["deadline_hit"] = json!(deadline_hit);
    Ok(page)
}

fn tool_session_close(state: &State, args: &Value) -> Result<Value, Failure> {
    let id = req_str(args, "session_id")?;
    let mut inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    if inner.sessions.contains_key(&id) {
        // An expired session errors on close like any other access.
        if inner.sessions[&id].last_access.elapsed() > inner.ttl {
            inner.sessions.remove(&id);
            return Err(Failure::exec(
                "EDGING-SESSION-EXPIRED",
                format!("session expired after 30 idle minutes: {id}"),
            ));
        }
        inner.sessions.remove(&id);
        inner.closed.insert(id.clone());
        inner.closed_order.push(id.clone());
        if inner.closed_order.len() > MAX_TOMBSTONES {
            let old = inner.closed_order.remove(0);
            inner.closed.remove(&old);
        }
        return Ok(json!({"session_id": id, "closed": true, "already_closed": false}));
    }
    if inner.closed.contains(&id) {
        return Ok(json!({"session_id": id, "closed": true, "already_closed": true}));
    }
    Err(Failure::exec(
        "EDGING-SESSION-UNKNOWN",
        format!("unknown session: {id}"),
    ))
}

fn tool_result_inspect(state: &State, args: &Value) -> Result<Value, Failure> {
    let id = req_str(args, "session_id")?;
    let mut inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    // Clone the registry handle data we need before borrowing the
    // session mutably: match against a snapshot of sources.
    let sources = inner.registry.sources.clone();
    let session = inner.session_mut(&id)?;
    session.last_access = Instant::now();
    let idx = parse_result_ref(args, session.results.len())?;
    let r = session.results[idx].clone();
    let registry = Registry { sources };
    let source = match_source(&registry, &r);
    Ok(json!({
        "session_id": id,
        "result_ref": idx.to_string(),
        "title": r.title,
        "url": r.url,
        "engines": r.engines,
        "merged_from": r.merged_from,
        "score": r.score,
        "breakdown": r.explain,
        "source": source.map(source_summary),
        "source_gates": source.map(|s| json!(s.gates)).unwrap_or_else(|| json!([])),
    }))
}

fn tool_sources_list(state: &State, args: &Value) -> Result<Value, Failure> {
    let label_filter = match opt_str(args, "label")? {
        Some(s) => Some(
            serde_json::from_value::<Label>(Value::String(s.clone()))
                .map_err(|_| Failure::params(format!("unknown label: {s}")))?,
        ),
        None => None,
    };
    let class_filter = match opt_str(args, "artefact_class")? {
        Some(s) => Some(
            serde_json::from_value::<ArtefactClass>(Value::String(s.clone()))
                .map_err(|_| Failure::params(format!("unknown artefact_class: {s}")))?,
        ),
        None => None,
    };
    let inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    let entries: Vec<Value> = inner
        .registry
        .sources
        .iter()
        .filter(|s| label_filter.is_none_or(|l| s.label == l))
        .filter(|s| class_filter.is_none_or(|c| s.artefact_classes.contains(&c)))
        .map(|s| {
            json!({
                "id": s.id, "name": s.name, "base": s.base,
                "artefact_classes": s.artefact_classes, "label": s.label,
                "discovery": s.discovery, "default_enabled": s.default_enabled,
                "gates": s.gates,
            })
        })
        .collect();
    Ok(
        json!({"entries": entries, "returned": entries.len(), "total": inner.registry.sources.len()}),
    )
}

fn tool_engines_status(state: &State, _args: &Value) -> Result<Value, Failure> {
    let inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    let engines: Vec<Value> = inner
        .core
        .config
        .engines
        .iter()
        .map(|e| {
            let enabled = inner.core.config.engine_enabled(e);
            let suspension = inner.core.health.get(&e.name).and_then(|h| h.suspension());
            let judgement = match e.audit.judgement {
                edging_core::config::Judgement::Permitted => "permitted",
                edging_core::config::Judgement::Unconfirmed => "unconfirmed",
                edging_core::config::Judgement::Restricted => "restricted",
            };
            let (st, reason, resume) = match &suspension {
                Some((reason, remain)) => (
                    if reason.contains("circuit") {
                        "circuit-open"
                    } else {
                        "suspended"
                    },
                    json!(reason),
                    json!(remain),
                ),
                None => ("available", Value::Null, Value::Null),
            };
            json!({
                "name": e.name,
                "enabled": enabled,
                "judgement": judgement,
                "state": st,
                "suspended_reason": reason,
                "suspended_until_secs": resume,
            })
        })
        .collect();
    Ok(json!({"engines": engines, "returned": engines.len()}))
}

/// Build, validate, and append one candidate record. Validation
/// happens before the outbox is touched, so a refusal writes zero
/// bytes (no directory creation, no partial line).
fn emit_record(inner: &Inner, record: &CandidateRecord) -> Result<PathBuf, Failure> {
    record.validate().map_err(|e| {
        Failure::exec(
            "EDGING-EMIT-REFUSED",
            format!("registry validator refused candidate: {e}"),
        )
    })?;
    let line = serde_json::to_string(record)
        .map_err(|e| Failure::exec("EDGING-OUTBOX-IO", format!("serialise candidate: {e}")))?;
    if let Some(parent) = inner.outbox.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Failure::exec("EDGING-OUTBOX-IO", format!("create outbox dir: {e}")))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&inner.outbox)
        .map_err(|e| Failure::exec("EDGING-OUTBOX-IO", format!("open outbox: {e}")))?;
    file.write_all(line.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .map_err(|e| Failure::exec("EDGING-OUTBOX-IO", format!("append candidate: {e}")))?;
    Ok(inner.outbox.clone())
}

fn tool_candidate_emit(state: &State, args: &Value) -> Result<Value, Failure> {
    let id = req_str(args, "session_id")?;
    let class_str = req_str(args, "artefact_class")?;
    let artefact_class: ArtefactClass = serde_json::from_value(Value::String(class_str.clone()))
        .map_err(|_| {
            Failure::exec(
                "EDGING-EMIT-REFUSED",
                format!("artefact_class {class_str:?} is not in the closed candidate enum"),
            )
        })?;
    let note = opt_str(args, "note")?.unwrap_or_default();
    let mut inner = state.inner.lock().unwrap_or_else(|p| p.into_inner());
    let sources = inner.registry.sources.clone();
    let record = {
        let session = inner.session_mut(&id)?;
        session.last_access = Instant::now();
        let idx = parse_result_ref(args, session.results.len())?;
        let r = session.results[idx].clone();
        let registry = Registry {
            sources: sources.clone(),
        };
        let source = match_source(&registry, &r);
        let (source_field, content_label, gates) = match source {
            Some(s) => (
                CandidateSource {
                    registry_id: s.id.clone(),
                    name: s.name.clone(),
                    base: s.base.clone(),
                },
                match s.label {
                    Label::Sfw => ContentLabel::Sfw,
                    Label::Nsfw => ContentLabel::Nsfw,
                    Label::Both => ContentLabel::Both,
                },
                s.gates.clone(),
            ),
            // Undeterminable label: recorded unclassified, which
            // the registry crate treats as nsfw-side in this tree.
            None => (
                CandidateSource {
                    registry_id: "unmatched".to_string(),
                    name: "unmatched result source".to_string(),
                    base: r.url.clone(),
                },
                ContentLabel::Unclassified,
                Vec::new(),
            ),
        };
        CandidateRecord {
            candidate_id: new_uuid(),
            schema: "estate-candidate/1".to_string(),
            discovered_at: now_iso(),
            finder: FinderInfo {
                tool: edging_registry::TOOL.to_string(),
                version: edging_core::VERSION.to_string(),
                org: edging_registry::ORG.to_string(),
            },
            source: source_field,
            title: r.title.clone(),
            url: r.url.clone(),
            artefact_class,
            content_label,
            licence_as_found: LicenceAsFound {
                status: LicenceStatus::Absent,
                name: None,
                evidence: None,
            },
            provenance: Provenance {
                query: session.query.clone(),
                engines: r.engines.clone(),
                rank: idx + 1,
                score: r.score,
                merged_from: r.merged_from.clone(),
            },
            triage: Triage {
                state: TriageState::Shortlisted,
                by: "agent".to_string(),
                note,
            },
            handoff: Handoff {
                pipeline: match content_label {
                    ContentLabel::Sfw => "sfw-intake".to_string(),
                    _ => "nsfw-intake".to_string(),
                },
                gates,
            },
            probe: None,
        }
    };
    let outbox = emit_record(&inner, &record)?;
    Ok(json!({
        "candidate_id": record.candidate_id,
        "outbox_path": outbox.to_string_lossy(),
        "content_label": record.content_label,
        "effective_label": record.effective_label(),
        "schema": record.schema,
    }))
}

/// The single dispatch entry: tool name + argument object to a JSON
/// payload or a typed failure. Unknown tools are params failures.
pub fn dispatch(state: &State, name: &str, args: &Value) -> Result<Value, Failure> {
    if !args.is_object() {
        return Err(Failure::params("tool arguments must be a JSON object"));
    }
    match name {
        "search" => tool_search(state, args),
        "session_open" => tool_session_open(state, args),
        "session_page" => tool_session_page(state, args),
        "session_refine" => tool_session_refine(state, args),
        "session_close" => tool_session_close(state, args),
        "result_inspect" => tool_result_inspect(state, args),
        "sources_list" => tool_sources_list(state, args),
        "engines_status" => tool_engines_status(state, args),
        "candidate_emit" => tool_candidate_emit(state, args),
        other => Err(Failure::params(format!("unknown tool: {other}"))),
    }
}

// ---------------------------------------------------------------------------
// Ids and timestamps (OS RNG; no extra dependencies)

/// UUIDv4 from the OS RNG (`/dev/urandom`), the session/candidate
/// id source. Falls back to a time+pid mix if the RNG is unreadable.
pub fn new_uuid() -> String {
    let mut b = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b));
    if read.is_err() {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
            ^ (std::process::id() as u128) << 64;
        b = seed.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SSZ` (civil conversion
/// from epoch days; no date crate needed for one format).
pub fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{year:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// The default config for a server run: layered core config from
/// the XDG config file when present, else the compiled defaults.
pub fn load_core() -> Result<Core, String> {
    let cfg = Config::load(Some(&edging_core::xdg::config_file()))?;
    Ok(Core::new(cfg))
}

/// The registry for a server run: the XDG override file when
/// present, else the registry crate's validated defaults.
pub fn load_registry() -> Result<Registry, String> {
    let path = edging_core::xdg::registry_file();
    if path.exists() {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        Registry::from_toml(&text).map_err(|e| e.to_string())
    } else {
        Registry::default_registry().map_err(|e| e.to_string())
    }
}
