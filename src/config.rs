//! Configuration: TOML layered over compiled-in defaults (§3.1).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Judgement {
    Permitted,
    Unconfirmed,
    Restricted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRecord {
    pub fetch_method: String,
    pub terms_source: String,
    pub checked_date: String,
    pub judgement: Judgement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterKind {
    JsonApi,
    Rss,
    Mediawiki,
    Xpath,
    /// Library documentation (CONTEXT7 ADDENDUM §3.2): served by the
    /// docs module, not the generic engine surface.
    Docs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    pub name: String,
    pub adapter: AdapterKind,
    #[serde(default)]
    pub shortcut: String,
    #[serde(default)]
    pub categories: Vec<String>,
    /// Tri-state: None = profile default, Some(true) = disabled,
    /// Some(false) = explicitly enabled.
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    #[serde(default = "default_weight")]
    pub weight: f64,
    pub base_url: String,
    /// Name of an environment variable holding a key — never a literal key.
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// Docs adapter only: which backend this entry names.
    #[serde(default)]
    pub backend: Option<crate::docs::DocsBackend>,
    pub audit: AuditRecord,
    #[serde(default)]
    pub min_spacing_ms: u64,
    // Adapter-specific keys.
    #[serde(default)]
    pub query_param: Option<String>,
    #[serde(default)]
    pub items_path: Option<String>,
    #[serde(default)]
    pub title_field: Option<String>,
    #[serde(default)]
    pub url_field: Option<String>,
    #[serde(default)]
    pub url_template: Option<String>,
    #[serde(default)]
    pub link_contains: Option<String>,
    /// Explicit config act naming the audit judgement (§3.2): required to
    /// enable an engine judged unconfirmed/restricted.
    #[serde(default)]
    pub acknowledge_judgement: Option<Judgement>,
    /// Declared xpath extraction rules, e.g. "a[href]" item selectors.
    #[serde(default)]
    pub xpath_rules: Vec<String>,
}

fn default_timeout() -> u64 {
    5000
}
fn default_weight() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Weights {
    #[serde(default = "w_rel")]
    pub relevance: f64,
    #[serde(default = "w_agr")]
    pub agreement: f64,
    #[serde(default = "w_tm")]
    pub text_match: f64,
    #[serde(default = "w_auth")]
    pub authority: f64,
    #[serde(default = "w_page")]
    pub page_factor: f64,
    #[serde(default = "w_div")]
    pub diversity_cap: usize,
    /// Per-domain authority score in [0,1], multiplied by `authority`.
    #[serde(default)]
    pub domain_authority: HashMap<String, f64>,
}
fn w_rel() -> f64 {
    4.0
}
fn w_agr() -> f64 {
    0.5
}
fn w_tm() -> f64 {
    0.1
}
fn w_auth() -> f64 {
    8.0
}
fn w_page() -> f64 {
    1.0
}
fn w_div() -> usize {
    3
}
impl Default for Weights {
    fn default() -> Self {
        Self {
            relevance: w_rel(),
            agreement: w_agr(),
            text_match: w_tm(),
            authority: w_auth(),
            page_factor: w_page(),
            diversity_cap: w_div(),
            domain_authority: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Standard,
    Local,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Hybrid,
    LocalFirst,
    LocalOnly,
    ExternalOnly,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "d_profile")]
    pub profile: Profile,
    #[serde(default = "d_mode")]
    pub mode: Mode,
    #[serde(default = "d_ttl")]
    pub cache_ttl_secs: u64,
    #[serde(default = "d_bytes")]
    pub cache_max_bytes: usize,
    #[serde(default = "d_deadline")]
    pub global_deadline_ms: u64,
    #[serde(default = "d_grace")]
    pub early_stop_grace_ms: u64,
    #[serde(default = "d_addr")]
    pub serve_addr: String,
    #[serde(default = "d_port")]
    pub serve_port: u16,
    /// Floor for `local_first`: external fan-out runs when local results
    /// fall below this count.
    #[serde(default = "d_floor")]
    pub local_floor: usize,
    #[serde(default)]
    pub weights: Weights,
    #[serde(default)]
    pub engines: Vec<EngineConfig>,
    /// Local docs sources (Leg 5D), ingested by the explicit
    /// `docs reindex` verb into the local index.
    #[serde(default)]
    pub docs_sources: Vec<crate::docs::DocsSource>,
    /// Hosted docs cache TTL in seconds (addendum §3.2).
    #[serde(default = "d_docs_ttl")]
    pub docs_cache_ttl_secs: u64,
}
fn d_profile() -> Profile {
    Profile::Standard
}
fn d_mode() -> Mode {
    Mode::Hybrid
}
fn d_ttl() -> u64 {
    300
}
fn d_bytes() -> usize {
    32 * 1024 * 1024
}
fn d_deadline() -> u64 {
    10_000
}
fn d_grace() -> u64 {
    250
}
fn d_addr() -> String {
    "127.0.0.1".to_string()
}
fn d_port() -> u16 {
    29485
}
fn d_floor() -> usize {
    3
}
fn d_docs_ttl() -> u64 {
    86_400
}

impl Default for Config {
    fn default() -> Self {
        Self::from_toml_str(include_str!("../config/default.toml"))
            .expect("compiled-in default config must parse")
    }
}

impl Config {
    pub fn from_toml_str(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| format!("config parse: {e}"))
    }

    /// Layer a user file over `self`: scalar fields in the user file win;
    /// engines are replaced by name or appended. Implemented by parsing
    /// the user file as a full Config over a copy of the defaults for any
    /// engine it does not mention.
    pub fn layered(user_text: &str) -> Result<Self, String> {
        let mut base = Config::default();
        if user_text.trim().is_empty() {
            base.validate()?;
            return Ok(base);
        }
        let user: Config = Self::from_toml_str(user_text)?;
        // Scalar/weight fields: the user file is a complete Config value
        // after serde defaults, so adopt it wholesale, then merge engines.
        let mut merged = user.clone();
        for ue in &user.engines {
            if let Some(slot) = merged.engines.iter_mut().find(|e| e.name == ue.name) {
                *slot = ue.clone();
            }
        }
        for be in &base.engines {
            if !merged.engines.iter().any(|e| e.name == be.name) {
                merged.engines.push(be.clone());
            }
        }
        if merged.docs_sources.is_empty() && !base.docs_sources.is_empty() {
            merged.docs_sources = base.docs_sources.clone();
        }
        base = merged;
        base.validate()?;
        Ok(base)
    }

    pub fn load(user_path: Option<&std::path::Path>) -> Result<Self, String> {
        match user_path {
            Some(p) if p.exists() => {
                let text =
                    std::fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()))?;
                Self::layered(&text)
            }
            _ => {
                let c = Config::default();
                c.validate()?;
                Ok(c)
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut names = std::collections::HashSet::new();
        let mut shortcuts = std::collections::HashSet::new();
        for e in &self.engines {
            if e.name.is_empty()
                || !e
                    .name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            {
                return Err(format!("engine name {:?} must be kebab-case", e.name));
            }
            if !names.insert(e.name.clone()) {
                return Err(format!("duplicate engine name {:?}", e.name));
            }
            if !e.shortcut.is_empty() && !shortcuts.insert(e.shortcut.clone()) {
                return Err(format!("duplicate engine shortcut {:?}", e.shortcut));
            }
            if e.timeout_ms == 0 || e.timeout_ms > 60_000 {
                return Err(format!("engine {:?} timeout_ms out of bounds", e.name));
            }
            if !(0.0..=10.0).contains(&e.weight) {
                return Err(format!("engine {:?} weight out of bounds", e.name));
            }
            crate::fetch::validate_url_shape(&e.base_url)
                .map_err(|m| format!("engine {:?} base_url: {m}", e.name))?;
            if let Some(k) = &e.api_key_env {
                // Must be an env var NAME, never a literal key.
                if k.is_empty()
                    || !k
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                {
                    return Err(format!(
                        "engine {:?} api_key_env {:?} is not an env var name",
                        e.name, k
                    ));
                }
            }
            if e.audit.checked_date.len() != 10 || e.audit.terms_source.is_empty() {
                return Err(format!("engine {:?} audit record incomplete", e.name));
            }
        }
        if self.cache_ttl_secs == 0 || self.cache_max_bytes == 0 {
            return Err("cache ttl/bytes must be non-zero".into());
        }
        if self.global_deadline_ms == 0 || self.global_deadline_ms > 120_000 {
            return Err("global_deadline_ms out of bounds".into());
        }
        // Docs sources (Leg 5D): IDs must parse in the §3.2 grammar and
        // labels must be estate labels. Edging admits sfw, nsfw, and both
        // (it is the NSFW tree); the musashi-side refusal does not apply.
        let mut doc_ids = std::collections::HashSet::new();
        for ds in &self.docs_sources {
            let parsed = crate::docs::LibraryId::parse(&ds.id)
                .map_err(|e| format!("docs source {}: {e}", ds.id))?;
            if !doc_ids.insert(parsed.base_id()) {
                return Err(format!("duplicate docs source id {:?}", ds.id));
            }
            if !matches!(ds.label.as_str(), "sfw" | "nsfw" | "both") {
                return Err(format!(
                    "docs source {:?} has unknown label {:?}",
                    ds.id, ds.label
                ));
            }
            if ds.root.trim().is_empty() {
                return Err(format!("docs source {:?} has an empty root", ds.id));
            }
        }
        Ok(())
    }

    /// Whether an engine is enabled under the active profile (§3.1/§3.2).
    pub fn engine_enabled(&self, e: &EngineConfig) -> bool {
        if e.disabled == Some(true) {
            return false;
        }
        // Audit gate: unconfirmed/restricted engines are disabled by
        // default; enabling requires the explicit acknowledgement act.
        if e.audit.judgement != Judgement::Permitted
            && e.acknowledge_judgement.as_ref() != Some(&e.audit.judgement)
        {
            return false;
        }
        match self.profile {
            Profile::Local => false, // local profile: no external engines
            Profile::Standard => {
                // Keyless documented-API/RSS/JSON only.
                e.api_key_env.is_none()
                    && matches!(
                        e.adapter,
                        AdapterKind::JsonApi | AdapterKind::Rss | AdapterKind::Mediawiki
                    )
                    && e.audit.judgement == Judgement::Permitted
            }
            Profile::Full => true,
        }
    }

    pub fn enabled_engines(&self) -> Vec<&EngineConfig> {
        self.engines
            .iter()
            .filter(|e| self.engine_enabled(e))
            .collect()
    }
}
