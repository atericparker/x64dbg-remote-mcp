use axum::{
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

use crate::queue::CommandResult;
use crate::mcp::ToolDefinition;
use crate::AppState;

/// Poll request from VM
#[derive(Debug, Deserialize)]
pub struct PollRequest {
    pub action: String,
    #[serde(rename = "clientId")]
    pub client_id: String,
    pub token: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Result push from VM
#[derive(Debug, Deserialize)]
pub struct ResultRequest {
    pub action: String,
    #[serde(rename = "commandId")]
    pub command_id: String,
    #[serde(rename = "clientId")]
    pub client_id: String,
    pub token: String,
    pub result: Value,
    #[serde(rename = "isError", default)]
    pub is_error: bool,
}

/// Poll response to VM
#[derive(Debug, Serialize)]
pub struct PollResponse {
    #[serde(rename = "commandId", skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
}

impl PollResponse {
    pub fn empty() -> Self {
        Self {
            command_id: None,
            method: None,
            params: None,
            timeout: None,
        }
    }
}

/// Handle VM poll request
/// This uses long-polling - waits up to 30 seconds for a command
pub async fn handle_poll(
    State(state): State<Arc<AppState>>,
    Json(request): Json<PollRequest>,
) -> impl IntoResponse {
    // Validate token
    if !state.auth.validate_simple_token(&request.token) {
        tracing::warn!("Invalid token from client: {}", request.client_id);
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "Invalid token"}))).into_response();
    }

    tracing::debug!(
        "Poll from client: {}, capabilities: {:?}",
        request.client_id,
        request.capabilities
    );

    // Long-poll: wait for a command with timeout
    let timeout = Duration::from_secs(30);

    match state.queue.dequeue(timeout).await {
        Some(cmd) => {
            tracing::info!(
                "Dispatching command {} to client {}",
                cmd.command_id,
                request.client_id
            );

            let response = PollResponse {
                command_id: Some(cmd.command_id),
                method: Some(cmd.method),
                params: Some(cmd.params),
                timeout: Some(60000), // 60 second timeout for command execution
            };

            (StatusCode::OK, Json(json!(response))).into_response()
        }
        None => {
            // No command available within timeout
            (StatusCode::OK, Json(json!(PollResponse::empty()))).into_response()
        }
    }
}

/// Handle VM result push
pub async fn handle_result(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ResultRequest>,
) -> impl IntoResponse {
    // Validate token
    if !state.auth.validate_simple_token(&request.token) {
        tracing::warn!("Invalid token from client: {}", request.client_id);
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "Invalid token"}))).into_response();
    }

    tracing::info!(
        "Result for command {} from client {}: is_error={}",
        request.command_id,
        request.client_id,
        request.is_error
    );

    let result = CommandResult {
        command_id: request.command_id,
        result: request.result,
        is_error: request.is_error,
    };

    if state.queue.submit_result(result).await {
        (StatusCode::OK, Json(json!({"status": "ok"}))).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "No pending handler for command"})),
        )
            .into_response()
    }
}

/// Handle VM status/health check
pub async fn handle_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let pending_commands = state.queue.pending_count().await;
    let active_sessions = state.sessions.session_count();

    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "pending_commands": pending_commands,
        "active_sessions": active_sessions
    }))
}

/// VM capabilities reporting
#[derive(Debug, Deserialize)]
pub struct CapabilitiesRequest {
    #[serde(rename = "clientId")]
    pub client_id: String,
    pub token: String,
    pub tools: Vec<ToolInfo>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Option<Value>,
    #[serde(rename = "debugOnly", default)]
    pub debug_only: bool,
}

/// Handle VM capabilities reporting
pub async fn handle_capabilities(
    State(state): State<Arc<AppState>>,
    Json(request): Json<CapabilitiesRequest>,
) -> impl IntoResponse {
    // Validate token
    if !state.auth.validate_simple_token(&request.token) {
        tracing::warn!("Invalid token from client: {}", request.client_id);
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "Invalid token"}))).into_response();
    }

    tracing::info!(
        "Capabilities from client {}: {} tools",
        request.client_id,
        request.tools.len()
    );

    let mut reported_tools = Vec::with_capacity(request.tools.len());
    for tool in request.tools {
        let input_schema = tool.input_schema.unwrap_or_else(|| {
            json!({
                "title": tool.name,
                "description": tool.description,
                "type": "object",
                "properties": {},
                "required": []
            })
        });

        reported_tools.push(ToolDefinition {
            name: tool.name,
            description: tool.description,
            input_schema,
        });
    }

    {
        let mut vm_tools = state.vm_tools.write().await;
        *vm_tools = reported_tools;
    }

    (StatusCode::OK, Json(json!({"status": "ok"}))).into_response()
}
