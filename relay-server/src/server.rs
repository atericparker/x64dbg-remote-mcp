use axum::{
    extract::DefaultBodyLimit,
    routing::{delete, get, post},
    Router,
};
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::{files, mcp, relay, AppState};

/// Create the main application router
pub fn create_router(state: Arc<AppState>) -> Router {
    // CORS configuration - allow all origins for development
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        // MCP endpoints (for AI assistants)
        // Support both SSE transport (GET) and Streamable HTTP transport (POST)
        .route("/sse", get(mcp::handle_sse).post(mcp::handle_streamable_http))
        .route("/sse/", get(mcp::handle_sse).post(mcp::handle_streamable_http))
        .route("/message", post(mcp::handle_message))
        .route("/message/", post(mcp::handle_message))
        // VM relay endpoints
        .route("/api/poll", post(relay::handle_poll))
        .route("/api/result", post(relay::handle_result))
        .route("/api/status", get(relay::handle_status))
        .route("/api/capabilities", post(relay::handle_capabilities))
        // File transfer endpoints
        .route(
            "/api/file/upload",
            post(files::handle_upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/file/download/:filename", get(files::handle_download))
        .route("/api/file/uploads", get(files::handle_list_uploads))
        .route("/api/file/downloads", get(files::handle_list_downloads))
        .route(
            "/api/file/downloads/:filename",
            delete(files::handle_delete_download),
        )
        // Add middleware
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        // Add state
        .with_state(state)
}

/// Run the server
pub async fn run_server(state: Arc<AppState>, addr: std::net::SocketAddr) -> std::io::Result<()> {
    let app = create_router(state);

    tracing::info!("Starting relay server on {}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}
