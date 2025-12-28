use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::IntoResponse,
    Json,
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::AppState;

/// Query parameters for file operations
#[derive(Debug, Deserialize)]
pub struct FileQuery {
    pub token: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// File info for listing
#[derive(Debug, Serialize)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
    #[serde(rename = "modifiedAt")]
    pub modified_at: u64,
}

/// Upload a file from VM to host (downloads directory)
pub async fn handle_upload(
    State(state): State<Arc<AppState>>,
    Query(query): Query<FileQuery>,
    body: Bytes,
) -> impl IntoResponse {
    // Validate token
    if !state.auth.validate_simple_token(&query.token) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "Invalid token"}))).into_response();
    }

    let file_name = match query.name {
        Some(name) => sanitize_filename(&name),
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "Missing file name"})),
            )
                .into_response();
        }
    };

    let file_path = state.downloads_dir.join(&file_name);

    tracing::info!("Receiving file upload: {} ({} bytes)", file_name, body.len());

    // Write file
    match File::create(&file_path).await {
        Ok(mut file) => match file.write_all(&body).await {
            Ok(_) => {
                tracing::info!("File saved: {}", file_path.display());
                (
                    StatusCode::OK,
                    Json(json!({
                        "status": "ok",
                        "fileName": file_name,
                        "size": body.len()
                    })),
                )
                    .into_response()
            }
            Err(e) => {
                tracing::error!("Failed to write file: {}", e);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": format!("Failed to write file: {}", e)})),
                )
                    .into_response()
            }
        },
        Err(e) => {
            tracing::error!("Failed to create file: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("Failed to create file: {}", e)})),
            )
                .into_response()
        }
    }
}

/// Download a file from host to VM (from uploads directory)
pub async fn handle_download(
    State(state): State<Arc<AppState>>,
    Path(file_name): Path<String>,
    Query(query): Query<FileQuery>,
) -> impl IntoResponse {
    // Validate token
    if !state.auth.validate_simple_token(&query.token) {
        return (StatusCode::UNAUTHORIZED, "Invalid token").into_response();
    }

    let file_name = sanitize_filename(&file_name);
    let file_path = state.uploads_dir.join(&file_name);

    tracing::info!("File download request: {}", file_name);

    // Check if file exists
    if !file_path.exists() {
        return (StatusCode::NOT_FOUND, "File not found").into_response();
    }

    // Read file
    match File::open(&file_path).await {
        Ok(mut file) => {
            let mut contents = Vec::new();
            match file.read_to_end(&mut contents).await {
                Ok(_) => {
                    tracing::info!("Sending file: {} ({} bytes)", file_name, contents.len());

                    let body = Body::from(contents);

                    (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, "application/octet-stream"),
                            (
                                header::CONTENT_DISPOSITION,
                                &format!("attachment; filename=\"{}\"", file_name),
                            ),
                        ],
                        body,
                    )
                        .into_response()
                }
                Err(e) => {
                    tracing::error!("Failed to read file: {}", e);
                    (StatusCode::INTERNAL_SERVER_ERROR, "Failed to read file").into_response()
                }
            }
        }
        Err(e) => {
            tracing::error!("Failed to open file: {}", e);
            (StatusCode::INTERNAL_SERVER_ERROR, "Failed to open file").into_response()
        }
    }
}

/// List files in uploads directory
pub async fn handle_list_uploads(
    State(state): State<Arc<AppState>>,
    Query(query): Query<FileQuery>,
) -> impl IntoResponse {
    // Validate token
    if !state.auth.validate_simple_token(&query.token) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "Invalid token"}))).into_response();
    }

    match list_directory(&state.uploads_dir).await {
        Ok(files) => (StatusCode::OK, Json(json!({"files": files}))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("Failed to list directory: {}", e)})),
        )
            .into_response(),
    }
}

/// List files in downloads directory
pub async fn handle_list_downloads(
    State(state): State<Arc<AppState>>,
    Query(query): Query<FileQuery>,
) -> impl IntoResponse {
    // Validate token
    if !state.auth.validate_simple_token(&query.token) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "Invalid token"}))).into_response();
    }

    match list_directory(&state.downloads_dir).await {
        Ok(files) => (StatusCode::OK, Json(json!({"files": files}))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("Failed to list directory: {}", e)})),
        )
            .into_response(),
    }
}

/// List files in a directory
async fn list_directory(dir: &PathBuf) -> Result<Vec<FileInfo>, std::io::Error> {
    let mut files = Vec::new();

    if !dir.exists() {
        fs::create_dir_all(dir).await?;
        return Ok(files);
    }

    let mut entries = fs::read_dir(dir).await?;

    while let Some(entry) = entries.next_entry().await? {
        let metadata = entry.metadata().await?;

        if metadata.is_file() {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);

            files.push(FileInfo {
                name: entry.file_name().to_string_lossy().to_string(),
                size: metadata.len(),
                modified_at: modified,
            });
        }
    }

    // Sort by modification time, newest first
    files.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));

    Ok(files)
}

/// Sanitize a filename to prevent directory traversal attacks
fn sanitize_filename(name: &str) -> String {
    // Remove any path separators and parent directory references
    let name = name
        .replace('/', "_")
        .replace('\\', "_")
        .replace("..", "_");

    // Get just the filename part
    let name = std::path::Path::new(&name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unnamed");

    // Limit length
    if name.len() > 255 {
        name[..255].to_string()
    } else {
        name.to_string()
    }
}

/// Delete a file from downloads directory
pub async fn handle_delete_download(
    State(state): State<Arc<AppState>>,
    Path(file_name): Path<String>,
    Query(query): Query<FileQuery>,
) -> impl IntoResponse {
    // Validate token
    if !state.auth.validate_simple_token(&query.token) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "Invalid token"}))).into_response();
    }

    let file_name = sanitize_filename(&file_name);
    let file_path = state.downloads_dir.join(&file_name);

    if !file_path.exists() {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "File not found"}))).into_response();
    }

    match fs::remove_file(&file_path).await {
        Ok(_) => {
            tracing::info!("Deleted file: {}", file_name);
            (StatusCode::OK, Json(json!({"status": "ok"}))).into_response()
        }
        Err(e) => {
            tracing::error!("Failed to delete file: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("Failed to delete file: {}", e)})),
            )
                .into_response()
        }
    }
}
