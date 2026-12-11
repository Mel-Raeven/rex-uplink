//! uplink: a native Linux client for the Rex terminal multiplexer.
//!
//! Threads: winit owns the main thread (window, input, rendering); a tokio runtime runs the
//! Rex connection and forwards everything to the main thread as `UserEvent`s. The main
//! thread never blocks on the network: it fires calls and reacts to the server's events.
//!
//!   uplink [SESSION_ID]

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::TermMode,
};
use anyhow::Result;
use arboard::{GetExtLinux, LinuxClipboardKind, SetExtLinux};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio_tungstenite::tungstenite::Bytes;
use uplink::{
    bindings::{Action, Bindings},
    config::{self, Config},
    fx::{Fx, Kind, Target},
    gfx::{
        Gpu, Inst,
        font::{self, Fonts},
        post::{Crt, MAX_REGIONS, PostUniforms, Region},
    },
    keys,
    mux::{Mux, Pane, Rect, SessionEntry},
    palette::{Palette, SIGNAL},
    rex::{Control, KeyEvent, ServerEvent, SessionRef, SessionView, TermData, WindowView, socket},
    term::{RemoteTerminal, Size},
    ui::{CursorStyle, Painter},
};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{KeyCode, ModifiersState, PhysicalKey},
    platform::wayland::WindowAttributesExtWayland,
    window::{CursorIcon, Window, WindowId},
};

const BLINK: Duration = Duration::from_millis(600);
const TICK: Duration = Duration::from_secs(1);
/// Seconds of receive history in the status bar's sparkline.
const RX_N: usize = 16;
const SHELL: &str = "com.superlogical.terminal.shell";

enum UserEvent {
    Connected {
        ctl: Arc<Control>,
        sessions: Vec<SessionEntry>,
        current: Option<String>,
        tickets: HashMap<String, String>,
    },
    SessionNew {
        session: SessionRef,
        view: Option<SessionView>,
        select: bool,
    },
    View {
        session: String,
        view: SessionView,
    },
    PaneReady {
        block: String,
        term: Box<RemoteTerminal>,
        title: String,
    },
    Title {
        block: String,
        title: String,
    },
    PaneFailed {
        block: String,
    },
    Output {
        block: String,
        bytes: Bytes,
    },
    StreamClosed {
        block: String,
    },
    Server(ServerEvent),
    Status(String),
    /// `client.undo_close` brought something back in this session.
    Restored(String),
    Toast(String),
    /// A program copied text (OSC 52) that had to be fetched separately.
    Clipboard(String),
    /// SIGUSR1: save the next frame to $XDG_RUNTIME_DIR/uplink-snapshot.png.
    Snapshot,
}

#[derive(Clone, Debug)]
enum Hit {
    Session(String),
    Window(String),
    Pane(String),
    CloseSession(String),
}

struct App {
    rt: Runtime,
    proxy: EventLoopProxy<UserEvent>,
    session_arg: Option<String>,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    fonts: Fonts,
    palette: Palette,
    mods: ModifiersState,
    ctl: Option<Arc<Control>>,
    mux: Mux,
    tickets: HashMap<String, String>,
    status: String,
    focused: bool,
    blink_on: bool,
    next_blink: Instant,
    insts: Vec<Inst>,
    hits: Vec<(Rect, Hit)>,
    mouse: (f32, f32),
    /// The block that last got a focus-in, so we can send it a focus-out.
    focus_sent: Option<String>,
    hostname: String,
    clipboard: Option<arboard::Clipboard>,
    /// A session waiting for the user to confirm closing it, and when the ask expires.
    closing: Option<(String, Instant)>,
    /// A short message in the sidebar, such as how to undo a close.
    toast: Option<(String, Instant)>,
    fx: Fx,
    crt: Crt,
    epoch: Instant,
    /// Bytes received per second, oldest first; the last entry is the current second.
    rx: [u64; RX_N],
    rx_at: Instant,
    link: bool,
    next_tick: Instant,
    /// When the next animation frame is due, and the time between frames.
    next_frame: Instant,
    frame_dt: Duration,
    config: Config,
    config_mtime: Option<std::time::SystemTime>,
    bindings: Bindings,
    /// Points added to the configured font size with ctrl+= / ctrl+-.
    font_delta: f32,
    /// Where each pane's grid was drawn last frame, for mapping the mouse to cells.
    pane_inner: HashMap<String, Rect>,
    /// What the held mouse button is doing.
    press: Option<Press>,
    /// Mouse buttons held: 1 left, 2 middle, 4 right.
    buttons: u8,
    /// For double and triple clicks: when, where (block, column, row) and how many.
    last_click: Option<(Instant, String, usize, usize, u8)>,
    /// The cell the mouse is over, so motion is reported only when it changes.
    mouse_cell: Option<(String, usize, usize)>,
    cursor_icon: CursorIcon,
    /// Text the input method is composing, shown at the cursor until committed.
    preedit: Option<String>,
    ime_area: Option<Rect>,
    /// A session name being edited in the sidebar.
    renaming: Option<Rename>,
    /// The cursor's last place (keyed by session and tab) and a running trail: from, to, start.
    last_cursor: Option<(String, Rect)>,
    trail: Option<(Rect, Rect, Instant)>,
    /// The last click on a session row, to catch double-clicks.
    last_row_click: Option<(Instant, String)>,
}

struct Rename {
    session: String,
    text: Vec<char>,
    /// Cursor position, in characters.
    cursor: usize,
    /// The whole name is selected: typing replaces it.
    all: bool,
}

impl Rename {
    fn insert(&mut self, s: &str) {
        if self.all {
            self.text.clear();
            self.cursor = 0;
            self.all = false;
        }
        for c in s.chars().filter(|c| !c.is_control()) {
            if self.text.len() >= 128 {
                break;
            }
            self.text.insert(self.cursor, c);
            self.cursor += 1;
        }
    }
}

enum Press {
    /// Selecting text in this block.
    Select(String),
    /// Reporting the mouse to the program in this block.
    Report(String),
}

/// What the current session showed, to animate the difference when its view changes.
struct ViewState {
    windows: usize,
    active: Option<String>,
    visible: Vec<String>,
    focused: Option<String>,
}

fn tab_name(mux: &Mux, win: &WindowView) -> String {
    if win.label.starts_with("Window ") || win.label.is_empty() {
        win.focused_block_id.as_deref().and_then(|b| mux.title(b)).unwrap_or("shell").to_string()
    } else {
        win.label.clone()
    }
}

fn clock() -> String {
    // SAFETY: localtime_r only writes into the tm we hand it.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

/// One bar per second of received bytes, on a log scale (8 B to 64 KiB); `None` for silence.
fn spark_bar(v: u64) -> Option<char> {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    (v > 0).then(|| BARS[(((v as f32).log2() - 3.0) / 13.0 * 7.0).clamp(0.0, 7.0) as usize])
}

fn make_fonts(cfg: &Config, delta: f32, scale: f64) -> Fonts {
    let pt = (cfg.font_size + delta).clamp(5.0, 72.0);
    Fonts::new(pt * 4.0 / 3.0 * scale as f32, cfg.font_family.as_deref())
}

/// Split `s` into lines of at most `width` cells, at spaces where possible.
fn wrap(s: &str, width: usize) -> Vec<String> {
    let width = width.max(4);
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in s.split(' ') {
        let mut word = word.to_string();
        let need = if cur.is_empty() { 0 } else { 1 };
        if Painter::cells(&cur) + need + Painter::cells(&word) <= width {
            if need == 1 {
                cur.push(' ');
            }
            cur.push_str(&word);
            continue;
        }
        if !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
        }
        while Painter::cells(&word) > width {
            let cut: String = word.chars().take(width).collect();
            word = word.chars().skip(width).collect();
            lines.push(cut);
        }
        cur = word;
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

fn button_name(b: MouseButton) -> Option<(&'static str, u8)> {
    match b {
        MouseButton::Left => Some(("left", 1)),
        MouseButton::Middle => Some(("middle", 2)),
        MouseButton::Right => Some(("right", 4)),
        _ => None,
    }
}

/// The link at `col` in a row of text: an http(s)/file URL, without trailing punctuation.
fn url_in(row: &[char], col: usize) -> Option<String> {
    let text: String = row.iter().collect();
    for scheme in ["https://", "http://", "file://"] {
        let mut from = 0;
        while let Some(i) = text[from..].find(scheme).map(|i| i + from) {
            let start = text[..i].chars().count();
            let mut end = start;
            while end < row.len() && !row[end].is_whitespace() && !"<>\"'`│".contains(row[end]) {
                end += 1;
            }
            while end > start && ".,;:!?)]}".contains(row[end - 1]) {
                end -= 1;
            }
            if (start..end).contains(&col) {
                return Some(row[start..end].iter().collect());
            }
            from = i + scheme.len();
        }
    }
    None
}

fn key(name: &str, mods: &str) -> KeyEvent {
    KeyEvent {
        key: name.into(),
        mods: mods.into(),
        consumed_mods: String::new(),
        text: String::new(),
        unshifted_codepoint: 0,
        composing: false,
        action: "press",
    }
}

// ---- networking (runs on the tokio runtime) ----------------------------------------------

/// Connect, attach to every session (so we hear all their events), and report the state.
async fn connect(proxy: EventLoopProxy<UserEvent>, session_arg: Option<String>) -> Result<()> {
    let (ctl, mut events) = Control::connect(&socket::default_socket()).await?;
    let attach = session_arg.clone().map(|s| vec![s]);
    let boot = ctl.bootstrap(attach.as_deref()).await?;
    let tickets = boot.data_tickets.iter().map(|t| (t.block_id.clone(), t.ticket.clone())).collect();

    let mut refs = boot.attach_all.sessions.clone();
    if refs.is_empty() {
        let _ = proxy.send_event(UserEvent::Status("creating a session".into()));
        let id = ctl.create_session("main").await?;
        refs.push(SessionRef { session_id: id, label: "main".into() });
    }
    let mut sessions = Vec::new();
    for r in refs {
        let view = match boot.attached_sessions.iter().find(|a| a.session.session_id == r.session_id) {
            Some(a) => Some(a.view.clone()),
            None => ctl.attach(&r.session_id).await.ok(),
        };
        sessions.push(SessionEntry { id: r.session_id, label: r.label, view });
    }
    let current = session_arg
        .filter(|s| sessions.iter().any(|e| &e.id == s))
        .or_else(|| boot.attached_sessions.first().map(|a| a.session.session_id.clone()))
        .or_else(|| sessions.first().map(|s| s.id.clone()));

    let p = proxy.clone();
    tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            let _ = p.send_event(UserEvent::Server(ev));
        }
        let _ = p.send_event(UserEvent::Status("disconnected from the Rex server".into()));
    });
    let _ = proxy.send_event(UserEvent::Connected { ctl, sessions, current, tickets });
    Ok(())
}

/// Mirror one terminal block and stream its output to the main thread.
async fn attach_block(
    ctl: Arc<Control>,
    sid: String,
    block: String,
    ticket: Option<String>,
    proxy: EventLoopProxy<UserEvent>,
) {
    if let Err(e) = ctl.own_blocks(&sid, std::slice::from_ref(&block)).await {
        tracing::debug!("could not take ownership of {block}: {e:#}");
    }
    let attached = match RemoteTerminal::attach(&ctl, &sid, &block, ticket.clone()).await {
        // A bootstrap ticket may have expired; retry once with a fresh one.
        Err(_) if ticket.is_some() => RemoteTerminal::attach(&ctl, &sid, &block, None).await,
        r => r,
    };
    let (term, mut rx) = match attached {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("attaching {block}: {e:#}");
            let _ = proxy.send_event(UserEvent::PaneFailed { block });
            return;
        }
    };
    let title = ctl.title(&sid, &block).await;
    let _ = proxy.send_event(UserEvent::PaneReady { block: block.clone(), term: Box::new(term), title });
    while let Some(d) = rx.recv().await {
        let ev = match d {
            TermData::Output(bytes) => UserEvent::Output { block: block.clone(), bytes },
            TermData::Closed(_) => UserEvent::StreamClosed { block: block.clone() },
        };
        if proxy.send_event(ev).is_err() {
            break;
        }
    }
}

async fn fetch_view(ctl: Arc<Control>, sid: String, proxy: EventLoopProxy<UserEvent>) -> Result<()> {
    let view = match ctl.view(&sid).await {
        Ok(v) => v,
        // The session closed after the change was announced; its destroy event follows.
        Err(e) if format!("{e:#}").contains("session_not_found") => return Ok(()),
        Err(e) => return Err(e),
    };
    let _ = proxy.send_event(UserEvent::View { session: sid, view });
    Ok(())
}

/// Attach to a session we just learned about and report it.
async fn adopt_session(
    ctl: Arc<Control>,
    session: SessionRef,
    select: bool,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<()> {
    let view = ctl.attach(&session.session_id).await.ok();
    let _ = proxy.send_event(UserEvent::SessionNew { session, view, select });
    Ok(())
}

// ---- the app (main thread) -----------------------------------------------------------------

impl App {
    fn spawn<F: Future<Output = Result<()>> + Send + 'static>(&self, f: F) {
        let p = self.proxy.clone();
        self.rt.spawn(async move {
            if let Err(e) = f.await {
                tracing::error!("{e:#}");
                let _ = p.send_event(UserEvent::Status(format!("{e:#}")));
            }
        });
    }

    /// Queue a call now (so order is kept) and only log its result.
    fn fire(&self, method: &str, payload: Value) {
        let Some(ctl) = &self.ctl else { return };
        let fut = ctl.send(method, payload);
        let method = method.to_string();
        self.rt.spawn(async move {
            if let Err(e) = fut.await {
                tracing::warn!("{method}: {e:#}");
            }
        });
    }

    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn wake_cursor(&mut self) {
        self.blink_on = true;
        self.next_blink = Instant::now() + BLINK;
    }

    fn current(&self) -> Option<String> {
        self.mux.current.clone()
    }

    /// Start mirroring every visible block we aren't mirroring yet.
    fn ensure_panes(&mut self) {
        let (Some(ctl), Some(sid)) = (self.ctl.clone(), self.current()) else { return };
        for block in self.mux.visible_blocks() {
            if self.mux.panes.contains_key(&block) {
                continue;
            }
            self.mux.panes.insert(block.clone(), Pane { session_id: sid.clone(), term: None });
            let ticket = self.tickets.remove(&block);
            self.rt.spawn(attach_block(ctl.clone(), sid.clone(), block, ticket, self.proxy.clone()));
        }
    }

    /// Look up titles for blocks shown in tabs that we aren't mirroring.
    fn ensure_titles(&mut self, sid: &str) {
        let Some(ctl) = self.ctl.clone() else { return };
        for block in self.mux.window_focus_blocks(sid) {
            if self.mux.titles.contains_key(&block) || self.mux.panes.contains_key(&block) {
                continue;
            }
            self.mux.titles.insert(block.clone(), String::new());
            let (ctl, sid, p) = (ctl.clone(), sid.to_string(), self.proxy.clone());
            self.rt.spawn(async move {
                let title = ctl.title(&sid, &block).await;
                let _ = p.send_event(UserEvent::Title { block, title });
            });
        }
    }

    /// Keep the program-visible focus (focus in/out reports) and the window title in step.
    fn sync_focus(&mut self) {
        let now = if self.focused { self.mux.focused_block().map(str::to_string) } else { None };
        if now != self.focus_sent {
            for (block, action) in [(self.focus_sent.clone(), "out"), (now.clone(), "in")] {
                let Some(block) = block else { continue };
                let Some(sid) = self.mux.panes.get(&block).map(|p| p.session_id.clone()) else { continue };
                self.fire(
                    "block.event",
                    json!({"session_id": sid, "block_id": block, "event": {"type": "focus", "payload": {"action": action}}}),
                );
            }
            self.focus_sent = now;
        }
        if let Some(w) = &self.window {
            let session = self.mux.current_view().map(|v| v.label.clone()).unwrap_or_default();
            let title =
                self.mux.focused_block().and_then(|b| self.mux.title(b)).map(str::to_string).unwrap_or_default();
            w.set_title(&match (session.is_empty(), title.is_empty()) {
                (true, _) => "uplink".to_string(),
                (false, true) => format!("{session} — uplink"),
                (false, false) => format!("{title} · {session} — uplink"),
            });
        }
    }

    fn select_session(&mut self, id: &str) {
        if self.mux.session(id).is_none() {
            return;
        }
        let prev = self.mux.current.replace(id.to_string());
        if prev.as_deref().is_some_and(|p| p != id) {
            self.fx_session_switch(id);
        }
        self.ensure_panes();
        self.ensure_titles(id);
        self.sync_focus();
        self.wake_cursor();
        self.redraw();
    }

    fn view_state(&self) -> ViewState {
        ViewState {
            windows: self.mux.current_view().map_or(0, |v| v.windows.len()),
            active: self.mux.current_view().and_then(|v| v.active_window_id.clone()),
            visible: self.mux.visible_blocks(),
            focused: self.mux.focused_block().map(str::to_string),
        }
    }

    /// Animate what changed in the current session's view.
    fn fx_view_change(&mut self, before: ViewState) {
        let after = self.view_state();
        let fx = &mut self.fx;
        if after.active != before.active {
            if after.windows > before.windows {
                // A new tab powers on.
                fx.play(Target::Panes, Kind::CRT_OPEN, 0, 520);
                fx.play(Target::Panes, Kind::Decode, 180, 600);
            } else {
                fx.play(Target::Panes, Kind::SCAN_RIGHT, 0, 380);
                fx.play(Target::Panes, Kind::Decode, 60, 520);
            }
            fx.play(Target::TabBar, Kind::Decode, 0, 360);
            return;
        }
        let new: Vec<_> = after.visible.iter().filter(|b| !before.visible.contains(b)).cloned().collect();
        let gone = before.visible.iter().any(|b| !after.visible.contains(b));
        for b in &new {
            fx.play(Target::Pane(b.clone()), Kind::CRT_OPEN, 0, 460);
            fx.play(Target::Pane(b.clone()), Kind::Decode, 160, 560);
        }
        if gone {
            fx.play_k(Target::Panes, Kind::GLITCH, 0, 340, 0.7);
        }
        if new.is_empty()
            && !gone
            && after.focused != before.focused
            && let Some(b) = after.focused
        {
            fx.play(Target::Pane(b), Kind::FLASH, 0, 300);
        }
    }

    fn fx_session_switch(&mut self, id: &str) {
        let fx = &mut self.fx;
        fx.play(Target::Panes, Kind::SCAN_DOWN, 0, 420);
        fx.play(Target::Panes, Kind::Decode, 120, 600);
        fx.play(Target::TabBar, Kind::Decode, 0, 400);
        fx.play(Target::StatusBar, Kind::Decode, 0, 400);
        fx.play(Target::Session(id.to_string()), Kind::FLASH, 0, 360);
        fx.play_k(Target::Panes, Kind::GLITCH, 430, 260, 0.45);
    }

    fn fx_power_on(&mut self) {
        let fx = &mut self.fx;
        fx.play(Target::Main, Kind::CRT_OPEN, 0, 750);
        fx.play(Target::Sidebar, Kind::Decode, 150, 750);
        fx.play(Target::TabBar, Kind::Decode, 380, 450);
        fx.play(Target::Panes, Kind::Decode, 400, 900);
        fx.play(Target::StatusBar, Kind::Decode, 500, 600);
    }

    /// Move the receive history forward to `now`.
    fn rx_roll(&mut self, now: Instant) {
        let mut n = 0;
        while now >= self.rx_at + TICK && n < RX_N {
            self.rx.rotate_left(1);
            self.rx[RX_N - 1] = 0;
            self.rx_at += TICK;
            n += 1;
        }
        if now >= self.rx_at + TICK {
            self.rx_at = now;
        }
    }

    fn cycle_session(&mut self, dir: i32) {
        let n = self.mux.sessions.len() as i32;
        if n == 0 {
            return;
        }
        let i = self.current().and_then(|c| self.mux.sessions.iter().position(|s| s.id == c)).unwrap_or(0) as i32;
        let id = self.mux.sessions[((i + dir).rem_euclid(n)) as usize].id.clone();
        self.select_session(&id);
    }

    fn paste_clipboard(&mut self) {
        let text = self.clipboard.as_mut().and_then(|c| c.get_text().ok());
        if let (Some(text), Some(block)) = (text, self.mux.focused_block().map(str::to_string)) {
            self.paste_into(&block, text);
        }
    }

    /// Paste the primary selection (what was last selected anywhere) into the focused pane.
    fn paste_primary(&mut self) {
        if let Some(block) = self.mux.focused_block().map(str::to_string) {
            self.paste_primary_into(&block);
        }
    }

    fn paste_primary_into(&mut self, block: &str) {
        let text = self.clipboard.as_mut().and_then(|c| c.get().clipboard(LinuxClipboardKind::Primary).text().ok());
        if let Some(text) = text {
            self.paste_into(block, text);
        }
    }

    fn paste_into(&mut self, block: &str, text: String) {
        let Some(sid) = self.mux.panes.get(block).map(|p| p.session_id.clone()) else { return };
        if let Some(t) = self.term_mut(block) {
            t.term.selection = None;
            t.term.scroll_display(Scroll::Bottom);
        }
        self.fire(
            "block.event",
            json!({"session_id": sid, "block_id": block, "event": {"type": "paste", "payload": {"text": text}}}),
        );
        self.redraw();
    }

    /// The selected text: the focused pane's selection, else any pane's.
    fn selection_text(&self) -> Option<String> {
        let get = |t: &RemoteTerminal| t.term.selection_to_string().filter(|s| !s.is_empty());
        self.mux
            .focused_block()
            .and_then(|b| self.term(b))
            .and_then(get)
            .or_else(|| self.mux.panes.values().filter_map(|p| p.term.as_ref()).find_map(get))
    }

    fn copy_selection(&mut self) {
        let Some(text) = self.selection_text() else { return };
        let n = text.chars().count();
        if let Some(c) = self.clipboard.as_mut()
            && c.set_text(text).is_ok()
        {
            self.toast = Some((format!("copied {n} chars"), Instant::now() + Duration::from_secs(2)));
        }
    }

    /// A program in a terminal set the clipboard (OSC 52).
    fn program_copied(&mut self, text: String) {
        let n = text.chars().count();
        if let Some(c) = self.clipboard.as_mut()
            && c.set_text(text).is_ok()
        {
            self.toast = Some((format!("program copied {n} chars"), Instant::now() + Duration::from_secs(2)));
            self.redraw();
        }
    }

    fn term(&self, block: &str) -> Option<&RemoteTerminal> {
        self.mux.panes.get(block).and_then(|p| p.term.as_ref())
    }

    fn term_mut(&mut self, block: &str) -> Option<&mut RemoteTerminal> {
        self.mux.panes.get_mut(block).and_then(|p| p.term.as_mut())
    }

    // ---- mouse ----------------------------------------------------------------------------

    /// The cell under (x, y) in `block`, clamped to its grid: column, screen row, and which
    /// half of the cell.
    fn cell_at(&self, block: &str, x: f32, y: f32) -> Option<(usize, usize, Side)> {
        let r = self.pane_inner.get(block)?;
        let t = self.term(block)?;
        let (cols, rows) = (t.size.cols.max(1) as usize, t.size.rows.max(1) as usize);
        let fx = ((x - r.x) / self.fonts.cell_w).max(0.0);
        let col = (fx.floor() as usize).min(cols - 1);
        let row = ((((y - r.y) / self.fonts.cell_h).max(0.0)).floor() as usize).min(rows - 1);
        let side = if fx >= cols as f32 || fx.fract() >= 0.5 { Side::Right } else { Side::Left };
        Some((col, row, side))
    }

    fn pane_at(&self, x: f32, y: f32) -> Option<String> {
        match self.hit(x, y) {
            Some(Hit::Pane(b)) => Some(b),
            _ => None,
        }
    }

    fn modes(&self, block: &str) -> TermMode {
        self.term(block).map_or(TermMode::empty(), |t| *t.term.mode())
    }

    /// Whether the program in `block` gets the mouse. Shift keeps it for selecting, as in
    /// other terminals.
    fn reports_mouse(&self, block: &str) -> bool {
        self.modes(block).intersects(TermMode::MOUSE_MODE) && !self.mods.shift_key()
    }

    fn report_mouse(&mut self, block: &str, action: &str, button: Option<&str>, col: usize, row: usize) {
        let Some(sid) = self.mux.panes.get(block).map(|p| p.session_id.clone()) else { return };
        let r = self.pane_inner.get(block).copied().unwrap_or_default();
        let mut held = serde_json::Map::new();
        for (name, bit) in [("left", 1), ("middle", 2), ("right", 4)] {
            if self.buttons & bit != 0 {
                held.insert(name.into(), Value::Bool(true));
            }
        }
        let mut payload = json!({
            "action": action,
            "buttons": if held.is_empty() { Value::Null } else { Value::Object(held) },
            "mods": keys::mods_string(self.mods),
            "x": col,
            "y": row,
            "pixel": {"x": (self.mouse.0 - r.x).max(0.0) as i64, "y": (self.mouse.1 - r.y).max(0.0) as i64},
        });
        if let Some(b) = button {
            payload["button"] = json!(b);
        }
        self.fire(
            "block.event",
            json!({"session_id": sid, "block_id": block, "event": {"type": "mouse", "payload": payload}}),
        );
    }

    fn mouse_button(&mut self, button: MouseButton, pressed: bool) {
        let Some((name, bit)) = button_name(button) else { return };
        let (x, y) = self.mouse;
        if pressed {
            self.buttons |= bit;
        } else {
            self.buttons &= !bit;
        }
        if !pressed {
            match &self.press {
                Some(Press::Report(b)) => {
                    let b = b.clone();
                    if let Some((col, row, _)) = self.cell_at(&b, x, y) {
                        self.report_mouse(&b, "release", Some(name), col, row);
                    }
                    if self.buttons == 0 {
                        self.press = None;
                    }
                }
                Some(Press::Select(b)) if bit == 1 => {
                    let b = b.clone();
                    self.press = None;
                    self.finish_selection(&b);
                }
                _ => {}
            }
            return;
        }
        // A second button while one is held goes to the same place as the first.
        if let Some(Press::Report(b)) = &self.press {
            let b = b.clone();
            if let Some((col, row, _)) = self.cell_at(&b, x, y) {
                self.report_mouse(&b, "press", Some(name), col, row);
            }
            return;
        }
        if self.press.is_some() {
            return;
        }
        let Some(block) = self.pane_at(x, y) else {
            if bit == 1 {
                self.click(x, y);
            }
            return;
        };
        if bit == 1 {
            self.click(x, y); // focuses the pane
        }
        let Some((col, row, side)) = self.cell_at(&block, x, y) else { return };
        if self.reports_mouse(&block) {
            self.press = Some(Press::Report(block.clone()));
            self.report_mouse(&block, "press", Some(name), col, row);
            return;
        }
        match bit {
            1 if self.mods.control_key() => {
                if let Some(url) = self.link_at(&block, col, row) {
                    self.open_url(url);
                }
            }
            1 => self.start_selection(&block, col, row, side),
            2 => self.paste_primary_into(&block),
            _ => {}
        }
    }

    fn start_selection(&mut self, block: &str, col: usize, row: usize, side: Side) {
        let now = Instant::now();
        let count = match &self.last_click {
            Some((t, b, c, r, n)) if b == block && *c == col && *r == row && now - *t < Duration::from_millis(400) => {
                n % 3 + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, block.to_string(), col, row, count));
        for (id, p) in self.mux.panes.iter_mut() {
            if id != block
                && let Some(t) = p.term.as_mut()
            {
                t.term.selection = None;
            }
        }
        let Some(t) = self.term_mut(block) else { return };
        let line = Line(row as i32 - t.term.grid().display_offset() as i32);
        let ty = match count {
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        t.term.selection = Some(Selection::new(ty, Point::new(line, Column(col)), side));
        self.press = Some(Press::Select(block.to_string()));
        self.redraw();
    }

    fn finish_selection(&mut self, block: &str) {
        let Some(t) = self.term_mut(block) else { return };
        match t.term.selection_to_string().filter(|s| !s.is_empty()) {
            None => t.term.selection = None,
            Some(text) => {
                if self.config.copy_on_select
                    && let Some(c) = self.clipboard.as_mut()
                {
                    let _ = c.set().clipboard(LinuxClipboardKind::Primary).text(text);
                }
            }
        }
        self.redraw();
    }

    fn mouse_moved(&mut self) {
        let (x, y) = self.mouse;
        match &self.press {
            Some(Press::Select(b)) => {
                let b = b.clone();
                // Past the top or bottom edge, scroll the history along.
                if let Some(r) = self.pane_inner.get(&b).copied()
                    && let Some(t) = self.term_mut(&b)
                {
                    if y < r.y {
                        t.term.scroll_display(Scroll::Delta(1));
                    } else if y > r.bottom() {
                        t.term.scroll_display(Scroll::Delta(-1));
                    }
                }
                let Some((col, row, side)) = self.cell_at(&b, x, y) else { return };
                if let Some(t) = self.term_mut(&b) {
                    let line = Line(row as i32 - t.term.grid().display_offset() as i32);
                    if let Some(sel) = t.term.selection.as_mut() {
                        sel.update(Point::new(line, Column(col)), side);
                    }
                }
                self.redraw();
            }
            Some(Press::Report(b)) => {
                let b = b.clone();
                if self.modes(&b).intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
                    && let Some((col, row, _)) = self.cell_at(&b, x, y)
                    && self.mouse_cell != Some((b.clone(), col, row))
                {
                    self.mouse_cell = Some((b.clone(), col, row));
                    self.report_mouse(&b, "motion", None, col, row);
                }
            }
            None => {
                let hit = self.hit(x, y);
                let icon = match &hit {
                    Some(Hit::Pane(b)) if self.reports_mouse(b) => CursorIcon::Default,
                    Some(Hit::Pane(_)) => CursorIcon::Text,
                    Some(_) => CursorIcon::Pointer,
                    None => CursorIcon::Default,
                };
                if icon != self.cursor_icon
                    && let Some(w) = &self.window
                {
                    w.set_cursor(icon);
                    self.cursor_icon = icon;
                }
                if let Some(Hit::Pane(b)) = hit
                    && self.modes(&b).contains(TermMode::MOUSE_MOTION)
                    && !self.mods.shift_key()
                    && let Some((col, row, _)) = self.cell_at(&b, x, y)
                    && self.mouse_cell != Some((b.clone(), col, row))
                {
                    self.mouse_cell = Some((b.clone(), col, row));
                    self.report_mouse(&b, "motion", None, col, row);
                }
            }
        }
    }

    /// The link at a cell: an OSC 8 hyperlink, or a URL in the text.
    fn link_at(&self, block: &str, col: usize, row: usize) -> Option<String> {
        let grid = self.term(block)?.term.grid();
        let line = Line(row as i32 - grid.display_offset() as i32);
        if let Some(h) = grid[Point::new(line, Column(col))].hyperlink() {
            return Some(h.uri().to_string());
        }
        let chars: Vec<char> = (0..grid.columns()).map(|c| grid[line][Column(c)].c).collect();
        url_in(&chars, col)
    }

    fn open_url(&self, url: String) {
        tracing::info!(url, "opening link");
        self.rt.spawn_blocking(move || {
            let _ = std::process::Command::new("xdg-open").arg(&url).status();
        });
    }

    /// A desktop notification through the freedesktop D-Bus service.
    fn notify(&self, title: String, body: String) {
        self.rt.spawn_blocking(move || {
            let _ = std::process::Command::new("busctl")
                .args(["--user", "--", "call", "org.freedesktop.Notifications", "/org/freedesktop/Notifications"])
                .args(["org.freedesktop.Notifications", "Notify", "susssasa{sv}i", "uplink", "0", "uplink"])
                .args([title.as_str(), body.as_str(), "0", "0", "-1"])
                .stdout(std::process::Stdio::null())
                .status();
        });
    }

    /// Split the focused pane, starting the new shell in its working directory.
    fn split(&mut self, direction: &'static str) {
        let (Some(ctl), Some(sid), Some(block)) =
            (self.ctl.clone(), self.current(), self.mux.focused_block().map(str::to_string))
        else {
            return;
        };
        self.spawn(async move {
            let cwd = ctl.cwd(&sid, &block).await.unwrap_or_default();
            ctl.call(
                "session.new_split",
                json!({"session_id": sid, "anchor_id": block, "direction": direction, "side": "after", "focus": true,
                       "layout": {"block": {"flavor": SHELL, "options": {"cwd": cwd}}}}),
            )
            .await?;
            Ok(())
        });
    }

    fn new_window(&mut self) {
        let (Some(ctl), Some(sid)) = (self.ctl.clone(), self.current()) else { return };
        let block = self.mux.focused_block().map(str::to_string);
        self.spawn(async move {
            let cwd = match &block {
                Some(b) => ctl.cwd(&sid, b).await.unwrap_or_default(),
                None => String::new(),
            };
            ctl.call(
                "session.new_window",
                json!({"session_id": sid, "layout": {"block": {"flavor": SHELL, "options": {"cwd": cwd}}}}),
            )
            .await?;
            Ok(())
        });
    }

    fn new_session(&mut self) {
        let Some(ctl) = self.ctl.clone() else { return };
        let p = self.proxy.clone();
        self.spawn(async move {
            let id = ctl.create_session("").await?;
            adopt_session(ctl, SessionRef { session_id: id, label: String::new() }, true, p).await
        });
    }

    /// Session N (1-based) in sidebar order.
    fn select_session_index(&mut self, n: usize) {
        if let Some(id) = self.mux.sessions.get(n.wrapping_sub(1)).map(|s| s.id.clone()) {
            self.select_session(&id);
        }
    }

    /// Edit a session's name in place in the sidebar.
    fn start_rename(&mut self, id: String) {
        let Some(s) = self.mux.session(&id) else { return };
        let text: Vec<char> = s.label.chars().collect();
        self.closing = None;
        self.renaming = Some(Rename { session: id, cursor: text.len(), text, all: true });
        self.wake_cursor();
        self.redraw();
    }

    /// Close the name field, saving the name if `save`. An empty name gives the session
    /// back the name the server picked for it.
    fn finish_rename(&mut self, save: bool) {
        let Some(r) = self.renaming.take() else { return };
        let label: String = r.text.iter().collect::<String>().trim().to_string();
        if save && self.mux.session(&r.session).is_some_and(|s| s.label != label) {
            if let Some(s) = self.mux.session_mut(&r.session)
                && !label.is_empty()
            {
                s.label = label.clone(); // shown at once; the server's events confirm it
            }
            self.fire("session.set_label", json!({"session_id": r.session, "label": label}));
            self.fx.play(Target::Session(r.session.clone()), Kind::Decode, 0, 420);
            self.sync_focus();
        }
        self.redraw();
    }

    fn rename_key(&mut self, event: &winit::event::KeyEvent) {
        let ctrl = self.mods.control_key();
        let PhysicalKey::Code(code) = event.physical_key else { return };
        match code {
            KeyCode::Enter | KeyCode::NumpadEnter => return self.finish_rename(true),
            KeyCode::Escape => return self.finish_rename(false),
            _ => {}
        }
        let paste = ctrl && code == KeyCode::KeyV;
        let clip = paste.then(|| self.clipboard.as_mut().and_then(|c| c.get_text().ok())).flatten();
        let Some(r) = self.renaming.as_mut() else { return };
        let (all, len) = (r.all, r.text.len());
        match code {
            _ if paste => {
                if let Some(t) = clip {
                    r.insert(t.lines().next().unwrap_or_default());
                }
            }
            KeyCode::KeyA if ctrl => r.all = true,
            KeyCode::Backspace | KeyCode::Delete if all => {
                r.text.clear();
                r.cursor = 0;
                r.all = false;
            }
            KeyCode::Backspace if r.cursor > 0 => {
                // Ctrl+Backspace deletes the word before the cursor.
                let mut start = r.cursor - 1;
                if ctrl {
                    while start > 0 && r.text[start - 1] != ' ' && r.text[start - 1] != '-' {
                        start -= 1;
                    }
                }
                r.text.drain(start..r.cursor);
                r.cursor = start;
            }
            KeyCode::Delete if r.cursor < len => {
                r.text.remove(r.cursor);
            }
            KeyCode::ArrowLeft | KeyCode::Home => {
                r.cursor = if code == KeyCode::Home || all { 0 } else { r.cursor.saturating_sub(1) };
                r.all = false;
            }
            KeyCode::ArrowRight | KeyCode::End => {
                r.cursor = if code == KeyCode::End || all { len } else { (r.cursor + 1).min(len) };
                r.all = false;
            }
            _ if !ctrl => {
                if let Some(t) = &event.text {
                    r.insert(t);
                }
            }
            _ => {}
        }
        self.wake_cursor();
        self.redraw();
    }

    /// Ask before closing: closing a session ends every program in it.
    fn ask_close_session(&mut self, id: String) {
        self.fx.play_k(Target::Session(id.clone()), Kind::GLITCH, 0, 420, 1.0);
        self.closing = Some((id, Instant::now() + Duration::from_secs(4)));
        self.redraw();
    }

    /// Close the session. The server keeps it for about a minute so it can be undone.
    fn confirm_close_session(&mut self) {
        let Some((id, _)) = self.closing.take() else { return };
        let label = self.mux.session(&id).map(|s| s.label.clone()).unwrap_or_default();
        self.fire("session.destroy", json!({"session_id": id, "undoable": true}));
        self.toast = Some((format!("closed {label} // ^⇧U undo"), Instant::now() + Duration::from_secs(8)));
        self.redraw();
    }

    /// Reopen the newest close: a session, a tab or a pane, whichever came last.
    fn undo_close(&mut self) {
        let Some(ctl) = self.ctl.clone() else { return };
        let p = self.proxy.clone();
        self.toast = None;
        self.rt.spawn(async move {
            let ev = match ctl.call("client.undo_close", json!({})).await {
                Ok(v) => match v["session_id"].as_str() {
                    Some(sid) => UserEvent::Restored(sid.to_string()),
                    None => return,
                },
                Err(_) => UserEvent::Toast("nothing to undo".into()),
            };
            let _ = p.send_event(ev);
        });
        self.redraw();
    }

    /// While a close waits for confirmation, Enter or y confirms and Esc cancels. Any other
    /// key cancels too, then goes on as usual. Returns true if the key was used up.
    fn confirm_key(&mut self, code: KeyCode, pressed: bool) -> bool {
        if self.closing.is_none() {
            return false;
        }
        if !pressed {
            return matches!(code, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::KeyY | KeyCode::Escape);
        }
        match code {
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::KeyY => {
                self.confirm_close_session();
                true
            }
            KeyCode::Escape => {
                self.closing = None;
                self.redraw();
                true
            }
            KeyCode::ShiftLeft | KeyCode::ShiftRight | KeyCode::ControlLeft | KeyCode::ControlRight => false,
            _ => {
                self.closing = None;
                self.redraw();
                false
            }
        }
    }

    /// Client keybindings (see bindings.rs). Returns true if the key was ours.
    fn shortcut(&mut self, code: KeyCode, pressed: bool) -> bool {
        let Some(action) = self.bindings.get(self.mods, code) else { return false };
        if pressed {
            self.perform(action);
        }
        true
    }

    fn perform(&mut self, action: Action) {
        let sid = self.current();
        let focused = self.mux.focused_block().map(str::to_string);
        let fire_session = |a: &mut App, method: &str, extra: Value| {
            if let Some(s) = &sid {
                let mut payload = json!({"session_id": s});
                if let (Some(p), Some(e)) = (payload.as_object_mut(), extra.as_object()) {
                    p.extend(e.clone());
                }
                a.fire(method, payload);
            }
        };
        match action {
            Action::Copy => self.copy_selection(),
            Action::Paste => self.paste_clipboard(),
            Action::PasteSelection => self.paste_primary(),
            Action::NewTab => self.new_window(),
            Action::SplitRight => self.split("horizontal"),
            Action::SplitDown => self.split("vertical"),
            Action::NewSession => self.new_session(),
            Action::CloseSession => {
                if let Some(s) = &sid {
                    self.ask_close_session(s.clone());
                }
            }
            Action::RenameSession => {
                if let Some(s) = &sid {
                    self.start_rename(s.clone());
                }
            }
            Action::UndoClose => self.undo_close(),
            Action::Session(n) => self.select_session_index(n),
            Action::NextSession => self.cycle_session(1),
            Action::PreviousSession => self.cycle_session(-1),
            Action::ClosePane => {
                if let Some(b) = &focused {
                    fire_session(self, "block.close", json!({"block_id": b, "undoable": true}));
                    self.toast = Some(("pane closed // ^⇧U undo".into(), Instant::now() + Duration::from_secs(6)));
                }
            }
            Action::Zoom => {
                let zoomed = self.mux.active_window().and_then(|w| w.tiled_zoomed_block_id.clone()).is_some();
                if let Some(b) = &focused {
                    fire_session(self, "session.zoom_block", json!({"block_id": b, "zoom": !zoomed}));
                }
            }
            Action::Focus(dir) => {
                fire_session(self, "session.focus_direction", json!({"direction": dir, "wrap": false}))
            }
            Action::NextTab => fire_session(self, "session.focus_next_window", json!({"wrap": true})),
            Action::PreviousTab => fire_session(self, "session.focus_previous_window", json!({"wrap": true})),
            Action::Tab(n) => {
                let win = self.mux.current_view().and_then(|v| v.windows.get(n - 1)).and_then(|w| w.window_id.clone());
                if let Some(w) = win {
                    fire_session(self, "session.focus_window", json!({"window_id": w}));
                }
            }
            Action::FontBigger => self.set_font_delta(self.font_delta + 1.0),
            Action::FontSmaller => self.set_font_delta(self.font_delta - 1.0),
            Action::FontReset => self.set_font_delta(0.0),
            Action::ReloadConfig => self.reload_config(true),
        }
        self.redraw();
    }

    fn set_font_delta(&mut self, d: f32) {
        let d = d.clamp(5.0 - self.config.font_size, 72.0 - self.config.font_size);
        if d == self.font_delta {
            return;
        }
        self.font_delta = d;
        self.rebuild_fonts();
        let pt = self.config.font_size + d;
        self.toast = Some((format!("font {pt}pt"), Instant::now() + Duration::from_secs(2)));
    }

    fn rebuild_fonts(&mut self) {
        let Some(window) = &self.window else { return };
        self.fonts = make_fonts(&self.config, self.font_delta, window.scale_factor());
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.reset_glyphs();
        }
        self.redraw();
    }

    /// Re-read the config file. `loud` toasts even when nothing went wrong.
    fn reload_config(&mut self, loud: bool) {
        self.config_mtime = config::modified();
        let (cfg, err) = config::load();
        let (bindings, bad) = Bindings::new(&cfg.keybinds);
        let font_changed = cfg.font_family != self.config.font_family || cfg.font_size != self.config.font_size;
        self.bindings = bindings;
        self.crt = Crt::new(cfg.crt, cfg.curvature);
        self.fx.disabled = !cfg.animations;
        self.config = cfg;
        if !self.config.cursor_blink {
            self.blink_on = true;
        }
        if font_changed {
            self.rebuild_fonts();
        }
        let msg = match (err, bad.first()) {
            (Some(e), _) => Some(e),
            (None, Some(b)) => Some(format!("config: unknown binding {b}")),
            (None, None) => loud.then(|| "config reloaded".to_string()),
        };
        if let Some(m) = msg {
            self.toast = Some((m, Instant::now() + Duration::from_secs(6)));
            self.fx.play(Target::Toast, Kind::Decode, 0, 500);
        }
        self.redraw();
    }

    fn on_server_event(&mut self, ev: ServerEvent) {
        let ctl = self.ctl.clone();
        match ev.event.as_str() {
            "session_view_changed" | "session_label_changed" => {
                if let (Some(ctl), Some(sid)) = (ctl, ev.session_id.clone()) {
                    self.spawn(fetch_view(ctl, sid, self.proxy.clone()));
                }
            }
            "block_closed" => {
                if let Some(b) = ev.payload["block_id"].as_str() {
                    self.mux.panes.remove(b);
                    self.mux.titles.remove(b);
                    self.redraw();
                }
            }
            "session_created" => {
                let s = &ev.payload["session"];
                if let (Some(ctl), Some(id)) = (ctl, s["session_id"].as_str())
                    && self.mux.session(id).is_none()
                {
                    let r = SessionRef { session_id: id.into(), label: s["label"].as_str().unwrap_or_default().into() };
                    self.spawn(adopt_session(ctl, r, false, self.proxy.clone()));
                }
            }
            "session_destroyed" => {
                let Some(id) = ev.payload["session_id"].as_str().or(ev.session_id.as_deref()).map(str::to_string)
                else {
                    return;
                };
                let pos = self.mux.sessions.iter().position(|s| s.id == id);
                self.mux.sessions.retain(|s| s.id != id);
                self.fx.forget(&Target::Session(id.clone()));
                if self.renaming.as_ref().is_some_and(|r| r.session == id) {
                    self.renaming = None;
                }
                self.fx.play_k(Target::Sidebar, Kind::GLITCH, 0, 380, 0.8);
                self.mux.panes.retain(|_, p| p.session_id != id);
                if self.mux.current.as_deref() == Some(&id) {
                    self.mux.current = None;
                    if let Some(i) = pos.filter(|_| !self.mux.sessions.is_empty()) {
                        let next = self.mux.sessions[i.min(self.mux.sessions.len() - 1)].id.clone();
                        self.select_session(&next);
                    } else {
                        self.status = "no sessions // ctrl+shift+n for a new one".into();
                    }
                }
                self.sync_focus();
                self.redraw();
            }
            "block_event" => {
                let Some((block, name, payload)) = ev.block_event() else { return };
                match name {
                    "title_changed" => {
                        self.mux
                            .titles
                            .insert(block.to_string(), payload["title"].as_str().unwrap_or_default().to_string());
                        self.sync_focus();
                        self.redraw();
                    }
                    "clipboard_written" if self.config.clipboard_write => {
                        if let Some(text) = payload["text"].as_str() {
                            self.program_copied(text.to_string());
                        } else if payload["bytes"].as_u64().unwrap_or(0) > 0
                            && let (Some(ctl), Some(sid)) = (self.ctl.clone(), ev.session_id.clone())
                        {
                            let (block, id, p) =
                                (block.to_string(), payload["id"].as_u64().unwrap_or(0), self.proxy.clone());
                            self.spawn(async move {
                                let mut text = String::new();
                                loop {
                                    let part = ctl
                                        .block_method(
                                            &sid,
                                            &block,
                                            "clipboard_read",
                                            json!({"id": id, "offset": text.len(), "max_bytes": 983040}),
                                        )
                                        .await?;
                                    text.push_str(part["data"].as_str().unwrap_or_default());
                                    if part["eof"].as_bool().unwrap_or(true)
                                        || part["data"].as_str().is_none_or(str::is_empty)
                                    {
                                        break;
                                    }
                                }
                                let _ = p.send_event(UserEvent::Clipboard(text));
                                Ok(())
                            });
                        }
                    }
                    "desktop_notification" if self.config.notifications => {
                        let looking = self.focused && self.mux.focused_block() == Some(block);
                        if !looking {
                            let title = payload["title"].as_str().filter(|t| !t.is_empty()).map(str::to_string);
                            let title = title
                                .or_else(|| self.mux.title(block).map(str::to_string))
                                .unwrap_or_else(|| "uplink".into());
                            self.notify(title, payload["body"].as_str().unwrap_or_default().to_string());
                        }
                    }
                    "bell" => {
                        if !self.focused
                            && let Some(w) = &self.window
                        {
                            w.request_user_attention(Some(winit::window::UserAttentionType::Informational));
                        }
                        let target = if self.mux.visible_blocks().iter().any(|b| b == block) {
                            Target::Pane(block.to_string())
                        } else {
                            Target::Main
                        };
                        self.fx.play(target, Kind::ALARM, 0, 600);
                        self.redraw();
                    }
                    other => tracing::debug!(block, event = other, "block event"),
                }
            }
            _ => {}
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| h.clone())
    }

    fn click(&mut self, x: f32, y: f32) {
        let Some(sid) = self.current() else {
            if let Some(Hit::Session(id)) = self.hit(x, y) {
                self.select_session(&id);
            }
            return;
        };
        if self.closing.is_some() && !matches!(self.hit(x, y), Some(Hit::CloseSession(_))) {
            self.closing = None;
            self.redraw();
        }
        let hit = self.hit(x, y);
        if let Some(r) = &self.renaming
            && !matches!(&hit, Some(Hit::Session(id)) if *id == r.session)
        {
            self.finish_rename(true);
        }
        match hit {
            Some(Hit::Session(id)) => {
                let now = Instant::now();
                let double = self
                    .last_row_click
                    .as_ref()
                    .is_some_and(|(t, last)| *last == id && now - *t < Duration::from_millis(400));
                self.last_row_click = Some((now, id.clone()));
                if double {
                    self.start_rename(id);
                } else if self.renaming.is_none() {
                    self.select_session(&id);
                }
            }
            Some(Hit::CloseSession(id)) => {
                if self.closing.as_ref().is_some_and(|(c, _)| *c == id) {
                    self.confirm_close_session();
                } else {
                    self.ask_close_session(id);
                }
            }
            Some(Hit::Window(w)) => self.fire("session.focus_window", json!({"session_id": sid, "window_id": w})),
            Some(Hit::Pane(b)) if self.mux.focused_block() != Some(b.as_str()) => {
                // Show the new focus at once; the server's view change confirms it.
                if let Some(view) = self.mux.session_mut(&sid).and_then(|s| s.view.as_mut()) {
                    let active = view.active_window_id.clone();
                    if let Some(w) = view.windows.iter_mut().find(|w| w.window_id == active) {
                        w.focused_block_id = Some(b.clone());
                    }
                }
                self.fire("session.focus_block", json!({"session_id": sid, "block_id": b}));
                self.sync_focus();
                self.wake_cursor();
                self.redraw();
            }
            Some(Hit::Pane(_)) | None => {}
        }
    }

    fn wheel(&mut self, lines: i32) {
        let Some(Hit::Pane(block)) = self.hit(self.mouse.0, self.mouse.1) else { return };
        let Some(sid) = self.current() else { return };
        if self.reports_mouse(&block)
            && let Some((col, row, _)) = self.cell_at(&block, self.mouse.0, self.mouse.1)
        {
            let payload = json!({"delta_y": -lines, "delta_mode": "line", "x": col, "y": row, "mods": keys::mods_string(self.mods)});
            self.fire(
                "block.event",
                json!({"session_id": sid, "block_id": block, "event": {"type": "wheel", "payload": payload}}),
            );
            return;
        }
        let Some(term) = self.mux.panes.get_mut(&block).and_then(|p| p.term.as_mut()) else { return };
        let mode = *term.term.mode();
        if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            // Full-screen programs scroll with arrow keys, as in Ghostty.
            let k = key(if lines > 0 { "arrow_up" } else { "arrow_down" }, "");
            for _ in 0..lines.unsigned_abs() {
                self.fire("client.key", json!({"session_id": sid, "block_id": block, "key": k}));
            }
        } else if !mode.contains(TermMode::ALT_SCREEN) {
            term.term.scroll_display(Scroll::Delta(lines));
            self.redraw();
        }
    }

    // ---- drawing --------------------------------------------------------------------------

    fn draw(&mut self) {
        let Some(window) = self.window.clone() else { return };
        let Some(gpu) = self.gpu.as_mut() else { return };
        let scale = window.scale_factor() as f32;
        let (w, h) = gpu.size();
        let (w, h) = (w as f32, h as f32);
        let th = &SIGNAL;
        let now = Instant::now();
        self.insts.clear();
        self.hits.clear();
        self.pane_inner.clear();
        let mut ime_area = None;
        let mut resizes: Vec<(String, String, Size)> = Vec::new();

        // -- layout first: effects resolve their targets against it before anything is drawn
        let (cw, ch) = (self.fonts.cell_w, self.fonts.cell_h);
        let px = scale.round().max(1.0);
        let pad = (cw * 0.8).round();
        let sb_w = (cw * 26.0).min(w * 0.3).round();
        let sb = Rect::new(0.0, 0.0, sb_w, h);
        let inner_x = pad;
        let inner_w = sb_w - 2.0 * pad;
        let rows_y = pad + ch * 2.0 + ch * 1.4;
        let rows: Vec<Rect> = (0..self.mux.sessions.len())
            .map(|i| {
                let y = rows_y + i as f32 * ch * 1.5;
                Rect::new(inner_x - pad * 0.5, y - ch * 0.2, inner_w + pad, ch * 1.4)
            })
            .collect();
        let hints = ["^1-9 session  ^⇧N new", "^⇧X close  ^⇧R rename", "^⇧T tab  ^⇧O/E split", "^⇧W close  ^⇧Z zoom"];
        let hints_y = h - pad - ch * hints.len() as f32;
        let toast_lines: Vec<String> = self
            .toast
            .as_ref()
            .map(|(m, _)| wrap(m, (inner_w / cw).floor() as usize).into_iter().take(4).collect())
            .unwrap_or_default();
        let n_toast = toast_lines.len().max(1) as f32;
        let toast_r = Rect::new(inner_x, hints_y - ch * (0.5 + n_toast), inner_w, ch * n_toast);
        let main = Rect::new(sb_w, 0.0, w - sb_w, h);
        let tab_h = (ch * 1.8).round();
        let tab_r = Rect::new(sb_w, 0.0, w - sb_w, tab_h);
        let st_h = (ch * 1.6).round();
        let st_r = Rect::new(sb_w, h - st_h, w - sb_w, st_h);
        let area = Rect::new(sb_w + pad, tab_h + pad, w - sb_w - 2.0 * pad, h - tab_h - st_h - 2.0 * pad);
        let placed = self.mux.place(area, cw);

        let (regions, decodes) = {
            let (mux, placed) = (&self.mux, &placed);
            let has_toast = self.toast.is_some();
            self.fx.frame(now, |t| match t {
                Target::Main => Some(main),
                Target::Panes => Some(area),
                Target::Sidebar => Some(sb),
                Target::TabBar => Some(tab_r),
                Target::StatusBar => Some(st_r),
                Target::Pane(b) => placed.iter().find(|p| p.block_id == *b).map(|p| p.frame),
                Target::Session(id) => mux.sessions.iter().position(|s| s.id == *id).map(|i| rows[i]),
                Target::Toast => has_toast.then_some(toast_r),
            })
        };

        let mut p = Painter {
            insts: &mut self.insts,
            gpu,
            fonts: &mut self.fonts,
            scale,
            decodes: &decodes,
            hot: uplink::palette::to_f32(th.accent, 1.0),
        };

        // -- sidebar
        p.rect(sb, th.surface, 1.0);
        p.rect(Rect::new(sb_w - px, 0.0, px, h), th.border, 1.0);
        let y = pad;
        let x = p.text(inner_x, y, "◢ REX", th.accent, font::BOLD, inner_w);
        p.text(x + cw, y, &self.hostname, th.faint, 0, inner_x + inner_w - x - cw);
        let caption = format!("SESSIONS // {:02}", self.mux.sessions.len());
        p.text(inner_x, y + ch * 2.0, &caption, th.faint, 0, inner_w);
        for (i, s) in self.mux.sessions.iter().enumerate() {
            let row = rows[i];
            let y = rows_y + i as f32 * ch * 1.5;
            let current = self.mux.current.as_deref() == Some(s.id.as_str());
            let closing = self.closing.as_ref().is_some_and(|(c, _)| *c == s.id);
            let n_win = s.view.as_ref().map_or(0, |v| v.windows.len());
            let count = format!("{n_win}");
            let label = if s.label.is_empty() { "session" } else { &s.label };
            let num = if i < 9 { format!("{}", i + 1) } else { " ".into() };
            let right = inner_x + inner_w;
            self.hits.push((row, Hit::Session(s.id.clone())));
            if let Some(r) = self.renaming.as_ref().filter(|r| r.session == s.id) {
                // An inline field: framed in accent, the name selected until you type.
                p.rect(row, th.surface2, 1.0);
                p.frame(row, px, th.accent, 1.0);
                p.text(inner_x, y, &num, th.accent, font::BOLD, cw);
                let fx0 = inner_x + 2.0 * cw;
                let width = ((right - fx0) / cw).floor().max(4.0) as usize;
                // Keep the cursor in view in a long name.
                let start = (r.cursor + 1).saturating_sub(width);
                let shown: String = r.text.iter().skip(start).take(width).collect();
                if r.all && !r.text.is_empty() {
                    let sw = (Painter::cells(&shown) as f32 * cw).min(right - fx0);
                    p.rect(Rect::new(fx0, y, sw, ch), th.accent, 1.0);
                    p.text(fx0, y, &shown, th.bg, font::BOLD, right - fx0);
                } else {
                    p.text(fx0, y, &shown, th.fg, font::BOLD, right - fx0);
                }
                if self.blink_on || !self.focused {
                    let before: String = r.text[start..r.cursor.max(start)].iter().collect();
                    let cx = if r.all {
                        fx0 + Painter::cells(&shown) as f32 * cw
                    } else {
                        fx0 + Painter::cells(&before) as f32 * cw
                    };
                    p.rect(Rect::new(cx.min(right - px), y, (2.0 * px).round(), ch), th.accent, 1.0);
                }
            } else if closing {
                p.rect(row, th.accent2, 1.0);
                p.text(inner_x, y, &format!("{num} close {label}?"), th.bg, font::BOLD, inner_w - 9.0 * cw);
                p.text(right - 8.0 * cw, y, "⏎ y/esc", th.bg, font::BOLD, 8.0 * cw);
                self.hits.push((
                    Rect::new(right - 8.0 * cw, row.y, 8.0 * cw + pad * 0.5, row.h),
                    Hit::CloseSession(s.id.clone()),
                ));
            } else if current {
                p.rect(row, th.accent, 1.0);
                p.text(inner_x, y, &format!("{num} {label}"), th.bg, font::BOLD, inner_w - 5.0 * cw);
                p.text(right - 3.0 * cw - count.len() as f32 * cw, y, &count, th.bg, 0, 3.0 * cw);
                p.text(right - cw, y, "×", th.bg, font::BOLD, cw);
                self.hits.push((
                    Rect::new(right - 1.5 * cw, row.y, 1.5 * cw + pad * 0.5, row.h),
                    Hit::CloseSession(s.id.clone()),
                ));
            } else {
                p.text(inner_x, y, &num, th.faint, 0, cw);
                p.text(inner_x + 2.0 * cw, y, label, th.muted, 0, inner_w - 7.0 * cw);
                p.text(right - 3.0 * cw - count.len() as f32 * cw, y, &count, th.faint, 0, 3.0 * cw);
            }
        }
        for (i, line) in toast_lines.iter().enumerate() {
            p.text(toast_r.x, toast_r.y + i as f32 * ch, line, th.accent, font::BOLD, inner_w);
        }
        for (i, hint) in hints.iter().enumerate() {
            p.text(inner_x, hints_y + i as f32 * ch, hint, th.faint, 0, inner_w);
        }

        // -- tab bar
        p.rect(Rect::new(sb_w, tab_h - px, w - sb_w, px), th.border, 1.0);
        if let Some(view) = self.mux.current_view() {
            let mut x = sb_w + pad;
            let ty = ((tab_h - ch) / 2.0).round();
            for (i, win) in view.windows.iter().enumerate() {
                let active = win.window_id == view.active_window_id;
                let text = format!("{:02} {}", i + 1, tab_name(&self.mux, win));
                let max = (cw * 28.0).min(w - x - pad);
                if max < cw * 4.0 {
                    break;
                }
                let x_end = p.text(
                    x + cw,
                    ty,
                    &text,
                    if active { th.fg } else { th.muted },
                    if active { font::BOLD } else { 0 },
                    max,
                );
                let r = Rect::new(x, 0.0, x_end - x + cw, tab_h);
                if active {
                    p.rect(Rect::new(r.x, tab_h - 2.0 * px, r.w, 2.0 * px), th.accent, 1.0);
                }
                if let Some(id) = &win.window_id {
                    self.hits.push((r, Hit::Window(id.clone())));
                }
                x = r.right() + cw * 0.5;
            }
        }

        // -- status bar: where you are on the left, telemetry on the right
        p.rect(st_r, th.surface, 1.0);
        p.rect(Rect::new(st_r.x, st_r.y, st_r.w, px), th.border, 1.0);
        let sy = st_r.y + ((st_h - ch) / 2.0).round();
        let focused_block = self.mux.focused_block().map(str::to_string);
        let mut right: Vec<(String, alacritty_terminal::vte::ansi::Rgb, u8)> = Vec::new();
        let n_panes = self.mux.visible_blocks().len();
        right.push(("PANES ".into(), th.faint, 0));
        right.push((format!("{n_panes:02}"), th.fg, 0));
        right.push(("   RX ".into(), th.faint, 0));
        for &v in &self.rx {
            match spark_bar(v) {
                Some(c) => right.push((c.to_string(), th.info, 0)),
                None => right.push(("▁".into(), th.border, 0)),
            }
        }
        right.push(("   LINK ".into(), th.faint, 0));
        if self.link {
            right.push(("● ONLINE".into(), th.accent, font::BOLD));
        } else {
            right.push(("○ LOST".into(), th.accent2, font::BOLD));
        }
        right.push((format!("   {}", clock()), th.fg, 0));
        let right_cells: usize = right.iter().map(|(s, _, _)| Painter::cells(s)).sum();
        let right_x = st_r.right() - pad - right_cells as f32 * cw;
        let mut x = right_x;
        for (s, c, style) in &right {
            x = p.text(x, sy, s, *c, *style, st_r.right() - x);
        }
        let left_max = right_x - cw * 2.0;
        let mut x = p.text(st_r.x + pad, sy, "◢ ", th.accent, font::BOLD, left_max - st_r.x - pad);
        if let Some(view) = self.mux.current_view() {
            let session = if view.label.is_empty() { "session" } else { view.label.as_str() };
            x = p.text(x, sy, &session.to_uppercase(), th.fg, font::BOLD, left_max - x);
            let tab = self.mux.active_window().map(|win| tab_name(&self.mux, win));
            if let Some(tab) = &tab {
                x = p.text(x, sy, " // ", th.faint, 0, left_max - x);
                x = p.text(x, sy, tab, th.muted, 0, left_max - x);
            }
            // The pane, when it isn't what the tab is already named after.
            let title = focused_block.as_deref().map(|b| self.mux.title(b).unwrap_or("shell"));
            if let Some(title) = title.filter(|t| Some(*t) != tab.as_deref()) {
                x = p.text(x, sy, " // ", th.faint, 0, left_max - x);
                p.text(x, sy, title, th.muted, 0, left_max - x);
            }
        } else {
            p.text(x, sy, "NO SESSION", th.faint, 0, left_max - x);
        }

        // -- panes
        if self.mux.current.is_none() || placed.is_empty() {
            let text = format!(
                "◢ REX // {}",
                if self.mux.current.is_none() {
                    self.status.as_str()
                } else {
                    "empty session // ^⇧T new tab  ^⇧X close session"
                }
            );
            let tw = Painter::cells(&text) as f32 * cw;
            p.text(
                area.x + ((area.w - tw) / 2.0).round(),
                area.y + ((area.h - ch) / 2.0).round(),
                &text,
                th.accent,
                0,
                area.w,
            );
        }
        for pane in &placed {
            let f = pane.frame;
            let is_focused = focused_block.as_deref() == Some(pane.block_id.as_str());
            let border = if is_focused { th.accent } else { th.border };
            if pane.floating {
                p.rect(f, th.bg, 1.0);
            }
            // Frame: the top edge runs through the middle of the title row.
            let top = (f.y + ch / 2.0).round();
            p.rect(Rect::new(f.x, top, f.w, px), border, 1.0);
            p.rect(Rect::new(f.x, f.bottom() - px, f.w, px), border, 1.0);
            p.rect(Rect::new(f.x, top, px, f.bottom() - top), border, 1.0);
            p.rect(Rect::new(f.right() - px, top, px, f.bottom() - top), border, 1.0);
            let pane_state = self.mux.panes.get(&pane.block_id);
            let title = self.mux.title(&pane.block_id).unwrap_or(&pane.label);
            let title = if title.is_empty() { "shell" } else { title };
            let chip = format!(" {title} ");
            let max = f.w - 4.0 * cw;
            let tw = (Painter::cells(&chip) as f32 * cw).min(max.max(0.0));
            let chip_r = Rect::new(f.x + 1.5 * cw, f.y, tw, ch);
            if is_focused {
                p.rect(chip_r, th.accent, 1.0);
                p.text(chip_r.x, f.y, &chip, th.bg, font::BOLD, max);
            } else {
                p.rect(chip_r, th.bg, 1.0);
                p.text(chip_r.x, f.y, &chip, th.muted, 0, max);
            }
            self.hits.push((f, Hit::Pane(pane.block_id.clone())));

            let inner = f.inset(pad * 0.75, ch + pad * 0.25, pad * 0.75, pad * 0.5);
            let cols = (inner.w / cw).floor().max(2.0) as u16;
            let rows = (inner.h / ch).floor().max(1.0) as u16;
            match pane_state.and_then(|p| p.term.as_ref()) {
                Some(t) => {
                    if t.size.cols != cols || t.size.rows != rows {
                        resizes.push((t.session_id.clone(), pane.block_id.clone(), Size { cols, rows }));
                    }
                    let style = match (is_focused && self.focused, self.blink_on) {
                        (true, true) => CursorStyle::Solid,
                        (true, false) => CursorStyle::Off,
                        _ => CursorStyle::Hollow,
                    };
                    let origin = Rect::new(inner.x.round(), inner.y.round(), inner.w, inner.h);
                    self.pane_inner.insert(pane.block_id.clone(), origin);
                    let cursor = p.terminal(t, origin.x, origin.y, &self.palette, th, style);
                    if is_focused && let Some(c) = cursor {
                        ime_area = Some(c);
                        // Text the input method is still composing, over the cursor.
                        if let Some(pre) = &self.preedit {
                            let pw = (Painter::cells(pre) as f32 * cw).min(origin.right() - c.x).max(cw);
                            p.rect(Rect::new(c.x, c.y, pw, ch), th.surface2, 1.0);
                            p.text(c.x, c.y, pre, th.fg, 0, pw);
                            p.rect(Rect::new(c.x, c.bottom() - px, pw, px), th.accent, 1.0);
                        }
                    }
                }
                None => {
                    p.text(inner.x, inner.y, "linking…", th.faint, 0, inner.w);
                }
            }
        }

        // Cursor trail: start one when the cursor moves within the same tab.
        let tab_key =
            format!("{:?}/{:?}", self.mux.current, self.mux.active_window().and_then(|w| w.window_id.clone()));
        if self.config.cursor_trail
            && let (Some(c), Some((key, last))) = (ime_area, &self.last_cursor)
            && *key == tab_key
            && (last.x != c.x || last.y != c.y)
            && last.w == c.w
            && last.h == c.h
        {
            self.trail = Some((*last, c, now));
        }
        self.last_cursor = ime_area.map(|c| (tab_key, c));
        const TRAIL: f32 = 0.3;
        let yup = |r: Rect| [r.x, h - r.y, r.w, r.h];
        let (cur, prev, trail) = match self.trail {
            Some((from, to, t0)) if now.duration_since(t0).as_secs_f32() < TRAIL => {
                (yup(to), yup(from), [now.duration_since(t0).as_secs_f32() / TRAIL, 1.0, 0.0, 0.0])
            }
            _ => {
                self.trail = None;
                ([0.0; 4], [0.0; 4], [0.0; 4])
            }
        };
        let c = &self.crt;
        let f4 = |c: alacritty_terminal::vte::ansi::Rgb| uplink::palette::to_f32(c, 1.0);
        let mut post = PostUniforms {
            head: [w, h, now.duration_since(self.epoch).as_secs_f32(), scale],
            crt: [c.scanlines, c.glow, c.curvature, c.aberration * scale],
            accent: f4(th.accent),
            accent2: f4(th.accent2),
            info: f4(th.info),
            hidden: f4(th.bg),
            cell: [cw, ch, regions.len().min(MAX_REGIONS) as f32, c.vignette],
            cursor: cur,
            cursor_prev: prev,
            trail,
            regions: [Region::default(); MAX_REGIONS],
        };
        for (slot, r) in post.regions.iter_mut().zip(&regions) {
            *slot = *r;
        }
        let Painter { gpu, insts, .. } = p;
        if gpu.snapshot.is_none() {
            // Lets winit hold the next redraw until the compositor wants a frame. Without it,
            // GL's swap blocks the whole event loop while the window is hidden.
            window.pre_present_notify();
        }
        gpu.render(insts, uplink::palette::to_f32(th.bg, 1.0), &post);
        if std::mem::take(&mut gpu.atlas.overflowed) {
            window.request_redraw();
        }

        if ime_area != self.ime_area {
            self.ime_area = ime_area;
            if let Some(c) = ime_area {
                window.set_ime_cursor_area(
                    PhysicalPosition::new(c.x as f64, c.y as f64),
                    PhysicalSize::new(c.w as f64, c.h as f64),
                );
            }
        }

        // Fit each terminal to its pane; the next frame draws the new size.
        if !resizes.is_empty() {
            let (cell_w, cell_h) = (self.fonts.cell_w as u32, self.fonts.cell_h as u32);
            for (sid, block, size) in resizes {
                if let Some(t) = self.mux.panes.get_mut(&block).and_then(|p| p.term.as_mut()) {
                    t.resize(size);
                }
                self.fire(
                    "block.method",
                    json!({"session_id": sid, "block_id": block, "method": "resize",
                           "args": {"columns": size.cols, "rows": size.rows, "cell_width_px": cell_w, "cell_height_px": cell_h}}),
                );
            }
            window.request_redraw();
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("uplink")
            .with_name("uplink", "uplink")
            .with_inner_size(winit::dpi::LogicalSize::new(1200.0, 720.0));
        let window = Arc::new(el.create_window(attrs).expect("creating window"));
        let gpu = match pollster::block_on(Gpu::new(window.clone())) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("uplink: GPU setup failed: {e:#}");
                el.exit();
                return;
            }
        };
        self.fonts = make_fonts(&self.config, self.font_delta, window.scale_factor());
        window.set_ime_allowed(true);
        if let Some(mhz) = window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).filter(|&m| m > 0) {
            self.frame_dt = Duration::from_secs_f64(1000.0 / mhz as f64);
        }
        self.window = Some(window);
        self.gpu = Some(gpu);
        self.spawn(connect(self.proxy.clone(), self.session_arg.clone()));
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Connected { ctl, sessions, current, tickets } => {
                self.ctl = Some(ctl);
                self.mux.sessions = sessions;
                self.tickets = tickets;
                self.status = "no sessions // ctrl+shift+n for a new one".into();
                self.link = true;
                self.fx_power_on();
                if let Some(c) = current {
                    self.select_session(&c);
                }
                self.redraw();
            }
            UserEvent::SessionNew { session, view, select } => {
                let id = session.session_id.clone();
                if self.mux.session(&id).is_none() {
                    let label = view.as_ref().map(|v| v.label.clone()).unwrap_or(session.label);
                    self.mux.sessions.push(SessionEntry { id: id.clone(), label, view: None });
                }
                if let Some(v) = view {
                    self.mux.apply_view(&id, v);
                }
                if select || self.mux.current.is_none() {
                    self.select_session(&id);
                }
                self.redraw();
            }
            UserEvent::View { session, view } => {
                let before = (self.mux.current.as_deref() == Some(&session) && self.mux.current_view().is_some())
                    .then(|| self.view_state());
                let applied = self.mux.apply_view(&session, view);
                if applied && let Some(before) = before {
                    self.fx_view_change(before);
                }
                if applied {
                    self.ensure_titles(&session);
                }
                if applied && self.mux.current.as_deref() == Some(&session) {
                    self.ensure_panes();
                    self.sync_focus();
                    self.wake_cursor();
                }
                self.redraw();
            }
            UserEvent::PaneReady { block, term, title } => {
                match self.mux.panes.get_mut(&block) {
                    Some(p) => {
                        p.term = Some(*term);
                        self.mux.titles.insert(block.clone(), title);
                    }
                    // Closed while we were attaching.
                    None => return,
                }
                self.sync_focus();
                self.redraw();
            }
            UserEvent::Title { block, title } => {
                self.mux.titles.insert(block, title);
                self.sync_focus();
                self.redraw();
            }
            UserEvent::PaneFailed { block } => {
                self.mux.panes.remove(&block);
                self.redraw();
            }
            UserEvent::Output { block, bytes } => {
                let now = Instant::now();
                self.rx_roll(now);
                self.rx[RX_N - 1] += bytes.len() as u64;
                if let Some(t) = self.mux.panes.get_mut(&block).and_then(|p| p.term.as_mut()) {
                    t.feed(&bytes);
                    if self.mux.focused_block() == Some(block.as_str()) {
                        self.wake_cursor();
                    }
                    self.redraw();
                }
            }
            UserEvent::StreamClosed { block } => {
                // The block_closed event and view change do the real work. Forget the mirror,
                // so a block that comes back (undo) is attached again.
                self.mux.panes.remove(&block);
                self.redraw();
            }
            UserEvent::Restored(sid) => {
                if self.mux.session(&sid).is_some() {
                    self.select_session(&sid);
                } else if let Some(ctl) = self.ctl.clone() {
                    let r = SessionRef { session_id: sid, label: String::new() };
                    self.spawn(adopt_session(ctl, r, true, self.proxy.clone()));
                }
            }
            UserEvent::Toast(msg) => {
                self.toast = Some((msg, Instant::now() + Duration::from_secs(4)));
                self.fx.play(Target::Toast, Kind::Decode, 0, 500);
                self.redraw();
            }
            UserEvent::Clipboard(text) => self.program_copied(text),
            UserEvent::Server(ev) => self.on_server_event(ev),
            UserEvent::Status(s) => {
                if s.starts_with("disconnected") {
                    self.link = false;
                    self.fx.play_k(Target::Main, Kind::GLITCH, 0, 700, 1.0);
                }
                self.status = s;
                self.redraw();
            }
            UserEvent::Snapshot => {
                if let Some(gpu) = self.gpu.as_mut() {
                    let dir = std::env::var_os("XDG_RUNTIME_DIR")
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(std::env::temp_dir);
                    gpu.snapshot = Some(dir.join("uplink-snapshot.png"));
                }
                self.draw();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Resized(s) => {
                if let Some(gpu) = self.gpu.as_mut() {
                    gpu.resize(s.width, s.height);
                }
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.fonts = make_fonts(&self.config, self.font_delta, scale_factor);
                if let Some(gpu) = self.gpu.as_mut() {
                    gpu.reset_glyphs();
                }
                self.redraw();
            }
            WindowEvent::Focused(f) => {
                self.focused = f;
                self.sync_focus();
                self.wake_cursor();
                self.redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = (position.x as f32, position.y as f32);
                self.mouse_moved();
            }
            WindowEvent::CursorLeft { .. } => self.mouse_cell = None,
            WindowEvent::MouseInput { state, button, .. } => self.mouse_button(button, state == ElementState::Pressed),
            WindowEvent::Ime(ime) => match ime {
                Ime::Preedit(text, _) => {
                    self.preedit = (!text.is_empty()).then_some(text);
                    self.redraw();
                }
                Ime::Commit(text) if self.renaming.is_some() => {
                    self.preedit = None;
                    if let Some(r) = self.renaming.as_mut() {
                        r.insert(&text);
                    }
                    self.wake_cursor();
                    self.redraw();
                }
                Ime::Commit(text) => {
                    self.preedit = None;
                    if let (Some(sid), Some(block)) = (self.current(), self.mux.focused_block().map(str::to_string)) {
                        if let Some(t) = self.term_mut(&block) {
                            t.term.selection = None;
                            t.term.scroll_display(Scroll::Bottom);
                        }
                        self.fire(
                            "block.method",
                            json!({"session_id": sid, "block_id": block, "method": "write", "args": {"data": text}}),
                        );
                    }
                    self.wake_cursor();
                    self.redraw();
                }
                Ime::Disabled => {
                    self.preedit = None;
                    self.redraw();
                }
                Ime::Enabled => {}
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (y * 3.0).round() as i32,
                    MouseScrollDelta::PixelDelta(p) => (p.y as f32 / self.fonts.cell_h).round() as i32,
                };
                if lines != 0 {
                    self.wheel(lines);
                }
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                let pressed = event.state == ElementState::Pressed;
                if self.renaming.is_some() {
                    if pressed {
                        self.rename_key(&event);
                    }
                    return;
                }
                if let PhysicalKey::Code(code) = event.physical_key
                    && (self.confirm_key(code, pressed) || self.shortcut(code, pressed))
                {
                    return;
                }
                let (Some(sid), Some(block)) = (self.current(), self.mux.focused_block().map(str::to_string)) else {
                    return;
                };
                let key = keys::translate(&event, self.mods);
                self.fire("client.key", json!({"session_id": sid, "block_id": block, "key": key}));
                let modifier = matches!(
                    event.physical_key,
                    PhysicalKey::Code(
                        KeyCode::ShiftLeft
                            | KeyCode::ShiftRight
                            | KeyCode::ControlLeft
                            | KeyCode::ControlRight
                            | KeyCode::AltLeft
                            | KeyCode::AltRight
                            | KeyCode::SuperLeft
                            | KeyCode::SuperRight
                    )
                );
                if pressed && !modifier {
                    if let Some(t) = self.mux.panes.get_mut(&block).and_then(|p| p.term.as_mut()) {
                        t.term.selection = None;
                        t.term.scroll_display(Scroll::Bottom);
                    }
                    self.wake_cursor();
                    self.redraw();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        if self.closing.as_ref().is_some_and(|(_, t)| now >= *t) {
            self.closing = None;
            self.redraw();
        }
        if self.toast.as_ref().is_some_and(|(_, t)| now >= *t) {
            self.toast = None;
            self.redraw();
        }
        // The status bar's clock and receive sparkline.
        if now >= self.next_tick {
            self.next_tick = now + TICK;
            self.rx_roll(now);
            if config::modified() != self.config_mtime {
                self.reload_config(true);
            }
            self.redraw();
        }
        let blinking =
            self.config.cursor_blink && self.focused && (self.mux.focused_block().is_some() || self.renaming.is_some());
        if blinking && now >= self.next_blink {
            self.blink_on = !self.blink_on;
            self.next_blink = now + BLINK;
            self.redraw();
        }
        let animating = self.fx.busy() || self.trail.is_some();
        if animating && now >= self.next_frame {
            self.next_frame = (self.next_frame + self.frame_dt).max(now);
            self.redraw();
        }
        let deadline = [
            animating.then_some(self.next_frame),
            Some(self.next_tick),
            blinking.then_some(self.next_blink),
            self.closing.as_ref().map(|c| c.1),
            self.toast.as_ref().map(|t| t.1),
        ]
        .into_iter()
        .flatten()
        .min();
        el.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "uplink=info,wgpu_core=warn,wgpu_hal=error".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_string();
    let (cfg, err) = config::load();
    let (bindings, bad) = Bindings::new(&cfg.keybinds);
    let startup_error = err.or_else(|| bad.first().map(|b| format!("config: unknown binding {b}")));
    let mut app = App {
        rt,
        proxy: event_loop.create_proxy(),
        session_arg: std::env::args().nth(1),
        window: None,
        gpu: None,
        fonts: make_fonts(&cfg, 0.0, 1.0),
        palette: Palette::new(&SIGNAL),
        mods: ModifiersState::empty(),
        ctl: None,
        mux: Mux::default(),
        tickets: HashMap::new(),
        status: "connecting".into(),
        focused: true,
        blink_on: true,
        next_blink: Instant::now() + BLINK,
        insts: Vec::with_capacity(32 * 1024),
        hits: Vec::new(),
        mouse: (0.0, 0.0),
        focus_sent: None,
        hostname,
        clipboard: arboard::Clipboard::new().ok(),
        closing: None,
        toast: None,
        fx: Fx::default(),
        crt: Crt::new(cfg.crt, cfg.curvature),
        epoch: Instant::now(),
        rx: [0; RX_N],
        rx_at: Instant::now(),
        link: false,
        next_tick: Instant::now() + TICK,
        next_frame: Instant::now(),
        frame_dt: Duration::from_micros(16_667),
        config_mtime: config::modified(),
        bindings,
        config: cfg,
        font_delta: 0.0,
        pane_inner: HashMap::new(),
        press: None,
        buttons: 0,
        last_click: None,
        mouse_cell: None,
        cursor_icon: CursorIcon::Default,
        preedit: None,
        ime_area: None,
        renaming: None,
        last_row_click: None,
        last_cursor: None,
        trail: None,
    };
    app.fx.disabled = !app.config.animations;
    if let Some(m) = startup_error {
        app.toast = Some((m, Instant::now() + Duration::from_secs(8)));
    }
    let p = app.proxy.clone();
    app.rt.spawn(async move {
        let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1()) else { return };
        while sig.recv().await.is_some() {
            let _ = p.send_event(UserEvent::Snapshot);
        }
    });
    event_loop.run_app(&mut app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_urls() {
        let row: Vec<char> = "see https://example.com/a?b=1, or (http://x.io/p).".chars().collect();
        assert_eq!(url_in(&row, 6).as_deref(), Some("https://example.com/a?b=1"));
        assert_eq!(url_in(&row, 2), None);
        assert_eq!(url_in(&row, 40).as_deref(), Some("http://x.io/p"));
    }

    #[test]
    fn wraps() {
        assert_eq!(wrap("config line 21: invalid type", 12), vec!["config line", "21: invalid", "type"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    }
}
