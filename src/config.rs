//! `~/.config/uplink/config.toml`. Every field is optional; the file is created with the
//! defaults commented out on first run, and reloaded while the app runs.
//!
//! The environment still overrides it: UPLINK_FONT_SIZE, UPLINK_CRT, UPLINK_CURVE (the older
//! REXSPACE_* names work too).

use std::{collections::BTreeMap, path::PathBuf, time::SystemTime};

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// A monospace font family installed on the system; JetBrains Mono (bundled) if unset.
    pub font_family: Option<String>,
    /// Points.
    pub font_size: f32,
    /// Strength of the CRT look: 0 turns it off, 1 is the default, 2 is the most.
    pub crt: f32,
    /// Screen curvature, 0 to 0.3. Softens text, so it is off by default.
    pub curvature: f32,
    pub animations: bool,
    pub cursor_blink: bool,
    /// A smear from the cursor's old place to its new one when it jumps (like Ghostty's
    /// cursor_smear shader).
    pub cursor_trail: bool,
    /// Put selected text on the primary selection (middle-click paste) as soon as it's selected.
    pub copy_on_select: bool,
    /// Show desktop notifications that programs send (OSC 9 and 777).
    pub notifications: bool,
    /// Allow programs to set the clipboard (OSC 52).
    pub clipboard_write: bool,
    /// Extra bindings on top of the defaults, such as "ctrl+shift+t" = "new_tab";
    /// "unbind" removes a default.
    pub keybinds: BTreeMap<String, String>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            font_family: None,
            font_size: 13.0,
            crt: 1.0,
            curvature: 0.0,
            animations: true,
            cursor_blink: true,
            cursor_trail: true,
            copy_on_select: true,
            notifications: true,
            clipboard_write: true,
            keybinds: BTreeMap::new(),
        }
    }
}

const TEMPLATE: &str = r#"# uplink configuration. Uncomment a line to change it; the app reloads this file on save.

# font_family = "JetBrains Mono"   # any installed monospace font
# font_size = 13                   # points
# crt = 1.0                        # CRT look: 0 off, 1 default, 2 strongest
# curvature = 0.0                  # screen curvature, try 0.04 (softens text)
# animations = true
# cursor_blink = true
# cursor_trail = true              # smear from the cursor's old place to its new one
# copy_on_select = true            # selecting copies to the primary selection (middle-click paste)
# notifications = true             # desktop notifications from programs (OSC 9 / 777)
# clipboard_write = true           # let programs set the clipboard (OSC 52)

# Keybindings, added to the defaults. Use "unbind" to remove one.
# Actions: copy, paste, paste_selection, new_tab, close_pane, split_right, split_down, zoom,
#   focus_left, focus_right, focus_up, focus_down, next_tab, previous_tab, tab_1 .. tab_9,
#   new_session, close_session, rename_session, undo_close, next_session, previous_session,
#   session_1 .. session_9, font_bigger, font_smaller, font_reset, reload_config, unbind
[keybinds]
# "ctrl+shift+t" = "new_tab"
# "ctrl+shift+w" = "unbind"
"#;

pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    let path = base.join("uplink").join("config.toml");
    // The app was called rexspace before; bring its config along once.
    let old = base.join("rexspace").join("config.toml");
    if !path.exists() && old.exists() {
        let _ = std::fs::create_dir_all(base.join("uplink"));
        if let Ok(text) = std::fs::read_to_string(&old) {
            let _ = std::fs::write(&path, text.replacen("# rexspace configuration.", "# uplink configuration.", 1));
        }
    }
    path
}

pub fn modified() -> Option<SystemTime> {
    std::fs::metadata(path()).and_then(|m| m.modified()).ok()
}

/// Read the config, falling back to the defaults. The error, if any, is for showing the user.
pub fn load() -> (Config, Option<String>) {
    let p = path();
    let (mut cfg, err) = match std::fs::read_to_string(&p) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(c) => (c, None),
            Err(e) => {
                let line = e.span().map(|sp| text[..sp.start.min(text.len())].lines().count().max(1));
                let at = line.map(|l| format!(" line {l}")).unwrap_or_default();
                (Config::default(), Some(format!("config{at}: {}", e.message().trim())))
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&p, TEMPLATE);
            (Config::default(), None)
        }
        Err(e) => (Config::default(), Some(format!("config: {e}"))),
    };
    let env = |k: &str| {
        std::env::var(format!("UPLINK_{k}"))
            .or_else(|_| std::env::var(format!("REXSPACE_{k}")))
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
    };
    if let Some(v) = env("FONT_SIZE") {
        cfg.font_size = v;
    }
    if let Some(v) = env("CRT") {
        cfg.crt = v;
    }
    if let Some(v) = env("CURVE") {
        cfg.curvature = v;
    }
    cfg.font_size = cfg.font_size.clamp(5.0, 72.0);
    cfg.crt = cfg.crt.clamp(0.0, 2.0);
    cfg.curvature = cfg.curvature.clamp(0.0, 0.3);
    (cfg, err)
}
