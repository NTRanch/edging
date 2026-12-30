//! edging-core headless CLI: `search`, `serve`, `--check-config`,
//! `--check-engines` (DESIGN §3.6 / §9 Phase 2 gate).

use edging::config::Config;
use edging::engine::Core;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::ExitCode;

fn load_config(args: &[String]) -> Result<Config, String> {
    let mut path: Option<std::path::PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--config" {
            i += 1;
            path = args.get(i).map(std::path::PathBuf::from);
        }
        i += 1;
    }
    let default_path = edging::xdg::config_file();
    Config::load(path.as_deref().or(Some(default_path.as_path())))
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}
fn opt(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || flag(&args, "--help") || flag(&args, "-h") {
        println!(
            "edging-core {}\n\nUSAGE:\n  edging-core search <query> [--json] [--explain] [--config PATH]\n  edging-core serve [--config PATH]\n  edging-core --check-config [--config PATH]\n  edging-core --check-engines [--config PATH]",
            edging::VERSION
        );
        return ExitCode::SUCCESS;
    }
    if flag(&args, "--check-config") || args[0] == "check-config" {
        return match load_config(&args) {
            Ok(cfg) => {
                println!(
                    "config OK: profile={:?} mode={:?} engines={} enabled={}",
                    cfg.profile,
                    cfg.mode,
                    cfg.engines.len(),
                    cfg.enabled_engines().len()
                );
                for e in &cfg.engines {
                    println!(
                        "  engine {:<12} adapter={:?} enabled={} judgement={:?}",
                        e.name,
                        e.adapter,
                        cfg.engine_enabled(e),
                        e.audit.judgement
                    );
                }
                // Also validate the shipped default registry (§5).
                match edging::registry::default_registry() {
                    Ok(r) => println!("registry OK: {} sources", r.sources.len()),
                    Err(e) => {
                        eprintln!("registry INVALID: {e}");
                        return ExitCode::FAILURE;
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("config INVALID: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if flag(&args, "--check-engines") || args[0] == "check-engines" {
        return match load_config(&args) {
            Ok(cfg) => {
                let mut core = Core::new(cfg.clone());
                let engines = core.live_engines();
                println!("probing {} enabled engine(s)", engines.len());
                let mut blocked = 0;
                for e in &cfg.engines {
                    if !cfg.engine_enabled(e) {
                        println!("  {:<12} SKIPPED (not enabled under profile/audit)", e.name);
                    }
                }
                for eng in &engines {
                    let report = core.search_with(
                        std::slice::from_ref(eng),
                        &format!("test {}", eng.name()),
                        false,
                    );
                    // A probe is "working" when the engine answered at all
                    // (results or a clean empty set), "blocked" when it
                    // errored or is suspended.
                    let name = eng.name().to_string();
                    let suspended = report.suspended.iter().any(|s| s.engine == name);
                    let failed = report.engines_failed.contains(&name);
                    if suspended || failed {
                        blocked += 1;
                        println!("  {name:<12} BLOCKED");
                    } else {
                        println!("  {name:<12} WORKING ({} results)", report.results.len());
                    }
                }
                if blocked > 0 {
                    println!("check-engines: {blocked} blocked");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("config INVALID: {e}");
                ExitCode::FAILURE
            }
        };
    }
    match args[0].as_str() {
        "search" => {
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
            match load_config(&args) {
                Ok(cfg) => {
                    let mut core = Core::new(cfg);
                    let engines = core.live_engines();
                    let report = core.search_with(&engines, &query, flag(&args, "--explain"));
                    if flag(&args, "--json") {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report).unwrap_or_default()
                        );
                    } else {
                        for r in &report.results {
                            println!("{:.3}  {}  {}", r.score, r.title, r.url);
                        }
                        for s in &report.suspended {
                            println!("suspended: {} ({})", s.engine, s.reason);
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("config INVALID: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "library" | "docs" | "docs-search" | "docs-reindex" => match load_config(&args) {
            Ok(cfg) => docs_verbs(&cfg, &args[0], &args[1..]),
            Err(e) => {
                eprintln!("config INVALID: {e}");
                ExitCode::FAILURE
            }
        },
        "serve" => match load_config(&args) {
            Ok(cfg) => serve(cfg),
            Err(e) => {
                eprintln!("config INVALID: {e}");
                ExitCode::FAILURE
            }
        },
        other => {
            eprintln!("unknown verb {other:?} (try --help)");
            ExitCode::FAILURE
        }
    }
}

/// Minimal loopback HTTP stub (§3.6 is a Phase 4 option; this answers
/// `GET /search?q=...` with the same JSON report as the CLI).
fn serve(cfg: Config) -> ExitCode {
    let addr = format!("{}:{}", cfg.serve_addr, cfg.serve_port);
    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("serve: bind {addr}: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("edging-core serve on http://{addr}/search?q=...");
    let mut core = Core::new(cfg);
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut reader = BufReader::new(match stream.try_clone() {
            Ok(s) => s,
            Err(_) => continue,
        });
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).is_err() {
            continue;
        }
        // Drain headers (bounded).
        let mut line = String::new();
        let mut guard = 0;
        loop {
            line.clear();
            guard += 1;
            if guard > 64 || reader.read_line(&mut line).is_err() || line == "\r\n" || line == "\n"
            {
                break;
            }
        }
        let mut sink = [0u8; 0];
        let _ = reader.read(&mut sink);
        let body = handle_request(&mut core, &request_line);
        let status = if body.starts_with('{') {
            "200 OK"
        } else {
            "400 Bad Request"
        };
        let resp = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    }
    ExitCode::SUCCESS
}

fn handle_request(core: &mut Core, request_line: &str) -> String {
    let path = request_line.split_whitespace().nth(1).unwrap_or("");
    if let Some(rest) = path.strip_prefix("/search") {
        let q = rest
            .trim_start_matches('?')
            .split('&')
            .find_map(|kv| kv.strip_prefix("q="))
            .map(|v| v.replace('+', " ").replace("%20", " "))
            .unwrap_or_default();
        if q.is_empty() {
            return "missing q".to_string();
        }
        let engines = core.live_engines();
        let report = core.search_with(&engines, &q, false);
        return serde_json::to_string(&report).unwrap_or_else(|_| "{}".into());
    }
    "not found".to_string()
}

// ---------- Docs verbs (CONTEXT7 ADDENDUM §3.2/§3.3) ----------

fn docs_service(cfg: &Config) -> edging::docs::DocsService {
    edging::docs::DocsService::new(
        cfg.clone(),
        std::sync::Arc::new(edging::docs::CurlDocsTransport),
    )
}

fn print_hits(hits: &[edging::docs::ResolveHit]) {
    for h in hits {
        println!(
            "{}\t{}\tsnippets={}\treputation={}\tbenchmark={}\tversions=[{}]\tbackend={}",
            h.id,
            h.title,
            h.snippets
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".into()),
            h.reputation.as_deref().unwrap_or("-"),
            h.benchmark
                .map(|b| format!("{b:.0}"))
                .unwrap_or_else(|| "-".into()),
            h.versions.join(","),
            h.backend
        );
    }
}

fn print_answer(a: &edging::docs::DocsAnswer) {
    println!("library: {} (backend {})", a.library_id, a.backend);
    println!(
        "requested_version: {}",
        a.requested_version.as_deref().unwrap_or("-")
    );
    println!(
        "served_version: {}",
        a.served_version.as_deref().unwrap_or("-")
    );
    if let Some(r) = &a.redirected_from {
        println!("redirected_from: {r}");
    }
    if a.from_cache {
        println!("from_cache: true");
    }
    if let Some(t) = a.indexed_at {
        println!("indexed_at: {t}");
    }
    for s in &a.snippets {
        let kind = match s.kind {
            edging::docs::SnippetKind::Code => "code",
            edging::docs::SnippetKind::Info => "info",
        };
        println!(
            "\n--- [{kind}] {}{}",
            s.title,
            s.language
                .as_ref()
                .map(|l| format!(" ({l})"))
                .unwrap_or_default()
        );
        if let Some(b) = &s.breadcrumb {
            println!("breadcrumb: {b}");
        }
        println!("{}", s.body);
    }
    if a.snippets.is_empty() {
        println!("(no snippets)");
    }
}

fn docs_verbs(cfg: &Config, verb: &str, args: &[String]) -> ExitCode {
    use edging::docs::{DocsBackend, DocsService};
    let mut svc: DocsService = docs_service(cfg);
    let backend = match opt(args, "--backend").as_deref() {
        Some("hosted") => Some(DocsBackend::Hosted),
        Some("local") => Some(DocsBackend::Local),
        Some(other) => {
            eprintln!("unknown backend {other:?} (hosted|local)");
            return ExitCode::FAILURE;
        }
        None => None,
    };
    let pos: Vec<String> = {
        let mut out = Vec::new();
        let mut i = 0;
        while i < args.len() {
            if args[i] == "--language" || args[i] == "--backend" || args[i] == "--source" {
                i += 2;
            } else if args[i].starts_with("--") {
                i += 1;
            } else {
                out.push(args[i].clone());
                i += 1;
            }
        }
        out
    };
    match verb {
        "library" => {
            if pos.len() < 2 {
                eprintln!("usage: edging-core library <name> <query...>");
                return ExitCode::FAILURE;
            }
            match svc.resolve(&pos[0], &pos[1..].join(" "), backend) {
                Ok(hits) => {
                    print_hits(&hits);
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
                eprintln!(
                    "usage: edging-core docs <libraryId> <query...> [--language L] [--backend hosted|local]"
                );
                return ExitCode::FAILURE;
            }
            let language = opt(args, "--language");
            match svc.query_docs(&pos[0], &pos[1..].join(" "), language.as_deref(), backend) {
                Ok(a) => {
                    print_answer(&a);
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
                eprintln!("usage: edging-core docs-search <query...>");
                return ExitCode::FAILURE;
            }
            match svc.search_docs(&pos.join(" "), backend) {
                Ok(results) => {
                    for r in &results {
                        println!("== {} via {}", r.hit.id, r.hit.backend);
                        print_answer(&r.answer);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "docs-reindex" => {
            let source = opt(args, "--source");
            match svc.reindex(source.as_deref()) {
                Ok(stats) => {
                    println!(
                        "reindexed: {} libraries, {} snippets, indexed_at={}",
                        stats.libraries, stats.snippets, stats.indexed_at
                    );
                    for w in &stats.warnings {
                        println!("warning: {w}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => ExitCode::FAILURE,
    }
}
