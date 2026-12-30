//! Merge, dedup, ranking and diversity (§3.4). Formula in the crate docs.

use crate::config::Weights;
use crate::query::{ParsedQuery, lang_class_of};
use crate::{RawResult, ScoreBreakdown, ScoredResult};
use std::collections::HashMap;

/// Canonical form used for dedup: folds AMP / mobile / print variants
/// conservatively, strips tracking parameters and fragments, normalises
/// scheme/host/trailing slash. Anything ambiguous is left alone.
pub fn canonical_url(raw: &str) -> String {
    let Ok(mut u) = url::Url::parse(raw) else {
        return raw.to_string();
    };
    let host = u.host_str().unwrap_or("").to_lowercase();
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("m."))
        .or_else(|| host.strip_prefix("mobile."))
        .or_else(|| host.strip_prefix("amp."))
        .unwrap_or(&host)
        .to_string();
    let _ = u.set_host(Some(&host));
    let _ = u.set_scheme("https");
    u.set_fragment(None);
    let path = u.path().to_string();
    let path = path
        .strip_suffix("/amp")
        .or_else(|| path.strip_suffix("/amp/"))
        .or_else(|| path.strip_suffix(".amp"))
        .unwrap_or(&path)
        .to_string();
    let path = if path.len() > 1 {
        path.trim_end_matches('/').to_string()
    } else {
        path
    };
    let pairs: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| {
            !(k.starts_with("utm_") || k.as_ref() == "print" || k.as_ref() == "output")
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut qp = u.query_pairs_mut();
        qp.clear();
        for (k, v) in &pairs {
            qp.append_pair(k, v);
        }
        if pairs.is_empty() {
            qp.clear();
        }
    }
    let mut s = u.to_string();
    if pairs.is_empty() {
        s = s.trim_end_matches('?').to_string();
    }
    // Path replacement must go through the URL, not string surgery.
    let mut u2 = url::Url::parse(&s).unwrap_or(u);
    u2.set_path(&path);
    u2.to_string().trim_end_matches('/').to_string()
}

pub fn domain_of(raw: &str) -> String {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .unwrap_or_default()
        .trim_start_matches("www.")
        .to_string()
}

fn terms_of(q: &ParsedQuery) -> Vec<String> {
    q.terms
        .to_lowercase()
        .split_whitespace()
        .map(|s| s.to_string())
        .collect()
}

pub fn score_one(
    r: &RawResult,
    q: &ParsedQuery,
    w: &Weights,
    agreement_count: usize,
    now_unix: i64,
) -> ScoreBreakdown {
    let terms = terms_of(q);
    let title_l = r.title.to_lowercase();
    let text_l = format!("{} {}", r.title, r.snippet).to_lowercase();
    let title_matches = terms
        .iter()
        .filter(|t| title_l.split_whitespace().any(|x| x == t.as_str()))
        .count();
    let coverage = if terms.is_empty() {
        0.0
    } else {
        let hits = terms
            .iter()
            .filter(|t| text_l.split_whitespace().any(|x| x == t.as_str()))
            .count();
        hits as f64 / terms.len() as f64
    };
    let position = 1.0 / (r.position as f64 + 1.0);
    let relevance = w.relevance * coverage;
    let agreement = w.agreement * (agreement_count.saturating_sub(1) as f64);
    let text_match = w.text_match * (title_matches as f64);
    let freshness = match r.published_unix {
        Some(ts) if q.freshness_need > 0.0 => {
            let age_days = ((now_unix - ts).max(0) as f64) / 86_400.0;
            (1.0 - age_days / 30.0).max(0.0) * q.freshness_need
        }
        _ => 0.0,
    };
    let authority = w.authority
        * w.domain_authority
            .get(&domain_of(&r.url))
            .copied()
            .unwrap_or(0.0);
    let q_class = q.lang_class;
    let t_class = lang_class_of(&r.title);
    let language = if t_class == crate::query::LangClass::Unknown
        || q_class == crate::query::LangClass::Unknown
    {
        0.5
    } else if t_class == q_class {
        1.0
    } else {
        0.0
    };
    let total = (position + relevance + agreement + text_match + freshness - r.spam)
        * w.page_factor
        + authority
        + language;
    ScoreBreakdown {
        position,
        relevance,
        agreement,
        text_match,
        freshness,
        spam: r.spam,
        page_factor: w.page_factor,
        authority,
        language,
        total,
    }
}

/// Merge duplicates, score, sort, and apply the 3-per-domain diversity
/// demotion (never a drop; excepted for site-named queries).
pub fn merge_and_rank(
    raw: Vec<RawResult>,
    q: &ParsedQuery,
    w: &Weights,
    explain: bool,
    now_unix: i64,
) -> Vec<ScoredResult> {
    // Dedup by canonical URL.
    let mut by_canon: HashMap<String, (RawResult, Vec<String>, Vec<String>)> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for r in raw {
        let canon = canonical_url(&r.url);
        match by_canon.get_mut(&canon) {
            Some((best, engines, merged)) => {
                if r.position < best.position {
                    merged.push(std::mem::replace(&mut best.url, r.url.clone()));
                    *best = r.clone();
                } else {
                    merged.push(r.url.clone());
                }
                if !engines.contains(&r.engine) {
                    engines.push(r.engine.clone());
                }
            }
            None => {
                order.push(canon.clone());
                by_canon.insert(canon, (r.clone(), vec![r.engine.clone()], Vec::new()));
            }
        }
    }
    let mut scored: Vec<ScoredResult> = Vec::new();
    for canon in &order {
        let (best, engines, merged) = &by_canon[canon];
        let b = score_one(best, q, w, engines.len(), now_unix);
        scored.push(ScoredResult {
            title: best.title.clone(),
            url: canon.clone(),
            engines: engines.clone(),
            score: b.total,
            merged_from: merged.clone(),
            explain: if explain { Some(b) } else { None },
        });
    }
    scored.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    // Diversity demotion.
    if q.site.is_none() {
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut kept: Vec<ScoredResult> = Vec::new();
        let mut demoted: Vec<ScoredResult> = Vec::new();
        for r in scored {
            let d = domain_of(&r.url);
            let c = counts.entry(d).or_insert(0);
            if *c < w.diversity_cap {
                *c += 1;
                kept.push(r);
            } else {
                demoted.push(r);
            }
        }
        kept.extend(demoted);
        kept
    } else {
        scored
    }
}
