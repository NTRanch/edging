//! skills — the skills-CLI capability set (Vercel `skills` census,
//! 2026-12-30), implemented in edging's own idiom over the estate
//! skillscan checker. This module is edging's programmatic surface for
//! the whole set (census divergence D4: parity is this crate's Rust API,
//! not a JS library entry).
//!
//! Estate divergences, by design (CENSUS.md):
//! - D1: every acquisition path (add / use / install / sync / update)
//!   gates through skillscan BEFORE any write. A BLOCK verdict refuses
//!   with no bypass flag and no warn-and-install; a missing or failing
//!   skillscan binary fails closed.
//! - D2: no telemetry is ever sent; the Vercel opt-out flags/env vars
//!   are accepted as no-ops.
//! - D3: Notion sources are NOT-BUILT (refused with the reason named).
//! - D5: `find` queries GitHub search plus local trees; the skills.sh
//!   directory refuses automated fetches (HTTP 403).

use crate::skillscan::{ScanReport, SkillScan, Verdict};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

// ---------------------------------------------------------------- agents

/// One row of the agent targeting table (census: Vercel docs/agents.md,
/// fetched firsthand 2026-12-30). Paths are relative: project paths to
/// the project root, global paths to the home directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent {
    pub id: &'static str,
    pub project: &'static str,
    pub global: Option<&'static str>,
}

const SHARED: &[&str] = &[
    "amp",
    "antigravity-cli",
    "autohand-code",
    "augment",
    "cline",
    "codestudio",
    "codex",
    "command-code",
    "crush",
    "cursor",
    "deepagents",
    "devin",
    "dexto",
    "droid",
    "firebender",
    "fx",
    "gemini-cli",
    "github-copilot",
    "goose",
    "grok",
    "junie",
    "kilo",
    "kimchi",
    "kimi-code-cli",
    "kiro-cli",
    "loaf",
    "mcpjam",
    "minimax-code",
    "mistral-vibe",
    "mux",
    "opencode",
    "openhands",
    "pi",
    "posit-assistant",
    "qoder",
    "qoder-cn",
    "qwen-code",
    "reasonix",
    "rovodev",
    "roo",
    "sarvam-code",
    "tabnine-cli",
    "warp",
    "windsurf",
    "zed",
    "zcode",
    "zencoder",
    "zenflow",
    "pochi",
];

const DISTINCT: &[(&str, &str, Option<&str>)] = &[
    (
        "aider-desk",
        ".aider-desk/skills/",
        Some(".aider-desk/skills/"),
    ),
    (
        "antigravity",
        ".agents/skills/",
        Some(".gemini/config/skills/"),
    ),
    ("astrbot", "data/skills/", Some(".astrbot/data/skills/")),
    ("bob", ".bob/skills/", Some(".bob/skills/")),
    ("claude-code", ".claude/skills/", Some(".claude/skills/")),
    ("openclaw", ".agents/skills/", Some(".openclaw/skills/")),
    (
        "codearts-agent",
        ".codeartsdoer/skills/",
        Some(".codeartsdoer/skills/"),
    ),
    (
        "codebuddy",
        ".codebuddy/skills/",
        Some(".codebuddy/skills/"),
    ),
    (
        "codemaker",
        ".codemaker/skills/",
        Some(".codemaker/skills/"),
    ),
    ("continue", ".continue/skills/", Some(".continue/skills/")),
    (
        "cortex",
        ".agents/skills/",
        Some(".snowflake/cortex/skills/"),
    ),
    ("eve", "agent/skills/", None),
    ("forgecode", ".forge/skills/", Some(".agents/skills/")),
    ("hermes-agent", ".agents/skills/", Some(".hermes/skills/")),
    (
        "inference-sh",
        ".inferencesh/skills/",
        Some(".inferencesh/skills/"),
    ),
    ("jazz", ".jazz/skills/", Some(".agents/skills/")),
    ("kode", ".kode/skills/", Some(".kode/skills/")),
    ("lingma", ".lingma/skills/", Some(".lingma/skills/")),
    ("moxby", ".moxby/skills/", Some(".moxby/skills/")),
    ("ona", ".agents/skills/", Some(".ona/skills/")),
    ("replit", ".agents/skills/", None),
    ("promptscript", ".agents/skills/", None),
    (
        "terramind",
        ".terramind/skills/",
        Some(".terramind/skills/"),
    ),
    (
        "tinycloud",
        ".tinycloud/skills/",
        Some(".tinycloud/skills/"),
    ),
    ("trae", ".trae/skills/", Some(".trae/skills/")),
    ("trae-cn", ".trae/skills/", Some(".trae-cn/skills/")),
    ("neovate", ".neovate/skills/", Some(".neovate/skills/")),
    ("adal", ".adal/skills/", Some(".adal/skills/")),
    (
        "universal",
        ".agents/skills/",
        Some(".config/agents/skills/"),
    ),
];

/// The full targeting table (~79 agents).
pub fn agents() -> Vec<Agent> {
    let mut out: Vec<Agent> = SHARED
        .iter()
        .map(|id| Agent {
            id,
            project: ".agents/skills/",
            global: Some(".agents/skills/"),
        })
        .collect();
    out.extend(DISTINCT.iter().map(|(id, p, g)| Agent {
        id,
        project: p,
        global: *g,
    }));
    out
}

pub fn agent(id: &str) -> Option<Agent> {
    agents().into_iter().find(|a| a.id == id)
}

// ---------------------------------------------------------------- roots

/// Where a skills operation acts. `project` is the project root (the
/// lockfile and `.agents/skills/` live there); `home` anchors global
/// scope. Tests point both at temp dirs.
#[derive(Debug, Clone)]
pub struct Roots {
    pub project: PathBuf,
    pub home: PathBuf,
}

impl Roots {
    pub fn from_env(project: PathBuf) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        Self { project, home }
    }
    pub fn canonical_dir(&self, global: bool) -> PathBuf {
        if global {
            self.home.join(".agents/skills")
        } else {
            self.project.join(".agents/skills")
        }
    }
    pub fn lock_path(&self, global: bool) -> PathBuf {
        if global {
            self.home.join(".agents/.skill-lock.json")
        } else {
            self.project.join("skills-lock.json")
        }
    }
    fn agent_dir(&self, a: &Agent, global: bool) -> Option<PathBuf> {
        if global {
            a.global.map(|g| self.home.join(g))
        } else {
            Some(self.project.join(a.project))
        }
    }
}

// ---------------------------------------------------------------- hash

const HASH_SKIP: &[&str] = &["metadata.json", ".git", "__pycache__", "__pypackages__"];

/// The lockfile v2 `computedHash`: SHA-256 over the skill folder feeding
/// `path NUL decimal-length NUL content` per file — paths relative with
/// `/`, sorted by raw UTF-8 bytes, CRLF→LF in text files (no NUL byte),
/// symlinks followed within the skill folder (broken, looping, and
/// escaping links skipped). Reproduces the census test vectors.
pub fn computed_hash(dir: &Path) -> Result<String, String> {
    let root = dir
        .canonicalize()
        .map_err(|e| format!("hash: cannot resolve {}: {e}", dir.display()))?;
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    collect(&root, &root, &mut visited, &mut files)?;
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut framed: Vec<u8> = Vec::new();
    for (rel, abs) in &files {
        let mut content =
            std::fs::read(abs).map_err(|e| format!("hash: cannot read {}: {e}", abs.display()))?;
        if !content.contains(&0) {
            content = crlf_to_lf(&content);
        }
        framed.extend_from_slice(rel.as_bytes());
        framed.push(0);
        framed.extend_from_slice(content.len().to_string().as_bytes());
        framed.push(0);
        framed.extend_from_slice(&content);
    }
    Ok(crate::docs::sha256_hex(&framed))
}

fn crlf_to_lf(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

fn collect(
    root: &Path,
    dir: &Path,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let canon = dir
        .canonicalize()
        .map_err(|e| format!("hash: cannot resolve {}: {e}", dir.display()))?;
    if !visited.insert(canon.clone()) {
        return Ok(()); // symlink loop
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("hash: cannot read {}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if HASH_SKIP.contains(&name.as_str()) {
            continue;
        }
        let md = match std::fs::metadata(&path) {
            Ok(m) => m,         // follows symlinks
            Err(_) => continue, // broken symlink: skipped per spec
        };
        let target = path.canonicalize().unwrap_or_default();
        if !target.starts_with(root) {
            continue; // escapes the skill folder: skipped per spec
        }
        if md.is_dir() {
            collect(root, &path, visited, out)?;
        } else if md.is_file() {
            let rel = target
                .strip_prefix(root)
                .unwrap_or(&target)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, target));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- lockfile

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LockEntry {
    pub source: String,
    #[serde(rename = "sourceType")]
    pub source_type: String,
    #[serde(rename = "skillPath")]
    pub skill_path: String,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub ref_: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(rename = "installMode", default = "default_mode")]
    pub install_mode: String,
    #[serde(rename = "computedHash", default)]
    pub computed_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

fn default_mode() -> String {
    "symlink".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockFile {
    pub version: u32,
    #[serde(default)]
    pub skills: BTreeMap<String, LockEntry>,
}

impl Default for LockFile {
    fn default() -> Self {
        Self {
            version: 2,
            skills: BTreeMap::new(),
        }
    }
}

impl LockFile {
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("lock: cannot read {}: {e}", path.display()))?;
        let mut lock: LockFile = serde_json::from_str(&text)
            .map_err(|e| format!("lock: {} is not valid v2 JSON: {e}", path.display()))?;
        if lock.version < 2 {
            // v1 upgrade, offline (census): entries whose on-disk hash is
            // unknown get an empty hash until refetched; the in-memory
            // form is v2 either way.
            lock.version = 2;
        }
        Ok(lock)
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("lock: cannot create {}: {e}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| format!("lock: {e}"))?;
        std::fs::write(path, text + "\n")
            .map_err(|e| format!("lock: cannot write {}: {e}", path.display()))
    }
}

// ---------------------------------------------------------------- helpers

/// Minimal glob: `*` (any run) and `?` (one char), whole-string match.
pub fn glob_match(pat: &str, s: &str) -> bool {
    fn inner(p: &[u8], s: &[u8]) -> bool {
        if p.is_empty() {
            return s.is_empty();
        }
        match p[0] {
            b'*' => (0..=s.len()).any(|i| inner(&p[1..], &s[i..])),
            b'?' => !s.is_empty() && inner(&p[1..], &s[1..]),
            c => s.first() == Some(&c) && inner(&p[1..], &s[1..]),
        }
    }
    inner(pat.as_bytes(), s.as_bytes())
}

/// The skill name from a SKILL.md's frontmatter `name:`, else the
/// directory name.
pub fn skill_name(dir: &Path) -> String {
    if let Ok(text) = std::fs::read_to_string(dir.join("SKILL.md")) {
        let mut in_fm = false;
        for line in text.lines() {
            if line.trim() == "---" {
                if in_fm {
                    break;
                }
                in_fm = true;
                continue;
            }
            if in_fm {
                if let Some(v) = line.trim().strip_prefix("name:") {
                    let v = v.trim().trim_matches('"').trim_matches('\'');
                    if !v.is_empty() {
                        return v.to_string();
                    }
                }
            }
        }
    }
    dir.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string()
}

/// Discover skill folders in a fetched tree: the root itself, or any
/// directory up to depth 3 holding a SKILL.md.
pub fn discover_skills(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if dir.join("SKILL.md").is_file() {
            out.push(dir.to_path_buf());
            return;
        }
        if depth >= 3 {
            return;
        }
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        entries.sort();
        for e in entries {
            let name = e
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if e.is_dir() && !HASH_SKIP.contains(&name.as_str()) && !name.starts_with('.') {
                walk(&e, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    if root.is_dir() {
        walk(root, 0, &mut out);
    }
    out
}

/// Recursive copy (real files; symlinks resolved to their content),
/// skipping the hash-skip names. This is how canonical copies are made:
/// the estate keeps no symlink copies of skill content.
pub fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst)
        .map_err(|e| format!("copy: cannot create {}: {e}", dst.display()))?;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(src)
        .map_err(|e| format!("copy: cannot read {}: {e}", src.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if HASH_SKIP.contains(&name.as_str()) {
            continue;
        }
        let target = dst.join(&name);
        match std::fs::metadata(&path) {
            Ok(md) if md.is_dir() => copy_tree(&path, &target)?,
            Ok(_) => {
                std::fs::copy(&path, &target).map_err(|e| {
                    format!("copy: {} -> {}: {e}", path.display(), target.display())
                })?;
            }
            Err(_) => continue, // broken symlink: skipped
        }
    }
    Ok(())
}

pub fn remove_tree(path: &Path) -> Result<(), String> {
    if path.is_symlink() || path.is_file() {
        std::fs::remove_file(path).map_err(|e| format!("remove: {}: {e}", path.display()))
    } else if path.is_dir() {
        std::fs::remove_dir_all(path).map_err(|e| format!("remove: {}: {e}", path.display()))
    } else {
        Ok(())
    }
}

fn run(cmd: &str, args: &[&str], dir: Option<&Path>) -> Result<String, String> {
    let mut c = Command::new(cmd);
    c.args(args);
    if let Some(d) = dir {
        c.current_dir(d);
    }
    let out = c.output().map_err(|e| format!("{cmd}: cannot run: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(format!(
            "{cmd} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn stage_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "edging-stage-{tag}-{}-{nanos}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

// ---------------------------------------------------------------- sources

/// A fetched source tree in a staging directory.
pub struct Fetched {
    pub dir: PathBuf,
    pub source_type: String,
    pub ref_: Option<String>,
    pub commit: Option<String>,
}

/// Resolve a source string to a local directory (clone / copy / download
/// into `stage`). Source forms: local path, GitHub shorthand
/// `owner/repo[@ref|@skill]`, any git URL, GitHub/GitLab/Azure URLs,
/// direct SKILL.md or archive URLs, bare-domain well-known endpoints.
/// Notion URLs are NOT-BUILT (D3).
pub fn fetch_source(source: &str, stage: &Path) -> Result<Fetched, String> {
    if source.contains("notion.") || source.contains("notion.so") {
        return Err(
            "Notion sources are NOT-BUILT (divergence D3): they ride expiring signed URLs and a Notion-side toolchain the estate does not carry"
                .to_string(),
        );
    }
    let _ = remove_tree(stage);
    std::fs::create_dir_all(stage)
        .map_err(|e| format!("fetch: cannot create {}: {e}", stage.display()))?;

    // Local path.
    let as_path = Path::new(source);
    if as_path.is_dir() {
        let inner = stage.join("tree");
        copy_tree(as_path, &inner)?;
        return Ok(Fetched {
            dir: inner,
            source_type: "local".into(),
            ref_: None,
            commit: None,
        });
    }
    if as_path.is_file() && source.ends_with("SKILL.md") {
        let inner = stage.join("tree");
        std::fs::create_dir_all(&inner).map_err(|e| format!("fetch: {e}"))?;
        std::fs::copy(as_path, inner.join("SKILL.md")).map_err(|e| format!("fetch: {e}"))?;
        return Ok(Fetched {
            dir: inner,
            source_type: "local".into(),
            ref_: None,
            commit: None,
        });
    }

    // GitHub shorthand owner/repo, optional @ref-or-skill suffix.
    let is_shorthand = !source.contains("://")
        && !source.starts_with("git@")
        && source.matches('/').count() == 1
        && !source.contains(char::is_whitespace);
    if is_shorthand {
        let (repo, suffix) = match source.split_once('@') {
            Some((r, s)) => (r, Some(s.to_string())),
            None => (source, None),
        };
        let url = format!("https://github.com/{repo}.git");
        return git_fetch(&url, suffix.as_deref(), stage, "github");
    }

    // Any git URL (https/ssh, *.git, or a known host page URL).
    if source.contains("://") || source.starts_with("git@") {
        if source.ends_with(".md") {
            // Direct download of a single SKILL.md.
            let inner = stage.join("tree");
            std::fs::create_dir_all(&inner).map_err(|e| format!("fetch: {e}"))?;
            run(
                "curl",
                &[
                    "-fsSL",
                    "--max-time",
                    "60",
                    "-o",
                    &inner.join("SKILL.md").to_string_lossy(),
                    source,
                ],
                None,
            )?;
            return Ok(Fetched {
                dir: inner,
                source_type: "download".into(),
                ref_: None,
                commit: None,
            });
        }
        if source.ends_with(".tar.gz") || source.ends_with(".tgz") || source.ends_with(".tar") {
            let file = stage.join("pkg.tar.gz");
            run(
                "curl",
                &[
                    "-fsSL",
                    "--max-time",
                    "120",
                    "-o",
                    &file.to_string_lossy(),
                    source,
                ],
                None,
            )?;
            let inner = stage.join("tree");
            std::fs::create_dir_all(&inner).map_err(|e| format!("fetch: {e}"))?;
            run(
                "tar",
                &[
                    "-xf",
                    &file.to_string_lossy(),
                    "-C",
                    &inner.to_string_lossy(),
                ],
                None,
            )?;
            return Ok(Fetched {
                dir: inner,
                source_type: "download".into(),
                ref_: None,
                commit: None,
            });
        }
        if source.ends_with(".zip") {
            let file = stage.join("pkg.zip");
            run(
                "curl",
                &[
                    "-fsSL",
                    "--max-time",
                    "120",
                    "-o",
                    &file.to_string_lossy(),
                    source,
                ],
                None,
            )?;
            let inner = stage.join("tree");
            std::fs::create_dir_all(&inner).map_err(|e| format!("fetch: {e}"))?;
            run(
                "unzip",
                &[
                    "-q",
                    "-o",
                    &file.to_string_lossy(),
                    "-d",
                    &inner.to_string_lossy(),
                ],
                None,
            )?;
            return Ok(Fetched {
                dir: inner,
                source_type: "download".into(),
                ref_: None,
                commit: None,
            });
        }
        // A bare domain is a well-known endpoint; anything else with a
        // host is treated as a git remote (GitHub tree URLs included:
        // the path tail after the repo is resolved by discovery).
        let after_scheme = source.split("://").nth(1).unwrap_or(source);
        if !after_scheme.trim_end_matches('/').contains('/') && !source.starts_with("git@") {
            return well_known_fetch(source, stage);
        }
        if let Some(idx) = source.find("/tree/") {
            // GitHub tree URL: clone the repo at the named ref; skill
            // discovery walks the tree to the skill path.
            let repo = &source[..idx];
            let rest = &source[idx + 6..];
            let ref_ = rest.split('/').next().filter(|s| !s.is_empty());
            let url = if repo.ends_with(".git") {
                repo.to_string()
            } else {
                format!("{repo}.git")
            };
            return git_fetch(&url, ref_, stage, "git");
        }
        let (url, suffix) = split_ref_suffix(source);
        return git_fetch(&url, suffix.as_deref(), stage, "git");
    }
    Err(format!("unrecognized source {source:?}"))
}

fn split_ref_suffix(source: &str) -> (String, Option<String>) {
    // `https://host/path#@skill` pack selector, or trailing @ref.
    if let Some((u, frag)) = source.split_once('#') {
        return (
            u.to_string(),
            Some(frag.trim_start_matches('@').to_string()),
        );
    }
    (source.to_string(), None)
}

fn git_fetch(url: &str, suffix: Option<&str>, stage: &Path, kind: &str) -> Result<Fetched, String> {
    let inner = stage.join("tree");
    let try_clone = |branch: Option<&str>| -> Result<(), String> {
        let _ = remove_tree(&inner);
        let mut args = vec!["clone", "--quiet", "--depth", "50"];
        if let Some(b) = branch {
            args.push("--branch");
            args.push(b);
        }
        args.push(url);
        let dest = inner.to_string_lossy().into_owned();
        args.push(&dest);
        run("git", &args, None).map(|_| ())
    };
    // A suffix is a ref if it clones as one; otherwise it names a skill.
    let mut ref_used = None;
    match suffix {
        Some(s) => match try_clone(Some(s)) {
            Ok(()) => ref_used = Some(s.to_string()),
            Err(_) => try_clone(None)?,
        },
        None => try_clone(None)?,
    }
    let commit = run(
        "git",
        &["-C", &inner.to_string_lossy(), "rev-parse", "HEAD"],
        None,
    )
    .map(|s| s.trim().to_string())
    .ok();
    Ok(Fetched {
        dir: inner,
        source_type: kind.into(),
        ref_: ref_used,
        commit,
    })
}

fn well_known_fetch(source: &str, stage: &Path) -> Result<Fetched, String> {
    let base = source.trim_end_matches('/');
    let index_url = format!("{base}/.well-known/skills/index.json");
    let text = run("curl", &["-fsSL", "--max-time", "60", &index_url], None)
        .map_err(|e| format!("well-known: {index_url}: {e}"))?;
    let doc: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("well-known: bad index JSON: {e}"))?;
    let entries = doc
        .get("skills")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if entries.is_empty() {
        return Err(format!("well-known: no skills listed at {index_url}"));
    }
    let inner = stage.join("tree");
    for entry in &entries {
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("skill");
        let url = entry
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("well-known: entry {name} has no url"))?;
        let dir = inner.join(name);
        std::fs::create_dir_all(&dir).map_err(|e| format!("well-known: {e}"))?;
        run(
            "curl",
            &[
                "-fsSL",
                "--max-time",
                "60",
                "-o",
                &dir.join("SKILL.md").to_string_lossy(),
                url,
            ],
            None,
        )?;
    }
    Ok(Fetched {
        dir: inner,
        source_type: "well-known".into(),
        ref_: None,
        commit: None,
    })
}

/// Fetch a locked git source at its pinned commit (install/update).
fn fetch_at_commit(source: &str, commit: &str, stage: &Path) -> Result<Fetched, String> {
    let mut fetched = fetch_source(source, stage)?;
    if fetched.source_type == "github" || fetched.source_type == "git" {
        run(
            "git",
            &[
                "-C",
                &fetched.dir.to_string_lossy(),
                "fetch",
                "--quiet",
                "--depth",
                "50",
                "origin",
                commit,
            ],
            None,
        )
        .and_then(|_| {
            run(
                "git",
                &[
                    "-C",
                    &fetched.dir.to_string_lossy(),
                    "checkout",
                    "--quiet",
                    commit,
                ],
                None,
            )
        })
        .map_err(|e| format!("install: cannot fetch pinned commit {commit}: {e}"))?;
        fetched.commit = Some(commit.to_string());
    }
    Ok(fetched)
}

// ---------------------------------------------------------------- the gate (D1)

/// THE GATE. Runs skillscan over a staged skill directory BEFORE any
/// write. BLOCK refuses; a missing/unrunnable checker is an error, never
/// a pass (fail closed). FINDINGS passes with the report attached so the
/// caller can print it. There is no bypass.
pub fn gate(scan: &SkillScan, dir: &Path) -> Result<ScanReport, String> {
    let report = scan.check_dir(dir).map_err(|e| {
        format!("skillscan gate unavailable — refusing to install (fail closed): {e}")
    })?;
    if report.verdict == Verdict::Block {
        return Err(format!(
            "skillscan verdict: BLOCK — install refused, no bypass exists (D1)\n{}",
            crate::skillscan::render(&report)
        ));
    }
    Ok(report)
}

// ---------------------------------------------------------------- options

#[derive(Debug, Clone, Default)]
pub struct Opts {
    pub global: bool,
    pub agents: Vec<String>,
    pub skills: Vec<String>,
    pub exclude: Vec<String>,
    pub yes: bool,
    pub copy: bool,
    pub json: bool,
    pub list_only: bool,
    pub all: bool,
    pub dry_run: bool,
    pub frozen: bool,
    pub force: bool,
    pub prune: bool,
    pub discover: bool,
    pub no_cleanup: bool,
    pub no_remote: bool,
    pub recursive: bool,
    pub rename: Option<String>,
    pub source_filter: Option<String>,
}

fn selected(name: &str, opts: &Opts) -> bool {
    if opts.exclude.iter().any(|g| glob_match(g, name)) {
        return false;
    }
    opts.skills.is_empty() || opts.skills.iter().any(|g| glob_match(g, name))
}

fn link_into_agents(
    roots: &Roots,
    canonical: &Path,
    name: &str,
    opts: &Opts,
) -> Result<Vec<String>, String> {
    let mut linked = Vec::new();
    let targets: Vec<Agent> = if opts.agents.is_empty() || opts.agents.iter().any(|a| a == "*") {
        agents()
            .into_iter()
            .filter(|a| {
                roots
                    .agent_dir(a, opts.global)
                    .is_some_and(|d| d.parent().is_some_and(|p| p.exists()))
            })
            .collect()
    } else {
        opts.agents
            .iter()
            .map(|id| agent(id).ok_or_else(|| format!("unknown agent {id:?}")))
            .collect::<Result<_, _>>()?
    };
    for a in &targets {
        let Some(dir) = roots.agent_dir(a, opts.global) else {
            continue;
        };
        if dir == roots.canonical_dir(opts.global) {
            continue; // the canonical dir itself needs no link
        }
        let dest = dir.join(name);
        let _ = remove_tree(&dest);
        if opts.copy {
            copy_tree(canonical, &dest)?;
        } else {
            std::fs::create_dir_all(&dir).map_err(|e| format!("link: {e}"))?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(canonical, &dest)
                .map_err(|e| format!("link: {} -> {}: {e}", dest.display(), canonical.display()))?;
            #[cfg(not(unix))]
            copy_tree(canonical, &dest)?;
        }
        linked.push(a.id.to_string());
    }
    Ok(linked)
}

/// Install one already-fetched skill directory: gate first, then write
/// the canonical copy, agent links, and the lock entry. Returns the
/// installed name.
#[allow(clippy::too_many_arguments)]
fn install_one(
    roots: &Roots,
    scan: &SkillScan,
    skill_dir: &Path,
    source: &str,
    source_type: &str,
    skill_path: &str,
    ref_: Option<&str>,
    commit: Option<&str>,
    opts: &Opts,
    lock: &mut LockFile,
) -> Result<String, String> {
    // D1: the gate runs before ANY write.
    let report = gate(scan, skill_dir)?;
    if report.verdict == Verdict::Findings {
        eprintln!(
            "skillscan verdict: FINDINGS for {} — proceeding; review the report",
            skill_dir.display()
        );
    }
    let mut name = skill_name(skill_dir);
    if let Some(new) = &opts.rename {
        name = new.clone();
    }
    let canonical_root = roots.canonical_dir(opts.global);
    let dest = canonical_root.join(&name);
    let _ = remove_tree(&dest);
    copy_tree(skill_dir, &dest)?;
    if let Some(new) = &opts.rename {
        rewrite_frontmatter_name(&dest.join("SKILL.md"), new);
    }
    let hash = computed_hash(&dest)?;
    let linked = link_into_agents(roots, &dest, &name, opts)?;
    lock.skills.insert(
        name.clone(),
        LockEntry {
            source: source.to_string(),
            source_type: source_type.to_string(),
            skill_path: skill_path.to_string(),
            ref_: ref_.map(|s| s.to_string()),
            commit: commit.map(|s| s.to_string()),
            install_mode: if opts.copy {
                "copy".into()
            } else {
                "symlink".into()
            },
            computed_hash: hash,
            agents: linked,
        },
    );
    Ok(name)
}

fn rewrite_frontmatter_name(path: &Path, name: &str) {
    if let Ok(text) = std::fs::read_to_string(path) {
        let mut out = String::new();
        let mut in_fm = false;
        let mut done = false;
        for line in text.lines() {
            if line.trim() == "---" {
                in_fm = !in_fm;
                out.push_str(line);
            } else if in_fm && !done && line.trim_start().starts_with("name:") {
                out.push_str(&format!("name: {name}"));
                done = true;
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        let _ = std::fs::write(path, out);
    }
}

fn rel_skill_path(tree: &Path, skill_dir: &Path) -> String {
    skill_dir
        .strip_prefix(tree)
        .map(|p| {
            let s = p.to_string_lossy().replace('\\', "/");
            if s.is_empty() { ".".to_string() } else { s }
        })
        .unwrap_or_else(|_| ".".to_string())
}

// ---------------------------------------------------------------- add

/// `add`: fetch a source, gate every selected skill, install. With
/// `list_only`, discovers and names the skills without gating or writing.
pub fn add(
    roots: &Roots,
    scan: &SkillScan,
    source: &str,
    opts: &Opts,
) -> Result<Vec<String>, String> {
    let stage = stage_dir("add");
    let fetched = fetch_source(source, &stage)?;
    let found = discover_skills(&fetched.dir);
    if found.is_empty() {
        let _ = remove_tree(&stage);
        return Err(format!("add: no SKILL.md found in {source:?}"));
    }
    let mut names: Vec<String> = found.iter().map(|d| skill_name(d)).collect();
    if opts.list_only {
        let _ = remove_tree(&stage);
        return Ok(names);
    }
    let mut lock = LockFile::load(&roots.lock_path(opts.global))?;
    let mut installed = Vec::new();
    for dir in &found {
        let name = skill_name(dir);
        if !selected(&name, opts) {
            continue;
        }
        let sp = rel_skill_path(&fetched.dir, dir);
        match install_one(
            roots,
            scan,
            dir,
            source,
            &fetched.source_type,
            &sp,
            fetched.ref_.as_deref(),
            fetched.commit.as_deref(),
            opts,
            &mut lock,
        ) {
            Ok(n) => installed.push(n),
            Err(e) => {
                let _ = remove_tree(&stage);
                return Err(e);
            }
        }
    }
    names.retain(|n| installed.contains(n));
    lock.save(&roots.lock_path(opts.global))?;
    let _ = remove_tree(&stage);
    Ok(installed)
}

// ---------------------------------------------------------------- list / check

#[derive(Debug, Clone, Serialize)]
pub struct ListEntry {
    pub name: String,
    pub path: String,
    pub agents: Vec<String>,
    #[serde(rename = "agentIds")]
    pub agent_ids: Vec<String>,
    pub status: String,
}

/// `list`: installed skills with their lock status
/// (tracked / modified / untracked / missing).
pub fn list(
    roots: &Roots,
    global: bool,
    agent_filter: &[String],
) -> Result<Vec<ListEntry>, String> {
    let lock = LockFile::load(&roots.lock_path(global))?;
    let canonical = roots.canonical_dir(global);
    let mut out = Vec::new();
    let mut on_disk: HashSet<String> = HashSet::new();
    if canonical.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&canonical)
            .map_err(|e| format!("list: {e}"))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.join("SKILL.md").is_file())
            .collect();
        entries.sort();
        for dir in entries {
            let name = skill_name(&dir);
            on_disk.insert(name.clone());
            let status = match lock.skills.get(&name) {
                Some(e) => {
                    if computed_hash(&dir).is_ok_and(|h| h == e.computed_hash) {
                        "tracked"
                    } else {
                        "modified"
                    }
                }
                None => "untracked",
            };
            out.push(ListEntry {
                name: name.clone(),
                path: dir.to_string_lossy().to_string(),
                agents: lock
                    .skills
                    .get(&name)
                    .map(|e| e.agents.clone())
                    .unwrap_or_default(),
                agent_ids: lock
                    .skills
                    .get(&name)
                    .map(|e| e.agents.clone())
                    .unwrap_or_default(),
                status: status.to_string(),
            });
        }
    }
    for name in lock.skills.keys() {
        if !on_disk.contains(name) {
            out.push(ListEntry {
                name: name.clone(),
                path: canonical.join(name).to_string_lossy().to_string(),
                agents: lock.skills[name].agents.clone(),
                agent_ids: lock.skills[name].agents.clone(),
                status: "missing".to_string(),
            });
        }
    }
    if !agent_filter.is_empty() {
        out.retain(|e| e.agent_ids.iter().any(|a| agent_filter.contains(a)));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckEntry {
    pub name: String,
    pub scope: String,
    pub source: String,
    pub status: String,
    pub hash: String,
    #[serde(rename = "latestHash")]
    pub latest_hash: String,
    pub modified: bool,
}

/// `check` (read-only): local integrity vs the lock plus, for git
/// sources, an upstream fetch compared by hash. Status is one of
/// up_to_date / outdated / missing / modified / skipped / failed.
pub fn check(roots: &Roots, global: bool, names: &[String]) -> Vec<CheckEntry> {
    let lock = LockFile::load(&roots.lock_path(global)).unwrap_or_default();
    let canonical = roots.canonical_dir(global);
    let mut out = Vec::new();
    for (name, entry) in &lock.skills {
        if !names.is_empty() && !names.contains(name) {
            continue;
        }
        let dir = canonical.join(name);
        let mut status = "up_to_date";
        let mut modified = false;
        let mut latest = entry.computed_hash.clone();
        if !dir.is_dir() {
            status = "missing";
        } else {
            match computed_hash(&dir) {
                Ok(h) if h == entry.computed_hash => {}
                Ok(_) => {
                    status = "modified";
                    modified = true;
                }
                Err(_) => status = "failed",
            }
        }
        if status == "up_to_date" && (entry.source_type == "github" || entry.source_type == "git") {
            // Read-only upstream probe: fetch to a temp stage, compare.
            let stage = stage_dir(&format!("check-{name}"));
            if let Ok(f) = fetch_source(&entry.source, &stage) {
                let skill_dir = if entry.skill_path == "." {
                    f.dir.clone()
                } else {
                    f.dir.join(&entry.skill_path)
                };
                if let Ok(h) = computed_hash(&skill_dir) {
                    latest = h;
                    if latest != entry.computed_hash {
                        status = "outdated";
                    }
                }
            } else {
                status = "skipped";
            }
            let _ = remove_tree(&stage);
        }
        out.push(CheckEntry {
            name: name.clone(),
            scope: if global {
                "global".into()
            } else {
                "project".into()
            },
            source: entry.source.clone(),
            status: status.to_string(),
            hash: entry.computed_hash.clone(),
            latest_hash: latest,
            modified,
        });
    }
    out
}

// ---------------------------------------------------------------- update

/// `update`: re-fetch tracked sources, gate, replace, advance the lock.
/// Local-path skills are skipped with the reinstall command named.
/// Returns (name, status) pairs; status in updated / up_to_date /
/// failed / skipped.
pub fn update(
    roots: &Roots,
    scan: &SkillScan,
    opts: &Opts,
    names: &[String],
) -> Result<Vec<(String, String)>, String> {
    let mut lock = LockFile::load(&roots.lock_path(opts.global))?;
    let keys: Vec<String> = lock
        .skills
        .keys()
        .filter(|n| names.is_empty() || names.contains(n))
        .cloned()
        .collect();
    let mut results = Vec::new();
    for name in keys {
        let entry = lock.skills[&name].clone();
        if let Some(f) = &opts.source_filter {
            if &entry.source != f {
                continue;
            }
        }
        if entry.source_type == "local" {
            eprintln!(
                "update: {name} is a local-path skill — reinstall with: edging add {}",
                entry.source
            );
            results.push((name, "skipped".to_string()));
            continue;
        }
        let stage = stage_dir(&format!("update-{name}"));
        let fetched = match fetch_source(&entry.source, &stage) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("update: {name}: {e}");
                results.push((name, "failed".to_string()));
                continue;
            }
        };
        let skill_dir = if entry.skill_path == "." {
            fetched.dir.clone()
        } else {
            fetched.dir.join(&entry.skill_path)
        };
        if !skill_dir.join("SKILL.md").is_file() {
            if opts.prune {
                // Deleted upstream; prune only if the local copy is
                // verified unchanged against the lock.
                let local = roots.canonical_dir(opts.global).join(&name);
                if computed_hash(&local).is_ok_and(|h| h == entry.computed_hash) {
                    let _ = remove_tree(&local);
                    lock.skills.remove(&name);
                    results.push((name, "pruned".to_string()));
                } else {
                    results.push((name, "failed".to_string()));
                }
            } else {
                results.push((name, "failed".to_string()));
            }
            let _ = remove_tree(&stage);
            continue;
        }
        match install_one(
            roots,
            scan,
            &skill_dir,
            &entry.source,
            &entry.source_type,
            &entry.skill_path,
            fetched.ref_.as_deref(),
            fetched.commit.as_deref(),
            opts,
            &mut lock,
        ) {
            Ok(_) => {
                let changed = lock.skills[&name].computed_hash != entry.computed_hash;
                results.push((
                    name,
                    if changed {
                        "updated".into()
                    } else {
                        "up_to_date".into()
                    },
                ));
            }
            Err(e) => {
                eprintln!("update: {name}: {e}");
                results.push((name, "failed".to_string()));
            }
        }
        let _ = remove_tree(&stage);
    }
    if opts.discover {
        // Install skills newly present in already-tracked git sources.
        let sources: Vec<String> = {
            let mut s: Vec<String> = lock
                .skills
                .values()
                .filter(|e| e.source_type == "github" || e.source_type == "git")
                .map(|e| e.source.clone())
                .collect();
            s.sort();
            s.dedup();
            s
        };
        for source in sources {
            let stage = stage_dir("discover");
            if let Ok(f) = fetch_source(&source, &stage) {
                for dir in discover_skills(&f.dir) {
                    let n = skill_name(&dir);
                    if !lock.skills.contains_key(&n) {
                        let sp = rel_skill_path(&f.dir, &dir);
                        if let Ok(installed) = install_one(
                            roots,
                            scan,
                            &dir,
                            &source,
                            &f.source_type,
                            &sp,
                            f.ref_.as_deref(),
                            f.commit.as_deref(),
                            opts,
                            &mut lock,
                        ) {
                            results.push((installed, "discovered".to_string()));
                        }
                    }
                }
            }
            let _ = remove_tree(&stage);
        }
    }
    lock.save(&roots.lock_path(opts.global))?;
    Ok(results)
}

// ---------------------------------------------------------------- remove

#[derive(Debug, Clone, Serialize)]
pub struct RemoveEntry {
    pub name: String,
    pub status: String,
    pub source: String,
    #[serde(rename = "sourceType")]
    pub source_type: String,
    pub path: String,
    pub scope: String,
    pub agents: Vec<String>,
}

/// `remove`: by skill name or by lock source. `--all` / `'*'` touch
/// lock-tracked skills only; untracked folders are skipped and reported.
pub fn remove(roots: &Roots, targets: &[String], opts: &Opts) -> Result<Vec<RemoveEntry>, String> {
    let mut lock = LockFile::load(&roots.lock_path(opts.global))?;
    let canonical = roots.canonical_dir(opts.global);
    let mut names: Vec<String> = Vec::new();
    if opts.all || targets.iter().any(|t| t == "*") {
        names = lock.skills.keys().cloned().collect();
    } else {
        for t in targets {
            if lock.skills.contains_key(t) {
                names.push(t.clone());
            } else {
                // A target may name a lock source (owner/repo).
                let by_source: Vec<String> = lock
                    .skills
                    .iter()
                    .filter(|(_, e)| &e.source == t)
                    .map(|(n, _)| n.clone())
                    .collect();
                if by_source.is_empty() {
                    // Kept in the list so the loop reports it not_found.
                    names.push(t.clone());
                } else {
                    names.extend(by_source);
                }
            }
        }
    }
    if !opts.skills.is_empty() {
        names.retain(|n| opts.skills.iter().any(|g| glob_match(g, n)));
    }
    let mut out = Vec::new();
    for name in &names {
        let Some(entry) = lock.skills.get(name).cloned() else {
            out.push(RemoveEntry {
                name: name.clone(),
                status: "not_found".into(),
                source: String::new(),
                source_type: String::new(),
                path: canonical.join(name).to_string_lossy().to_string(),
                scope: if opts.global {
                    "global".into()
                } else {
                    "project".into()
                },
                agents: vec![],
            });
            continue;
        };
        // Remove agent links first, then the canonical copy.
        for a in agents() {
            if let Some(dir) = roots.agent_dir(&a, opts.global) {
                if dir != canonical {
                    let link = dir.join(name);
                    if link.is_symlink() {
                        let _ = std::fs::remove_file(&link);
                    } else if opts.copy && link.is_dir() {
                        let _ = remove_tree(&link);
                    }
                }
            }
        }
        let dir = canonical.join(name);
        let status = match remove_tree(&dir) {
            Ok(()) => "removed",
            Err(_) => "failed",
        };
        if status == "removed" {
            lock.skills.remove(name);
        }
        out.push(RemoveEntry {
            name: name.clone(),
            status: status.into(),
            source: entry.source.clone(),
            source_type: entry.source_type.clone(),
            path: dir.to_string_lossy().to_string(),
            scope: if opts.global {
                "global".into()
            } else {
                "project".into()
            },
            agents: entry.agents.clone(),
        });
    }
    // Untracked folders under --all are skipped, and reported as such.
    if opts.all && canonical.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&canonical) {
            for e in rd.filter_map(|e| e.ok()) {
                let p = e.path();
                if p.join("SKILL.md").is_file() {
                    let n = skill_name(&p);
                    if !out.iter().any(|r| r.name == n) {
                        out.push(RemoveEntry {
                            name: n,
                            status: "skipped".into(),
                            source: String::new(),
                            source_type: "untracked".into(),
                            path: p.to_string_lossy().to_string(),
                            scope: if opts.global {
                                "global".into()
                            } else {
                                "project".into()
                            },
                            agents: vec![],
                        });
                    }
                }
            }
        }
    }
    lock.save(&roots.lock_path(opts.global))?;
    Ok(out)
}

/// Locate an npm-bundled skill in the project's node_modules (the
/// install-side counterpart of the sync scan).
fn sync_spot(roots: &Roots, pkg: &str, name: &str) -> Option<PathBuf> {
    let base = roots.project.join("node_modules").join(pkg);
    let mut spots = vec![base.clone()];
    for sub in ["skills", "dist/skills"] {
        let d = base.join(sub);
        if d.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&d) {
                spots.extend(rd.filter_map(|e| e.ok().map(|e| e.path())));
            }
        }
    }
    spots
        .into_iter()
        .find(|s| s.join("SKILL.md").is_file() && skill_name(s) == name)
}

// ---------------------------------------------------------------- install

/// `install`: restore from the lockfile. Each locked source is fetched
/// at its locked ref/commit, hash-verified, gated, and written. Under
/// `frozen`, any hash mismatch or missing hash fails and the lock is
/// left untouched. Returns (name, status) pairs.
pub fn install(
    roots: &Roots,
    scan: &SkillScan,
    opts: &Opts,
) -> Result<Vec<(String, String)>, String> {
    let lock = LockFile::load(&roots.lock_path(opts.global))?;
    let mut work = lock.clone();
    let mut results = Vec::new();
    for (name, entry) in &lock.skills {
        // Sync-tracked entries restore from node_modules, not a remote.
        if entry.source_type == "sync" {
            if let Some(pkg) = entry.source.strip_prefix("npm:") {
                match sync_spot(roots, pkg, name) {
                    Some(spot) if !opts.dry_run => {
                        match install_one(
                            roots,
                            scan,
                            &spot,
                            &entry.source,
                            "sync",
                            ".",
                            None,
                            None,
                            opts,
                            &mut work,
                        ) {
                            Ok(_) => results.push((name.clone(), "installed".to_string())),
                            Err(e) => {
                                eprintln!("install: {name}: {e}");
                                results.push((name.clone(), "failed".to_string()));
                            }
                        }
                    }
                    Some(_) => results.push((name.clone(), "dry_run".to_string())),
                    None => {
                        eprintln!("install: {name}: npm package {pkg} not present in node_modules");
                        results.push((name.clone(), "failed".to_string()));
                    }
                }
                continue;
            }
        }
        let stage = stage_dir(&format!("install-{name}"));
        let fetched = match &entry.commit {
            Some(c) if entry.source_type == "github" || entry.source_type == "git" => {
                fetch_at_commit(&entry.source, c, &stage)
            }
            _ => fetch_source(&entry.source, &stage),
        };
        let fetched = match fetched {
            Ok(f) => f,
            Err(e) => {
                eprintln!("install: {name}: {e}");
                results.push((name.clone(), "failed".to_string()));
                let _ = remove_tree(&stage);
                continue;
            }
        };
        let skill_dir = if entry.skill_path == "." {
            fetched.dir.clone()
        } else {
            fetched.dir.join(&entry.skill_path)
        };
        if !skill_dir.join("SKILL.md").is_file() {
            eprintln!(
                "install: {name}: skill missing upstream at {}",
                entry.skill_path
            );
            results.push((name.clone(), "failed".to_string()));
            let _ = remove_tree(&stage);
            continue;
        }
        // Hash verification happens before the gate and before any write.
        match computed_hash(&skill_dir) {
            Ok(h) if h == entry.computed_hash => {}
            Ok(h) => {
                if opts.frozen {
                    let _ = remove_tree(&stage);
                    return Err(format!(
                        "install --frozen-lockfile: {name} hash mismatch (lock {}, fetched {}) — lock untouched",
                        entry.computed_hash, h
                    ));
                }
                if !opts.force {
                    eprintln!(
                        "install: {name}: hash differs from lock (continuing; lock will be refreshed)"
                    );
                }
            }
            Err(e) => {
                eprintln!("install: {name}: {e}");
                results.push((name.clone(), "failed".to_string()));
                let _ = remove_tree(&stage);
                continue;
            }
        }
        if entry.computed_hash.is_empty() && opts.frozen {
            let _ = remove_tree(&stage);
            return Err(format!(
                "install --frozen-lockfile: {name} has an empty (v1) hash — refetch without --frozen-lockfile first"
            ));
        }
        if opts.dry_run {
            results.push((name.clone(), "dry_run".to_string()));
            let _ = remove_tree(&stage);
            continue;
        }
        match install_one(
            roots,
            scan,
            &skill_dir,
            &entry.source,
            &entry.source_type,
            &entry.skill_path,
            entry.ref_.as_deref(),
            entry.commit.as_deref().or(fetched.commit.as_deref()),
            opts,
            &mut work,
        ) {
            Ok(_) => results.push((name.clone(), "installed".to_string())),
            Err(e) => {
                eprintln!("install: {name}: {e}");
                results.push((name.clone(), "failed".to_string()));
            }
        }
        let _ = remove_tree(&stage);
    }
    if !opts.frozen {
        work.save(&roots.lock_path(opts.global))?;
    }
    Ok(results)
}

// ---------------------------------------------------------------- sync

/// `sync`: install skills bundled in npm packages. Scans the project's
/// package.json dependency sets and its `skills` array; discovers
/// SKILL.md at a package root, `skills/<name>/`, or `dist/skills/<name>/`
/// under node_modules. Sync-tracked lock entries are pruned when their
/// package disappears (unless `no_cleanup`); `add` installs are kept.
pub fn sync(roots: &Roots, scan: &SkillScan, opts: &Opts) -> Result<Vec<(String, String)>, String> {
    let pkg_path = roots.project.join("package.json");
    let text = std::fs::read_to_string(&pkg_path)
        .map_err(|e| format!("sync: cannot read {}: {e}", pkg_path.display()))?;
    let doc: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("sync: bad package.json: {e}"))?;
    let mut packages: Vec<String> = Vec::new();
    for key in [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ] {
        if let Some(obj) = doc.get(key).and_then(|v| v.as_object()) {
            packages.extend(obj.keys().cloned());
        }
    }
    let mut lock = LockFile::load(&roots.lock_path(opts.global))?;
    let mut results = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for pkg in &packages {
        let base = roots.project.join("node_modules").join(pkg);
        if !base.is_dir() {
            continue;
        }
        let mut spots = vec![base.clone()];
        for sub in ["skills", "dist/skills"] {
            let d = base.join(sub);
            if d.is_dir() {
                if let Ok(rd) = std::fs::read_dir(&d) {
                    spots.extend(rd.filter_map(|e| e.ok().map(|e| e.path())));
                }
            }
        }
        for spot in spots {
            if !spot.join("SKILL.md").is_file() {
                continue;
            }
            let name = skill_name(&spot);
            seen.insert(name.clone());
            if opts.dry_run {
                results.push((name, "dry_run".to_string()));
                continue;
            }
            let source = format!("npm:{pkg}");
            match install_one(
                roots, scan, &spot, &source, "sync", ".", None, None, opts, &mut lock,
            ) {
                Ok(n) => results.push((n, "synced".to_string())),
                Err(e) => {
                    eprintln!("sync: {name}: {e}");
                    results.push((name, "failed".to_string()));
                }
            }
        }
    }
    // Git / npm: entries in the package.json `skills` array.
    if let Some(arr) = doc.get("skills").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(s) = item.as_str() else { continue };
            if s.starts_with("npm:") {
                continue; // covered by the node_modules scan above
            }
            if opts.no_remote {
                results.push((s.to_string(), "skipped".to_string()));
                continue;
            }
            let before: HashSet<String> = LockFile::load(&roots.lock_path(opts.global))?
                .skills
                .keys()
                .cloned()
                .collect();
            match add(roots, scan, s, opts) {
                Ok(names) => {
                    // add() saved its own lock; reload, retag new entries
                    // as sync-tracked so cleanup owns them, save again.
                    lock = LockFile::load(&roots.lock_path(opts.global))?;
                    for n in names {
                        seen.insert(n.clone());
                        if !before.contains(&n) {
                            if let Some(e) = lock.skills.get_mut(&n) {
                                e.source_type = "sync".to_string();
                            }
                        }
                        results.push((n, "synced".to_string()));
                    }
                    lock.save(&roots.lock_path(opts.global))?;
                }
                Err(e) => eprintln!("sync: {s}: {e}"),
            }
        }
    }
    if !opts.no_cleanup && !opts.dry_run {
        let stale: Vec<String> = lock
            .skills
            .iter()
            .filter(|(n, e)| e.source_type == "sync" && !seen.contains(*n))
            .map(|(n, _)| n.clone())
            .collect();
        for n in stale {
            let _ = remove_tree(&roots.canonical_dir(opts.global).join(&n));
            lock.skills.remove(&n);
            results.push((n, "pruned".to_string()));
        }
    }
    lock.save(&roots.lock_path(opts.global))?;
    Ok(results)
}

// ---------------------------------------------------------------- use

/// `use`: resolve `source@skill` to a staged copy WITHOUT installing,
/// gate it, and return the generated prompt (the SKILL.md body with a
/// short header). Nothing is written to the project.
pub fn use_skill(roots: &Roots, scan: &SkillScan, spec: &str) -> Result<String, String> {
    let _ = roots;
    let (source, want) = match spec.rsplit_once('@') {
        Some((s, w)) if !w.is_empty() && !w.contains('/') => (s.to_string(), Some(w.to_string())),
        _ => (spec.to_string(), None),
    };
    let stage = stage_dir("use");
    let fetched = fetch_source(&source, &stage)?;
    let found = discover_skills(&fetched.dir);
    let dir = found
        .iter()
        .find(|d| {
            want.as_ref()
                .is_none_or(|w| skill_name(d) == *w || glob_match(w, &skill_name(d)))
        })
        .ok_or_else(|| format!("use: no matching skill in {source:?}"))?;
    // D1: `use` is an acquisition path — the gate applies here too.
    gate(scan, dir)?;
    let body = std::fs::read_to_string(dir.join("SKILL.md"))
        .map_err(|e| format!("use: cannot read SKILL.md: {e}"))?;
    Ok(format!(
        "Skill: {}\nSource: {}\n---\n{}",
        skill_name(dir),
        source,
        body
    ))
}

// ---------------------------------------------------------------- init / migrate / find

/// `init`: scaffold a SKILL.md template in the current directory, or in
/// `<name>/` when a name is given.
pub fn init(project: &Path, name: Option<&str>) -> Result<PathBuf, String> {
    let dir = match name {
        Some(n) => project.join(n),
        None => project.to_path_buf(),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("init: {e}"))?;
    let path = dir.join("SKILL.md");
    if path.exists() {
        return Err(format!("init: {} already exists", path.display()));
    }
    let skill = name.unwrap_or("my-skill");
    let text = format!(
        "---\nname: {skill}\ndescription: Describe what this skill does and when to use it.\n---\n\n# {skill}\n\nInstructions for the agent go here.\n"
    );
    std::fs::write(&path, text).map_err(|e| format!("init: {e}"))?;
    Ok(path)
}

/// `migrate`: copy skills missing from the canonical dir out of legacy
/// per-agent directories, and materialize canonical symlinks that point
/// into a legacy dir (the symlink is unlinked, replaced by the copy).
/// Legacy directories are never deleted.
pub fn migrate(roots: &Roots, global: bool, dry_run: bool) -> Result<Vec<String>, String> {
    let canonical = roots.canonical_dir(global);
    std::fs::create_dir_all(&canonical).map_err(|e| format!("migrate: {e}"))?;
    let mut moved = Vec::new();
    for a in agents() {
        let Some(dir) = roots.agent_dir(&a, global) else {
            continue;
        };
        if dir == canonical || !dir.is_dir() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.filter_map(|e| e.ok()) {
            let p = e.path();
            if !p.join("SKILL.md").is_file() {
                continue;
            }
            let name = skill_name(&p);
            let dest = canonical.join(&name);
            if dest.is_symlink() {
                if !dry_run {
                    let _ = std::fs::remove_file(&dest);
                    copy_tree(&p, &dest)?;
                }
                moved.push(name);
            } else if !dest.exists() {
                if !dry_run {
                    copy_tree(&p, &dest)?;
                }
                moved.push(name);
            }
        }
    }
    Ok(moved)
}

/// `find` (D5): local trees first, then GitHub search. skills.sh
/// refuses automated fetches (403), so the directory API is not used.
pub fn find_skills(roots: &Roots, query: &str, owner: Option<&str>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for global in [false, true] {
        if let Ok(entries) = list(roots, global, &[]) {
            for e in entries {
                if query.is_empty() || e.name.contains(query) {
                    out.push((e.name, e.path));
                }
            }
        }
    }
    let mut q = format!("{query} skill in:name,description");
    if let Some(o) = owner {
        q = format!("{q} user:{o}");
    }
    let url = format!(
        "https://api.github.com/search/repositories?q={}&per_page=20",
        url_encode(&q)
    );
    if let Ok(text) = run(
        "curl",
        &[
            "-fsSL",
            "--max-time",
            "30",
            "-H",
            "Accept: application/vnd.github+json",
            &url,
        ],
        None,
    ) {
        if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(items) = doc.get("items").and_then(|v| v.as_array()) {
                for item in items {
                    if let (Some(name), Some(html)) = (
                        item.get("full_name").and_then(|v| v.as_str()),
                        item.get("html_url").and_then(|v| v.as_str()),
                    ) {
                        out.push((name.to_string(), html.to_string()));
                    }
                }
            }
        }
    }
    out
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------------------------------------------------------------- config (YAML subset)

/// The skills config files (census verb 12): local
/// `./skills.config.yaml`, global `$XDG_CONFIG_HOME/skills/config.yaml`.
/// Values are held as dotted keys over a small YAML subset (nested maps
/// by indentation, scalars, `[a, b]` lists) — enough for the documented
/// key set (mode, scope, agents.default, exclude, gitignore, audit.*,
/// git.*, duplicates, symlinks, wellKnown.maxIndexSize).
pub fn config_paths(project: &Path) -> (PathBuf, PathBuf) {
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".config"))
                .unwrap_or_default()
        });
    (
        project.join("skills.config.yaml"),
        xdg.join("skills/config.yaml"),
    )
}

pub fn config_load(path: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    let mut stack: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = (line.len() - line.trim_start().len()) / 2;
        stack.truncate(indent);
        if let Some(item) = trimmed.strip_prefix("- ") {
            if let Some(key) = stack.last().cloned() {
                let entry = out.entry(key).or_default();
                if !entry.is_empty() {
                    entry.push_str(", ");
                }
                entry.push_str(item.trim());
            }
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let k = k.trim().to_string();
            let v = v.trim();
            if v.is_empty() {
                stack.push(k);
            } else {
                let mut full = stack.clone();
                full.push(k);
                out.insert(
                    full.join("."),
                    v.trim_matches(char::is_whitespace)
                        .trim_matches('[')
                        .trim_matches(']')
                        .to_string(),
                );
            }
        }
    }
    out
}

pub fn config_save(path: &Path, map: &BTreeMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("config: {e}"))?;
    }
    // Emit nested YAML from dotted keys, one level of grouping at a time.
    fn emit(map: &BTreeMap<String, String>, prefix: &str, depth: usize, out: &mut String) {
        let mut groups: Vec<String> = Vec::new();
        for k in map.keys() {
            if let Some(rest) = k.strip_prefix(prefix) {
                let head = rest.split('.').next().unwrap_or("").to_string();
                if !groups.contains(&head) {
                    groups.push(head);
                }
            }
        }
        for head in groups {
            let full = format!("{prefix}{head}");
            let pad = "  ".repeat(depth);
            match map.get(&full) {
                Some(v) => out.push_str(&format!("{pad}{head}: {v}\n")),
                None => {
                    out.push_str(&format!("{pad}{head}:\n"));
                    emit(map, &format!("{full}."), depth + 1, out);
                }
            }
        }
    }
    let mut text = String::new();
    emit(map, "", 0, &mut text);
    std::fs::write(path, text).map_err(|e| format!("config: cannot write {}: {e}", path.display()))
}

/// Merged view: global first, local overrides (CLI flags and env vars
/// are applied by the caller above these).
pub fn config_merged(project: &Path) -> BTreeMap<String, String> {
    let (local, global) = config_paths(project);
    let mut out = config_load(&global);
    out.extend(config_load(&local));
    out
}
