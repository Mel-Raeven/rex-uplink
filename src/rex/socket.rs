//! Finding the local Rex server and opening WebSockets to it over its Unix socket.
//!
//! The server speaks HTTP on `$XDG_RUNTIME_DIR/rex/server.sock`. Both the control
//! channel (`/api/control`) and data streams (`/api/data`) are WebSocket upgrades on it.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use tokio::net::UnixStream;
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{
        client::IntoClientRequest,
        http::HeaderValue,
        protocol::WebSocketConfig,
    },
};

pub type Ws = WebSocketStream<UnixStream>;

/// The personal server's socket, overridable with `UPLINK_SOCKET` (or the older `REXSPACE_SOCKET`).
pub fn default_socket() -> PathBuf {
    if let Some(p) = std::env::var_os("UPLINK_SOCKET").or_else(|| std::env::var_os("REXSPACE_SOCKET")) {
        return p.into();
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    runtime.join("rex").join("server.sock")
}

/// Connect to the socket, starting the server with `rex server start` if nothing listens.
/// The personal server exits when idle, so a missing socket is the normal case.
async fn connect_unix(path: &Path) -> Result<UnixStream> {
    if let Ok(s) = UnixStream::connect(path).await {
        return Ok(s);
    }
    tracing::info!("no Rex server at {}; running `rex server start`", path.display());
    let status = tokio::process::Command::new("rex")
        .args(["server", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .await
        .context("running `rex server start` (is the rex package installed?)")?;
    if !status.success() {
        bail!("`rex server start` failed ({status})");
    }
    for _ in 0..50 {
        if let Ok(s) = UnixStream::connect(path).await {
            return Ok(s);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("the Rex server started but {} never appeared", path.display())
}

/// Open a WebSocket on `route` (such as `/api/control`) with the given subprotocol.
pub async fn websocket(path: &Path, route: &str, subprotocol: &str) -> Result<Ws> {
    let stream = connect_unix(path).await?;
    let mut req = format!("ws://rex{route}").into_client_request()?;
    req.headers_mut()
        .insert("Sec-WebSocket-Protocol", HeaderValue::from_str(subprotocol)?);
    let cfg = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);
    let (ws, resp) = client_async_with_config(req, stream, Some(cfg))
        .await
        .with_context(|| format!("WebSocket upgrade on {route}"))?;
    let got = resp
        .headers()
        .get("Sec-WebSocket-Protocol")
        .and_then(|v| v.to_str().ok());
    if got != Some(subprotocol) {
        bail!("server answered {route} with subprotocol {got:?}, wanted {subprotocol}");
    }
    Ok(ws)
}
