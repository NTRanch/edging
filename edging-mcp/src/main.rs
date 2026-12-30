//! edging-mcp — the MCP server binary (stdio only).
//!
//! Bare `edging-mcp` serves the nine-tool surface over stdio,
//! modern era only (2026-07-28). `--check-config` loads the core
//! config and registry and reports counts, mirroring the edging
//! CLI's check verb (dual usability: the same facts by hand).

use std::process::ExitCode;
use std::sync::Arc;

use rmcp::ServiceExt;
use edging_mcp::server::EdgingServer;
use edging_mcp::{State, load_core, load_registry};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--check-config") {
        return match (load_core(), load_registry()) {
            (Ok(core), Ok(registry)) => {
                println!(
                    "config OK: {} engines, {} enabled; registry: {} sources",
                    core.config.engines.len(),
                    core.config.enabled_engines().len(),
                    registry.sources.len()
                );
                ExitCode::SUCCESS
            }
            (Err(e), _) | (_, Err(e)) => {
                eprintln!("edging-mcp: config INVALID: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if !args.is_empty() {
        eprintln!("usage: edging-mcp [--check-config]   (bare: serve MCP on stdio)");
        return ExitCode::from(2);
    }
    let core = match load_core() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("edging-mcp: config INVALID: {e}");
            return ExitCode::FAILURE;
        }
    };
    let registry = match load_registry() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("edging-mcp: registry INVALID: {e}");
            return ExitCode::FAILURE;
        }
    };
    let state = Arc::new(State::new(
        core,
        registry,
        edging_core::xdg::candidates_file(),
    ));
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("edging-mcp: cannot start runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve(state)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("edging-mcp: serve loop ended: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(state: Arc<State>) -> std::io::Result<()> {
    let handler = EdgingServer::new(state);
    match handler.serve(rmcp::transport::stdio()).await {
        Ok(running) => running
            .waiting()
            .await
            .map(|_| ())
            .map_err(|e| std::io::Error::other(e.to_string())),
        Err(rmcp::service::ServerInitializeError::ConnectionClosed(_)) => Ok(()),
        Err(e) => Err(std::io::Error::other(e.to_string())),
    }
}
