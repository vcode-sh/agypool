use std::fs;
use std::path::Path;
use std::sync::Arc;

use agypool_core::ipc::{IpcRequest, IpcResponse};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tracing::warn;

use crate::{DaemonError, DaemonState};

#[cfg(unix)]
pub async fn serve_unix_socket(state: Arc<DaemonState>) -> Result<(), DaemonError> {
    use std::os::unix::fs::PermissionsExt;

    let socket_path = state.config_snapshot().ipc_socket_path();
    if let Some(parent) = socket_path.parent() {
        fs::create_dir_all(parent)?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    if socket_path.exists() {
        // Probe whether another live daemon owns the socket before removing a stale file.
        if UnixStream::connect(&socket_path).await.is_ok() {
            return Err(DaemonError::Other(format!(
                "another agypool daemon is already listening on {}",
                socket_path.display()
            )));
        }
        let _ = fs::remove_file(&socket_path);
    }

    let listener = UnixListener::bind(&socket_path)?;
    let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));

    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _)) => {
                        let st = Arc::clone(&state);
                        tokio::spawn(async move {
                            handle_connection(st, stream).await;
                        });
                    }
                    Err(err) => {
                        warn!(error = %err, "unix socket accept error");
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                let _ = fs::remove_file(&socket_path);
                return Ok(());
            }
        }
    }
}

#[cfg(unix)]
async fn handle_connection(state: Arc<DaemonState>, stream: UnixStream) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    while let Ok(bytes) = reader.read_line(&mut line).await {
        if bytes == 0 {
            break;
        }
        let response = match serde_json::from_str::<IpcRequest>(line.trim()) {
            Ok(req) => state.handle_ipc(req).await,
            Err(err) => IpcResponse::Error {
                message: format!("invalid IPC request JSON: {err}"),
            },
        };
        line.clear();
        if let Ok(mut encoded) = serde_json::to_string(&response) {
            encoded.push('\n');
            if write_half.write_all(encoded.as_bytes()).await.is_err() {
                break;
            }
        }
    }
}

/// Sends a single IPC request to `agypoold` over its Unix socket and returns the response.
#[cfg(unix)]
pub async fn send_ipc_request(socket_path: &Path, req: &IpcRequest) -> Result<IpcResponse, String> {
    let mut stream = UnixStream::connect(socket_path).await.map_err(|e| {
        format!(
            "failed to connect to daemon socket {}: {e}",
            socket_path.display()
        )
    })?;
    let mut payload =
        serde_json::to_string(req).map_err(|e| format!("failed to encode IPC request: {e}"))?;
    payload.push('\n');
    stream
        .write_all(payload.as_bytes())
        .await
        .map_err(|e| format!("failed to write IPC request: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .await
        .map_err(|e| format!("failed to read IPC response: {e}"))?;
    if n == 0 {
        return Err("daemon closed IPC connection unexpectedly".to_string());
    }
    serde_json::from_str(line.trim()).map_err(|e| format!("invalid IPC response JSON: {e}"))
}

#[cfg(not(unix))]
pub async fn serve_unix_socket(_state: Arc<DaemonState>) -> Result<(), DaemonError> {
    Err(DaemonError::Other(
        "Unix socket IPC is not yet implemented on Windows (Phase 2)".to_string(),
    ))
}

#[cfg(not(unix))]
pub async fn send_ipc_request(
    _socket_path: &Path,
    _req: &IpcRequest,
) -> Result<IpcResponse, String> {
    Err("Unix socket IPC is not yet implemented on Windows (Phase 2)".to_string())
}
