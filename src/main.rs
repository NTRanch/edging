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
            "edging {} — source-material discovery (NTRanch)\n\nUSAGE:\n  edging search <query> [--json] [--explain]\n  edging search <query> [--json]\n  edging --check-config\n  edging --check-engines\n  edging skillscan check <dir> [--json]\n  edging skillscan check-url <url> [--json]\n  edging skillscan refresh\n  edging skillscan assess <dir> [--model <name>] [--rose-url <url>] [--json]\n  edging add <source> [-g] [-a <agents>] [-s <skills>] [-l] [--copy]\n  edging list|check|update|remove [-g] [--json]\n  edging install [--frozen-lockfile] | sync | migrate | init [name]\n  edging use <source>@<skill> | find <query> | config [list|get|set|unset|init|path|validate|edit]\n  edging agents\n\nThe interactive finder arrives in Phase 3; every capability\nships first as a non-interactive verb (dual usability).",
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
        "find" => skills_find(&args[1..]),
        "add" | "a" | "list" | "ls" | "use" | "check" | "update" | "upgrade" | "remove" | "rm"
        | "install" | "i" | "sync" | "init" | "migrate" | "agents" => {
            let canonical = match args[0].as_str() {
                "a" => "add",
                "ls" => "list",
                "upgrade" => "update",
                "rm" => "remove",
                "i" => "install",
                other => other,
            };
            skills_verb(canonical, &args[1..])
        }
        "config" => skills_config(&args[1..]),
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
        (Some("assess"), Some(dir)) => {
            let opt_val = |flag: &str| {
                args.iter()
                    .position(|a| a == flag)
                    .and_then(|i| args.get(i + 1))
                    .map(String::as_str)
            };
            match scan.assess(
                std::path::Path::new(dir),
                opt_val("--model"),
                opt_val("--rose-url"),
            ) {
                Ok(artefact) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&artefact).unwrap_or_default()
                    );
                    return 0;
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    return 1;
                }
            }
        }
        (Some("check"), Some(dir)) => scan.check_dir(std::path::Path::new(dir)),
        (Some("check-url"), Some(url)) => scan.check_url(url),
        _ => {
            eprintln!(
                "usage: edging skillscan check <dir> [--json] | check-url <url> [--json] | assess <dir> [--model <name>] [--rose-url <url>] [--json] | refresh"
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

// ---------------------------------------------------------------- skills CLI
// The Vercel `skills` verb set (census 2026-12-30) over edging::skills.
// D1: --bypass-audit does not exist here — passing it is a hard error,
// never a silent no-op. D2: telemetry opt-outs are accepted no-ops.

use edging::skills::Opts;

fn skills_roots() -> edging::skills::Roots {
    edging::skills::Roots::from_env(std::env::current_dir().unwrap_or_default())
}

/// Parse the shared skills flags. Returns (opts, positionals) or an
/// error string. Multi-value flags (-a/-s/--exclude) consume following
/// non-flag values.
fn parse_skills_opts(args: &[String]) -> Result<(Opts, Vec<String>), String> {
    let mut opts = Opts {
        frozen: std::env::var_os("CI").is_some(),
        ..Opts::default()
    };
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let multi = |i: &mut usize| -> Vec<String> {
            let mut vals = Vec::new();
            while *i + 1 < args.len() && !args[*i + 1].starts_with('-') {
                *i += 1;
                vals.push(args[*i].clone());
            }
            vals
        };
        match a {
            "-g" | "--global" => opts.global = true,
            "-a" | "--agent" => opts.agents.extend(multi(&mut i)),
            "-s" | "--skill" => opts.skills.extend(multi(&mut i)),
            "--exclude" => opts.exclude.extend(multi(&mut i)),
            "-y" | "--yes" => opts.yes = true,
            "--copy" => opts.copy = true,
            "--json" => opts.json = true,
            "-l" | "--list" => opts.list_only = true,
            "--all" => opts.all = true,
            "--dry-run" => opts.dry_run = true,
            "--frozen-lockfile" => opts.frozen = true,
            "--no-frozen-lockfile" => opts.frozen = false,
            "--force" => opts.force = true,
            "--prune" => opts.prune = true,
            "--discover" => opts.discover = true,
            "--no-cleanup" => opts.no_cleanup = true,
            "--no-remote" => opts.no_remote = true,
            "-r" | "--recursive" => opts.recursive = true,
            "-q" | "--quiet" | "--gitignore" | "--no-gitignore" | "--audit" => {}
            "--bypass-audit" => {
                return Err(
                    "--bypass-audit does not exist in edging: the skillscan gate has no bypass (divergence D1)"
                        .to_string(),
                )
            }
            "--rename" => {
                i += 1;
                opts.rename = args.get(i).cloned();
            }
            "--source" => {
                i += 1;
                opts.source_filter = args.get(i).cloned();
            }
            other if other.starts_with("--agent=") => {
                opts.agents.push(other["--agent=".len()..].to_string())
            }
            other if other.starts_with("--skill=") => {
                opts.skills.push(other["--skill=".len()..].to_string())
            }
            other if other.starts_with("--rename=") => {
                opts.rename = Some(other["--rename=".len()..].to_string())
            }
            other if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("unknown flag {other:?}"))
            }
            other => pos.push(other.to_string()),
        }
        i += 1;
    }
    Ok((opts, pos))
}

fn skills_verb(verb: &str, args: &[String]) -> ExitCode {
    let roots = skills_roots();
    let scan = edging::skillscan::SkillScan::discover();
    let (opts, pos) = match parse_skills_opts(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let code = |ok: bool| {
        if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    };
    match verb {
        "add" => {
            let Some(source) = pos.first() else {
                eprintln!(
                    "usage: edging add <source> [-g] [-a <agents>] [-s <skills>] [-l] [--copy] [--rename <name>]"
                );
                return ExitCode::FAILURE;
            };
            match edging::skills::add(&roots, &scan, source, &opts) {
                Ok(names) => {
                    for n in &names {
                        println!("{n}");
                    }
                    code(!names.is_empty() || opts.list_only)
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "list" => match edging::skills::list(&roots, opts.global, &opts.agents) {
            Ok(entries) => {
                if opts.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&entries).unwrap_or_default()
                    );
                } else {
                    for e in &entries {
                        println!(
                            "{:<24} {:<10} {} [{}]",
                            e.name,
                            e.status,
                            e.path,
                            e.agent_ids.join(",")
                        );
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "use" => {
            let Some(spec) = pos.first() else {
                eprintln!("usage: edging use <source>@<skill> [--agent <id>]");
                return ExitCode::FAILURE;
            };
            match edging::skills::use_skill(&roots, &scan, spec) {
                Ok(prompt) => {
                    if let Some(agent_id) = opts.agents.first() {
                        // Launch the named agent with the prompt as its
                        // argument; if it cannot be spawned, print the
                        // prompt so nothing is lost.
                        match std::process::Command::new(agent_id).arg(&prompt).status() {
                            Ok(_) => ExitCode::SUCCESS,
                            Err(e) => {
                                eprintln!(
                                    "could not launch agent {agent_id:?}: {e} — prompt follows"
                                );
                                println!("{prompt}");
                                ExitCode::FAILURE
                            }
                        }
                    } else {
                        println!("{prompt}");
                        ExitCode::SUCCESS
                    }
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "check" => {
            let entries = edging::skills::check(&roots, opts.global, &pos);
            let bad = entries.iter().any(|e| {
                matches!(
                    e.status.as_str(),
                    "outdated" | "missing" | "modified" | "failed"
                )
            });
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&entries).unwrap_or_default()
                );
            } else {
                for e in &entries {
                    println!("{:<24} {:<12} {}", e.name, e.status, e.source);
                }
            }
            code(!bad)
        }
        "update" => {
            if opts.json && !opts.yes {
                eprintln!("update --json requires -y");
                return ExitCode::FAILURE;
            }
            match edging::skills::update(&roots, &scan, &opts, &pos) {
                Ok(results) => {
                    let bad = results.iter().any(|(_, s)| s == "failed");
                    if opts.json {
                        let arr: Vec<_> = results
                            .iter()
                            .map(|(n, s)| serde_json::json!({"name": n, "status": s}))
                            .collect();
                        println!("{}", serde_json::to_string_pretty(&arr).unwrap_or_default());
                    } else {
                        for (n, s) in &results {
                            println!("{n:<24} {s}");
                        }
                    }
                    code(!bad)
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "remove" => {
            if pos.is_empty() && !opts.all && opts.skills.is_empty() {
                eprintln!(
                    "usage: edging remove <names|source...> | --all [-g] [-a <agents>] [--json]"
                );
                return ExitCode::FAILURE;
            }
            match edging::skills::remove(&roots, &pos, &opts) {
                Ok(entries) => {
                    let bad = entries
                        .iter()
                        .any(|e| matches!(e.status.as_str(), "not_found" | "failed"));
                    if opts.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&entries).unwrap_or_default()
                        );
                    } else {
                        for e in &entries {
                            println!("{:<24} {}", e.name, e.status);
                        }
                    }
                    code(!bad)
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "install" => {
            // `install <source>` is `add` (census verb 8); bare
            // `install` restores from the lockfile.
            if !pos.is_empty() {
                return skills_verb("add", args);
            }
            match edging::skills::install(&roots, &scan, &opts) {
                Ok(results) => {
                    let bad = results.iter().any(|(_, s)| s == "failed");
                    for (n, s) in &results {
                        println!("{n:<24} {s}");
                    }
                    code(!bad)
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "sync" => match edging::skills::sync(&roots, &scan, &opts) {
            Ok(results) => {
                let bad = results.iter().any(|(_, s)| s == "failed");
                for (n, s) in &results {
                    println!("{n:<24} {s}");
                }
                code(!bad)
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "init" => match edging::skills::init(&roots.project, pos.first().map(|s| s.as_str())) {
            Ok(path) => {
                println!("created {}", path.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "migrate" => match edging::skills::migrate(&roots, opts.global, opts.dry_run) {
            Ok(moved) => {
                if opts.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&moved).unwrap_or_default()
                    );
                } else {
                    for n in &moved {
                        println!("migrated {n}");
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "agents" => {
            for a in edging::skills::agents() {
                println!("{:<16} {:<24} {}", a.id, a.project, a.global.unwrap_or("—"));
            }
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("unknown skills verb {verb}");
            ExitCode::FAILURE
        }
    }
}

fn skills_find(args: &[String]) -> ExitCode {
    let roots = skills_roots();
    let owner = args
        .windows(2)
        .find(|w| w[0] == "--owner")
        .map(|w| w[1].as_str());
    let query = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let hits = edging::skills::find_skills(&roots, &query, owner);
    if args.iter().any(|a| a == "--json") {
        let arr: Vec<_> = hits
            .iter()
            .map(|(n, u)| serde_json::json!({"name": n, "url": u}))
            .collect();
        println!("{}", serde_json::to_string_pretty(&arr).unwrap_or_default());
    } else {
        for (n, u) in &hits {
            println!("{n}  {u}");
        }
    }
    ExitCode::SUCCESS
}

fn skills_config(args: &[String]) -> ExitCode {
    let roots = skills_roots();
    let (local_path, global_path) = edging::skills::config_paths(&roots.project);
    let want_global = args.iter().any(|a| a == "--global");
    let want_local = args.iter().any(|a| a == "--local");
    let json = args.iter().any(|a| a == "--json");
    let pos: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let target = if want_global {
        &global_path
    } else {
        &local_path
    };
    match pos.first().map(|s| s.as_str()) {
        None | Some("list") => {
            let (show_local, show_global) = if want_local {
                (true, false)
            } else if want_global {
                (false, true)
            } else {
                (true, true)
            };
            let mut merged: Vec<(String, String, &str)> = Vec::new();
            if show_global {
                for (k, v) in edging::skills::config_load(&global_path) {
                    merged.push((k, v, "global"));
                }
            }
            if show_local {
                for (k, v) in edging::skills::config_load(&local_path) {
                    merged.retain(|(ek, _, _)| *ek != k);
                    merged.push((k, v, "local"));
                }
            }
            merged.sort();
            if json {
                let arr: Vec<_> = merged
                    .iter()
                    .map(|(k, v, o)| serde_json::json!({"key": k, "value": v, "origin": o}))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&arr).unwrap_or_default());
            } else {
                for (k, v, o) in &merged {
                    println!("{k} = {v} ({o})");
                }
            }
            ExitCode::SUCCESS
        }
        Some("get") => {
            let Some(key) = pos.get(1) else {
                eprintln!("usage: edging config get <key>");
                return ExitCode::FAILURE;
            };
            match edging::skills::config_merged(&roots.project).get(*key) {
                Some(v) => {
                    println!("{v}");
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!("config: no such key {key:?}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("set") => {
            if pos.len() < 3 {
                eprintln!("usage: edging config set <key> <vals...>");
                return ExitCode::FAILURE;
            }
            let key = pos[1];
            let vals = &pos[2..];
            if vals.is_empty() {
                eprintln!("usage: edging config set <key> <vals...>");
                return ExitCode::FAILURE;
            }
            let mut map = edging::skills::config_load(target);
            map.insert(
                key.to_string(),
                vals.iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            match edging::skills::config_save(target, &map) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("unset") => {
            let Some(key) = pos.get(1) else {
                eprintln!("usage: edging config unset <key>");
                return ExitCode::FAILURE;
            };
            let mut map = edging::skills::config_load(target);
            map.remove(*key);
            match edging::skills::config_save(target, &map) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("init") => {
            if target.exists() {
                eprintln!("config: {} already exists", target.display());
                return ExitCode::FAILURE;
            }
            match edging::skills::config_save(target, &std::collections::BTreeMap::new()) {
                Ok(()) => {
                    println!("created {}", target.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("path") => {
            println!("local:  {}", local_path.display());
            println!("global: {}", global_path.display());
            ExitCode::SUCCESS
        }
        Some("validate") => {
            let mut bad = false;
            for p in [&local_path, &global_path] {
                if p.exists() {
                    let text = std::fs::read_to_string(p).unwrap_or_default();
                    let malformed = text.lines().any(|l| {
                        let t = l.trim();
                        !t.is_empty()
                            && !t.starts_with('#')
                            && !t.starts_with("- ")
                            && !t.contains(':')
                    });
                    println!(
                        "{}: {}",
                        p.display(),
                        if malformed { "INVALID" } else { "OK" }
                    );
                    bad |= malformed;
                }
            }
            if bad {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Some("edit") => {
            let editor = std::env::var("EDITOR").unwrap_or_else(|_| "vi".to_string());
            match std::process::Command::new(&editor).arg(target).status() {
                Ok(_) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("config edit: cannot launch {editor}: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => {
            eprintln!(
                "unknown config subcommand {other:?} (list|get|set|unset|init|path|validate|edit)"
            );
            ExitCode::FAILURE
        }
    }
}
