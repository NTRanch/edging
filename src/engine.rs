//! Engine abstraction, live adapters, fan-out orchestration (§3.1/§3.3/§3.5).

use crate::config::{AdapterKind, Config, EngineConfig};
use crate::health::{EngineHealth, Outcome};
use crate::query::{ParsedQuery, parse_query, prioritise};
use crate::{HostGate, MemoryCache, RawResult, SearchReport, SuspendedInfo};
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    AccessDenied(String),
    RateLimited(String),
    Other(String),
}
impl EngineError {
    pub fn message(&self) -> &str {
        match self {
            EngineError::AccessDenied(m) | EngineError::RateLimited(m) | EngineError::Other(m) => m,
        }
    }
    fn outcome(&self) -> Outcome {
        match self {
            EngineError::AccessDenied(_) => Outcome::AccessDenied,
            EngineError::RateLimited(_) => Outcome::RateLimited,
            EngineError::Other(_) => Outcome::Error,
        }
    }
}

pub trait SearchEngine: Send + Sync {
    fn name(&self) -> &str;
    fn search(&self, q: &ParsedQuery) -> Result<Vec<RawResult>, EngineError>;
}

// ---------------------------------------------------------------------------
// Live adapter engine: one instance per [[engines]] entry.

pub struct LiveEngine {
    cfg: EngineConfig,
}

impl LiveEngine {
    pub fn new(cfg: EngineConfig) -> Self {
        Self { cfg }
    }
    fn build_url(&self, q: &ParsedQuery) -> String {
        let base = &self.cfg.base_url;
        match self.cfg.adapter {
            // Docs engines are served by the docs module (header-aware,
            // resolver-pinned transport); never routed through here.
            AdapterKind::Docs => base.clone(),
            AdapterKind::Mediawiki => {
                let root = base.trim_end_matches('/');
                format!(
                    "{root}?action=query&list=search&srsearch={}&format=json&srlimit=20",
                    url_encode(&q.terms)
                )
            }
            _ => match &self.cfg.query_param {
                Some(p) if !q.terms.is_empty() => {
                    let sep = if base.contains('?') { '&' } else { '?' };
                    format!("{base}{sep}{p}={}", url_encode(&q.terms))
                }
                _ => base.clone(),
            },
        }
    }
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl SearchEngine for LiveEngine {
    fn name(&self) -> &str {
        &self.cfg.name
    }
    fn search(&self, q: &ParsedQuery) -> Result<Vec<RawResult>, EngineError> {
        let url = self.build_url(q);
        let timeout = Duration::from_millis(
            q.timeout_ms
                .unwrap_or(self.cfg.timeout_ms)
                .min(self.cfg.timeout_ms.max(1)),
        );
        let out = crate::fetch::fetch(&url, timeout).map_err(EngineError::Other)?;
        match out.status {
            401 | 403 => return Err(EngineError::AccessDenied(format!("http {}", out.status))),
            429 => return Err(EngineError::RateLimited("http 429".into())),
            200..=299 => {}
            s => return Err(EngineError::Other(format!("http {s}"))),
        }
        if out.body.len() > crate::fetch::MAX_RESPONSE_BYTES {
            return Err(EngineError::Other("oversized response".into()));
        }
        match self.cfg.adapter {
            AdapterKind::JsonApi => parse_json_api(&out.body, &self.cfg),
            AdapterKind::Rss => Ok(parse_rss(&out.body, &self.cfg.name)),
            AdapterKind::Mediawiki => parse_mediawiki(&out.body, &self.cfg),
            AdapterKind::Xpath => Ok(parse_xpath(&out.body, &self.cfg)),
            AdapterKind::Docs => Err(EngineError::Other(
                "docs adapter is served by the docs module".into(),
            )),
        }
    }
}

fn json_walk<'a>(v: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    let mut cur = v;
    if path.is_empty() {
        return Some(cur);
    }
    for part in path.split('.') {
        cur = cur.get(part)?;
    }
    Some(cur)
}

pub fn parse_json_api(body: &str, cfg: &EngineConfig) -> Result<Vec<RawResult>, EngineError> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| EngineError::Other(format!("json: {e}")))?;
    let items = match cfg.items_path.as_deref() {
        Some(p) if !p.is_empty() => json_walk(&v, p),
        _ => {
            if v.is_array() {
                Some(&v)
            } else {
                ["results", "items", "data", "hits", "posts"]
                    .iter()
                    .find_map(|k| v.get(*k).filter(|x| x.is_array()))
                    .or_else(|| v.get("query").and_then(|qq| qq.get("search")))
            }
        }
    };
    let arr = items
        .and_then(|i| i.as_array())
        .ok_or_else(|| EngineError::Other("json: no result array found".into()))?;
    let mut out = Vec::new();
    for (i, item) in arr.iter().take(50).enumerate() {
        let title_field = cfg.title_field.as_deref().unwrap_or("title");
        let title = item
            .get(title_field)
            .map(|t| match t {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| format!("{} result {}", cfg.name, i + 1));
        let url = match cfg.url_field.as_deref().and_then(|f| item.get(f)) {
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => match &cfg.url_template {
                Some(tpl) => {
                    let mut s = tpl.clone();
                    if let Some(id) = item.get("id") {
                        let ids = match id {
                            serde_json::Value::String(x) => x.clone(),
                            other => other.to_string(),
                        };
                        s = s.replace("{id}", &ids);
                    }
                    s
                }
                None => item
                    .get("url")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string(),
            },
        };
        if url.is_empty() {
            continue;
        }
        let snippet = item
            .get("snippet")
            .or_else(|| item.get("tag_string"))
            .or_else(|| item.get("description"))
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        out.push(RawResult {
            title,
            url,
            engine: cfg.name.clone(),
            position: i,
            snippet,
            published_unix: None,
            spam: 0.0,
        });
    }
    Ok(out)
}

pub fn parse_rss(body: &str, engine: &str) -> Vec<RawResult> {
    let mut out = Vec::new();
    for (i, chunk) in body.split("<item>").skip(1).take(50).enumerate() {
        let title = xml_tag(chunk, "title").unwrap_or_default();
        let link = xml_tag(chunk, "link").unwrap_or_default();
        if link.is_empty() {
            continue;
        }
        let desc = xml_tag(chunk, "description").unwrap_or_default();
        out.push(RawResult {
            title: xml_unescape(&title),
            url: link.trim().to_string(),
            engine: engine.to_string(),
            position: i,
            snippet: xml_unescape(&desc),
            published_unix: None,
            spam: 0.0,
        });
    }
    out
}

fn xml_tag(s: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let a = s.find(&open)? + open.len();
    let b = s[a..].find(&close)? + a;
    let inner = &s[a..b];
    Some(
        inner
            .trim()
            .trim_start_matches("<![CDATA[")
            .trim_end_matches("]]>")
            .to_string(),
    )
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

pub fn parse_mediawiki(body: &str, cfg: &EngineConfig) -> Result<Vec<RawResult>, EngineError> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| EngineError::Other(format!("json: {e}")))?;
    let arr = v
        .get("query")
        .and_then(|q| q.get("search"))
        .and_then(|s| s.as_array())
        .ok_or_else(|| EngineError::Other("mediawiki: no search array".into()))?;
    let root = cfg
        .base_url
        .trim_end_matches('/')
        .trim_end_matches("api.php");
    let mut out = Vec::new();
    for (i, item) in arr.iter().take(50).enumerate() {
        let title = item.get("title").and_then(|t| t.as_str()).unwrap_or("");
        if title.is_empty() {
            continue;
        }
        let snippet = item
            .get("snippet")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .replace("<span class=\"searchmatch\">", "")
            .replace("</span>", "");
        out.push(RawResult {
            title: title.to_string(),
            url: format!(
                "{}wiki/{}",
                root,
                url_encode(&title.replace(' ', "_")).replace('+', "_")
            ),
            engine: cfg.name.clone(),
            position: i,
            snippet,
            published_unix: None,
            spam: 0.0,
        });
    }
    Ok(out)
}

/// Declared-rule HTML extraction for the `xpath` adapter kind: anchors whose
/// href contains `link_contains` (when declared), anchor text as the title.
/// The declared rules are data, never code (§3.1).
pub fn parse_xpath(body: &str, cfg: &EngineConfig) -> Vec<RawResult> {
    let mut out = Vec::new();
    let lower = body.to_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<a ") {
        let start = pos + rel;
        let Some(gt_rel) = lower[start..].find('>') else {
            break;
        };
        let tag_end = start + gt_rel;
        let tag = &body[start..tag_end];
        let Some(href) = extract_attr(tag, "href") else {
            pos = tag_end;
            continue;
        };
        if let Some(needle) = &cfg.link_contains {
            if !href.contains(needle.as_str()) {
                pos = tag_end;
                continue;
            }
        }
        let close = lower[tag_end..].find("</a>").map(|c| tag_end + c);
        let text = match close {
            Some(c) => strip_tags(&body[tag_end + 1..c]).trim().to_string(),
            None => String::new(),
        };
        let url = if href.starts_with("http") {
            href.clone()
        } else if let Ok(base) = url::Url::parse(&cfg.base_url) {
            base.join(&href)
                .map(|u| u.to_string())
                .unwrap_or(href.clone())
        } else {
            href.clone()
        };
        let idx = out.len();
        out.push(RawResult {
            title: if text.is_empty() { url.clone() } else { text },
            url,
            engine: cfg.name.clone(),
            position: idx,
            snippet: String::new(),
            published_unix: None,
            spam: 0.0,
        });
        if out.len() >= 50 {
            break;
        }
        pos = tag_end + 1;
    }
    out
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pat = format!("{attr}={quote}");
        if let Some(a) = tag.to_lowercase().find(&pat) {
            let rest = &tag[a + pat.len()..];
            if let Some(b) = rest.find(quote) {
                return Some(rest[..b].to_string());
            }
        }
    }
    None
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    xml_unescape(&out)
}

// ---------------------------------------------------------------------------
// Orchestration

pub struct Core {
    pub config: Config,
    pub health: HashMap<String, EngineHealth>,
    pub cache: MemoryCache,
    pub gate: HostGate,
}

impl Core {
    pub fn new(config: Config) -> Self {
        let mut gate = HostGate::default();
        for e in &config.engines {
            if let Ok(u) = url::Url::parse(&e.base_url) {
                if let Some(h) = u.host_str() {
                    gate.set_spacing(h, Duration::from_millis(e.min_spacing_ms));
                }
            }
        }
        let cache = MemoryCache::new(
            Duration::from_secs(config.cache_ttl_secs),
            config.cache_max_bytes,
        );
        Self {
            config,
            health: HashMap::new(),
            cache,
            gate,
        }
    }

    pub fn live_engines(&self) -> Vec<Box<dyn SearchEngine>> {
        self.config
            .enabled_engines()
            .into_iter()
            .map(|e| Box::new(LiveEngine::new(e.clone())) as Box<dyn SearchEngine>)
            .collect()
    }

    /// Full search: routing, fan-out, health, cache, merge/rank (§3.3–3.5).
    pub fn search_with(
        &mut self,
        engines: &[Box<dyn SearchEngine>],
        raw_query: &str,
        explain: bool,
    ) -> SearchReport {
        let known_engines: Vec<String> = self
            .config
            .engines
            .iter()
            .flat_map(|e| [e.name.clone(), e.shortcut.clone()])
            .collect();
        let known_categories: Vec<String> = self
            .config
            .engines
            .iter()
            .flat_map(|e| e.categories.clone())
            .collect();
        let q = parse_query(raw_query, &known_engines, &known_categories);
        let cache_key = format!(
            "{}|{}|{}|{}",
            q.terms,
            q.engine_selectors.join(","),
            q.category_selectors.join(","),
            explain
        );
        if let Some(mut hit) = self.cache.get(&cache_key) {
            hit.cache_hit = true;
            return hit; // cache hits consume no host slot (§3.2)
        }
        // Selection: profile-enabled engines, then in-query selectors.
        let enabled: Vec<&EngineConfig> = self.config.enabled_engines();
        let prio = prioritise(&enabled, &q);
        let selected: Vec<&EngineConfig> = prio
            .into_iter()
            .filter(|e| {
                (q.engine_selectors.is_empty()
                    || q.engine_selectors
                        .iter()
                        .any(|s| s == &e.name || s == &e.shortcut))
                    && (q.category_selectors.is_empty()
                        || e.categories
                            .iter()
                            .any(|c| q.category_selectors.contains(c)))
            })
            .collect();
        let mut by_name: HashMap<&str, &dyn SearchEngine> = HashMap::new();
        for e in engines {
            by_name.insert(e.name(), &**e);
        }

        let mut suspended: Vec<SuspendedInfo> = Vec::new();
        let mut queried: Vec<String> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        let mut jobs: Vec<(String, String, u64)> = Vec::new(); // name, host, timeout
        for ec in &selected {
            let health = self.health.entry(ec.name.clone()).or_default();
            if let Some((reason, remain)) = health.suspension() {
                suspended.push(SuspendedInfo {
                    engine: ec.name.clone(),
                    reason,
                    resume_in_secs: remain,
                });
                continue;
            }
            if by_name.contains_key(ec.name.as_str()) {
                jobs.push((
                    ec.name.clone(),
                    url::Url::parse(&ec.base_url)
                        .ok()
                        .and_then(|u| u.host_str().map(|h| h.to_string()))
                        .unwrap_or_default(),
                    q.timeout_ms.unwrap_or(ec.timeout_ms),
                ));
                queried.push(ec.name.clone());
            }
        }
        // Also report suspensions for enabled engines not in the live set.
        let deadline = Instant::now() + Duration::from_millis(self.config.global_deadline_ms);
        let (tx, rx) = mpsc::channel::<(String, Result<Vec<RawResult>, EngineError>)>();
        let mut pending = 0usize;
        std::thread::scope(|scope| {
            for (name, host, timeout_ms) in &jobs {
                if let Some(&engine) = by_name.get(name.as_str()) {
                    // Host politeness: wait out the spacing before sending.
                    let wait = self.gate.wait_for(host);
                    if !wait.is_zero() {
                        std::thread::sleep(wait.min(Duration::from_millis(500)));
                    }
                    self.gate.record_send(host);
                    let tx = tx.clone();
                    let q_ref = &q;
                    pending += 1;
                    scope.spawn(move || {
                        let (tx2, rx2) = mpsc::channel();
                        std::thread::scope(|inner| {
                            let tx2c = tx2.clone();
                            inner.spawn(move || {
                                let r = engine.search(q_ref);
                                let _ = tx2c.send(r);
                            });
                            let r = match rx2.recv_timeout(Duration::from_millis(*timeout_ms)) {
                                Ok(r) => r,
                                Err(_) => Err(EngineError::Other(format!(
                                    "engine timeout after {timeout_ms} ms"
                                ))),
                            };
                            let _ = tx.send((name.clone(), r));
                        });
                    });
                }
            }
            drop(tx);
            let mut all: Vec<RawResult> = Vec::new();
            let mut got_first: Option<Instant> = None;
            let mut received = 0usize;
            while received < pending {
                let remain = deadline.saturating_duration_since(Instant::now());
                if remain.is_zero() {
                    break;
                }
                let wait = match got_first {
                    Some(t) => {
                        let grace = t + Duration::from_millis(self.config.early_stop_grace_ms);
                        grace.saturating_duration_since(Instant::now()).min(remain)
                    }
                    None => remain,
                };
                if wait.is_zero() && got_first.is_some() {
                    break; // early-stop grace elapsed
                }
                match rx.recv_timeout(wait.max(Duration::from_millis(1))) {
                    Ok((name, res)) => {
                        received += 1;
                        if got_first.is_none() {
                            got_first = Some(Instant::now());
                        }
                        let health = self.health.entry(name.clone()).or_default();
                        match res {
                            Ok(results) => {
                                if results.is_empty() {
                                    health.record(Outcome::Empty);
                                } else {
                                    health.record(Outcome::Success);
                                }
                                all.extend(results);
                            }
                            Err(e) => {
                                health.record(e.outcome());
                                failed.push(name);
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if got_first.is_some() {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let results =
                crate::ranking::merge_and_rank(all, &q, &self.config.weights, explain, now);
            let report = SearchReport {
                query: raw_query.to_string(),
                results,
                suspended,
                engines_queried: queried,
                engines_failed: failed,
                cache_hit: false,
            };
            self.cache.put(cache_key, report.clone());
            report
        })
    }
}
