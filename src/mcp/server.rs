//! The rmcp handler for edging-mcp: nine tools, stdio only,
//! modern era only (protocol 2026-07-28, fleet pin D-113).
//!
//! Tool definitions are built here as data (schemas + annotations
//! from birth, Tiger Style Rules 3 and 5) and execution is delegated
//! to [`crate::mcp::dispatch`], which owns every contract. Params
//! failures become protocol errors (`-32602`); execution failures
//! become `isError` tool results carrying the stable code in the
//! JSON payload (DESIGN-EDGING §3).

use std::borrow::Cow;
use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    InitializeResult, ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities,
    Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Map, Value, json};

use crate::mcp::{Failure, State};

pub const INSTRUCTIONS: &str = include_str!("instructions.md");

fn schema(props: &[(&str, Value)], required: &[&str]) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("type".to_string(), json!("object"));
    let mut properties = Map::new();
    for (name, prop) in props {
        properties.insert((*name).to_string(), prop.clone());
    }
    map.insert("properties".to_string(), Value::Object(properties));
    if !required.is_empty() {
        map.insert(
            "required".to_string(),
            Value::Array(required.iter().map(|r| json!(r)).collect()),
        );
    }
    map.insert("additionalProperties".to_string(), json!(false));
    map
}

fn out_schema(props: &[(&str, Value)], required: &[&str]) -> Map<String, Value> {
    let mut map = schema(props, required);
    // Tool payloads carry a few documented optional fields beyond
    // the required core; the output schema names the core and
    // admits the rest rather than pretending it does not exist.
    map.insert("additionalProperties".to_string(), json!(true));
    map
}

fn s() -> Value {
    json!({"type": "string"})
}
fn s_enum(values: &[&str]) -> Value {
    json!({"type": "string", "enum": values})
}
fn query_prop() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 512})
}
fn limit_prop() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": 25, "default": 10})
}
fn bool_prop(default: bool) -> Value {
    json!({"type": "boolean", "default": default})
}

fn search_props() -> Vec<(&'static str, Value)> {
    vec![
        ("query", query_prop()),
        (
            "mode",
            s_enum(&["hybrid", "local_first", "local_only", "external_only"]),
        ),
        ("profile", s_enum(&["standard", "local", "full"])),
        ("category", s()),
        ("limit", limit_prop()),
        ("explain", bool_prop(false)),
    ]
}

fn results_array_prop() -> Value {
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": {
                "result_ref": {"type": "string"},
                "title": {"type": "string"},
                "url": {"type": "string"},
                "engines": {"type": "array", "items": {"type": "string"}},
                "score": {"type": "number"}
            },
            "required": ["result_ref", "title", "url", "engines", "score"],
            "additionalProperties": true
        }
    })
}

fn search_out(required: &[&str]) -> Map<String, Value> {
    out_schema(
        &[
            ("results", results_array_prop()),
            (
                "suspended_engines",
                json!({"type": "array", "items": {"type": "string"}}),
            ),
            ("returned", json!({"type": "integer"})),
            ("total", json!({"type": "integer"})),
            ("deadline_hit", json!({"type": "boolean"})),
        ],
        required,
    )
}

fn annotations(read_only: bool, destructive: bool, idempotent: bool) -> ToolAnnotations {
    ToolAnnotations::from_raw(
        None,
        Some(read_only),
        Some(destructive),
        Some(idempotent),
        Some(false),
    )
}

fn tool(
    name: &'static str,
    description: &'static str,
    input: Map<String, Value>,
    output: Map<String, Value>,
    ann: ToolAnnotations,
) -> Tool {
    let mut t = Tool::default();
    t.name = name.into();
    t.description = Some(description.into());
    t.input_schema = Arc::new(input);
    t.output_schema = Some(Arc::new(output));
    t.annotations = Some(ann);
    t
}

/// The declared surface: exactly the nine tools of DESIGN-EDGING §2.
/// Groupings for trigger-scoped loading (Rule 8): search-shaped
/// (`search`, `session_open`, `session_page`, `session_refine`,
/// `session_close`, `result_inspect`), registry/health
/// (`sources_list`, `engines_status`), emission (`candidate_emit`).
pub fn tool_definitions() -> Vec<Tool> {
    let read = annotations(true, false, true);
    vec![
        tool(
            "search",
            "One-shot stateless search over the edging core: up to `limit` ranked results with provenance, suspended engines, and a deadline flag. Read-only; bounded by the core search deadline.",
            schema(&search_props(), &["query"]),
            search_out(&["results", "suspended_engines", "returned", "deadline_hit"]),
            read.clone(),
        ),
        tool(
            "session_open",
            "Search and store the result set server-side (max 8 sessions, 100 results each, 30 idle minutes); returns the session id and first page. Use search for a one-off query.",
            schema(&search_props(), &["query"]),
            search_out(&["results", "returned", "total"]),
            read.clone(),
        ),
        tool(
            "session_page",
            "Return a stored slice of a session's results. Paging never re-runs a search. Unknown or expired sessions are execution errors, not empty pages.",
            schema(
                &[
                    ("session_id", s()),
                    (
                        "offset",
                        json!({"type": "integer", "minimum": 0, "default": 0}),
                    ),
                    ("limit", limit_prop()),
                ],
                &["session_id"],
            ),
            out_schema(
                &[
                    ("session_id", s()),
                    ("total", json!({"type": "integer"})),
                    ("offset", json!({"type": "integer"})),
                    ("returned", json!({"type": "integer"})),
                    ("results", results_array_prop()),
                ],
                &["session_id", "total", "returned", "results"],
            ),
            read.clone(),
        ),
        tool(
            "session_refine",
            "Replace a session's stored results with a new search (the session turn increments) and return the first page. The new query is required; other search fields default to the session's previous values.",
            schema(
                &[
                    ("session_id", s()),
                    ("query", query_prop()),
                    (
                        "mode",
                        s_enum(&["hybrid", "local_first", "local_only", "external_only"]),
                    ),
                    ("profile", s_enum(&["standard", "local", "full"])),
                    ("category", s()),
                    ("limit", limit_prop()),
                    ("explain", bool_prop(false)),
                ],
                &["session_id", "query"],
            ),
            search_out(&["results", "returned", "total"]),
            read.clone(),
        ),
        tool(
            "session_close",
            "Free a session. Closing an already-closed session returns the same success; a never-existing id is an execution error. Not read-only (frees state); idempotent.",
            schema(&[("session_id", s())], &["session_id"]),
            out_schema(
                &[
                    ("session_id", s()),
                    ("closed", json!({"type": "boolean"})),
                    ("already_closed", json!({"type": "boolean"})),
                ],
                &["session_id", "closed"],
            ),
            annotations(false, false, true),
        ),
        tool(
            "result_inspect",
            "Full stored record for one result: provenance (engines, merged_from), the complete score breakdown (always), and the matched registry source with its intake gates.",
            schema(
                &[("session_id", s()), ("result_ref", s())],
                &["session_id", "result_ref"],
            ),
            out_schema(
                &[
                    ("session_id", s()),
                    ("result_ref", s()),
                    ("title", s()),
                    ("url", s()),
                    (
                        "engines",
                        json!({"type": "array", "items": {"type": "string"}}),
                    ),
                    ("score", json!({"type": "number"})),
                ],
                &["session_id", "result_ref", "title", "url"],
            ),
            read.clone(),
        ),
        tool(
            "sources_list",
            "List edging registry sources (NSFW plus gated both entries), optionally filtered by label or artefact class, with gates per entry.",
            schema(
                &[
                    ("label", s_enum(&["sfw", "nsfw", "both"])),
                    (
                        "artefact_class",
                        s_enum(&[
                            "skill",
                            "task",
                            "mcp-server",
                            "harness",
                            "adapter",
                            "training-loop",
                            "hyperparameters",
                            "mcp-extension",
                            "game",
                            "model",
                            "dataset",
                            "media",
                            "paper",
                            "tool",
                        ]),
                    ),
                ],
                &[],
            ),
            out_schema(
                &[
                    (
                        "entries",
                        json!({"type": "array", "items": {"type": "object"}}),
                    ),
                    ("returned", json!({"type": "integer"})),
                    ("total", json!({"type": "integer"})),
                ],
                &["entries", "returned", "total"],
            ),
            read.clone(),
        ),
        tool(
            "engines_status",
            "Per-engine state from the core: name, enabled, audit judgement, and state (available, suspended, or circuit-open) with suspension reason and seconds remaining. No arguments.",
            schema(&[], &[]),
            out_schema(
                &[
                    (
                        "engines",
                        json!({"type": "array", "items": {"type": "object"}}),
                    ),
                    ("returned", json!({"type": "integer"})),
                ],
                &["engines", "returned"],
            ),
            read,
        ),
        tool(
            "candidate_emit",
            "The only writing tool: build an estate-candidate/1 record from a stored result, validate it with the registry validator (undeterminable label = unclassified, nsfw-side in this tree), and append one JSON line to the candidates outbox. A refusal is an execution error and writes nothing. Not idempotent.",
            schema(
                &[
                    ("session_id", s()),
                    ("result_ref", s()),
                    (
                        "artefact_class",
                        s_enum(&[
                            "skill",
                            "task",
                            "mcp-server",
                            "harness",
                            "adapter",
                            "training-loop",
                            "hyperparameters",
                            "mcp-extension",
                            "game",
                            "model",
                            "dataset",
                            "media",
                            "paper",
                            "tool",
                        ]),
                    ),
                    ("note", s()),
                ],
                &["session_id", "result_ref", "artefact_class"],
            ),
            out_schema(
                &[("candidate_id", s()), ("outbox_path", s()), ("schema", s())],
                &["candidate_id", "outbox_path"],
            ),
            annotations(false, false, false),
        ),
    ]
}

pub struct EdgingServer {
    state: Arc<State>,
}

impl EdgingServer {
    pub fn new(state: Arc<State>) -> Self {
        Self { state }
    }
}

impl ServerHandler for EdgingServer {
    fn get_info(&self) -> InitializeResult {
        let mut server_info = Implementation::default();
        server_info.name = "edging-mcp".to_string();
        server_info.version = env!("CARGO_PKG_VERSION").to_string();
        let mut info = InitializeResult::default();
        info.protocol_version = ProtocolVersion::V_2026_07_28;
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.server_info = server_info;
        info.instructions = Some(INSTRUCTIONS.to_string());
        info
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[ProtocolVersion::V_2026_07_28])
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: tool_definitions(),
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.to_string();
        let arguments = Value::Object(request.arguments.unwrap_or_default());
        let state = Arc::clone(&self.state);
        let outcome =
            tokio::task::spawn_blocking(move || crate::mcp::dispatch(&state, &name, &arguments))
                .await;
        match outcome {
            Ok(Ok(payload)) => {
                let mut result = CallToolResult::success(vec![ContentBlock::text(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )]);
                result.structured_content = Some(payload);
                Ok(result.into())
            }
            Ok(Err(Failure {
                code,
                message,
                is_params: true,
            })) => Err(ErrorData::invalid_params(
                message,
                Some(json!({"code": code})),
            )),
            Ok(Err(Failure {
                code,
                message,
                is_params: false,
            })) => {
                let payload = json!({"error": {"code": code, "message": message}});
                let mut result = CallToolResult::error(vec![ContentBlock::text(
                    serde_json::to_string(&payload).unwrap_or_default(),
                )]);
                result.structured_content = Some(payload);
                Ok(result.into())
            }
            Err(join) => Err(ErrorData::internal_error(
                format!("tool task failed: {join}"),
                None,
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_are_present_and_within_limits() {
        assert!(
            !INSTRUCTIONS.trim().is_empty(),
            "instructions must be non-empty"
        );
        assert!(
            INSTRUCTIONS.chars().count() <= 2_048,
            "instructions exceed the 2,048-char client truncation ceiling: {} chars",
            INSTRUCTIONS.chars().count()
        );
        let first_line = INSTRUCTIONS.lines().next().unwrap_or_default();
        assert!(
            first_line.chars().count() <= 250,
            "first line exceeds 250 chars: {}",
            first_line.chars().count()
        );
    }

    #[test]
    fn instructions_first_line_is_self_sufficient() {
        // The first line alone must carry the key rule: the call
        // (search / session_open), the domain, and the skip rule.
        let first_line = INSTRUCTIONS.lines().next().unwrap_or_default();
        assert!(
            first_line.contains("search"),
            "first line must name search: {first_line}"
        );
        assert!(
            first_line.contains("session_open"),
            "first line must name session_open: {first_line}"
        );
        assert!(
            first_line.contains("skip"),
            "first line must carry the skip rule: {first_line}"
        );
    }

    #[test]
    fn instructions_name_only_real_tools() {
        let real: Vec<String> = tool_definitions()
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        for token in INSTRUCTIONS.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if token.contains('_') {
                assert!(
                    real.iter().any(|name| name == token),
                    "instructions name a tool that does not exist: {token}"
                );
            }
        }
    }
}
