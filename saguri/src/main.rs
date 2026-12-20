//! saguri — NTRanch source-discovery TUI binary.
//! Phase 2 delivers a workspace stub: it parses the CLI and delegates to
//! the saguri-core verbs. The ratatui finder shell is Phase 3.

use saguri_core::config::Config;
use saguri_core::engine::Core;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        println!(
            "saguri {} — source-material discovery (NTRanch)\n\nUSAGE:\n  saguri search <query> [--json] [--explain]\n  saguri find <query> [--json]        (alias of search)\n  saguri --check-config\n  saguri --check-engines\n\nThe interactive finder arrives in Phase 3; every capability\nships first as a non-interactive verb (dual usability).",
            saguri_core::VERSION
        );
        return ExitCode::SUCCESS;
    }
    let cfg_path = saguri_core::xdg::config_file();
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
                saguri_registry::default_registry().map(|r| r.sources.len()).unwrap_or(0)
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
                println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            } else {
                for r in &report.results {
                    println!("{:.3}  {}  {}", r.score, r.title, r.url);
                }
            }
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("unknown verb {other:?} (try --help)");
            ExitCode::FAILURE
        }
    }
}
