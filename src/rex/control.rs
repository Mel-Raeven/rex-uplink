//! The `rex.control.v1` channel: JSON request/response RPC plus a server event stream.
//!
//! Wire format (one JSON object per text frame):
//! - client → `{"type":"hello","client":{kind,platform,name,version},"api_revision":N}` (must be first)
//! - server → `{"type":"welcome","client":{"id",..},"api_revision":N,..}`
//! - client → `{"type":"request","id":"..","method":"..","payload":{..}}`
//! - server → `{"type":"response","id":"..","seq":N,"payload":{..}}`
//!   or `{"type":"response","id":"..","error":{"code","message","status"}}`
//! - server → `{"type":"event","seq":N,"payload":{"type":"session_event",..}}`

use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use super::{socket, types::*};

/// The API revision this client was written against.
pub const API_REVISION: u64 = 31;
pub const TERMINAL_CREATOR: &str = "com.superlogical.terminal";
pub const TERMINAL_SUBPROTOCOL: &str = "rex.data.terminal.v1";

#[derive(Debug, Clone, Deserialize)]
pub struct RexError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub status: u16,
}

impl fmt::Display for RexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}
impl std::error::Error for RexError {}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, RexError>>>>>;

pub struct Control {
    out: mpsc::UnboundedSender<Message>,
    pending: Pending,
    next: AtomicU64,
    pub client_id: String,
    pub socket: PathBuf,
}

impl Control {
    /// Connect, say hello, and start the reader. Server events arrive on the returned
    /// receiver; it closes when the connection drops.
    pub async fn connect(path: &Path) -> Result<(Arc<Control>, mpsc::UnboundedReceiver<ServerEvent>)> {
        let ws = socket::websocket(path, "/api/control", "rex.control.v1").await?;
        let (mut sink, mut stream) = ws.split();

        let hello = json!({
            "type": "hello",
            "client": {
                "kind": "app",
                "platform": "linux",
                "name": "uplink",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "api_revision": API_REVISION,
        });
        sink.send(Message::text(hello.to_string())).await?;

        let welcome: Value = loop {
            match stream.next().await {
                Some(Ok(Message::Text(t))) => break serde_json::from_str(&t)?,
                Some(Ok(Message::Close(c))) => bail!("server closed during hello: {c:?}"),
                Some(Ok(_)) => continue,
                Some(Err(e)) => return Err(e.into()),
                None => bail!("server closed during hello"),
            }
        };
        if welcome["type"] != "welcome" {
            bail!("expected welcome, got {welcome}");
        }
        let server_rev = welcome["api_server_revision"].as_u64().unwrap_or(0);
        if server_rev < API_REVISION {
            tracing::warn!("server API revision {server_rev} is older than {API_REVISION}");
        }
        let client_id = welcome["client"]["id"].as_str().unwrap_or_default().to_string();

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
        tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                if sink.send(m).await.is_err() {
                    break;
                }
            }
        });

        let pending: Pending = Arc::default();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let reader_pending = pending.clone();
        tokio::spawn(async move {
            while let Some(msg) = stream.next().await {
                let text = match msg {
                    Ok(Message::Text(t)) => t,
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                    tracing::warn!("unparseable control frame: {text}");
                    continue;
                };
                match v["type"].as_str() {
                    Some("response") => {
                        let id = v["id"].as_str().unwrap_or_default();
                        let Some(tx) = reader_pending.lock().unwrap().remove(id) else {
                            continue;
                        };
                        let result = if v.get("error").is_some() {
                            Err(serde_json::from_value(v["error"].clone()).unwrap_or(RexError {
                                code: "unknown".into(),
                                message: v["error"].to_string(),
                                status: 0,
                            }))
                        } else {
                            Ok(v.get("payload").cloned().unwrap_or(Value::Null))
                        };
                        let _ = tx.send(result);
                    }
                    Some("event") => {
                        let _ = ev_tx.send(ServerEvent::parse(&v["payload"]));
                    }
                    _ => tracing::debug!("unhandled control frame: {text}"),
                }
            }
            // Connection gone: fail every outstanding call.
            for (_, tx) in reader_pending.lock().unwrap().drain() {
                let _ = tx.send(Err(RexError {
                    code: "disconnected".into(),
                    message: "connection to the Rex server closed".into(),
                    status: 0,
                }));
            }
        });

        Ok((
            Arc::new(Control { out: out_tx, pending, next: AtomicU64::new(1), client_id, socket: path.into() }),
            ev_rx,
        ))
    }

    /// Queue a call right now and return a future for its result. Calls queued from one
    /// thread reach the server in the order they were queued, which keystrokes rely on;
    /// an `async fn` would only queue when first polled.
    pub fn send(&self, method: &str, payload: Value) -> impl Future<Output = Result<Value>> + Send + 'static {
        let id = format!("rs-{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        let req = json!({"type": "request", "id": id, "method": method, "payload": payload});
        let sent = self.out.send(Message::text(req.to_string())).is_ok();
        let method = method.to_string();
        async move {
            if !sent {
                bail!("connection to the Rex server closed");
            }
            let res = rx.await.map_err(|_| anyhow!("connection to the Rex server closed"))?;
            res.with_context(|| format!("{method} failed"))
        }
    }

    /// Call a method and return its raw JSON payload.
    pub async fn call(&self, method: &str, payload: Value) -> Result<Value> {
        self.send(method, payload).await
    }

    pub async fn call_as<T: DeserializeOwned>(&self, method: &str, payload: Value) -> Result<T> {
        let v = self.call(method, payload).await?;
        serde_json::from_value(v).with_context(|| format!("decoding {method} result"))
    }

    /// Call a method a block provides, such as a terminal's `format`.
    pub async fn block_method(&self, session: &str, block: &str, method: &str, args: Value) -> Result<Value> {
        self.call(
            "block.method",
            json!({"session_id": session, "block_id": block, "method": method, "args": args}),
        )
        .await
    }

    // ---- typed helpers -------------------------------------------------------------------

    /// Receive events, list sessions, attach, and get terminal data tickets in one round trip.
    pub async fn bootstrap(&self, attach: Option<&[String]>) -> Result<Bootstrap> {
        let mut p = json!({
            "event_scope": "session",
            "data_tickets": [{
                "creator_name": TERMINAL_CREATOR,
                "data_ref_id": "terminal",
                "subprotocol": TERMINAL_SUBPROTOCOL,
            }],
        });
        if let Some(ids) = attach {
            p["attach_session_ids"] = json!(ids);
        }
        self.call_as("session.bootstrap", p).await
    }

    pub async fn attach(&self, session: &str) -> Result<SessionView> {
        let v = self.call("session.attach", json!({"session_id": session})).await?;
        Ok(serde_json::from_value(v["view"].clone())?)
    }

    pub async fn view(&self, session: &str) -> Result<SessionView> {
        self.call_as("session.view", json!({"session_id": session})).await
    }

    pub async fn data_ticket(&self, session: &str, block: &str) -> Result<String> {
        let v = self
            .call(
                "data.connect",
                json!({
                    "session_id": session,
                    "block_id": block,
                    "data_ref_id": "terminal",
                    "subprotocol": TERMINAL_SUBPROTOCOL,
                }),
            )
            .await?;
        Ok(v["ticket"].as_str().context("data.connect returned no ticket")?.to_string())
    }

    /// The terminal's screen and scrollback as escape sequences that redraw it, including
    /// cursor, modes and palette. Reads large results in parts.
    pub async fn terminal_vt(&self, session: &str, block: &str) -> Result<String> {
        let v = self
            .block_method(
                session,
                block,
                "format",
                json!({
                    "format": "vt",
                    "max_bytes": 983_040,
                    "extra_cursor": true,
                    "extra_modes": true,
                    // No extra_palette: the client's theme owns the default colours.
                    "extra_style": true,
                    "extra_scrolling_region": true,
                    "extra_tabstops": true,
                    "extra_charsets": true,
                    "extra_keyboard": true,
                    "extra_kitty_keyboard": true,
                    "extra_pwd": true,
                    "extra_hyperlink": true,
                    "extra_protection": true,
                }),
            )
            .await?;
        let mut content = v["content"].as_str().unwrap_or_default().to_string();
        if let Some(id) = v["id"].as_u64() {
            loop {
                let part = self
                    .block_method(
                        session,
                        block,
                        "blob_read",
                        json!({"id": id, "offset": content.len(), "max_bytes": 983_040}),
                    )
                    .await?;
                content.push_str(part["data"].as_str().unwrap_or_default());
                if part["eof"].as_bool().unwrap_or(true) {
                    break;
                }
            }
        }
        Ok(content)
    }

    pub async fn terminal_size(&self, session: &str, block: &str) -> Result<TerminalSize> {
        let v = self.block_method(session, block, "size", json!({})).await?;
        Ok(serde_json::from_value(v)?)
    }

    pub async fn resize_terminal(&self, session: &str, block: &str, cols: u16, rows: u16, cell_w: u32, cell_h: u32) -> Result<()> {
        self.block_method(
            session,
            block,
            "resize",
            json!({"columns": cols, "rows": rows, "cell_width_px": cell_w, "cell_height_px": cell_h}),
        )
        .await?;
        Ok(())
    }

    /// Send a key through the server, so Lua bindings and the terminal's key encoding apply.
    pub async fn key(&self, session: &str, block: &str, key: &KeyEvent) -> Result<()> {
        self.call("client.key", json!({"session_id": session, "block_id": block, "key": key}))
            .await?;
        Ok(())
    }

    /// The terminal's working directory: what the shell last reported (OSC 7), else the
    /// foreground process's directory.
    pub async fn cwd(&self, session: &str, block: &str) -> Option<String> {
        if let Ok(v) = self.block_method(session, block, "pwd", json!({})).await
            && let Some(url) = v["pwd"].as_str()
            && let Some(rest) = url.strip_prefix("file://")
            && let Some(i) = rest.find('/')
        {
            return Some(rest[i..].to_string());
        }
        let v = self.block_method(session, block, "process", json!({})).await.ok()?;
        v["foreground"]["cwd"].as_str().map(str::to_string)
    }

    pub async fn title(&self, session: &str, block: &str) -> String {
        self.block_method(session, block, "title", json!({}))
            .await
            .ok()
            .and_then(|v| v["title"].as_str().map(str::to_string))
            .unwrap_or_default()
    }

    /// Become the block's owner, so our size wins over other clients'.
    pub async fn own_blocks(&self, session: &str, blocks: &[String]) -> Result<()> {
        self.call(
            "session.own_block",
            json!({"session_id": session, "block_ids": blocks, "mode": "take"}),
        )
        .await?;
        Ok(())
    }

    /// Tell the terminal the window gained or lost focus (programs may ask for these reports).
    pub fn focus(&self, session: &str, block: &str, focused: bool) -> impl Future<Output = Result<Value>> + Send + 'static {
        self.send(
            "block.event",
            json!({"session_id": session, "block_id": block,
                   "event": {"type": "focus", "payload": {"action": if focused { "in" } else { "out" }}}}),
        )
    }

    pub async fn create_session(&self, label: &str) -> Result<String> {
        let v = self
            .call(
                "session.create",
                json!({"label": label, "initial_windows": [{
                    "layout": {"block": {"flavor": "com.superlogical.terminal.shell"}}
                }]}),
            )
            .await?;
        Ok(v["session_id"].as_str().context("session.create returned no session_id")?.to_string())
    }

    pub async fn paste(&self, session: &str, block: &str, text: &str) -> Result<()> {
        self.call(
            "block.event",
            json!({"session_id": session, "block_id": block,
                   "event": {"type": "paste", "payload": {"text": text}}}),
        )
        .await?;
        Ok(())
    }
}
