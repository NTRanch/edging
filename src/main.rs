//! edging — NTRanch source-discovery TUI binary.
//! Phase 2 delivers a workspace stub: it parses the CLI and delegates to
//! the edging-core verbs. The ratatui finder shell is Phase 3.

use edging::config::Config;
use edging::engine::Core;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        println!(
            "edging {} — source-material discovery (NTRanch)\n\nUSAGE:\n  edging search <query> [--json] [--explain]\n  edging find <query> [--json]        (alias of search)\n  edging --check-config\n  edging --check-engines\n  edging skillscan check <dir> [--json]\n  edging skillscan check-url <url> [--json]\n  edging skillscan refresh\n\nThe interactive finder arrives in Phase 3; every capability\nships first as a non-interactive verb (dual usability).",
            edging::VERSION
        );
        return ExitCode::SUCCESS;
    }
    let cfg_path = edging::xdg::config_file();
    let cfg = match Config::load(Some(&cfg_path)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config INVALID: {e}");
            return ExitCode::FAILURE;
        }
    };
    match args[0].as_str() {
        "--check-config" => {
            println!(
                "config OK: {} engines, {} enabled; registry: {} sources",
                cfg.engines.len(),
                cfg.enabled_engines().len(),
                edging::registry::default_registry()
                    .map(|r| r.sources.len())
                    .unwrap_or(0)
            );
            ExitCode::SUCCESS
        }
        "--check-engines" => {
            let mut core = Core::new(cfg);
            let engines = core.live_engines();
            for eng in &engines {
                let probe = format!("test {}", eng.name());
                let report = core.search_with(std::slice::from_ref(eng), &probe, false);
                let name = eng.name();
                let blocked = report.engines_failed.iter().any(|f| f == name)
                    || report.suspended.iter().any(|s| s.engine == name);
                println!("{name:<12} {}", if blocked { "BLOCKED" } else { "WORKING" });
            }
            ExitCode::SUCCESS
        }
        "search" | "find" => {
            let query = args[1..]
                .iter()
                .filter(|a| !a.starts_with("--"))
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            if query.trim().is_empty() {
                eprintln!("search: empty query");
                return ExitCode::FAILURE;
            }
            let mut core = Core::new(cfg);
            let engines = core.live_engines();
            let report = core.search_with(&engines, &query, args.iter().any(|a| a == "--explain"));
            if args.iter().any(|a| a == "--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                for r in &report.results {
                    println!("{:.3}  {}  {}", r.score, r.title, r.url);
                }
            }
            ExitCode::SUCCESS
        }
        "skillscan" => ExitCode::from(edging_skillscan(&args[1..]) as u8),
        "library" | "docs" | "docs-search" | "docs-reindex" => {
            let mut svc = edging::docs::DocsService::new(
                cfg,
                std::sync::Arc::new(edging::docs::CurlDocsTransport),
            );
            edging_docs_verbs(&mut svc, &args[0], &args[1..])
        }
        other => {
            eprintln!("unknown verb {other:?} (try --help)");
            ExitCode::FAILURE
        }
    }
}

/// Docs verbs delegated to the core service (CONTEXT7 ADDENDUM §3.2/§3.3).
/// Edging default: the local backend answers; hosted only via full
/// profile or an explicit --backend hosted.
fn edging_docs_verbs(svc: &mut edging::docs::DocsService, verb: &str, args: &[String]) -> ExitCode {
    let backend = match args
        .windows(2)
        .find(|w| w[0] == "--backend")
        .map(|w| w[1].as_str())
    {
        Some("hosted") => Some(edging::docs::DocsBackend::Hosted),
        Some("local") => Some(edging::docs::DocsBackend::Local),
        Some(other) => {
            eprintln!("unknown backend {other:?} (hosted|local)");
            return ExitCode::FAILURE;
        }
        None => None,
    };
    let pos: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    match verb {
        "library" => {
            if pos.len() < 2 {
                eprintln!("usage: edging library <name> <query...>");
                return ExitCode::FAILURE;
            }
            match svc.resolve(
                pos[0],
                &pos[1..]
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                backend,
            ) {
                Ok(hits) => {
                    for h in &hits {
                        println!("{}\t{}\tbackend={}", h.id, h.title, h.backend);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "docs" => {
            if pos.len() < 2 {
                eprintln!("usage: edging docs <libraryId> <query...>");
                return ExitCode::FAILURE;
            }
            let language = args
                .windows(2)
                .find(|w| w[0] == "--language")
                .map(|w| w[1].clone());
            match svc.query_docs(
                pos[0],
                &pos[1..]
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                language.as_deref(),
                backend,
            ) {
                Ok(a) => {
                    println!("library: {} (backend {})", a.library_id, a.backend);
                    println!(
                        "served_version: {}",
                        a.served_version.as_deref().unwrap_or("-")
                    );
                    for s in &a.snippets {
                        println!("\n--- {}\n{}", s.title, s.body);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "docs-search" => {
            if pos.is_empty() {
                eprintln!("usage: edging docs-search <query...>");
                return ExitCode::FAILURE;
            }
            let q = pos.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ");
            match svc.search_docs(&q, backend) {
                Ok(results) => {
                    for r in &results {
                        println!(
                            "== {} via {}\n{} snippets",
                            r.hit.id,
                            r.hit.backend,
                            r.answer.snippets.len()
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "docs-reindex" => match svc.reindex(None) {
            Ok(stats) => {
                println!(
                    "reindexed: {} libraries, {} snippets",
                    stats.libraries, stats.snippets
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        _ => ExitCode::FAILURE,
    }
}

/// skillscan verbs: check a skill directory or a source URL with the estate
/// malicious-skill checker. Exit code mirrors skillscan: 0 CLEAN, 1 FINDINGS,
/// 2 BLOCK — a BLOCK is printed in full and never exits 0.
fn edging_skillscan(args: &[String]) -> i32 {
    let scan = edging::skillscan::SkillScan::discover();
    let json = args.iter().any(|a| a == "--json");
    let pos: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let report = match (pos.first().map(|s| s.as_str()), pos.get(1)) {
        (Some("refresh"), _) => match scan.refresh_intel() {
            Ok(text) => {
                print!("{text}");
                return 0;
            }
            Err(e) => {
                eprintln!("error: {e}");
                return 1;
            }
        },
        (Some("check"), Some(dir)) => scan.check_dir(std::path::Path::new(dir)),
        (Some("check-url"), Some(url)) => scan.check_url(url),
        _ => {
            eprintln!(
                "usage: edging skillscan check <dir> [--json] | check-url <url> [--json] | refresh"
            );
            return 2;
        }
    };
    match report {
        Ok(r) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"target": r.target, "score": r.score, "verdict": r.verdict.as_str(), "files_scanned": r.files_scanned, "findings": r.findings.iter().map(|f| serde_json::json!({"layer": f.layer, "rule": f.rule, "file": f.file, "evidence": f.evidence, "weight": f.weight, "block": f.block})).collect::<Vec<_>>()})
                );
            } else {
                print!("{}", edging::skillscan::render(&r));
            }
            r.verdict.exit_code()
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}
