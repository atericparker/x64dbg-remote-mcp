use dashmap::DashMap;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;
use std::time::Instant;

/// An SSE message to send to a client
#[derive(Debug, Clone)]
pub struct SseMessage {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
}

impl SseMessage {
    pub fn new(data: impl Into<String>) -> Self {
        Self {
            event: None,
            data: data.into(),
            id: None,
        }
    }

    pub fn with_event(mut self, event: impl Into<String>) -> Self {
        self.event = Some(event.into());
        self
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Format as SSE wire format
    pub fn to_sse_string(&self) -> String {
        let mut result = String::new();

        if let Some(ref event) = self.event {
            result.push_str(&format!("event: {}\n", event));
        }

        if let Some(ref id) = self.id {
            result.push_str(&format!("id: {}\n", id));
        }

        result.push_str(&format!("data: {}\n\n", self.data));
        result
    }
}

/// Represents an active SSE session
pub struct SseSession {
    pub session_id: String,
    pub tx: mpsc::Sender<SseMessage>,
    pub created_at: Instant,
}

/// Manages active SSE sessions
#[derive(Clone)]
pub struct SessionManager {
    sessions: Arc<DashMap<String, SseSession>>,
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(DashMap::new()),
        }
    }

    /// Create a new session and return its ID and receiver
    pub fn create_session(&self) -> (String, mpsc::Receiver<SseMessage>, mpsc::Sender<SseMessage>) {
        let session_id = generate_session_id();
        let (tx, rx) = mpsc::channel(100);

        let session = SseSession {
            session_id: session_id.clone(),
            tx: tx.clone(),
            created_at: Instant::now(),
        };

        self.sessions.insert(session_id.clone(), session);
        tracing::info!("Created SSE session: {}", session_id);

        (session_id, rx, tx)
    }

    /// Send a message to a specific session
    pub async fn send_to_session(&self, session_id: &str, message: SseMessage) -> bool {
        if let Some(session) = self.sessions.get(session_id) {
            match session.tx.send(message).await {
                Ok(_) => true,
                Err(e) => {
                    tracing::error!("Failed to send to session {}: {}", session_id, e);
                    drop(session);
                    self.remove_session(session_id);
                    false
                }
            }
        } else {
            tracing::warn!("Session not found: {}", session_id);
            false
        }
    }

    /// Send a JSON-RPC response to a session
    pub async fn send_jsonrpc_response(
        &self,
        session_id: &str,
        request_id: &Value,
        result: Value,
    ) -> bool {
        let response = serde_json::json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": result
        });

        let message = SseMessage::new(response.to_string());
        self.send_to_session(session_id, message).await
    }

    /// Send a JSON-RPC error to a session
    pub async fn send_jsonrpc_error(
        &self,
        session_id: &str,
        request_id: &Value,
        code: i32,
        message: &str,
    ) -> bool {
        let response = serde_json::json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "error": {
                "code": code,
                "message": message
            }
        });

        let msg = SseMessage::new(response.to_string());
        self.send_to_session(session_id, msg).await
    }

    /// Check if a session exists
    pub fn session_exists(&self, session_id: &str) -> bool {
        self.sessions.contains_key(session_id)
    }

    /// Remove a session
    pub fn remove_session(&self, session_id: &str) {
        if self.sessions.remove(session_id).is_some() {
            tracing::info!("Removed SSE session: {}", session_id);
        }
    }

    /// Get the number of active sessions
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// Clean up stale sessions older than max_age
    pub fn cleanup_stale_sessions(&self, max_age: std::time::Duration) {
        let now = Instant::now();
        self.sessions.retain(|id, session| {
            let age = now.duration_since(session.created_at);
            if age > max_age {
                tracing::info!("Cleaning up stale session: {} (age: {:?})", id, age);
                false
            } else {
                true
            }
        });
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Generate a URL-safe session ID
fn generate_session_id() -> String {
    let uuid = Uuid::new_v4();
    // Convert to base64-like format without padding, URL-safe
    let bytes = uuid.as_bytes();
    base64_encode(bytes)
}

/// Simple base64-like encoding that's URL-safe
fn base64_encode(bytes: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut result = String::with_capacity((bytes.len() * 4 + 2) / 3);

    for chunk in bytes.chunks(3) {
        let n = match chunk.len() {
            3 => ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32),
            2 => ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8),
            1 => (chunk[0] as u32) << 16,
            _ => unreachable!(),
        };

        result.push(CHARS[((n >> 18) & 0x3F) as usize] as char);
        result.push(CHARS[((n >> 12) & 0x3F) as usize] as char);

        if chunk.len() > 1 {
            result.push(CHARS[((n >> 6) & 0x3F) as usize] as char);
        }
        if chunk.len() > 2 {
            result.push(CHARS[(n & 0x3F) as usize] as char);
        }
    }

    result
}
