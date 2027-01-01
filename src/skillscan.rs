//! skillscan — integration with the estate malicious-skill checker.
//!
//! Skill content is UNTRUSTED DATA: this module only ever invokes the
//! `skillscan` binary as a subprocess over files/URLs and reads its report.
//! It never executes, sources, or installs anything it scans.
//!
//! CLI contract (skillscan 0.1.0): `skillscan [--intel <path>] check <dir>
//! [--json]`, `check-url <url> [--json]`, `refresh`, `--version`. The
//! advisory `assess <dir> [--model <name>] [--rose-url <url>]` verb
//! (SkillSlicer step 3A) is relayed by [`SkillScan::assess`] when the
//! configured binary provides it.
//! Exit codes: 0 CLEAN, 1 FINDINGS, 2 BLOCK.
//!
//! Binary resolution: `$SKILLSCAN_BIN`, else `skillscan` on `PATH`.
//! Intel resolution: this app's own cached bundle (see
//! `SkillScan::default_intel_path`), passed explicitly via `--intel` when the file exists; otherwise the
//! binary's own resolution order applies. Seed the cache by copying the
//! core worktree's `intel.json` there; refresh it in place with
//! `<app> skillscan refresh` (runs `skillscan --intel <cache> refresh`,
//! which atomically swaps the bundle and keeps the old one on failure).

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Findings,
    Block,
}

impl Verdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Clean => "CLEAN",
            Verdict::Findings => "FINDINGS",
            Verdict::Block => "BLOCK",
        }
    }
    /// Process exit code mirroring the skillscan contract.
    pub fn exit_code(&self) -> i32 {
        match self {
            Verdict::Clean => 0,
            Verdict::Findings => 1,
            Verdict::Block => 2,
        }
    }
    pub fn is_block(&self) -> bool {
        matches!(self, Verdict::Block)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Finding {
    pub layer: String,
    pub rule: String,
    pub file: String,
    pub evidence: String,
    #[serde(default)]
    pub weight: u32,
    #[serde(default)]
    pub block: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct RawReport {
    target: String,
    #[serde(default)]
    score: u32,
    verdict: String,
    #[serde(default)]
    findings: Vec<Finding>,
    #[serde(default)]
    files_scanned: u64,
}

#[derive(Debug, Clone)]
pub struct ScanReport {
    pub target: String,
    pub score: u32,
    pub verdict: Verdict,
    pub findings: Vec<Finding>,
    pub files_scanned: u64,
}

impl ScanReport {
    fn from_raw(r: RawReport) -> Result<Self, String> {
        let verdict = match r.verdict.as_str() {
            "CLEAN" => Verdict::Clean,
            "FINDINGS" => Verdict::Findings,
            "BLOCK" => Verdict::Block,
            other => return Err(format!("skillscan: unknown verdict {other:?}")),
        };
        Ok(Self {
            target: r.target,
            score: r.score,
            verdict,
            findings: r.findings,
            files_scanned: r.files_scanned,
        })
    }
}

/// Render a report for the terminal. BLOCK is deliberately unmissable and
/// is never rendered as a pass: callers must propagate `verdict.exit_code()`.
pub fn render(report: &ScanReport) -> String {
    let mut out = String::new();
    match report.verdict {
        Verdict::Block => {
            out.push_str("============================================================\n");
            out.push_str("!!! BLOCK !!! BLOCK !!! BLOCK !!!\n");
            out.push_str("skillscan verdict: BLOCK — malicious-skill indicators found.\n");
            out.push_str("DO NOT INSTALL, RUN, OR TRUST THIS SKILL.\n");
            out.push_str("============================================================\n");
        }
        Verdict::Findings => {
            out.push_str("!! FINDINGS — suspicious indicators below the block threshold.\n");
            out.push_str("skillscan verdict: FINDINGS — review before any use.\n");
        }
        Verdict::Clean => {
            out.push_str("skillscan verdict: CLEAN — no indicators found.\n");
        }
    }
    for f in &report.findings {
        let tag = if f.block { "BLOCK" } else { "warn" };
        out.push_str(&format!(
            "[{tag}] {}/{} file={} evidence={}\n",
            f.layer, f.rule, f.file, f.evidence
        ));
    }
    out.push_str(&format!("score: {} (block threshold 60)\n", report.score));
    out.push_str(&format!("verdict: {}\n", report.verdict.as_str()));
    out
}

#[derive(Debug, Clone)]
pub struct SkillScan {
    binary: PathBuf,
    intel: Option<PathBuf>,
}

impl SkillScan {
    pub fn with_binary(binary: PathBuf, intel: Option<PathBuf>) -> Self {
        Self { binary, intel }
    }

    /// This app's own cached intel bundle:
    /// `$XDG_CACHE_HOME/edging/skillscan/intel.json`.
    pub fn default_intel_path() -> PathBuf {
        crate::xdg::cache_dir().join("skillscan").join("intel.json")
    }

    pub fn discover() -> Self {
        let binary = std::env::var_os("SKILLSCAN_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("skillscan"));
        let intel_path = Self::default_intel_path();
        let intel = intel_path.is_file().then_some(intel_path);
        Self { binary, intel }
    }

    fn base_command(&self) -> Command {
        let mut cmd = Command::new(&self.binary);
        if let Some(intel) = &self.intel {
            cmd.arg("--intel").arg(intel);
        }
        cmd
    }

    fn run_scan(&self, subcommand: &str, target: &str) -> Result<ScanReport, String> {
        let out = self
            .base_command()
            .arg(subcommand)
            .arg(target)
            .arg("--json")
            .output()
            .map_err(|e| format!("skillscan: cannot run {:?}: {e}", self.binary))?;
        let code = out.status.code().unwrap_or(-1);
        if !matches!(code, 0..=2) {
            return Err(format!(
                "skillscan: exit {code}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let raw: RawReport = serde_json::from_slice(&out.stdout).map_err(|e| {
            format!(
                "skillscan: unparseable report ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        })?;
        let report = ScanReport::from_raw(raw)?;
        // The verdict and the exit code must agree; a mismatch is an error,
        // never a silent pass.
        if report.verdict.exit_code() != code {
            return Err(format!(
                "skillscan: verdict {} disagrees with exit code {code}",
                report.verdict.as_str()
            ));
        }
        Ok(report)
    }

    /// Run the checker's advisory `assess` verb over one skill
    /// directory and relay its artefact verbatim (SkillSlicer
    /// step 3B passthrough). The artefact is the step-3A shape
    /// (`advisory: true`, an aggregate `assessment.level`); this
    /// app validates only that the reply is a JSON object
    /// carrying `advisory: true` — the assessment itself is the
    /// checker's, and its level never changes any outcome here.
    /// A checker binary without an `assess` verb (the deployed
    /// `skillscan` today) fails the invocation, and the error
    /// names the assess route: `skillscan assess: ...`.
    pub fn assess(
        &self,
        dir: &Path,
        model: Option<&str>,
        rose_url: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        let mut cmd = self.base_command();
        cmd.arg("assess").arg(dir);
        if let Some(model) = model {
            cmd.arg("--model").arg(model);
        }
        if let Some(url) = rose_url {
            cmd.arg("--rose-url").arg(url);
        }
        let out = cmd
            .output()
            .map_err(|e| format!("skillscan assess: cannot run {:?}: {e}", self.binary))?;
        if !out.status.success() {
            return Err(format!(
                "skillscan assess: exit {}: {}",
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let artefact: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| {
            format!(
                "skillscan assess: unparseable artefact ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        })?;
        if artefact["advisory"] != serde_json::Value::Bool(true) {
            return Err(format!(
                "skillscan assess: malformed artefact (advisory is not true): {}",
                String::from_utf8_lossy(&out.stdout)
            ));
        }
        Ok(artefact)
    }

    /// Check one skill directory (or a tree of skills). Data only — the
    /// target is never executed.
    pub fn check_dir(&self, dir: &Path) -> Result<ScanReport, String> {
        self.run_scan("check", &dir.to_string_lossy())
    }

    /// Check a source URL: skillscan fetches it as data only and scans it.
    pub fn check_url(&self, url: &str) -> Result<ScanReport, String> {
        self.run_scan("check-url", url)
    }

    /// Refresh this app's cached intel bundle in place via the binary's
    /// `refresh` subcommand (atomic swap; old bundle kept on failure).
    pub fn refresh_intel(&self) -> Result<String, String> {
        let intel = Self::default_intel_path();
        if let Some(parent) = intel.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("skillscan: cannot create {}: {e}", parent.display()))?;
        }
        let out = Command::new(&self.binary)
            .arg("--intel")
            .arg(&intel)
            .arg("refresh")
            .output()
            .map_err(|e| format!("skillscan: cannot run {:?}: {e}", self.binary))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.status.success() {
            Ok(text)
        } else {
            Err(format!("skillscan refresh failed: {}", text.trim()))
        }
    }
}
