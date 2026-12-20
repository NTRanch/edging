//! Docs capability (CONTEXT7 ADDENDUM §3.2): a `docs` adapter kind with a
//! hosted backend and a local backend (docs_index.rs). The hosted backend
//! consumes the documented Context7 API contract \u2014 `GET /api/v2/libs/search`
//! and `GET /api/v2/context` \u2014 as a named, keyed, profile-gated external
//! dependency. It is a consumption of that contract, not a reproduction of
//! the hosted engine: nothing here models its chunking, ranking, or crawl.
//!
//! Saguri routing law (addendum §3.2, the privacy asymmetry): the local
//! backend is the default \u2014 queries about source material stay on this
//! machine. The hosted backend answers only under the `full` profile or
//! an explicit `--backend hosted` act, because a hosted query discloses
//! what the operator is looking for.
//!
//! Clean-room: built from the documented contract only (API guide +
//! addendum census). No upstream code consulted. No telemetry: the client
//! sends the query and (when configured) the key, nothing else.

use crate::config::{AdapterKind, Config, EngineConfig, Mode, Profile};
use crate::health::{EngineHealth, Outcome};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Bounded docs query length for this core (§3.5 bounds discipline).
pub const MAX_QUERY_LEN: usize = 512;
/// Per-backend result bound for resolve.
pub const MAX_RESULTS: usize = 50;

// ---------- Backend + source declaration ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocsBackend {
    Hosted,
    Local,
}

impl DocsBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Hosted => "hosted",
            Self::Local => "local",
        }
    }
}

/// One declared local docs source (CONTEXT7 ADDENDUM §3.3): a library whose
/// documentation files are ingested into the local index by the explicit
/// `docs reindex` verb. `label` is the estate content label (DESIGN §5.2):
/// `sfw` | `nsfw` | `both`. Saguri admits all three (it is the NSFW
/// tree); the label still rides the source record for provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocsSource {
    /// Library ID in the §3.2 grammar (e.g. `/owner/repo`).
    pub id: String,
    /// Local directory holding the library's documentation files.
    pub root: String,
    #[serde(default = "d_label")]
    pub label: String,
    /// Version tags the source's own metadata declares (may be empty).
    #[serde(default)]
    pub versions: Vec<String>,
    /// Display title override; otherwise derived at ingest.
    #[serde(default)]
    pub title: Option<String>,
}
fn d_label() -> String {
    // NTRanch default for unclassified content is nsfw (bloch lane law).
    "nsfw".into()
}

// ---------- Library ID grammar (addendum §1.4 / §3.2) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdKind {
    Git,
    Websites,
    LlmsTxt,
    OpenApi,
    Pdf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionForm {
    /// `/owner/repo/1.2.3`
    Path,
    /// `/owner/repo@1.2.3`
    At,
}

/// A parsed library ID. The ID is the library's URL path on the docs
/// service: `/owner/repo` for git sources, `/websites/<name>`,
/// `/llmstxt/<name>`, `/openapi/<name>`, `/pdf/<name>`; a version pins as
/// a trailing path segment or an `@` suffix. Malformed IDs are errors,
/// never guesses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryId {
    /// Canonical form, exactly as parsed (round-trips through `Display`).
    pub raw: String,
    pub kind: IdKind,
    /// Path below the kind prefix, without any version: `owner/repo` for
    /// git sources, the source name for the named kinds.
    pub base: String,
    pub version: Option<String>,
    pub version_form: Option<VersionForm>,
}

impl std::fmt::Display for LibraryId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.raw)
    }
}

pub const MAX_ID_LEN: usize = 512;

fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
}

/// A version string: dotted/dashed identifier characters, no separators
/// that would change the path shape.
fn valid_version(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '~'))
}

impl LibraryId {
    pub fn parse(raw: &str) -> Result<Self, DocsError> {
        let bad = |m: &str| DocsError::BadId(format!("{raw:?}: {m}"));
        if raw.len() > MAX_ID_LEN {
            return Err(bad("id too long"));
        }
        if !raw.starts_with('/') {
            return Err(bad("id must start with '/'"));
        }
        if raw
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '?' | '#' | '\\'))
        {
            return Err(bad("id contains forbidden characters"));
        }
        let body = &raw[1..];
        if body.is_empty() {
            return Err(bad("empty id"));
        }
        let segments: Vec<&str> = body.split('/').collect();
        if segments.iter().any(|s| s.is_empty()) {
            return Err(bad("empty path segment"));
        }
        // `@version` suffix lives on the final segment.
        let mut segs: Vec<String> = segments.iter().map(|s| s.to_string()).collect();
        let mut version: Option<String> = None;
        let mut version_form: Option<VersionForm> = None;
        if let Some(at) = segs.last().and_then(|s| s.rfind('@')) {
            let last = segs.last().unwrap().clone();
            let (head, ver) = last.split_at(at);
            let ver = &ver[1..];
            if head.is_empty() || !valid_version(ver) {
                return Err(bad("malformed @version suffix"));
            }
            version = Some(ver.to_string());
            version_form = Some(VersionForm::At);
            *segs.last_mut().unwrap() = head.to_string();
        }
        let (kind, base_parts): (IdKind, &[String]) = match segs[0].as_str() {
            "websites" => (IdKind::Websites, &segs[1..]),
            "llmstxt" => (IdKind::LlmsTxt, &segs[1..]),
            "openapi" => (IdKind::OpenApi, &segs[1..]),
            "pdf" => (IdKind::Pdf, &segs[1..]),
            _ => (IdKind::Git, &segs[..]),
        };
        if base_parts.is_empty() {
            return Err(bad("missing library path"));
        }
        // A trailing path segment beyond the base is the path-form version.
        let base_len = match kind {
            IdKind::Git => 2,
            _ => 1,
        };
        let mut parts: Vec<String> = base_parts.to_vec();
        if version.is_none() && parts.len() > base_len {
            if parts.len() != base_len + 1 {
                return Err(bad("too many path segments"));
            }
            let ver = parts.pop().unwrap();
            if !valid_version(&ver) {
                return Err(bad("malformed version segment"));
            }
            version = Some(ver);
            version_form = Some(VersionForm::Path);
        }
        if parts.len() != base_len {
            return Err(bad("wrong number of path segments"));
        }
        if parts.iter().any(|s| !valid_segment(s)) {
            return Err(bad("invalid path segment characters"));
        }
        let base = parts.join("/");
        Ok(Self {
            raw: raw.to_string(),
            kind,
            base,
            version,
            version_form,
        })
    }

    /// The ID without any version pin, in canonical path form.
    pub fn base_id(&self) -> String {
        match self.kind {
            IdKind::Git => format!("/{}", self.base),
            IdKind::Websites => format!("/websites/{}", self.base),
            IdKind::LlmsTxt => format!("/llmstxt/{}", self.base),
            IdKind::OpenApi => format!("/openapi/{}", self.base),
            IdKind::Pdf => format!("/pdf/{}", self.base),
        }
    }
}

// ---------- Errors ----------

#[derive(Debug, Clone, PartialEq)]
pub enum DocsError {
    BadId(String),
    BadQuery(String),
    Transport(String),
    /// Non-200 status not otherwise mapped; carries a short body excerpt.
    Http(u16, String),
    /// 401 — key missing or rejected.
    Auth,
    /// 403 — access denied; feeds the suspension ladder.
    Forbidden,
    NotFound(String),
    /// 422 — the request itself was rejected as malformed.
    BadRequest(String),
    /// 429 — feeds the rate-limit suspension; never retried hot.
    RateLimited {
        retry_after_secs: Option<u64>,
    },
    /// 503 — retryable upstream failure (e.g. `search_failed`).
    Service(String),
    /// The hosted engine is suspended by the health gate.
    Suspended(String),
    NoHostedEngine,
    NoLocalIndex(String),
    Parse(String),
    Io(String),
}

impl std::fmt::Display for DocsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadId(e) => write!(f, "bad library id: {e}"),
            Self::BadQuery(e) => write!(f, "bad docs query: {e}"),
            Self::Transport(e) => write!(f, "docs transport: {e}"),
            Self::Http(c, e) => write!(f, "docs http {c}: {e}"),
            Self::Auth => write!(f, "docs auth rejected (401)"),
            Self::Forbidden => write!(f, "docs access denied (403)"),
            Self::NotFound(e) => write!(f, "docs not found: {e}"),
            Self::BadRequest(e) => write!(f, "docs request rejected (422): {e}"),
            Self::RateLimited { retry_after_secs } => match retry_after_secs {
                Some(s) => write!(f, "docs rate limited (429), retry after {s}s"),
                None => write!(f, "docs rate limited (429)"),
            },
            Self::Service(e) => write!(f, "docs service failure (503): {e}"),
            Self::Suspended(e) => write!(f, "docs engine suspended: {e}"),
            Self::NoHostedEngine => write!(f, "no hosted docs engine enabled under this profile"),
            Self::NoLocalIndex(e) => write!(f, "no local docs index: {e}"),
            Self::Parse(e) => write!(f, "docs parse: {e}"),
            Self::Io(e) => write!(f, "docs io: {e}"),
        }
    }
}
impl std::error::Error for DocsError {}

// ---------- Result types ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveHit {
    pub id: String,
    pub title: String,
    pub description: String,
    /// Indexed code+info snippet count, when the backend reports one.
    pub snippets: Option<u64>,
    /// Hosted-only signal (Source Reputation); absent for local results —
    /// rendered absent, never synthesised (addendum §3.3).
    pub reputation: Option<String>,
    /// Hosted-only signal (Benchmark Score 0–100); absent locally.
    pub benchmark: Option<f64>,
    pub versions: Vec<String>,
    /// `hosted` | `local` — the result's authority claim (addendum §3.3).
    pub backend: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnippetKind {
    Code,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocSnippet {
    pub kind: SnippetKind,
    pub title: String,
    pub language: Option<String>,
    pub body: String,
    pub breadcrumb: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocsAnswer {
    pub library_id: String,
    /// The version the caller asked for (from the ID), if any.
    pub requested_version: Option<String>,
    /// The version the backend reports it actually served. Never filled
    /// from the request: a result never silently wears the requested
    /// version's name (addendum §3.2).
    pub served_version: Option<String>,
    /// Set when a moved library was followed to a new ID.
    pub redirected_from: Option<String>,
    pub snippets: Vec<DocSnippet>,
    pub backend: String,
    pub from_cache: bool,
    /// Local backend only: when the index was built (unix seconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexed_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocsSearchHit {
    pub hit: ResolveHit,
    pub answer: DocsAnswer,
}

// ---------- Header-aware transport ----------

#[derive(Debug, Clone)]
pub struct DocsResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl DocsResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// The docs module's own transport: the phase-2 `Fetcher` returns no
/// headers, and the hosted contract's error table needs `Retry-After` /
/// `RateLimit-*` (build record §2). Tests inject fakes; production is the
/// bounded curl subprocess below.
pub trait DocsTransport: Send + Sync {
    fn get(
        &self,
        url: &str,
        bearer: Option<&str>,
        timeout: Duration,
    ) -> Result<DocsResponse, DocsError>;
}

pub struct CurlDocsTransport;

impl DocsTransport for CurlDocsTransport {
    fn get(
        &self,
        url: &str,
        bearer: Option<&str>,
        timeout: Duration,
    ) -> Result<DocsResponse, DocsError> {
        // Saguri's fetch discipline (§3.5): resolve through the
        // public-address validator and pin the answer, so DNS cannot
        // rebind between validation and connect.
        let (parsed, ip) = crate::fetch::resolve_public(url).map_err(DocsError::Transport)?;
        let host = parsed.host_str().unwrap_or_default().to_string();
        let port = parsed.port_or_known_default().unwrap_or(443);
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut cmd = Command::new("curl");
        cmd.args([
            "-sS",
            "--max-time",
            &timeout.as_secs().max(1).to_string(),
            "--max-filesize",
            &crate::fetch::MAX_RESPONSE_BYTES.to_string(),
            "-A",
            &crate::user_agent(),
            "--resolve",
            &format!("{host}:{port}:{ip}"),
            "-D",
            "-",
        ]);
        if bearer.is_some() {
            // The key travels in a curl config read from stdin, never in
            // argv (visible in the process list) and never in the URL.
            cmd.arg("-K").arg("-").stdin(Stdio::piped());
        }
        cmd.arg(url).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| DocsError::Transport(e.to_string()))?;
        if let Some(key) = bearer {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| DocsError::Transport("curl stdin unavailable".into()))?;
            // curl config format: one `header = "..."` line. The key is an
            // opaque token from the environment; refuse control characters
            // rather than risk config injection.
            if key.chars().any(|c| c.is_control() || c == '"') {
                return Err(DocsError::Transport(
                    "api key contains characters unfit for transport".into(),
                ));
            }
            stdin
                .write_all(format!("header = \"Authorization: Bearer {key}\"\n").as_bytes())
                .map_err(|e| DocsError::Transport(e.to_string()))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| DocsError::Transport(e.to_string()))?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        if text.len() > crate::fetch::MAX_RESPONSE_BYTES + 65_536 {
            return Err(DocsError::Parse("oversized response".into()));
        }
        parse_curl_dump(&text)
    }
}

/// Split a `curl -D -` dump (headers prepended to the body) into a
/// `DocsResponse`. Redirects are not followed by this transport, so the
/// dump holds exactly one header block.
fn parse_curl_dump(text: &str) -> Result<DocsResponse, DocsError> {
    let (head, body) = match text.find("\r\n\r\n") {
        Some(i) => (&text[..i], &text[i + 4..]),
        None => match text.find("\n\n") {
            Some(i) => (&text[..i], &text[i + 2..]),
            None => return Err(DocsError::Transport("curl dump had no header block".into())),
        },
    };
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| DocsError::Transport(format!("bad status line {status_line:?}")))?;
    let headers = lines
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    Ok(DocsResponse {
        status,
        headers,
        body: body.to_string(),
    })
}

// ---------- SHA-256 (FIPS 180-4), for cache keys ----------

/// Minimal SHA-256, written from the FIPS 180-4 spec so the docs cache
/// needs no new dependency. Verified against the spec's example vectors
/// in the docs test battery.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

// ---------- Disk cache (addendum §3.2: caching is contractual) ----------

/// On-disk cache of hosted response bodies under
/// `$XDG_CACHE_HOME/saguri/docs/`. Keys are SHA-256 of the request URL —
/// the API key never enters a URL, a key, or a cached body. A hit inside
/// the TTL makes zero transport calls; the free tier's monthly ceiling
/// makes that discipline a budget control, not an optimisation.
pub struct DocsDiskCache {
    pub root: PathBuf,
    pub ttl: Duration,
}

impl DocsDiskCache {
    pub fn new(root: PathBuf, ttl_secs: u64) -> Self {
        Self {
            root,
            ttl: Duration::from_secs(ttl_secs),
        }
    }
    fn path_for(&self, url: &str) -> PathBuf {
        self.root
            .join(format!("{}.json", sha256_hex(url.as_bytes())))
    }
    pub fn get(&self, url: &str) -> Option<String> {
        let path = self.path_for(url);
        let meta = std::fs::metadata(&path).ok()?;
        let modified = meta.modified().ok()?;
        if modified.elapsed().ok()? > self.ttl {
            return None;
        }
        std::fs::read_to_string(&path).ok()
    }
    pub fn put(&self, url: &str, body: &str) {
        if std::fs::create_dir_all(&self.root).is_err() {
            return;
        }
        let _ = std::fs::write(self.path_for(url), body);
    }
}

// ---------- Hosted backend (the documented API contract) ----------

pub struct HostedDocs {
    pub engine_name: String,
    pub base_url: String,
    /// Env var NAME only — the key is read from the environment at
    /// request time, never stored, never logged (addendum §3.2).
    pub api_key_env: Option<String>,
    pub timeout: Duration,
    pub transport: Arc<dyn DocsTransport>,
}

struct HostedReply {
    status: u16,
    body: String,
    json: Option<serde_json::Value>,
    location: Option<String>,
    from_cache: bool,
}

impl HostedDocs {
    pub fn from_engine(
        cfg: &EngineConfig,
        transport: Arc<dyn DocsTransport>,
    ) -> Result<Self, DocsError> {
        if cfg.adapter != AdapterKind::Docs {
            return Err(DocsError::Parse(format!(
                "engine {} is not a docs engine",
                cfg.name
            )));
        }
        let base = if cfg.base_url.is_empty() {
            "https://context7.com".to_string()
        } else {
            cfg.base_url.trim_end_matches('/').to_string()
        };
        Ok(Self {
            engine_name: cfg.name.clone(),
            base_url: base,
            api_key_env: cfg.api_key_env.clone(),
            timeout: Duration::from_millis(cfg.timeout_ms.max(1)),
            transport,
        })
    }

    fn api_key(&self) -> Option<String> {
        let name = self.api_key_env.as_ref()?;
        match std::env::var(name) {
            Ok(v) if !v.is_empty() => Some(v),
            _ => None,
        }
    }

    /// One GET against the hosted API with cache, health, and the error
    /// table applied. `health`/`cache` are the service's, passed in so the
    /// client itself stays stateless.
    fn get(
        &self,
        url: &str,
        health: &mut EngineHealth,
        cache: Option<&DocsDiskCache>,
    ) -> Result<HostedReply, DocsError> {
        if let Some(c) = cache {
            if let Some(body) = c.get(url) {
                let json = serde_json::from_str(&body).ok();
                return Ok(HostedReply {
                    status: 200,
                    body,
                    json,
                    location: None,
                    from_cache: true,
                });
            }
        }
        if health.is_suspended() {
            return Err(DocsError::Suspended(format!(
                "{} is suspended by the health gate",
                self.engine_name
            )));
        }
        let resp = self
            .transport
            .get(url, self.api_key().as_deref(), self.timeout)?;
        let status = resp.status;
        match status {
            200 => {
                health.record(if resp.body.is_empty() {
                    Outcome::Empty
                } else {
                    Outcome::Success
                });
                let json = serde_json::from_str(&resp.body)
                    .map_err(|e| DocsError::Parse(format!("hosted response not JSON: {e}")))?;
                // Redirect bodies are control flow, not content: caching
                // one would pin the caller to a stale move and break
                // loop detection (each hop must reach the transport).
                if redirect_target(&json, None).is_none() {
                    if let Some(c) = cache {
                        c.put(url, &resp.body);
                    }
                }
                Ok(HostedReply {
                    status,
                    body: resp.body,
                    json: Some(json),
                    location: None,
                    from_cache: false,
                })
            }
            301 | 302 | 307 | 308 => Ok(HostedReply {
                status,
                json: serde_json::from_str(&resp.body).ok(),
                location: resp.header("location").map(|s| s.to_string()),
                body: resp.body,
                from_cache: false,
            }),
            401 => Err(DocsError::Auth),
            403 => {
                health.record(Outcome::AccessDenied);
                Err(DocsError::Forbidden)
            }
            404 => {
                health.record(Outcome::Empty);
                Ok(HostedReply {
                    status,
                    json: serde_json::from_str(&resp.body).ok(),
                    location: None,
                    body: resp.body,
                    from_cache: false,
                })
            }
            422 => Err(DocsError::BadRequest(excerpt(&resp.body))),
            429 => {
                health.record(Outcome::RateLimited);
                let retry_after_secs = resp
                    .header("retry-after")
                    .and_then(|v| v.trim().parse::<u64>().ok());
                Err(DocsError::RateLimited { retry_after_secs })
            }
            503 => {
                health.record(Outcome::Error);
                Err(DocsError::Service(excerpt(&resp.body)))
            }
            other => Err(DocsError::Http(other, excerpt(&resp.body))),
        }
    }

    /// Step 1 of the two-step flow: resolve a library name to ranked IDs.
    pub fn resolve(
        &self,
        name: &str,
        query: &str,
        health: &mut EngineHealth,
        cache: Option<&DocsDiskCache>,
    ) -> Result<Vec<ResolveHit>, DocsError> {
        if name.trim().is_empty() || query.len() > MAX_QUERY_LEN {
            return Err(DocsError::BadQuery(
                "empty library name or oversized query".into(),
            ));
        }
        let url = format!(
            "{}/api/v2/libs/search?libraryName={}&query={}",
            self.base_url,
            crate::engine::url_encode(name),
            crate::engine::url_encode(query)
        );
        let reply = self.get(&url, health, cache)?;
        if reply.status != 200 {
            return Err(DocsError::Http(reply.status, excerpt(&reply.body)));
        }
        let json = reply
            .json
            .ok_or_else(|| DocsError::Parse("resolve: no JSON".into()))?;
        Ok(parse_resolve_hits(&json))
    }

    /// Step 2: fetch doc snippets for a library ID. Follows moved-library
    /// redirects (at most 3, reported on the answer) per the contract.
    pub fn query_docs(
        &self,
        id: &LibraryId,
        query: &str,
        language: Option<&str>,
        health: &mut EngineHealth,
        cache: Option<&DocsDiskCache>,
    ) -> Result<DocsAnswer, DocsError> {
        if query.len() > MAX_QUERY_LEN {
            return Err(DocsError::BadQuery("oversized query".into()));
        }
        let mut current: LibraryId = id.clone();
        let mut redirected_from: Option<String> = None;
        let mut hops = 0usize;
        loop {
            let mut url = format!(
                "{}/api/v2/context?libraryId={}&query={}&type=json",
                self.base_url,
                crate::engine::url_encode(&current.raw),
                crate::engine::url_encode(query)
            );
            if let Some(lang) = language {
                url.push_str(&format!("&language={}", crate::engine::url_encode(lang)));
            }
            if let Some(v) = &current.version {
                url.push_str(&format!("&version={}", crate::engine::url_encode(v)));
            }
            let reply = self.get(&url, health, cache)?;
            match reply.status {
                200 => {
                    let json = reply
                        .json
                        .ok_or_else(|| DocsError::Parse("context: no JSON".into()))?;
                    if let Some(target) = redirect_target(&json, reply.location.as_deref()) {
                        hops += 1;
                        if hops > 3 {
                            return Err(DocsError::Parse(
                                "moved-library redirect loop (>3)".into(),
                            ));
                        }
                        if redirected_from.is_none() {
                            redirected_from = Some(id.raw.clone());
                        }
                        current = LibraryId::parse(&target)?;
                        continue;
                    }
                    let mut answer = parse_context_answer(&json, &current);
                    answer.redirected_from = redirected_from;
                    answer.from_cache = reply.from_cache;
                    return Ok(answer);
                }
                301 | 302 | 307 | 308 => {
                    hops += 1;
                    if hops > 3 {
                        return Err(DocsError::Parse("moved-library redirect loop (>3)".into()));
                    }
                    let target = redirect_target(
                        &reply.json.clone().unwrap_or(serde_json::Value::Null),
                        reply.location.as_deref(),
                    )
                    .ok_or_else(|| {
                        DocsError::Parse("redirect without a target library id".into())
                    })?;
                    if redirected_from.is_none() {
                        redirected_from = Some(id.raw.clone());
                    }
                    current = LibraryId::parse(&target)?;
                }
                404 => {
                    if reply.body.contains("no_documentation") {
                        // Documented empty result, not an error (§1.4).
                        return Ok(DocsAnswer {
                            library_id: current.raw.clone(),
                            requested_version: current.version.clone(),
                            served_version: None,
                            redirected_from,
                            snippets: vec![],
                            backend: "hosted".into(),
                            from_cache: reply.from_cache,
                            indexed_at: None,
                        });
                    }
                    return Err(DocsError::NotFound(current.raw.clone()));
                }
                other => return Err(DocsError::Http(other, excerpt(&reply.body))),
            }
        }
    }
}

fn excerpt(body: &str) -> String {
    let t = body.trim();
    t.chars().take(200).collect()
}

/// A moved-library pointer, from a JSON field or a `Location` header
/// whose path is itself a library ID.
fn redirect_target(json: &serde_json::Value, location: Option<&str>) -> Option<String> {
    // NOTE: `libraryId` is deliberately NOT a key here — the context
    // response echoes the queried library under that name, and treating
    // the echo as a move manufactures a self-redirect loop (found by the
    // 2026-12-20 live probe).
    for key in ["newLibraryId", "redirectTo", "redirect", "movedTo"] {
        if let Some(s) = json.get(key).and_then(|v| v.as_str()) {
            if s.starts_with('/') {
                return Some(s.to_string());
            }
        }
    }
    if let Some(loc) = location {
        let path = loc.split('?').next().unwrap_or(loc);
        let path = path.strip_prefix("https://context7.com").unwrap_or(path);
        if path.starts_with('/') && !path.starts_with("/api/") {
            return Some(path.to_string());
        }
    }
    None
}

fn str_field(v: &serde_json::Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(|s| s.to_string()))
}

fn num_field(v: &serde_json::Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| {
        v.get(*k).and_then(|x| {
            x.as_f64()
                .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
        })
    })
}

/// Parse the resolve response leniently across the documented record
/// shape: an array, or an object carrying the array under a results key.
/// Field names follow the API guide's record (id, title, description,
/// snippet count, Source Reputation, Benchmark Score, versions).
pub fn parse_resolve_hits(json: &serde_json::Value) -> Vec<ResolveHit> {
    let arr: Vec<serde_json::Value> = if let Some(a) = json.as_array() {
        a.clone()
    } else {
        ["results", "data", "libraries", "searchResults"]
            .iter()
            .find_map(|k| json.get(*k).and_then(|x| x.as_array()).cloned())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for item in arr.into_iter().take(MAX_RESULTS) {
        let mut id = match str_field(&item, &["id", "libraryId"]) {
            Some(s) => s,
            None => continue,
        };
        if !id.starts_with('/') {
            id = format!("/{id}");
        }
        let versions = item
            .get("versions")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push(ResolveHit {
            title: str_field(&item, &["title", "name"]).unwrap_or_default(),
            description: str_field(&item, &["description"]).unwrap_or_default(),
            snippets: num_field(&item, &["totalSnippets", "snippets", "codeSnippets"])
                .map(|n| n as u64),
            // The guide names this signal Source Reputation; the wire
            // carries it as a numeric `trustScore`. Report the value the
            // backend sent, in its own terms — never a band we invent.
            reputation: str_field(&item, &["sourceReputation", "reputation"]).or_else(|| {
                item.get("trustScore").and_then(|t| {
                    t.as_str()
                        .map(|s| s.to_string())
                        .or_else(|| t.as_f64().map(|n| format!("{n}")))
                })
            }),
            benchmark: num_field(&item, &["benchmarkScore", "benchmark"]),
            versions,
            id,
            backend: "hosted".into(),
        });
    }
    out
}

/// Parse the Get Context JSON body (`type=json`): `codeSnippets` with
/// `codeTitle` / `codeDescription` / `codeList[{language, code}]`, and
/// `infoSnippets` with prose content — plus the generic array shapes, so
/// recorded fixtures from the public docs and live responses both parse.
/// Snippet bodies are untrusted third-party text: they are carried as
/// inert data, never interpreted.
pub fn parse_context_answer(json: &serde_json::Value, id: &LibraryId) -> DocsAnswer {
    let mut snippets: Vec<DocSnippet> = Vec::new();
    if let Some(arr) = json.get("codeSnippets").and_then(|v| v.as_array()) {
        for item in arr {
            let title = str_field(item, &["codeTitle", "title"]).unwrap_or_default();
            if let Some(list) = item.get("codeList").and_then(|v| v.as_array()) {
                for entry in list {
                    snippets.push(DocSnippet {
                        kind: SnippetKind::Code,
                        title: title.clone(),
                        language: str_field(entry, &["language"]),
                        body: str_field(entry, &["code", "content"]).unwrap_or_default(),
                        breadcrumb: None,
                    });
                }
            } else if let Some(code) = str_field(item, &["code", "codeSnippet", "content"]) {
                snippets.push(DocSnippet {
                    kind: SnippetKind::Code,
                    title,
                    language: str_field(item, &["language", "codeLanguage"]),
                    body: code,
                    breadcrumb: None,
                });
            }
        }
    }
    if let Some(arr) = json.get("infoSnippets").and_then(|v| v.as_array()) {
        for item in arr {
            snippets.push(DocSnippet {
                kind: SnippetKind::Info,
                title: str_field(item, &["title", "pageTitle"]).unwrap_or_default(),
                language: None,
                body: str_field(item, &["content", "infoSnippet", "info", "text"])
                    .unwrap_or_default(),
                breadcrumb: str_field(item, &["breadcrumb", "pageTitle"]),
            });
        }
    }
    if snippets.is_empty() {
        let arr = json
            .as_array()
            .cloned()
            .or_else(|| {
                ["results", "snippets", "content"]
                    .iter()
                    .find_map(|k| json.get(*k).and_then(|x| x.as_array()).cloned())
            })
            .unwrap_or_default();
        for item in arr {
            let code = str_field(&item, &["code", "codeSnippet"]);
            match code {
                Some(c) => snippets.push(DocSnippet {
                    kind: SnippetKind::Code,
                    title: str_field(&item, &["title", "codeTitle"]).unwrap_or_default(),
                    language: str_field(&item, &["language", "codeLanguage"]),
                    body: c,
                    breadcrumb: None,
                }),
                None => snippets.push(DocSnippet {
                    kind: SnippetKind::Info,
                    title: str_field(&item, &["title"]).unwrap_or_default(),
                    language: None,
                    body: str_field(&item, &["content", "infoSnippet", "text"]).unwrap_or_default(),
                    breadcrumb: str_field(&item, &["breadcrumb"]),
                }),
            }
        }
    }
    // Served-version honesty: report only what the response itself
    // states — a `version` string, or a version object's served/actual
    // field. Absent that, served is None, never the requested version.
    let served_version = match json.get("version") {
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(obj) if obj.is_object() => {
            str_field(obj, &["served", "actual", "resolved", "version", "name"])
        }
        _ => None,
    };
    DocsAnswer {
        library_id: id.raw.clone(),
        requested_version: id.version.clone(),
        served_version,
        redirected_from: None,
        snippets,
        backend: "hosted".into(),
        from_cache: false,
        indexed_at: None,
    }
}

// ---------- Docs service: backend selection + merge ----------

/// Orchestrates the docs backends for one config. Saguri's routing
/// (addendum §3.2): local first by default \u2014 a docs query names what
/// the operator is researching, and that stays on this machine unless
/// the `full` profile or an explicit backend choice sends it out.
pub struct DocsService {
    pub cfg: Config,
    pub hosted: Option<HostedDocs>,
    pub hosted_health: EngineHealth,
    pub cache: Option<DocsDiskCache>,
    pub index_dir: PathBuf,
}

impl DocsService {
    pub fn new(cfg: Config, transport: Arc<dyn DocsTransport>) -> Self {
        let cache_root = Some(crate::xdg::cache_dir().join("docs"));
        let index_dir = crate::xdg::data_dir().join("docs-index");
        Self::with_dirs(cfg, transport, cache_root, index_dir)
    }

    pub fn with_dirs(
        cfg: Config,
        transport: Arc<dyn DocsTransport>,
        cache_root: Option<PathBuf>,
        index_dir: PathBuf,
    ) -> Self {
        let hosted = cfg
            .engines
            .iter()
            .find(|e| {
                e.adapter == AdapterKind::Docs
                    && e.backend.unwrap_or(DocsBackend::Hosted) == DocsBackend::Hosted
                    && cfg.engine_enabled(e)
            })
            .and_then(|e| HostedDocs::from_engine(e, transport).ok());
        let ttl = cfg.docs_cache_ttl_secs;
        Self {
            cache: cache_root.map(|r| DocsDiskCache::new(r, ttl)),
            cfg,
            hosted,
            hosted_health: EngineHealth::default(),
            index_dir,
        }
    }

    pub fn hosted_available(&self) -> bool {
        self.hosted.is_some()
    }

    /// Backend attempt order for this tree (see the type-level note):
    /// local first, always \u2014 the hosted backend is a fallback admitted
    /// only when the profile enables it (`full`), never the default path.
    pub fn backend_order(&self, explicit: Option<DocsBackend>) -> Vec<DocsBackend> {
        if let Some(b) = explicit {
            return vec![b];
        }
        if self.cfg.profile == Profile::Local || self.cfg.mode == Mode::LocalOnly {
            return vec![DocsBackend::Local];
        }
        if self.cfg.mode == Mode::ExternalOnly && self.hosted.is_some() {
            return vec![DocsBackend::Hosted, DocsBackend::Local];
        }
        let mut v = vec![DocsBackend::Local];
        if self.hosted.is_some() {
            v.push(DocsBackend::Hosted);
        }
        v
    }

    pub fn resolve(
        &mut self,
        name: &str,
        query: &str,
        backend: Option<DocsBackend>,
    ) -> Result<Vec<ResolveHit>, DocsError> {
        let mut out: Vec<ResolveHit> = Vec::new();
        let mut first_err: Option<DocsError> = None;
        let mut first_op_err: Option<DocsError> = None;
        for b in self.backend_order(backend) {
            let res = match b {
                DocsBackend::Hosted => match &self.hosted {
                    Some(h) => {
                        let cache = self.cache.as_ref();
                        h.resolve(name, query, &mut self.hosted_health, cache)
                    }
                    None => Err(DocsError::NoHostedEngine),
                },
                DocsBackend::Local => crate::docs_index::LocalIndex::open(&self.index_dir)
                    .and_then(|idx| idx.resolve(name, query)),
            };
            match res {
                Ok(mut hits) => {
                    for h in hits.drain(..) {
                        if !out.iter().any(|x: &ResolveHit| x.id == h.id) {
                            out.push(h);
                        }
                    }
                }
                Err(e) => {
                    // Backend-absent states (no index yet, hosted not
                    // enabled) are configuration, not information: an
                    // operational error from another backend outranks
                    // them when everything fails.
                    let absent =
                        matches!(e, DocsError::NoLocalIndex(_) | DocsError::NoHostedEngine);
                    if !absent && first_op_err.is_none() {
                        first_op_err = Some(e.clone());
                    }
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        if out.is_empty() {
            if let Some(e) = first_op_err {
                return Err(e);
            }
            if let Some(e) = first_err {
                return Err(e);
            }
        }
        Ok(out)
    }

    pub fn query_docs(
        &mut self,
        raw_id: &str,
        query: &str,
        language: Option<&str>,
        backend: Option<DocsBackend>,
    ) -> Result<DocsAnswer, DocsError> {
        let id = LibraryId::parse(raw_id)?;
        let mut first_err: Option<DocsError> = None;
        let mut first_op_err: Option<DocsError> = None;
        for b in self.backend_order(backend) {
            let res = match b {
                DocsBackend::Hosted => match &self.hosted {
                    Some(h) => {
                        let cache = self.cache.as_ref();
                        h.query_docs(&id, query, language, &mut self.hosted_health, cache)
                    }
                    None => Err(DocsError::NoHostedEngine),
                },
                DocsBackend::Local => crate::docs_index::LocalIndex::open(&self.index_dir)
                    .and_then(|idx| idx.query_docs(&id, query, language)),
            };
            match res {
                Ok(a) => return Ok(a),
                Err(e) => {
                    match &e {
                        // Backend-absent states are configuration, not
                        // information: try the next backend, and only
                        // surface them if nothing else answers.
                        DocsError::NoLocalIndex(_) | DocsError::NoHostedEngine => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                        // A NotFound from one backend is not the last
                        // word — another backend may hold the library —
                        // but it outranks a backend-absent state.
                        DocsError::NotFound(_) => {
                            if first_op_err.is_none() {
                                first_op_err = Some(e);
                            }
                        }
                        // Operational failures (auth, rate limit,
                        // suspension, parse, transport) surface at once.
                        _ => return Err(e),
                    }
                }
            }
        }
        if let Some(e) = first_op_err {
            return Err(e);
        }
        Err(first_err.unwrap_or(DocsError::NoLocalIndex("no backend answered".into())))
    }

    /// One-step docs search: resolve, then fetch the top hit per backend,
    /// merged under one ID list with per-result backend provenance.
    pub fn search_docs(
        &mut self,
        query: &str,
        backend: Option<DocsBackend>,
    ) -> Result<Vec<DocsSearchHit>, DocsError> {
        let hits = self.resolve(query, query, backend)?;
        let mut out = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for b in self.backend_order(backend) {
            let top = hits.iter().find(|h| h.backend == b.as_str());
            if let Some(top) = top {
                if seen.contains(&top.id) {
                    continue;
                }
                seen.push(top.id.clone());
                let answer = self.query_docs(&top.id, query, None, Some(b))?;
                out.push(DocsSearchHit {
                    hit: top.clone(),
                    answer,
                });
            }
        }
        Ok(out)
    }

    /// Explicit ingest verb backend (`docs reindex`): rebuilds the local
    /// index from the config's declared sources. Never a background crawl.
    pub fn reindex(&self, only: Option<&str>) -> Result<crate::docs_index::IndexStats, DocsError> {
        crate::docs_index::reindex(&self.cfg.docs_sources, &self.index_dir, only)
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
