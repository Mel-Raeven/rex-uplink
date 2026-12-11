//! Shapes of the server's JSON, as observed on API revision 31. Unknown fields are ignored
//! so newer servers keep working; arrays the server may send as `null` default to empty.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

fn null_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionRef {
    pub session_id: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DataTicket {
    pub session_id: String,
    pub block_id: String,
    pub ticket: String,
    #[serde(default)]
    pub expires_in_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AttachedSession {
    pub session: SessionRef,
    pub view: SessionView,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AttachAll {
    #[serde(default, deserialize_with = "null_vec")]
    pub sessions: Vec<SessionRef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Bootstrap {
    pub client_id: String,
    pub attach_all: AttachAll,
    #[serde(default, deserialize_with = "null_vec")]
    pub attached_sessions: Vec<AttachedSession>,
    #[serde(default, deserialize_with = "null_vec")]
    pub data_tickets: Vec<DataTicket>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionView {
    #[serde(default)]
    pub revision: u64,
    pub session_id: Option<String>,
    #[serde(default)]
    pub label: String,
    pub active_window_id: Option<String>,
    #[serde(default, deserialize_with = "null_vec")]
    pub windows: Vec<WindowView>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WindowView {
    pub window_id: Option<String>,
    #[serde(default)]
    pub label: String,
    pub focused_block_id: Option<String>,
    /// Zoomed block among the floating layers.
    pub zoomed_block_id: Option<String>,
    /// Zoomed block of the tiled layout.
    pub tiled_zoomed_block_id: Option<String>,
    #[serde(default, deserialize_with = "null_vec")]
    pub layers: Vec<LayerView>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LayerView {
    pub layer_id: Option<String>,
    /// `tiled` or `floating`; draw anything unknown as floating.
    #[serde(default)]
    pub kind: String,
    /// `[x, y, w, h]` as fractions of the window.
    #[serde(default)]
    pub bounds: Vec<f64>,
    pub layout: Option<LayoutNode>,
    #[serde(default, deserialize_with = "null_vec")]
    pub blocks: Vec<BlockInfo>,
}

/// A layout node is either a leaf (`block_id`) or a `split`. `rect` is `[x, y, w, h]`
/// as fractions of the layer, already computed by the server.
#[derive(Debug, Clone, Deserialize)]
pub struct LayoutNode {
    #[serde(default)]
    pub rect: Vec<f64>,
    pub block_id: Option<String>,
    pub split: Option<Box<Split>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Split {
    pub split_id: Option<String>,
    /// `horizontal` (side by side) or `vertical` (stacked).
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub ratio: f64,
    pub before: LayoutNode,
    pub after: LayoutNode,
}

impl LayoutNode {
    /// Every leaf with its rect, in layout order.
    pub fn leaves(&self) -> Vec<(String, [f64; 4])> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<(String, [f64; 4])>) {
        if let Some(s) = &self.split {
            s.before.collect(out);
            s.after.collect(out);
        } else if let Some(b) = &self.block_id {
            let r = &self.rect;
            let get = |i: usize| r.get(i).copied().unwrap_or(0.0);
            out.push((b.clone(), [get(0), get(1), get(2), get(3)]));
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BlockInfo {
    pub block_id: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub creator_name: String,
    #[serde(default)]
    pub flavor: String,
    #[serde(default)]
    pub host_id: String,
    pub owner: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TerminalSize {
    pub columns: u32,
    pub rows: u32,
    #[serde(default)]
    pub cell_width_px: u32,
    #[serde(default)]
    pub cell_height_px: u32,
}

/// A key as `client.key` takes it. `key` is the W3C `KeyboardEvent.code` in snake_case
/// (`key_a`, `arrow_left`, `enter`); `mods` joins `shift+ctrl+alt+super` in that order.
#[derive(Debug, Clone, Serialize)]
pub struct KeyEvent {
    pub key: String,
    pub mods: String,
    pub consumed_mods: String,
    pub text: String,
    pub unshifted_codepoint: i32,
    pub composing: bool,
    /// `press`, `release` or `repeat`.
    pub action: &'static str,
}

/// One server event, flattened. Session events carry `session_id` and an inner
/// `{type, payload}`; block events (`title_changed`, `pwd_changed`, ...) are a
/// `block_event` whose payload names the block and the event.
#[derive(Debug, Clone)]
pub struct ServerEvent {
    /// Outer type, such as `session_event` or `session_created`.
    pub kind: String,
    pub session_id: Option<String>,
    /// Inner type for session events, such as `view_changed` or `block_event`.
    pub event: String,
    pub payload: Value,
}

impl ServerEvent {
    pub fn parse(v: &Value) -> ServerEvent {
        let kind = v["type"].as_str().unwrap_or_default().to_string();
        let p = &v["payload"];
        let session_id = p["session_id"].as_str().map(str::to_string);
        let (event, payload) = if p.get("event").is_some() {
            (p["event"]["type"].as_str().unwrap_or_default().to_string(), p["event"]["payload"].clone())
        } else {
            (kind.clone(), p.clone())
        };
        ServerEvent { kind, session_id, event, payload }
    }

    /// For a `block_event`: (block_id, event name, payload).
    pub fn block_event(&self) -> Option<(&str, &str, &Value)> {
        if self.event != "block_event" {
            return None;
        }
        Some((
            self.payload["block_id"].as_str()?,
            self.payload["name"].as_str()?,
            &self.payload["payload"],
        ))
    }
}
