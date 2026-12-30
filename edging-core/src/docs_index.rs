//! Local docs index (CONTEXT7 ADDENDUM §3.3): the estate-owned route.
//! Edging build: this index is the DEFAULT docs backend for this tree
//! (local_first, addendum §3.2) — the hosted engine is the fallback.
//! Ingests the same public doc-file classes the hosted engine crawls
//! (§1.5) from sources the operator declares in config, chunks them on
//! document structure into code snippets (titled, language-tagged) and
//! info snippets (prose with breadcrumb), and answers the same verbs as
//! the hosted backend under the same ID grammar.
//!
//! The ranking here is the core's own documented hybrid applied to
//! snippet text (tantivy BM25 over title/body/breadcrumb); it is
//! estate-designed and is never described as reproducing the hosted
//! engine's ranking, whose weights are private (addendum §1.2). Local
//! results carry `backend = local` and no reputation/benchmark fields —
//! those hosted signals have no local analogue (§3.3).
//!
//! Ingest is an explicit verb, never a background crawl. Freshness is
//! data: `indexed_at` rides every local answer, and a stale index is a
//! named state, not a silent one.

use crate::docs::{
    DocSnippet, DocsAnswer, DocsError, DocsSource, LibraryId, ResolveHit, SnippetKind,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, TermQuery};
use tantivy::schema::{IndexRecordOption, STORED, STRING, Schema, TEXT};
use tantivy::{Index, Term, doc};

pub const DOC_EXTS: &[&str] = &[
    "md", "mdx", "markdown", "rst", "txt", "adoc", "html", "htm", "ipynb",
];
pub const MAX_FILE_BYTES: u64 = 4_194_304;
pub const MAX_FILES_PER_SOURCE: usize = 20_000;
pub const MAX_SNIPPET_CHARS: usize = 8_192;
pub const MAX_SNIPPETS_PER_LIBRARY: usize = 50_000;

// ---------- Index metadata (the per-library record) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRecord {
    pub id: String,
    pub title: String,
    pub source_root: String,
    pub versions: Vec<String>,
    pub snippet_count: u64,
    pub code_count: u64,
    pub info_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexMeta {
    pub indexed_at: i64,
    pub libraries: Vec<LibraryRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexStats {
    pub libraries: usize,
    pub snippets: usize,
    pub warnings: Vec<String>,
    pub indexed_at: i64,
}

// ---------- Steering: a source's context7.json, read as data ----------

/// The per-repo steering file (addendum §1.5): included folders and
/// exclusions. Read as data only — entries that would escape the source
/// root are refused and counted as warnings, never followed.
#[derive(Debug, Default, Clone)]
pub struct Steering {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub title: Option<String>,
    pub warnings: Vec<String>,
}

fn clean_folder_list(v: Option<&serde_json::Value>, warnings: &mut Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = v.and_then(|x| x.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let norm = s.trim().trim_start_matches("./").trim_matches('/');
                if norm.is_empty() {
                    continue;
                }
                if norm.split('/').any(|p| p == "..") || norm.starts_with('/') {
                    warnings.push(format!(
                        "context7.json: steering entry {s:?} escapes the source root; refused"
                    ));
                    continue;
                }
                out.push(norm.to_string());
            }
        }
    }
    out
}

pub fn load_steering(root: &Path) -> Steering {
    let mut st = Steering::default();
    let path = root.join("context7.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return st;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        st.warnings
            .push("context7.json present but not valid JSON; ignored".into());
        return st;
    };
    let pick = |keys: &[&str]| keys.iter().find_map(|k| json.get(*k));
    st.include = clean_folder_list(
        pick(&["include_folders", "includeFolders", "folders", "include"]),
        &mut st.warnings,
    );
    st.exclude = clean_folder_list(
        pick(&[
            "exclude_folders",
            "excludeFolders",
            "excluded_folders",
            "excludedFolders",
            "exclude",
        ]),
        &mut st.warnings,
    );
    st.title = json
        .get("projectTitle")
        .or_else(|| json.get("title"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    st
}

// ---------- Chunking: document structure → two snippet kinds ----------

pub struct SnippetDraft {
    pub kind: SnippetKind,
    pub title: String,
    pub language: Option<String>,
    pub body: String,
    pub breadcrumb: Option<String>,
}

fn bound_body(s: &str) -> String {
    if s.chars().count() <= MAX_SNIPPET_CHARS {
        return s.to_string();
    }
    s.chars().take(MAX_SNIPPET_CHARS).collect()
}

/// Chunk one prose document (markdown-shaped; also used for .rst/.txt/
/// .adoc/.html-after-stripping). Headings move the breadcrumb; fenced
/// code blocks become code snippets; the prose between becomes info
/// snippets. Deterministic and total: any text chunks somehow.
pub fn chunk_prose(file_stem: &str, text: &str) -> Vec<SnippetDraft> {
    let mut out: Vec<SnippetDraft> = Vec::new();
    let mut headings: Vec<String> = Vec::new();
    let mut prose = String::new();
    let mut in_fence = false;
    let mut fence_lang: Option<String> = None;
    let mut fence_body = String::new();

    let flush_prose = |prose: &mut String, headings: &[String], out: &mut Vec<SnippetDraft>| {
        let body = prose.trim().to_string();
        prose.clear();
        if body.is_empty() {
            return;
        }
        let crumb = if headings.is_empty() {
            file_stem.to_string()
        } else {
            headings.join(" > ")
        };
        out.push(SnippetDraft {
            kind: SnippetKind::Info,
            title: headings
                .last()
                .cloned()
                .unwrap_or_else(|| file_stem.to_string()),
            language: None,
            body: bound_body(&body),
            breadcrumb: Some(crumb),
        });
    };

    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            if in_fence {
                out.push(SnippetDraft {
                    kind: SnippetKind::Code,
                    title: headings
                        .last()
                        .cloned()
                        .unwrap_or_else(|| file_stem.to_string()),
                    language: fence_lang.take(),
                    body: bound_body(fence_body.trim()),
                    breadcrumb: None,
                });
                fence_body.clear();
                in_fence = false;
            } else {
                flush_prose(&mut prose, &headings, &mut out);
                let lang = trimmed.trim_start_matches('`').trim();
                fence_lang = if lang.is_empty() {
                    None
                } else {
                    Some(lang.split_whitespace().next().unwrap_or("").to_string())
                };
                in_fence = true;
            }
            continue;
        }
        if in_fence {
            fence_body.push_str(line);
            fence_body.push('\n');
            continue;
        }
        if let Some(h) = atx_heading(line) {
            flush_prose(&mut prose, &headings, &mut out);
            while headings.len() >= h.0 {
                headings.pop();
            }
            headings.push(h.1);
            continue;
        }
        prose.push_str(line);
        prose.push('\n');
    }
    if in_fence {
        out.push(SnippetDraft {
            kind: SnippetKind::Code,
            title: headings
                .last()
                .cloned()
                .unwrap_or_else(|| file_stem.to_string()),
            language: fence_lang.take(),
            body: bound_body(fence_body.trim()),
            breadcrumb: None,
        });
    }
    flush_prose(&mut prose, &headings, &mut out);
    out
}

fn atx_heading(line: &str) -> Option<(usize, String)> {
    let t = line.trim_start();
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &t[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some((hashes, text))
    }
}

/// Crude, bounded HTML → text: tags become spaces, the five common
/// entities decode. Enough for doc pages; never an HTML parser claim.
pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

/// Chunk a Jupyter notebook: markdown cells chunk as prose, code cells
/// become code snippets in the notebook's declared language.
pub fn chunk_ipynb(file_stem: &str, text: &str) -> Vec<SnippetDraft> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(text) else {
        return chunk_prose(file_stem, text);
    };
    let lang = json
        .pointer("/metadata/language_info/name")
        .or_else(|| json.pointer("/metadata/kernelspec/language"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let mut out = Vec::new();
    if let Some(cells) = json.get("cells").and_then(|v| v.as_array()) {
        for (i, cell) in cells.iter().enumerate() {
            let src = match cell.get("source") {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(serde_json::Value::Array(a)) => a
                    .iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(""),
                _ => continue,
            };
            match cell.get("cell_type").and_then(|v| v.as_str()) {
                Some("code") => out.push(SnippetDraft {
                    kind: SnippetKind::Code,
                    title: format!("{file_stem} cell {}", i + 1),
                    language: lang.clone(),
                    body: bound_body(src.trim()),
                    breadcrumb: None,
                }),
                _ => out.extend(chunk_prose(file_stem, &src)),
            }
        }
    }
    out
}

pub fn chunk_file(rel: &Path, text: &str) -> Vec<SnippetDraft> {
    let ext = rel
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let stem = rel
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("docs")
        .to_string();
    match ext.as_str() {
        "ipynb" => chunk_ipynb(&stem, text),
        "html" | "htm" => chunk_prose(&stem, &strip_html(text)),
        _ => chunk_prose(&stem, text),
    }
}

// ---------- Ingest ----------

fn is_doc_file(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| DOC_EXTS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

fn collect_files(root: &Path, steering: &Steering, warnings: &mut Vec<String>) -> Vec<PathBuf> {
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut starts: Vec<PathBuf> = Vec::new();
    if steering.include.is_empty() {
        starts.push(root.to_path_buf());
    } else {
        for inc in &steering.include {
            let p = root.join(inc);
            if p.is_dir() {
                starts.push(p);
            } else {
                warnings.push(format!(
                    "context7.json include folder {inc:?} is not a directory; skipped"
                ));
            }
        }
    }
    let excluded = |p: &Path| -> bool {
        let rel = p.strip_prefix(root).unwrap_or(p);
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        steering
            .exclude
            .iter()
            .any(|e| rel_s == *e || rel_s.starts_with(&format!("{e}/")))
    };
    let mut out: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = starts;
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_FILES_PER_SOURCE {
            warnings.push(format!(
                "source {}: file bound {MAX_FILES_PER_SOURCE} reached; walk truncated",
                root.display()
            ));
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for entry in entries {
            let name = entry
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if name.starts_with('.') {
                continue; // hidden trees (.git, .cache, …) are not docs
            }
            let ft = match std::fs::symlink_metadata(&entry) {
                Ok(m) => m.file_type(),
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue; // never follow links out of the source root
            }
            if ft.is_dir() {
                if !excluded(&entry) {
                    // Defence in depth: the walk never leaves the root.
                    let canon = entry.canonicalize().unwrap_or(entry.clone());
                    if canon.starts_with(&canon_root) {
                        stack.push(entry);
                    }
                }
            } else if ft.is_file() && is_doc_file(&entry) && !excluded(&entry) {
                out.push(entry);
            }
        }
    }
    out.sort();
    out
}

fn schema() -> Schema {
    let mut b = Schema::builder();
    b.add_text_field("lib_id", STRING | STORED);
    b.add_text_field("kind", STRING | STORED);
    b.add_text_field("title", TEXT | STORED);
    b.add_text_field("language", STRING | STORED);
    b.add_text_field("breadcrumb", TEXT | STORED);
    b.add_text_field("body", TEXT | STORED);
    b.build()
}

/// Rebuild the whole index from the declared sources into `index_dir`
/// (built beside the live index, then swapped in). `only` restricts the
/// rebuild to one source ID; other sources' records are carried over by
/// re-ingesting them too — v1 always rebuilds every declared source, so
/// the index never silently mixes generations.
pub fn reindex(
    sources: &[DocsSource],
    index_dir: &Path,
    only: Option<&str>,
) -> Result<IndexStats, DocsError> {
    let _ = only; // v1: full rebuild regardless; see the note above.
    let mut stats = IndexStats {
        indexed_at: crate::docs::now_unix(),
        ..Default::default()
    };
    let parent = index_dir
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent).map_err(|e| DocsError::Io(e.to_string()))?;
    let build_dir = parent.join(format!(".docs-index-build-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&build_dir);
    std::fs::create_dir_all(&build_dir).map_err(|e| DocsError::Io(e.to_string()))?;
    let outcome = reindex_into(sources, &build_dir, &mut stats);
    if let Err(e) = outcome {
        let _ = std::fs::remove_dir_all(&build_dir);
        return Err(e);
    }
    // Swap: build → live, old live removed. Same filesystem, so renames.
    let trash = parent.join(format!(".docs-index-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&trash);
    if index_dir.exists() {
        std::fs::rename(index_dir, &trash).map_err(|e| DocsError::Io(e.to_string()))?;
    }
    if let Err(e) = std::fs::rename(&build_dir, index_dir) {
        let _ = std::fs::rename(&trash, index_dir);
        return Err(DocsError::Io(e.to_string()));
    }
    let _ = std::fs::remove_dir_all(&trash);
    Ok(stats)
}

fn reindex_into(
    sources: &[DocsSource],
    build_dir: &Path,
    stats: &mut IndexStats,
) -> Result<(), DocsError> {
    let schema = schema();
    let tantivy_dir = build_dir.join("tantivy");
    std::fs::create_dir_all(&tantivy_dir).map_err(|e| DocsError::Io(e.to_string()))?;
    let index = Index::create_in_dir(&tantivy_dir, schema.clone())
        .map_err(|e| DocsError::Parse(format!("tantivy create: {e}")))?;
    let mut writer = index
        .writer(64_000_000)
        .map_err(|e| DocsError::Parse(format!("tantivy writer: {e}")))?;
    let f_lib = schema.get_field("lib_id").unwrap();
    let f_kind = schema.get_field("kind").unwrap();
    let f_title = schema.get_field("title").unwrap();
    let f_lang = schema.get_field("language").unwrap();
    let f_crumb = schema.get_field("breadcrumb").unwrap();
    let f_body = schema.get_field("body").unwrap();

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut records: Vec<LibraryRecord> = Vec::new();
    for src in sources {
        let id = LibraryId::parse(&src.id)?;
        if !seen_ids.insert(id.base_id()) {
            return Err(DocsError::BadId(format!(
                "duplicate docs source id {}",
                src.id
            )));
        }
        let root = PathBuf::from(&src.root);
        if !root.is_dir() {
            return Err(DocsError::Io(format!(
                "docs source {} root {} is not a directory",
                src.id, src.root
            )));
        }
        let steering = load_steering(&root);
        stats
            .warnings
            .extend(steering.warnings.iter().map(|w| format!("{}: {w}", src.id)));
        let files = collect_files(&root, &steering, &mut stats.warnings);
        let mut snippets = 0usize;
        let mut code_count = 0u64;
        let mut info_count = 0u64;
        let mut first_h1: Option<String> = None;
        for file in &files {
            let meta = match std::fs::metadata(file) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.len() > MAX_FILE_BYTES {
                stats.warnings.push(format!(
                    "{}: {} exceeds the per-file bound; skipped",
                    src.id,
                    file.display()
                ));
                continue;
            }
            let Ok(bytes) = std::fs::read(file) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes).to_string();
            let rel = file.strip_prefix(&root).unwrap_or(file);
            if first_h1.is_none() {
                first_h1 = text
                    .lines()
                    .find_map(|l| atx_heading(l).filter(|(lvl, _)| *lvl == 1).map(|(_, t)| t));
            }
            for draft in chunk_file(rel, &text) {
                if snippets >= MAX_SNIPPETS_PER_LIBRARY {
                    break;
                }
                if draft.body.is_empty() {
                    continue;
                }
                snippets += 1;
                match draft.kind {
                    SnippetKind::Code => code_count += 1,
                    SnippetKind::Info => info_count += 1,
                }
                writer
                    .add_document(doc!(
                        f_lib => id.base_id(),
                        f_kind => match draft.kind {
                            SnippetKind::Code => "code",
                            SnippetKind::Info => "info",
                        },
                        f_title => draft.title,
                        f_lang => draft.language.unwrap_or_default(),
                        f_crumb => draft.breadcrumb.unwrap_or_default(),
                        f_body => draft.body,
                    ))
                    .map_err(|e| DocsError::Parse(format!("tantivy add: {e}")))?;
            }
        }
        let title = src
            .title
            .clone()
            .or_else(|| steering.title.clone())
            .or(first_h1)
            .unwrap_or_else(|| id.base.clone());
        records.push(LibraryRecord {
            id: id.base_id(),
            title,
            source_root: src.root.clone(),
            versions: src.versions.clone(),
            snippet_count: (code_count + info_count) as u64,
            code_count,
            info_count,
        });
        stats.snippets += snippets;
    }
    writer
        .commit()
        .map_err(|e| DocsError::Parse(format!("tantivy commit: {e}")))?;
    stats.libraries = records.len();
    let meta = IndexMeta {
        indexed_at: stats.indexed_at,
        libraries: records,
    };
    let meta_text =
        serde_json::to_string_pretty(&meta).map_err(|e| DocsError::Parse(e.to_string()))?;
    std::fs::write(build_dir.join("meta.json"), meta_text)
        .map_err(|e| DocsError::Io(e.to_string()))?;
    Ok(())
}

// ---------- Local backend reads ----------

pub struct LocalIndex {
    meta: IndexMeta,
    index: Index,
    schema: Schema,
}

impl LocalIndex {
    pub fn open(index_dir: &Path) -> Result<Self, DocsError> {
        let meta_path = index_dir.join("meta.json");
        let text = std::fs::read_to_string(&meta_path).map_err(|e| {
            DocsError::NoLocalIndex(format!(
                "{} not readable ({e}); run `docs reindex` first",
                meta_path.display()
            ))
        })?;
        let meta: IndexMeta =
            serde_json::from_str(&text).map_err(|e| DocsError::Parse(e.to_string()))?;
        let index = Index::open_in_dir(index_dir.join("tantivy"))
            .map_err(|e| DocsError::NoLocalIndex(format!("tantivy open: {e}")))?;
        Ok(Self {
            meta,
            schema: schema(),
            index,
        })
    }

    pub fn meta(&self) -> &IndexMeta {
        &self.meta
    }

    fn record_for(&self, id: &LibraryId) -> Option<&LibraryRecord> {
        self.meta.libraries.iter().find(|r| r.id == id.base_id())
    }

    /// Local resolve: the per-library records scored by term coverage of
    /// title + ID (the two-step flow resolves by name, as hosted does).
    pub fn resolve(&self, name: &str, query: &str) -> Result<Vec<ResolveHit>, DocsError> {
        let terms = tokenise(&format!("{name} {query}"));
        if terms.is_empty() {
            return Err(DocsError::BadQuery("empty resolve terms".into()));
        }
        let mut scored: Vec<(f64, &LibraryRecord)> = Vec::new();
        for rec in &self.meta.libraries {
            let hay = format!("{} {}", rec.title.to_lowercase(), rec.id.to_lowercase());
            let matched = terms.iter().filter(|t| hay.contains(t.as_str())).count();
            if matched > 0 {
                scored.push((matched as f64 / terms.len() as f64, rec));
            }
        }
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.id.cmp(&b.1.id))
        });
        Ok(scored
            .into_iter()
            .take(20)
            .map(|(_, rec)| ResolveHit {
                id: rec.id.clone(),
                title: rec.title.clone(),
                description: String::new(),
                snippets: Some(rec.snippet_count),
                reputation: None,
                benchmark: None,
                versions: rec.versions.clone(),
                backend: "local".into(),
            })
            .collect())
    }

    pub fn query_docs(
        &self,
        id: &LibraryId,
        query: &str,
        language: Option<&str>,
    ) -> Result<DocsAnswer, DocsError> {
        let rec = self
            .record_for(id)
            .ok_or_else(|| DocsError::NotFound(id.base_id()))?;
        let terms = tokenise(query);
        if terms.is_empty() {
            return Err(DocsError::BadQuery("empty docs query".into()));
        }
        let reader = self
            .index
            .reader()
            .map_err(|e| DocsError::Parse(format!("tantivy reader: {e}")))?;
        let searcher = reader.searcher();
        let f_lib = self.schema.get_field("lib_id").unwrap();
        let f_title = self.schema.get_field("title").unwrap();
        let f_body = self.schema.get_field("body").unwrap();
        let f_crumb = self.schema.get_field("breadcrumb").unwrap();
        let f_kind = self.schema.get_field("kind").unwrap();
        let f_lang = self.schema.get_field("language").unwrap();

        let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        clauses.push((
            Occur::Must,
            Box::new(TermQuery::new(
                Term::from_field_text(f_lib, &rec.id),
                IndexRecordOption::Basic,
            )),
        ));
        let mut shoulds: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        for t in &terms {
            for f in [f_title, f_body, f_crumb] {
                shoulds.push((
                    Occur::Should,
                    Box::new(TermQuery::new(
                        Term::from_field_text(f, t),
                        IndexRecordOption::WithFreqs,
                    )),
                ));
            }
        }
        clauses.push((Occur::Must, Box::new(BooleanQuery::new(shoulds))));
        let query = BooleanQuery::new(clauses);
        let top = searcher
            .search(&query, &TopDocs::with_limit(25))
            .map_err(|e| DocsError::Parse(format!("tantivy search: {e}")))?;
        let mut snippets: Vec<DocSnippet> = Vec::new();
        for (_score, addr) in top {
            let doc = searcher
                .doc::<tantivy::TantivyDocument>(addr)
                .map_err(|e| DocsError::Parse(format!("tantivy doc: {e}")))?;
            let get = |f: tantivy::schema::Field| -> String {
                match doc.get_first(f) {
                    Some(tantivy::schema::OwnedValue::Str(v)) => v.clone(),
                    _ => String::new(),
                }
            };
            let kind = if get(f_kind) == "code" {
                SnippetKind::Code
            } else {
                SnippetKind::Info
            };
            let lang = get(f_lang);
            let crumb = get(f_crumb);
            snippets.push(DocSnippet {
                kind,
                title: get(f_title),
                language: if lang.is_empty() { None } else { Some(lang) },
                body: get(f_body),
                breadcrumb: if crumb.is_empty() { None } else { Some(crumb) },
            });
        }
        // Contract: a named language ranks that language's examples
        // first (§1.5) — a stable partition, nothing dropped.
        if let Some(lang) = language {
            snippets.sort_by_key(|s| {
                if s.kind == SnippetKind::Code
                    && s.language.as_deref().map(|l| l.eq_ignore_ascii_case(lang)) == Some(true)
                {
                    0
                } else {
                    1
                }
            });
        }
        snippets.truncate(10);
        let served_version = match &id.version {
            Some(v) if rec.versions.iter().any(|x| x == v) => Some(v.clone()),
            _ => None,
        };
        Ok(DocsAnswer {
            library_id: id.raw.clone(),
            requested_version: id.version.clone(),
            served_version,
            redirected_from: None,
            snippets,
            backend: "local".into(),
            from_cache: false,
            indexed_at: Some(self.meta.indexed_at),
        })
    }
}

/// Query tokenisation shared by resolve and search: lowercase words,
/// split on anything non-alphanumeric (`.`, `-`, `_` kept inside words
/// so `next.js`-shaped names survive as one token plus their parts).
pub fn tokenise(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in s.split_whitespace() {
        let w = raw
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != '-' && c != '_')
            .to_lowercase();
        if w.is_empty() {
            continue;
        }
        if !out.contains(&w) {
            out.push(w.clone());
        }
        for part in w.split(['.', '-', '_']) {
            let p = part.to_string();
            if !p.is_empty() && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}
