mod auth;
mod files;
mod mcp;
mod queue;
mod relay;
mod server;
mod sessions;

use auth::AuthManager;
use clap::Parser;
use mcp::ToolDefinition;
use queue::CommandQueue;
use serde::Deserialize;
use sessions::SessionManager;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

/// Application state shared across all handlers
pub struct AppState {
    pub sessions: SessionManager,
    pub queue: CommandQueue,
    pub auth: AuthManager,
    pub uploads_dir: PathBuf,
    pub downloads_dir: PathBuf,
    pub vm_tools: RwLock<Vec<ToolDefinition>>,
}

/// Command line arguments
#[derive(Parser, Debug)]
#[command(name = "relay-server")]
#[command(about = "MCP relay server for remote x64dbg debugging")]
#[command(version)]
struct Args {
    /// Port to listen on
    #[arg(short, long, default_value = "50301")]
    port: u16,

    /// Host address to bind to
    #[arg(long, default_value = "0.0.0.0")]
    host: String,

    /// Pre-shared authentication token
    #[arg(short, long, env = "RELAY_TOKEN")]
    token: String,

    /// Path to config file (optional)
    #[arg(short, long)]
    config: Option<PathBuf>,

    /// Directory for files to upload to VM
    #[arg(long, default_value = "./uploads")]
    uploads_dir: PathBuf,

    /// Directory for files downloaded from VM
    #[arg(long, default_value = "./downloads")]
    downloads_dir: PathBuf,

    /// Command queue buffer size
    #[arg(long, default_value = "100")]
    queue_size: usize,
}

/// Configuration file structure
#[derive(Debug, Deserialize, Default)]
struct Config {
    #[serde(default)]
    server: ServerConfig,
    #[serde(default)]
    security: SecurityConfig,
    #[serde(default)]
    files: FilesConfig,
}

#[derive(Debug, Deserialize)]
struct ServerConfig {
    #[serde(default = "default_host")]
    host: String,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default = "default_queue_size")]
    queue_size: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            queue_size: default_queue_size(),
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct SecurityConfig {
    #[serde(default)]
    token: Option<String>,
    #[serde(default = "default_token_validity")]
    token_validity_secs: u64,
}

#[derive(Debug, Deserialize)]
struct FilesConfig {
    #[serde(default = "default_uploads_dir")]
    uploads_dir: PathBuf,
    #[serde(default = "default_downloads_dir")]
    downloads_dir: PathBuf,
}

impl Default for FilesConfig {
    fn default() -> Self {
        Self {
            uploads_dir: default_uploads_dir(),
            downloads_dir: default_downloads_dir(),
        }
    }
}

fn default_host() -> String {
    "0.0.0.0".to_string()
}
fn default_port() -> u16 {
    50301
}
fn default_queue_size() -> usize {
    100
}
fn default_token_validity() -> u64 {
    300
}
fn default_uploads_dir() -> PathBuf {
    PathBuf::from("./uploads")
}
fn default_downloads_dir() -> PathBuf {
    PathBuf::from("./downloads")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Initialize tracing
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "relay_server=info,tower_http=debug".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    // Parse command line arguments
    let args = Args::parse();

    // Load config file if specified
    let config = if let Some(config_path) = &args.config {
        let content = std::fs::read_to_string(config_path)
            .map_err(|e| anyhow::anyhow!("Failed to read config file: {}", e))?;
        toml::from_str(&content)
            .map_err(|e| anyhow::anyhow!("Failed to parse config file: {}", e))?
    } else {
        Config::default()
    };

    // Merge config with CLI args (CLI takes precedence)
    let host = args.host;
    let port = args.port;
    let token = args.token;
    let uploads_dir = args.uploads_dir;
    let downloads_dir = args.downloads_dir;
    let queue_size = args.queue_size;

    // Ensure directories exist
    std::fs::create_dir_all(&uploads_dir)?;
    std::fs::create_dir_all(&downloads_dir)?;

    tracing::info!("Uploads directory: {}", uploads_dir.display());
    tracing::info!("Downloads directory: {}", downloads_dir.display());

    // Create application state
    let state = Arc::new(AppState {
        sessions: SessionManager::new(),
        queue: CommandQueue::new(queue_size),
        auth: AuthManager::new(token),
        uploads_dir,
        downloads_dir,
        vm_tools: RwLock::new(Vec::new()),
    });

    // Build socket address
    let addr: SocketAddr = format!("{}:{}", host, port)
        .parse()
        .map_err(|e| anyhow::anyhow!("Invalid address: {}", e))?;

    tracing::info!("===========================================");
    tracing::info!("  x64dbg MCP Relay Server v{}", env!("CARGO_PKG_VERSION"));
    tracing::info!("===========================================");
    tracing::info!("Listening on: http://{}", addr);
    tracing::info!("");
    tracing::info!("MCP endpoints:");
    tracing::info!("  SSE:     GET  http://{}/sse/", addr);
    tracing::info!("  Message: POST http://{}/message?sessionId=...", addr);
    tracing::info!("");
    tracing::info!("VM relay endpoints:");
    tracing::info!("  Poll:   POST http://{}/api/poll", addr);
    tracing::info!("  Result: POST http://{}/api/result", addr);
    tracing::info!("  Status: GET  http://{}/api/status", addr);
    tracing::info!("");
    tracing::info!("File transfer endpoints:");
    tracing::info!("  Upload:    POST http://{}/api/file/upload?name=...&token=...", addr);
    tracing::info!("  Download:  GET  http://{}/api/file/download/{{name}}?token=...", addr);
    tracing::info!("  List:      GET  http://{}/api/file/uploads?token=...", addr);
    tracing::info!("===========================================");

    // Run the server
    server::run_server(state, addr).await?;

    Ok(())
}
