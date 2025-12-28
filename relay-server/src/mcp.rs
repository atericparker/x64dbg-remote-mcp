use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response, Sse},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use crate::queue::PendingCommand;
use crate::sessions::SseMessage;
use crate::AppState;

/// Query parameters for message endpoint
#[derive(Debug, Deserialize)]
pub struct MessageQuery {
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

/// JSON-RPC request structure
#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// Tool definition for tools/list response
#[derive(Debug, Serialize, Clone)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

/// Handle SSE connection establishment
pub async fn handle_sse(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let (session_id, mut rx, tx) = state.sessions.create_session();
    let sessions = state.sessions.clone();
    let session_id_for_cleanup = session_id.clone();

    tokio::spawn(async move {
        tx.closed().await;
        sessions.remove_session(&session_id_for_cleanup);
        tracing::info!("SSE session closed: {}", session_id_for_cleanup);
    });

    // Create the SSE stream
    let stream = async_stream::stream! {
        // Send initial endpoint event
        let endpoint_data = format!("/message?sessionId={}", session_id);
        yield Ok::<_, Infallible>(axum::response::sse::Event::default()
            .event("endpoint")
            .data(endpoint_data));

        // Forward messages from the session
        while let Some(msg) = rx.recv().await {
            let mut event = axum::response::sse::Event::default().data(msg.data);
            if let Some(e) = msg.event {
                event = event.event(e);
            }
            if let Some(id) = msg.id {
                event = event.id(id);
            }
            yield Ok::<_, Infallible>(event);
        }

        tracing::info!("SSE stream ended for session: {}", session_id);
    };

    Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

/// Handle Streamable HTTP transport (POST to /sse)
/// This transport sends JSON-RPC via POST and receives responses in the HTTP response body
pub async fn handle_streamable_http(
    State(state): State<Arc<AppState>>,
    Json(request): Json<JsonRpcRequest>,
) -> impl IntoResponse {
    tracing::debug!(
        "Streamable HTTP request: method={}, id={:?}",
        request.method,
        request.id
    );

    if request.id.is_none() && request.method.starts_with("notifications/") {
        // Notifications don't expect a JSON-RPC response; use 202 so the client treats it as accepted.
        return StatusCode::ACCEPTED.into_response();
    }

    match request.method.as_str() {
        "initialize" => {
            let response = json!({
                "jsonrpc": "2.0",
                "id": request.id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "x64DbgMCPRelay",
                        "version": "1.0.0"
                    },
                    "instructions": ""
                }
            });
            Json(response).into_response()
        }
        "notifications/initialized" => {
            // No response body for notifications; 202 indicates accepted.
            StatusCode::ACCEPTED.into_response()
        }
        "tools/list" => {
            let tools = get_available_tools(&state).await;
            let response = json!({
                "jsonrpc": "2.0",
                "id": request.id,
                "result": {
                    "tools": tools
                }
            });
            Json(response).into_response()
        }
        "tools/call" => {
            handle_streamable_tools_call(&state, &request).await
        }
        _ => {
            let response = json!({
                "jsonrpc": "2.0",
                "id": request.id,
                "error": {
                    "code": -32601,
                    "message": "Unknown method"
                }
            });
            (StatusCode::OK, Json(response)).into_response()
        }
    }
}

/// Handle tools/call for streamable HTTP transport
async fn handle_streamable_tools_call(
    state: &AppState,
    request: &JsonRpcRequest,
) -> Response {
    let params = &request.params;

    let tool_name = params
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let arguments = params.get("arguments").cloned().unwrap_or(json!({}));

    if tool_name.is_empty() {
        let response = json!({
            "jsonrpc": "2.0",
            "id": request.id,
            "error": {
                "code": -32602,
                "message": "Missing tool name"
            }
        });
        return (StatusCode::OK, Json(response)).into_response();
    }

    tracing::info!("Streamable tools/call: {} with args: {}", tool_name, arguments);

    // Handle local Echo command
    if tool_name == "Echo" {
        let message = arguments
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let response = json!({
            "jsonrpc": "2.0",
            "id": request.id,
            "result": {
                "content": [{
                    "type": "text",
                    "text": format!("hello {}", message)
                }],
                "isError": false
            }
        });
        return Json(response).into_response();
    }

    // Handle local file listing commands
    if tool_name == "ListUploads" || tool_name == "ListDownloads" {
        let dir = if tool_name == "ListUploads" {
            &state.uploads_dir
        } else {
            &state.downloads_dir
        };

        let files: Vec<String> = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .filter(|e| e.path().is_file())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();

        let response = json!({
            "jsonrpc": "2.0",
            "id": request.id,
            "result": {
                "content": [{
                    "type": "text",
                    "text": format!("Files: {:?}", files)
                }],
                "isError": false
            }
        });
        return Json(response).into_response();
    }

    // Queue command for VM and wait for result
    let command_id = uuid::Uuid::new_v4().to_string();
    let pending = PendingCommand {
        command_id: command_id.clone(),
        method: "tools/call".to_string(),
        params: json!({
            "name": tool_name,
            "arguments": arguments
        }),
        mcp_request_id: request.id.clone().unwrap_or(Value::Null),
        session_id: "streamable".to_string(),
    };

    let result_rx = state.queue.enqueue(pending).await;

    // Wait for result with timeout
    match tokio::time::timeout(Duration::from_secs(60), result_rx).await {
        Ok(Ok(result)) => {
            let response = json!({
                "jsonrpc": "2.0",
                "id": request.id,
                "result": {
                    "content": result.result.get("content").cloned().unwrap_or(json!([{
                        "type": "text",
                        "text": result.result.to_string()
                    }])),
                    "isError": result.is_error
                }
            });
            Json(response).into_response()
        }
        Ok(Err(_)) => {
            state.queue.drop_pending(&command_id).await;
            let response = json!({
                "jsonrpc": "2.0",
                "id": request.id,
                "error": {
                    "code": -32603,
                    "message": "Command execution failed"
                }
            });
            (StatusCode::OK, Json(response)).into_response()
        }
        Err(_) => {
            state.queue.drop_pending(&command_id).await;
            let response = json!({
                "jsonrpc": "2.0",
                "id": request.id,
                "error": {
                    "code": -32603,
                    "message": "Command timed out - is x64dbg VM connected?"
                }
            });
            (StatusCode::OK, Json(response)).into_response()
        }
    }
}

/// Handle MCP message requests
pub async fn handle_message(
    State(state): State<Arc<AppState>>,
    Query(query): Query<MessageQuery>,
    Json(request): Json<JsonRpcRequest>,
) -> impl IntoResponse {
    let session_id = &query.session_id;

    // Validate session exists
    if !state.sessions.session_exists(session_id) {
        return (StatusCode::BAD_REQUEST, "Invalid session").into_response();
    }

    tracing::debug!(
        "MCP request: method={}, id={:?}",
        request.method,
        request.id
    );

    match request.method.as_str() {
        "initialize" => handle_initialize(&state, session_id, &request).await,
        "notifications/initialized" => handle_initialized(&state, session_id, &request).await,
        "tools/list" => handle_tools_list(&state, session_id, &request).await,
        "tools/call" => handle_tools_call(&state, session_id, &request).await,
        "rpc.discover" => handle_rpc_discover(&state, session_id, &request).await,
        _ => {
            // Unknown method
            if let Some(ref id) = request.id {
                state
                    .sessions
                    .send_jsonrpc_error(session_id, id, -32601, "Unknown method")
                    .await;
            }
            (StatusCode::NOT_FOUND, "Unknown method").into_response()
        }
    }
}

async fn handle_initialize(
    state: &AppState,
    session_id: &str,
    request: &JsonRpcRequest,
) -> Response {
    let response = json!({
        "protocolVersion": "2024-11-05",
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "x64DbgMCPRelay",
            "version": "1.0.0"
        },
        "instructions": ""
    });

    if let Some(ref id) = request.id {
        state
            .sessions
            .send_jsonrpc_response(session_id, id, response)
            .await;
    }

    (StatusCode::ACCEPTED, "Accepted").into_response()
}

async fn handle_initialized(
    _state: &AppState,
    _session_id: &str,
    _request: &JsonRpcRequest,
) -> Response {
    // Just acknowledge, no response needed
    (StatusCode::ACCEPTED, "Accepted").into_response()
}

async fn handle_tools_list(
    state: &AppState,
    session_id: &str,
    request: &JsonRpcRequest,
) -> Response {
    // Get available tools from the VM (via last known tools list)
    // For now, return a minimal set - the actual tools come from the VM
    let tools = get_available_tools(&state).await;

    let response = json!({
        "tools": tools
    });

    if let Some(ref id) = request.id {
        state
            .sessions
            .send_jsonrpc_response(session_id, id, response)
            .await;
    }

    (StatusCode::ACCEPTED, "Accepted").into_response()
}

async fn handle_tools_call(
    state: &AppState,
    session_id: &str,
    request: &JsonRpcRequest,
) -> Response {
    let params = &request.params;

    // Extract tool name and arguments
    let tool_name = params
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let arguments = match params.get("arguments") {
        Some(value) if value.is_object() => value.clone(),
        Some(_) => {
            if let Some(ref id) = request.id {
                state
                    .sessions
                    .send_jsonrpc_error(session_id, id, -32602, "Invalid arguments")
                    .await;
            }
            return (StatusCode::BAD_REQUEST, "Invalid arguments").into_response();
        }
        None => json!({}),
    };

    if tool_name.is_empty() {
        if let Some(ref id) = request.id {
            state
                .sessions
                .send_jsonrpc_error(session_id, id, -32602, "Missing tool name")
                .await;
        }
        return (StatusCode::BAD_REQUEST, "Missing tool name").into_response();
    }

    tracing::info!("tools/call: {} with args: {}", tool_name, arguments);

    // Handle local Echo command for testing
    if tool_name == "Echo" {
        let message = arguments
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let result = json!({
            "content": [{
                "type": "text",
                "text": format!("hello {}", message)
            }],
            "isError": false
        });

        if let Some(ref id) = request.id {
            state
                .sessions
                .send_jsonrpc_response(session_id, id, result)
                .await;
        }

        return (StatusCode::ACCEPTED, "Accepted").into_response();
    }

    // Queue the command for the VM to execute
    let command_id = uuid::Uuid::new_v4().to_string();
    let pending = PendingCommand {
        command_id: command_id.clone(),
        method: "tools/call".to_string(),
        params: json!({
            "name": tool_name,
            "arguments": arguments
        }),
        mcp_request_id: request.id.clone().unwrap_or(Value::Null),
        session_id: session_id.to_string(),
    };

    // Enqueue and wait for result
    let result_rx = state.queue.enqueue(pending).await;

    // Spawn a task to wait for the result and send it back
    let sessions = state.sessions.clone();
    let session_id = session_id.to_string();
    let request_id = request.id.clone();
    let queue = state.queue.clone();
    let command_id = command_id.clone();

    tokio::spawn(async move {
        match tokio::time::timeout(Duration::from_secs(60), result_rx).await {
            Ok(Ok(result)) => {
                // Got result from VM
                let response = json!({
                    "content": result.result.get("content").cloned().unwrap_or(json!([{
                        "type": "text",
                        "text": result.result.to_string()
                    }])),
                    "isError": result.is_error
                });

                if let Some(ref id) = request_id {
                    sessions.send_jsonrpc_response(&session_id, id, response).await;
                }
            }
            Ok(Err(_)) => {
                // Result channel was dropped
                if let Some(ref id) = request_id {
                    sessions
                        .send_jsonrpc_error(&session_id, id, -32603, "Command execution failed")
                        .await;
                }
                queue.drop_pending(&command_id).await;
            }
            Err(_) => {
                // Timeout
                if let Some(ref id) = request_id {
                    sessions
                        .send_jsonrpc_error(&session_id, id, -32603, "Command timed out")
                        .await;
                }
                queue.drop_pending(&command_id).await;
            }
        }
    });

    (StatusCode::ACCEPTED, "Accepted").into_response()
}

async fn handle_rpc_discover(
    state: &AppState,
    session_id: &str,
    request: &JsonRpcRequest,
) -> Response {
    let tools = get_available_tools(&state).await;
    let tool_list: Vec<Value> = tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "parameters": ["string[]"]
            })
        })
        .collect();

    if let Some(ref id) = request.id {
        state
            .sessions
            .send_jsonrpc_response(session_id, id, json!(tool_list))
            .await;
    }

    (StatusCode::ACCEPTED, "Accepted").into_response()
}

/// Get available tools - these are the relay-specific tools plus VM tools
async fn get_available_tools(state: &AppState) -> Vec<ToolDefinition> {
    let vm_tools = state.vm_tools.read().await;
    if !vm_tools.is_empty() {
        return vm_tools.clone();
    }

    // Built-in tools when VM capabilities are not reported yet
    let tools = vec![
        ToolDefinition {
            name: "Echo".to_string(),
            description: "Echoes the input back to the client.".to_string(),
            input_schema: json!({
                "title": "Echo",
                "description": "Echoes the input back to the client.",
                "type": "object",
                "properties": {
                    "message": {
                        "type": "string",
                        "description": "Message to echo"
                    }
                },
                "required": ["message"]
            }),
        },
        ToolDefinition {
            name: "UploadAndDebug".to_string(),
            description: "Upload a file from the host to the VM and launch it in x64dbg for debugging.".to_string(),
            input_schema: json!({
                "title": "UploadAndDebug",
                "type": "object",
                "properties": {
                    "fileName": {
                        "type": "string",
                        "description": "Name of the file in the uploads directory"
                    }
                },
                "required": ["fileName"]
            }),
        },
        ToolDefinition {
            name: "UploadAndRun".to_string(),
            description: "Upload a file from the host to the VM and run it without debugging.".to_string(),
            input_schema: json!({
                "title": "UploadAndRun",
                "type": "object",
                "properties": {
                    "fileName": {
                        "type": "string",
                        "description": "Name of the file in the uploads directory"
                    },
                    "arguments": {
                        "type": "string",
                        "description": "Command line arguments"
                    }
                },
                "required": ["fileName"]
            }),
        },
        ToolDefinition {
            name: "UploadDllAndInject".to_string(),
            description: "Upload a DLL from the host to the VM and inject it into a process.".to_string(),
            input_schema: json!({
                "title": "UploadDllAndInject",
                "type": "object",
                "properties": {
                    "fileName": {
                        "type": "string",
                        "description": "Name of the DLL file in the uploads directory"
                    },
                    "targetPid": {
                        "type": "integer",
                        "description": "Process ID to inject into"
                    }
                },
                "required": ["fileName", "targetPid"]
            }),
        },
        ToolDefinition {
            name: "ScyllaDumpToHost".to_string(),
            description: "Dump the current debugged process using Scylla and upload to host.".to_string(),
            input_schema: json!({
                "title": "ScyllaDumpToHost",
                "type": "object",
                "properties": {
                    "outputName": {
                        "type": "string",
                        "description": "Name for the output file on the host"
                    }
                },
                "required": ["outputName"]
            }),
        },
        ToolDefinition {
            name: "MemoryDumpToHost".to_string(),
            description: "Dump a memory region and upload to host.".to_string(),
            input_schema: json!({
                "title": "MemoryDumpToHost",
                "type": "object",
                "properties": {
                    "address": {
                        "type": "string",
                        "description": "Start address (hex format: 0x12345678)"
                    },
                    "size": {
                        "type": "integer",
                        "description": "Number of bytes to dump"
                    },
                    "outputName": {
                        "type": "string",
                        "description": "Name for the output file on the host"
                    }
                },
                "required": ["address", "size", "outputName"]
            }),
        },
        ToolDefinition {
            name: "ListUploads".to_string(),
            description: "List files available for upload to the VM.".to_string(),
            input_schema: json!({
                "title": "ListUploads",
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        ToolDefinition {
            name: "ListDownloads".to_string(),
            description: "List files downloaded from the VM.".to_string(),
            input_schema: json!({
                "title": "ListDownloads",
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
    ];

    tools
}
