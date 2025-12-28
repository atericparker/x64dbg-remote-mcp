use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot, Mutex};

/// A pending command waiting to be executed by the VM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingCommand {
    pub command_id: String,
    pub method: String,
    pub params: serde_json::Value,
    pub mcp_request_id: serde_json::Value,
    pub session_id: String,
}

/// Result from the VM after executing a command
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResult {
    pub command_id: String,
    pub result: serde_json::Value,
    pub is_error: bool,
}

/// Manages the command queue between MCP clients and VM
pub struct CommandQueue {
    /// Channel sender for new commands
    command_tx: mpsc::Sender<PendingCommand>,
    /// Channel receiver for commands (VM polls this)
    command_rx: Arc<Mutex<mpsc::Receiver<PendingCommand>>>,
    /// Map of command_id -> oneshot sender for results
    pending_results: Arc<Mutex<HashMap<String, oneshot::Sender<CommandResult>>>>,
}

impl CommandQueue {
    pub fn new(buffer_size: usize) -> Self {
        let (command_tx, command_rx) = mpsc::channel(buffer_size);
        Self {
            command_tx,
            command_rx: Arc::new(Mutex::new(command_rx)),
            pending_results: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Queue a command and get a receiver for the result
    pub async fn enqueue(&self, command: PendingCommand) -> oneshot::Receiver<CommandResult> {
        let (result_tx, result_rx) = oneshot::channel();
        let command_id = command.command_id.clone();

        // Store the result sender
        {
            let mut pending = self.pending_results.lock().await;
            pending.insert(command_id.clone(), result_tx);
        }

        // Send the command to the queue
        if let Err(e) = self.command_tx.send(command).await {
            tracing::error!("Failed to enqueue command: {}", e);
            let mut pending = self.pending_results.lock().await;
            pending.remove(&command_id);
        }

        result_rx
    }

    /// Dequeue a command (called by VM poller)
    /// Returns None if no command is available within timeout
    pub async fn dequeue(&self, timeout: std::time::Duration) -> Option<PendingCommand> {
        let mut rx = self.command_rx.lock().await;
        match tokio::time::timeout(timeout, rx.recv()).await {
            Ok(Some(cmd)) => Some(cmd),
            Ok(None) => None, // Channel closed
            Err(_) => None,   // Timeout
        }
    }

    /// Submit a result for a pending command
    pub async fn submit_result(&self, result: CommandResult) -> bool {
        let mut pending = self.pending_results.lock().await;
        if let Some(tx) = pending.remove(&result.command_id) {
            tx.send(result).is_ok()
        } else {
            tracing::warn!("No pending result handler for command: {}", result.command_id);
            false
        }
    }

    /// Drop a pending result handler by command_id
    pub async fn drop_pending(&self, command_id: &str) -> bool {
        let mut pending = self.pending_results.lock().await;
        pending.remove(command_id).is_some()
    }

    /// Check how many commands are pending
    pub async fn pending_count(&self) -> usize {
        self.pending_results.lock().await.len()
    }
}

impl Clone for CommandQueue {
    fn clone(&self) -> Self {
        Self {
            command_tx: self.command_tx.clone(),
            command_rx: Arc::clone(&self.command_rx),
            pending_results: Arc::clone(&self.pending_results),
        }
    }
}
