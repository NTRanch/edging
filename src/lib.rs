//! edging-core: clean-room metasearch core for NTRanch (DESIGN §3).
//! Designed from RustXNG's *documented behaviour* only (CENSUS §3); no AGPL
//! source was consulted. Original estate code.
//!
//! Ranking formula (§3.4), with all components in `[0, ..]` unless noted:
//!   position   = 1 / (rank + 1)                      (rank is 0-based)
//!   relevance  = W_rel * coverage                    (query-term coverage of
//!                                                     title+snippet, 0..=1)
//!   agreement  = W_agr * (engines_returning - 1)
//!   text_match = W_tm  * title_term_matches          (count of query terms
//!                                                     present in the title)
//!   freshness  = freshness_need ? max(0, 1 - age_days/30) : 0
//!   spam       = declared/heuristic spam score, subtracted
//!   authority  = W_auth * authority_score(domain)    (config map, default 0)
//!   language   = 1.0 if the title's language class matches the query's,
//!                else 0.0 (0.5 when either side is undetermined)
//!   score = (position + relevance + agreement + text_match + freshness
//!            - spam) * page_factor + authority + language

pub mod config;
pub mod docs;
pub mod docs_index;
pub mod engine;
pub mod fetch;
pub mod health;
pub mod mcp;
pub mod query;
pub mod ranking;
pub mod registry;
pub mod skills;
pub mod skillscan;
pub mod xdg;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Identifiable user agent (§3.2). Never spoofed.
pub fn user_agent() -> String {
    format!("edging-core/{VERSION} (+ntranch; contact)")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawResult {
    pub title: String,
    pub url: String,
    pub engine: String,
    /// 0-based rank inside the engine's own result list.
    pub position: usize,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub published_unix: Option<i64>,
    #[serde(default)]
    pub spam: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    pub position: f64,
    pub relevance: f64,
    pub agreement: f64,
    pub text_match: f64,
    pub freshness: f64,
    pub spam: f64,
    pub page_factor: f64,
    pub authority: f64,
    pub language: f64,
    pub total: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredResult {
    pub title: String,
    pub url: String,
    pub engines: Vec<String>,
    pub score: f64,
    #[serde(default)]
    pub merged_from: Vec<String>,
    /// Present only when the caller asked for `explain` (§3.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<ScoreBreakdown>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuspendedInfo {
    pub engine: String,
    pub reason: String,
    pub resume_in_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchReport {
    pub query: String,
    pub results: Vec<ScoredResult>,
    #[serde(default)]
    pub suspended: Vec<SuspendedInfo>,
    #[serde(default)]
    pub engines_queried: Vec<String>,
    #[serde(default)]
    pub engines_failed: Vec<String>,
    pub cache_hit: bool,
}

/// Byte-capped LRU in-process cache (§3.5). TTL default 300 s.
pub struct MemoryCache {
    ttl: Duration,
    max_bytes: usize,
    bytes: usize,
    order: Vec<String>,
    map: HashMap<String, (Instant, usize, SearchReport)>,
}

impl MemoryCache {
    pub fn new(ttl: Duration, max_bytes: usize) -> Self {
        Self {
            ttl,
            max_bytes,
            bytes: 0,
            order: Vec::new(),
            map: HashMap::new(),
        }
    }
    pub fn get(&mut self, key: &str) -> Option<SearchReport> {
        let expired = match self.map.get(key) {
            Some((t, _, _)) => t.elapsed() > self.ttl,
            None => return None,
        };
        if expired {
            self.remove(key);
            return None;
        }
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            let k = self.order.remove(pos);
            self.order.push(k);
        }
        self.map.get(key).map(|(_, _, v)| v.clone())
    }
    pub fn put(&mut self, key: String, value: SearchReport) {
        let size = serde_json::to_string(&value).map(|s| s.len()).unwrap_or(0);
        if size > self.max_bytes {
            return; // oversized entries are never cached
        }
        self.remove(&key);
        while self.bytes + size > self.max_bytes {
            match self.order.first().cloned() {
                Some(oldest) => self.remove(&oldest),
                None => break,
            }
        }
        self.bytes += size;
        self.order.push(key.clone());
        self.map.insert(key, (Instant::now(), size, value));
    }
    fn remove(&mut self, key: &str) {
        if let Some((_, size, _)) = self.map.remove(key) {
            self.bytes = self.bytes.saturating_sub(size);
        }
        self.order.retain(|k| k != key);
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Per-host politeness gate (§3.2): minimum send spacing; cache hits never
/// reach this gate and so never consume a host slot.
#[derive(Default)]
pub struct HostGate {
    last_send: HashMap<String, Instant>,
    spacing: HashMap<String, Duration>,
}

impl HostGate {
    pub fn set_spacing(&mut self, host: &str, spacing: Duration) {
        self.spacing.insert(host.to_string(), spacing);
    }
    /// How long the caller must wait before sending to `host` (0 = now).
    pub fn wait_for(&self, host: &str) -> Duration {
        match (self.spacing.get(host), self.last_send.get(host)) {
            (Some(sp), Some(last)) => sp.saturating_sub(last.elapsed()),
            _ => Duration::ZERO,
        }
    }
    pub fn record_send(&mut self, host: &str) {
        self.last_send.insert(host.to_string(), Instant::now());
    }
}

/// Concurrent-miss coalescing (§3.2): identical in-flight queries share one
/// upstream fan-out. In this synchronous core the coalescing table records
/// the leader's key for the duration of a search; followers consult the
/// cache the leader populates.
#[derive(Default)]
pub struct Coalescer {
    in_flight: HashSetPad,
}
#[derive(Default)]
struct HashSetPad(std::collections::HashSet<String>);
impl Coalescer {
    pub fn try_lead(&mut self, key: &str) -> bool {
        self.in_flight.0.insert(key.to_string())
    }
    pub fn finish(&mut self, key: &str) {
        self.in_flight.0.remove(key);
    }
    pub fn is_in_flight(&self, key: &str) -> bool {
        self.in_flight.0.contains(key)
    }
}
