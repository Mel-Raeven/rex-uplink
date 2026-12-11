//! The client's model of the server: sessions, their views, and mirrored terminals, plus
//! turning a window's layout into pixel rectangles.

use std::collections::HashMap;

use crate::{
    rex::{SessionView, WindowView},
    term::RemoteTerminal,
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn inset(&self, l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect::new(self.x + l, self.y + t, (self.w - l - r).max(0.0), (self.h - t - b).max(0.0))
    }
}

pub struct Pane {
    pub session_id: String,
    /// None while the stream is being opened.
    pub term: Option<RemoteTerminal>,
}

pub struct SessionEntry {
    pub id: String,
    pub label: String,
    pub view: Option<SessionView>,
}

#[derive(Default)]
pub struct Mux {
    pub sessions: Vec<SessionEntry>,
    pub current: Option<String>,
    pub panes: HashMap<String, Pane>,
    /// Terminal titles by block, for every block we've heard of (mirrored or not).
    pub titles: HashMap<String, String>,
}

/// Where a visible block sits this frame.
#[derive(Clone, Debug)]
pub struct PlacedPane {
    pub block_id: String,
    pub label: String,
    /// The frame, borders included.
    pub frame: Rect,
    pub floating: bool,
}

impl Mux {
    pub fn session(&self, id: &str) -> Option<&SessionEntry> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn session_mut(&mut self, id: &str) -> Option<&mut SessionEntry> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    pub fn current_view(&self) -> Option<&SessionView> {
        self.session(self.current.as_deref()?)?.view.as_ref()
    }

    pub fn active_window(&self) -> Option<&WindowView> {
        let v = self.current_view()?;
        v.windows.iter().find(|w| w.window_id == v.active_window_id).or(v.windows.first())
    }

    pub fn focused_block(&self) -> Option<&str> {
        self.active_window()?.focused_block_id.as_deref()
    }

    /// Store a view unless we already hold a newer one. Returns whether it was applied.
    pub fn apply_view(&mut self, session_id: &str, view: SessionView) -> bool {
        let Some(s) = self.session_mut(session_id) else { return false };
        if s.view.as_ref().is_some_and(|old| old.revision > view.revision) {
            return false;
        }
        s.label = view.label.clone();
        s.view = Some(view);
        true
    }

    /// Lay the active window out inside `area`. Panes are separated by `gap` pixels.
    pub fn place(&self, area: Rect, gap: f32) -> Vec<PlacedPane> {
        let Some(win) = self.active_window() else { return Vec::new() };
        let label_of = |layer: &crate::rex::LayerView, id: &str| {
            layer
                .blocks
                .iter()
                .find(|b| b.block_id.as_deref() == Some(id))
                .map(|b| b.label.clone())
                .unwrap_or_default()
        };
        let mut out = Vec::new();
        for layer in &win.layers {
            let Some(layout) = &layer.layout else { continue };
            let floating = layer.kind != "tiled";
            let base = if floating && layer.bounds.len() == 4 {
                let b = &layer.bounds;
                Rect::new(
                    area.x + b[0] as f32 * area.w,
                    area.y + b[1] as f32 * area.h,
                    b[2] as f32 * area.w,
                    b[3] as f32 * area.h,
                )
            } else {
                area
            };
            let zoomed = if floating { &win.zoomed_block_id } else { &win.tiled_zoomed_block_id };
            let leaves = layout.leaves();
            let leaves: Vec<_> = match zoomed {
                Some(z) if leaves.iter().any(|(b, _)| b == z) => vec![(z.clone(), [0.0, 0.0, 1.0, 1.0])],
                _ => leaves,
            };
            for (block_id, r) in leaves {
                let x0 = base.x + r[0] as f32 * base.w;
                let y0 = base.y + r[1] as f32 * base.h;
                let x1 = base.x + (r[0] + r[2]) as f32 * base.w;
                let y1 = base.y + (r[1] + r[3]) as f32 * base.h;
                // Split the gap between neighbours; keep the outer edges flush with the area.
                let h = gap / 2.0;
                let l = if r[0] > 0.001 { h } else { 0.0 };
                let t = if r[1] > 0.001 { h } else { 0.0 };
                let rr = if r[0] + r[2] < 0.999 { h } else { 0.0 };
                let b = if r[1] + r[3] < 0.999 { h } else { 0.0 };
                let frame = Rect::new(x0.round(), y0.round(), (x1 - x0).round(), (y1 - y0).round())
                    .inset(l, t, rr, b);
                out.push(PlacedPane { label: label_of(layer, &block_id), block_id, frame, floating });
            }
        }
        out
    }

    /// The focused block of every window of a session, for tab titles.
    pub fn window_focus_blocks(&self, session_id: &str) -> Vec<String> {
        self.session(session_id)
            .and_then(|s| s.view.as_ref())
            .map(|v| v.windows.iter().filter_map(|w| w.focused_block_id.clone()).collect())
            .unwrap_or_default()
    }

    pub fn title(&self, block: &str) -> Option<&str> {
        self.titles.get(block).map(String::as_str).filter(|t| !t.is_empty())
    }

    /// Every block in the current session's active window.
    pub fn visible_blocks(&self) -> Vec<String> {
        self.active_window()
            .map(|w| {
                w.layers
                    .iter()
                    .filter_map(|l| l.layout.as_ref())
                    .flat_map(|l| l.leaves().into_iter().map(|(b, _)| b))
                    .collect()
            })
            .unwrap_or_default()
    }
}
