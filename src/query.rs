//! Query routing (§3.3): in-query syntax and lexical understanding.
//! The terms sent to engines are never rewritten — directives are stripped,
//! the remaining text is sent verbatim.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LangClass {
    Latin,
    Cjk,
    Cyrillic,
    Arabic,
    Mixed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Intent {
    General,
    News,
    Code,
    Media,
    Files,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedQuery {
    /// The original query, untouched.
    pub raw: String,
    /// Text actually sent to engines: raw minus directives, otherwise
    /// verbatim (no rewriting, no stemming, no reordering).
    pub terms: String,
    pub engine_selectors: Vec<String>,
    pub category_selectors: Vec<String>,
    pub lang: Option<String>,
    pub timeout_ms: Option<u64>,
    pub site: Option<String>,
    pub lang_class: LangClass,
    pub intent: Intent,
    /// Per-term weights from lexical analysis (term, weight).
    pub term_weights: Vec<(String, f64)>,
    /// 0..=1 — how much freshness matters for this query.
    pub freshness_need: f64,
}

pub fn lang_class_of(text: &str) -> LangClass {
    let mut latin = 0usize;
    let mut cjk = 0usize;
    let mut cyr = 0usize;
    let mut ara = 0usize;
    for c in text.chars() {
        match c {
            'a'..='z' | 'A'..='Z' | 'À'..='ÿ' => latin += 1,
            '\u{4e00}'..='\u{9fff}' | '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7af}' => cjk += 1,
            '\u{0400}'..='\u{04ff}' => cyr += 1,
            '\u{0600}'..='\u{06ff}' => ara += 1,
            _ => {}
        }
    }
    let kinds = [latin > 0, cjk > 0, cyr > 0, ara > 0]
        .iter()
        .filter(|b| **b)
        .count();
    if kinds == 0 {
        LangClass::Unknown
    } else if kinds > 1 {
        LangClass::Mixed
    } else if latin > 0 {
        LangClass::Latin
    } else if cjk > 0 {
        LangClass::Cjk
    } else if cyr > 0 {
        LangClass::Cyrillic
    } else {
        LangClass::Arabic
    }
}

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "of", "for", "in", "on", "to", "and", "or", "is", "what", "how",
];

pub fn parse_query(
    raw: &str,
    known_engines: &[String],
    known_categories: &[String],
) -> ParsedQuery {
    let mut terms: Vec<&str> = Vec::new();
    let mut engine_selectors = Vec::new();
    let mut category_selectors = Vec::new();
    let mut lang = None;
    let mut timeout_ms = None;
    let mut site = None;
    for tok in raw.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('!') {
            if known_engines.iter().any(|e| e == rest) {
                engine_selectors.push(rest.to_string());
            } else if known_categories.iter().any(|c| c == rest) {
                category_selectors.push(rest.to_string());
            } else {
                // Unknown bang: treated as an engine selector so the
                // caller can surface "no such engine" — never silently
                // sent upstream as a term.
                engine_selectors.push(rest.to_string());
            }
        } else if let Some(rest) = tok.strip_prefix(':') {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphabetic()) {
                lang = Some(rest.to_lowercase());
            } else {
                terms.push(tok);
            }
        } else if let Some(rest) = tok.strip_prefix('<') {
            let num = rest.trim_end_matches('s');
            if let Ok(n) = num.parse::<u64>() {
                timeout_ms = Some(if rest.ends_with('s') { n * 1000 } else { n });
            } else {
                terms.push(tok);
            }
        } else if let Some(rest) = tok.strip_prefix("site:") {
            site = Some(rest.to_string());
            terms.push(tok);
        } else {
            terms.push(tok);
        }
    }
    let terms_joined = terms.join(" ");
    let lower = terms_joined.to_lowercase();
    let intent = if ["latest", "today", "news", "breaking"]
        .iter()
        .any(|w| lower.split_whitespace().any(|t| t == *w))
    {
        Intent::News
    } else if ["rust", "code", "error", "api", "function", "crate"]
        .iter()
        .any(|w| lower.split_whitespace().any(|t| t == *w))
    {
        Intent::Code
    } else if ["image", "video", "photo", "art", "picture"]
        .iter()
        .any(|w| lower.split_whitespace().any(|t| t == *w))
    {
        Intent::Media
    } else if ["download", "file", "torrent", "pdf"]
        .iter()
        .any(|w| lower.split_whitespace().any(|t| t == *w))
    {
        Intent::Files
    } else {
        Intent::General
    };
    let freshness_need = if intent == Intent::News {
        1.0
    } else if lower
        .split_whitespace()
        .any(|t| t == "new" || t == "recent")
    {
        0.6
    } else if terms_joined.chars().filter(|c| c.is_ascii_digit()).count() >= 4 {
        0.3 // a year-like token suggests mild freshness sensitivity
    } else {
        0.0
    };
    let term_weights = terms_joined
        .split_whitespace()
        .map(|t| {
            let w = if STOPWORDS.contains(&t.to_lowercase().as_str()) {
                0.2
            } else {
                0.5 + (t.chars().count().min(10) as f64) * 0.05
            };
            (t.to_string(), w)
        })
        .collect();
    ParsedQuery {
        lang_class: lang_class_of(&terms_joined),
        raw: raw.to_string(),
        terms: terms_joined,
        engine_selectors,
        category_selectors,
        lang,
        timeout_ms,
        site,
        intent,
        term_weights,
        freshness_need,
    }
}

/// Engine prioritisation from lexical understanding (§3.3): engines whose
/// categories match the intent rank first. Terms are never rewritten.
pub fn prioritise<'a>(
    engines: &[&'a crate::config::EngineConfig],
    q: &ParsedQuery,
) -> Vec<&'a crate::config::EngineConfig> {
    let want: &[&str] = match q.intent {
        Intent::News => &["news", "general"],
        Intent::Code => &["it", "code", "general"],
        Intent::Media => &["images", "media", "videos"],
        Intent::Files => &["files", "general"],
        Intent::General => &["general"],
    };
    let mut scored: Vec<(usize, &crate::config::EngineConfig)> = engines
        .iter()
        .map(|e| {
            let score = e
                .categories
                .iter()
                .filter(|c| want.contains(&c.as_str()))
                .count();
            (score, *e)
        })
        .collect();
    scored.sort_by_key(|x| std::cmp::Reverse(x.0));
    scored.into_iter().map(|(_, e)| e).collect()
}
