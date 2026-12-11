//! Client keybindings: chords like "ctrl+shift+t" mapped to actions. Defaults follow
//! Ghostty's Linux bindings where it has one; the config file adds to or removes them.

use std::collections::HashMap;

use winit::keyboard::{KeyCode, ModifiersState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Paste,
    PasteSelection,
    NewTab,
    ClosePane,
    SplitRight,
    SplitDown,
    Zoom,
    Focus(&'static str),
    NextTab,
    PreviousTab,
    Tab(usize),
    NewSession,
    CloseSession,
    RenameSession,
    UndoClose,
    NextSession,
    PreviousSession,
    Session(usize),
    FontBigger,
    FontSmaller,
    FontReset,
    ReloadConfig,
}

impl Action {
    pub fn parse(s: &str) -> Option<Action> {
        if let Some(n) = s.strip_prefix("tab_").and_then(|n| n.parse().ok()).filter(|n| (1..=9).contains(n)) {
            return Some(Action::Tab(n));
        }
        if let Some(n) = s.strip_prefix("session_").and_then(|n| n.parse().ok()).filter(|n| (1..=9).contains(n)) {
            return Some(Action::Session(n));
        }
        Some(match s {
            "copy" => Action::Copy,
            "paste" => Action::Paste,
            "paste_selection" => Action::PasteSelection,
            "new_tab" => Action::NewTab,
            "close_pane" => Action::ClosePane,
            "split_right" => Action::SplitRight,
            "split_down" => Action::SplitDown,
            "zoom" => Action::Zoom,
            "focus_left" => Action::Focus("left"),
            "focus_right" => Action::Focus("right"),
            "focus_up" => Action::Focus("up"),
            "focus_down" => Action::Focus("down"),
            "next_tab" => Action::NextTab,
            "previous_tab" => Action::PreviousTab,
            "new_session" => Action::NewSession,
            "close_session" => Action::CloseSession,
            "rename_session" => Action::RenameSession,
            "undo_close" => Action::UndoClose,
            "next_session" => Action::NextSession,
            "previous_session" => Action::PreviousSession,
            "font_bigger" => Action::FontBigger,
            "font_smaller" => Action::FontSmaller,
            "font_reset" => Action::FontReset,
            "reload_config" => Action::ReloadConfig,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub sup: bool,
    pub key: KeyCode,
}

impl Chord {
    pub fn new(m: ModifiersState, key: KeyCode) -> Chord {
        Chord { ctrl: m.control_key(), shift: m.shift_key(), alt: m.alt_key(), sup: m.super_key(), key }
    }

    /// "ctrl+shift+t", "alt+1", "ctrl+page_down", "ctrl+equal".
    pub fn parse(s: &str) -> Option<Chord> {
        let mut c = Chord { ctrl: false, shift: false, alt: false, sup: false, key: KeyCode::F35 };
        let mut key = None;
        for part in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
            match part.as_str() {
                "ctrl" | "control" => c.ctrl = true,
                "shift" => c.shift = true,
                "alt" => c.alt = true,
                "super" | "meta" | "logo" => c.sup = true,
                k => key = Some(key_code(k)?),
            }
        }
        c.key = key?;
        Some(c)
    }
}

fn key_code(name: &str) -> Option<KeyCode> {
    use KeyCode::*;
    const LETTERS: [KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO, KeyP, KeyQ, KeyR,
        KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIGITS: [KeyCode; 10] = [Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9];
    const FKEYS: [KeyCode; 12] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
    let b = name.as_bytes();
    if b.len() == 1 && b[0].is_ascii_lowercase() {
        return Some(LETTERS[(b[0] - b'a') as usize]);
    }
    if b.len() == 1 && b[0].is_ascii_digit() {
        return Some(DIGITS[(b[0] - b'0') as usize]);
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=12).contains(n)) {
        return Some(FKEYS[n - 1]);
    }
    Some(match name {
        "tab" => Tab,
        "enter" | "return" => Enter,
        "escape" | "esc" => Escape,
        "space" => Space,
        "backspace" => Backspace,
        "delete" => Delete,
        "insert" => Insert,
        "home" => Home,
        "end" => End,
        "page_up" | "pageup" => PageUp,
        "page_down" | "pagedown" => PageDown,
        "left" | "arrow_left" => ArrowLeft,
        "right" | "arrow_right" => ArrowRight,
        "up" | "arrow_up" => ArrowUp,
        "down" | "arrow_down" => ArrowDown,
        "equal" | "=" | "plus" => Equal,
        "minus" | "-" => Minus,
        "comma" | "," => Comma,
        "period" | "." => Period,
        "slash" | "/" => Slash,
        "backslash" | "\\" => Backslash,
        "semicolon" | ";" => Semicolon,
        "quote" | "'" => Quote,
        "backquote" | "grave" | "`" => Backquote,
        "bracket_left" | "[" => BracketLeft,
        "bracket_right" | "]" => BracketRight,
        "numpad_add" => NumpadAdd,
        "numpad_subtract" => NumpadSubtract,
        _ => return None,
    })
}

const DEFAULTS: &[(&str, &str)] = &[
    ("ctrl+shift+c", "copy"),
    ("ctrl+shift+v", "paste"),
    ("shift+insert", "paste_selection"),
    ("ctrl+shift+t", "new_tab"),
    ("ctrl+shift+w", "close_pane"),
    ("ctrl+shift+o", "split_right"),
    ("ctrl+shift+e", "split_down"),
    ("ctrl+shift+z", "zoom"),
    ("ctrl+alt+left", "focus_left"),
    ("ctrl+alt+right", "focus_right"),
    ("ctrl+alt+up", "focus_up"),
    ("ctrl+alt+down", "focus_down"),
    ("ctrl+tab", "next_tab"),
    ("ctrl+page_down", "next_tab"),
    ("ctrl+shift+tab", "previous_tab"),
    ("ctrl+page_up", "previous_tab"),
    ("ctrl+shift+n", "new_session"),
    ("ctrl+shift+x", "close_session"),
    ("ctrl+shift+r", "rename_session"),
    ("ctrl+shift+u", "undo_close"),
    ("ctrl+shift+page_down", "next_session"),
    ("ctrl+shift+page_up", "previous_session"),
    ("ctrl+equal", "font_bigger"),
    ("ctrl+shift+equal", "font_bigger"),
    ("ctrl+numpad_add", "font_bigger"),
    ("ctrl+minus", "font_smaller"),
    ("ctrl+numpad_subtract", "font_smaller"),
    ("ctrl+0", "font_reset"),
    ("ctrl+shift+comma", "reload_config"),
];

pub struct Bindings {
    map: HashMap<Chord, Action>,
}

impl Bindings {
    /// The defaults with the user's bindings on top. Returns the bindings it couldn't read.
    pub fn new<'a>(user: impl IntoIterator<Item = (&'a String, &'a String)>) -> (Bindings, Vec<String>) {
        let mut map = HashMap::new();
        let mut add = |chord: &str, action: &str| -> bool {
            let Some(c) = Chord::parse(chord) else { return false };
            if action == "unbind" {
                map.remove(&c);
                return true;
            }
            match Action::parse(action) {
                Some(a) => {
                    map.insert(c, a);
                    true
                }
                None => false,
            }
        };
        for (c, a) in DEFAULTS {
            add(c, a);
        }
        for n in 1..=9 {
            add(&format!("ctrl+{n}"), &format!("session_{n}"));
            add(&format!("alt+{n}"), &format!("tab_{n}"));
        }
        let mut bad = Vec::new();
        for (c, a) in user {
            if !add(c, a) {
                bad.push(format!("{c} = {a}"));
            }
        }
        (Bindings { map }, bad)
    }

    pub fn get(&self, mods: ModifiersState, key: KeyCode) -> Option<Action> {
        self.map.get(&Chord::new(mods, key)).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_override() {
        let user = [("ctrl+shift+w".to_string(), "unbind".to_string()), ("alt+t".to_string(), "new_tab".to_string())];
        let (b, bad) = Bindings::new(user.iter().map(|(a, b)| (a, b)));
        assert!(bad.is_empty());
        let cs = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(b.get(cs, KeyCode::KeyW), None);
        assert_eq!(b.get(cs, KeyCode::KeyT), Some(Action::NewTab));
        assert_eq!(b.get(ModifiersState::ALT, KeyCode::KeyT), Some(Action::NewTab));
        assert_eq!(b.get(ModifiersState::CONTROL, KeyCode::Digit3), Some(Action::Session(3)));
        assert_eq!(b.get(ModifiersState::ALT, KeyCode::Digit2), Some(Action::Tab(2)));
        assert_eq!(b.get(ModifiersState::CONTROL, KeyCode::Equal), Some(Action::FontBigger));
    }
}
