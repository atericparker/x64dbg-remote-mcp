# x64dbg MCP Relay Server

A cross-platform relay server that enables remote debugging of x64dbg instances running in NAT'd VMs or other network-restricted environments.

## Overview

This relay server acts as a bridge between MCP clients (AI assistants like Claude, Cursor, etc.) and x64dbg instances that cannot accept inbound connections. The x64dbg plugin connects **outbound** to the relay, which then forwards commands from MCP clients.

## Features

- MCP-compatible SSE endpoint for AI assistants
- Long-polling command queue for VM connections
- Chunked file upload/download support
- Token-based authentication
- Cross-platform (Linux, Windows, macOS)

## Building

Requires Rust 1.70 or later.

```bash
cargo build --release
```

## Usage

```bash
# Basic usage
./relay-server --port 50301 --token your-secret-token

# Full options
./relay-server \
  --port 50301 \
  --host 0.0.0.0 \
  --token your-secret-token \
  --uploads-dir ./uploads \
  --downloads-dir ./downloads

# Using environment variable
RELAY_TOKEN=mysecret ./relay-server --port 50301
```

## Command Line Options

| Option | Default | Description |
|--------|---------|-------------|
| `--port`, `-p` | 50301 | Port to listen on |
| `--host` | 0.0.0.0 | Host address to bind to |
| `--token`, `-t` | (required) | Pre-shared authentication token |
| `--uploads-dir` | ./uploads | Directory for files to send to VM |
| `--downloads-dir` | ./downloads | Directory for files received from VM |
| `--config`, `-c` | - | Path to config file (TOML) |
| `--queue-size` | 100 | Command queue buffer size |

## Endpoints

### MCP Endpoints (for AI assistants)
- `GET /sse/` - Establish SSE connection
- `POST /message?sessionId=...` - Send MCP messages

### VM Relay Endpoints
- `POST /api/poll` - VM polls for pending commands (long-polling, 30s timeout)
- `POST /api/result` - VM pushes command results
- `GET /api/status` - Health check
- `POST /api/capabilities` - VM reports available tools

### File Transfer Endpoints
- `POST /api/file/upload?name=...&token=...` - Upload file from VM to host
- `GET /api/file/download/:filename?token=...` - Download file from host to VM
- `GET /api/file/uploads?token=...` - List files in uploads directory
- `GET /api/file/downloads?token=...` - List files in downloads directory
- `DELETE /api/file/downloads/:filename?token=...` - Delete a downloaded file

## Configuration File

You can use a TOML config file instead of command-line arguments:

```toml
# config.toml
[server]
host = "0.0.0.0"
port = 50301
queue_size = 100

[security]
# token = "your-secret-token"  # Or use --token or RELAY_TOKEN env var
token_validity_secs = 300

[files]
uploads_dir = "./uploads"
downloads_dir = "./downloads"
```

Run with: `./relay-server --config config.toml --token mysecret`

## Protocol

### Poll Request (VM → Relay)
```json
{
  "action": "poll",
  "clientId": "vm-instance-1",
  "token": "your-secret-token",
  "capabilities": ["debug", "file_upload", "file_download"]
}
```

### Poll Response (Relay → VM)
```json
{
  "commandId": "uuid",
  "method": "tools/call",
  "params": {
    "name": "ReadDismAtAddress",
    "arguments": {"address": "0x401000", "byteCount": 100}
  },
  "timeout": 60000
}
```

### Result Push (VM → Relay)
```json
{
  "action": "result",
  "commandId": "uuid",
  "clientId": "vm-instance-1",
  "token": "your-secret-token",
  "result": {
    "content": [{"type": "text", "text": "..."}]
  },
  "isError": false
}
```

## Security Considerations

- Always use a strong, random token
- Consider running behind a reverse proxy with TLS for production
- The relay is designed for trusted networks; use SSH tunneling for untrusted networks
- Token is passed in query strings for file operations (consider using headers in production)

## Connecting from x64dbg

In the x64dbg command line:
```
StartReverseMode http://relay-host:50301 your-secret-token
```

Check status:
```
ReverseModeStatus
```

Stop reverse mode:
```
StopReverseMode
```

## Troubleshooting

**VM can't connect:**
- Check firewall allows outbound to relay port
- Verify token matches on both sides
- Check relay is listening: `curl http://relay-host:50301/api/status`

**Commands timing out:**
- Increase timeout in relay config
- Check VM is still polling (logs show poll requests)
- Verify network stability between VM and host

**File transfers failing:**
- Check uploads/downloads directories exist and are writable
- Verify file permissions
- Check available disk space
