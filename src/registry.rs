//! edging-registry: typed, validated source registry (DESIGN §5) and the
//! candidate-record schema (DESIGN §7). Original estate code for NTRanch.
//! Validation failures are load errors, never warnings (§5.1).

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;

pub const ORG: &str = "ntranch";
pub const TOOL: &str = "edging";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryError(pub String);
impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "registry load error: {}", self.0)
    }
}
impl std::error::Error for RegistryError {}
fn err<T>(m: impl Into<String>) -> Result<T, RegistryError> {
    Err(RegistryError(m.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Label {
    Sfw,
    Nsfw,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtefactClass {
    Skill,
    Task,
    McpServer,
    Harness,
    Adapter,
    TrainingLoop,
    Hyperparameters,
    McpExtension,
    Game,
    Model,
    Dataset,
    Media,
    Paper,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Discovery {
    Api,
    Metasearch,
    Local,
    Manual,
}

/// One source entry, DESIGN §5.1. Unknown fields are a load error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceEntry {
    pub id: String,
    pub name: String,
    pub base: String,
    pub artefact_classes: Vec<ArtefactClass>,
    pub discovery: Discovery,
    pub route: String,
    pub label: Label,
    pub gates: Vec<String>,
    pub default_enabled: bool,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    #[serde(default, rename = "source")]
    pub sources: Vec<SourceEntry>,
}

fn is_kebab(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
}

impl Registry {
    pub fn default_registry() -> Result<Self, RegistryError> {
        default_registry()
    }
    pub fn from_toml(text: &str) -> Result<Self, RegistryError> {
        let reg: Registry =
            toml::from_str(text).map_err(|e| RegistryError(format!("toml: {e}")))?;
        reg.validate()?;
        Ok(reg)
    }

    pub fn validate(&self) -> Result<(), RegistryError> {
        let mut seen: HashSet<&str> = HashSet::new();
        for s in &self.sources {
            if !is_kebab(&s.id) {
                return err(format!("source id {:?} is not stable kebab-case", s.id));
            }
            if !seen.insert(s.id.as_str()) {
                return err(format!("duplicate source id {:?}", s.id));
            }
            if s.name.trim().is_empty() {
                return err(format!("source {:?} has an empty name", s.id));
            }
            // Unlabelled entries are impossible by construction (label is a
            // required field), but an empty artefact class list is the
            // equivalent defect and is likewise a load error.
            if s.artefact_classes.is_empty() {
                return err(format!("source {:?} declares no artefact classes", s.id));
            }
            let u = url::Url::parse(&s.base)
                .map_err(|e| RegistryError(format!("source {:?} base: {e}", s.id)))?;
            if !matches!(u.scheme(), "http" | "https") && s.discovery != Discovery::Local {
                return err(format!("source {:?} base must be http(s)", s.id));
            }
            // §5.2: a `both` entry in edging must carry the per-artefact
            // gate that labels at intake.
            if s.label == Label::Both && s.gates.is_empty() {
                return err(format!(
                    "source {:?} is labelled `both` but carries no labelling gate",
                    s.id
                ));
            }
            if s.route.trim().is_empty() {
                return err(format!("source {:?} has an empty route", s.id));
            }
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&SourceEntry> {
        self.sources.iter().find(|s| s.id == id)
    }
}

/// The shipped default registry (DESIGN §5.3, edging population; the full
/// population lands in Phase 4 — this is the minimal validated seed).
pub fn default_registry() -> Result<Registry, RegistryError> {
    Registry::from_toml(include_str!("../default_registry.toml"))
}

// ---------------------------------------------------------------------------
// Candidate record schema (DESIGN §7). Emission is Phase 5; the types and
// their validation live here from Phase 2.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentLabel {
    Sfw,
    Nsfw,
    Both,
    Unclassified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LicenceStatus {
    Found,
    Absent,
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TriageState {
    New,
    Shortlisted,
    Rejected,
    HandedOff,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinderInfo {
    pub tool: String,
    pub version: String,
    pub org: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateSource {
    pub registry_id: String,
    pub name: String,
    pub base: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LicenceAsFound {
    pub status: LicenceStatus,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub query: String,
    pub engines: Vec<String>,
    pub rank: usize,
    pub score: f64,
    #[serde(default)]
    pub merged_from: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Triage {
    pub state: TriageState,
    pub by: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    pub pipeline: String,
    pub gates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateRecord {
    pub candidate_id: String,
    pub schema: String,
    pub discovered_at: String,
    pub finder: FinderInfo,
    pub source: CandidateSource,
    pub title: String,
    pub url: String,
    pub artefact_class: ArtefactClass,
    pub content_label: ContentLabel,
    pub licence_as_found: LicenceAsFound,
    pub provenance: Provenance,
    pub triage: Triage,
    pub handoff: Handoff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
}

impl CandidateRecord {
    /// §7 edging rule: an undeterminable candidate label is `unclassified`,
    /// and in edging `unclassified` is treated as nsfw-side.
    pub fn effective_label(&self) -> ContentLabel {
        match self.content_label {
            ContentLabel::Unclassified => ContentLabel::Nsfw,
            other => other,
        }
    }

    pub fn validate(&self) -> Result<(), RegistryError> {
        if self.schema != "estate-candidate/1" {
            return err(format!(
                "candidate schema {:?} is not estate-candidate/1",
                self.schema
            ));
        }
        if self.finder.tool != TOOL || self.finder.org != ORG {
            return err("candidate finder identity is not edging/ntranch");
        }
        if self.candidate_id.is_empty() || self.title.trim().is_empty() {
            return err("candidate has an empty id or title");
        }
        url::Url::parse(&self.url).map_err(|e| RegistryError(format!("candidate url: {e}")))?;
        // The finder never writes `handed-off`; the pipeline consumer does.
        if self.triage.state == TriageState::HandedOff {
            return err("finder must not emit triage.state = handed-off");
        }
        Ok(())
    }
}
