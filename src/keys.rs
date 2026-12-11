//! winit key events → the server's `client.key` events. The server (libghostty) encodes keys
//! for the program, including the kitty keyboard protocol, so we only describe the key.

use winit::{
    event::{ElementState, KeyEvent as WinitKey},
    keyboard::{Key, KeyCode, ModifiersState, PhysicalKey},
    platform::modifier_supplement::KeyEventExtModifierSupplement,
};

use crate::rex::KeyEvent;

/// Every physical key name the server accepts (API revision 31).
const SERVER_KEYS: &[&str] = &[
    "backquote",
    "backslash",
    "bracket_left",
    "bracket_right",
    "comma",
    "digit_0",
    "digit_1",
    "digit_2",
    "digit_3",
    "digit_4",
    "digit_5",
    "digit_6",
    "digit_7",
    "digit_8",
    "digit_9",
    "equal",
    "intl_backslash",
    "intl_ro",
    "intl_yen",
    "key_a",
    "key_b",
    "key_c",
    "key_d",
    "key_e",
    "key_f",
    "key_g",
    "key_h",
    "key_i",
    "key_j",
    "key_k",
    "key_l",
    "key_m",
    "key_n",
    "key_o",
    "key_p",
    "key_q",
    "key_r",
    "key_s",
    "key_t",
    "key_u",
    "key_v",
    "key_w",
    "key_x",
    "key_y",
    "key_z",
    "minus",
    "period",
    "quote",
    "semicolon",
    "slash",
    "alt_left",
    "alt_right",
    "backspace",
    "caps_lock",
    "context_menu",
    "control_left",
    "control_right",
    "enter",
    "meta_left",
    "meta_right",
    "shift_left",
    "shift_right",
    "space",
    "tab",
    "convert",
    "kana_mode",
    "non_convert",
    "delete",
    "end",
    "help",
    "home",
    "insert",
    "page_down",
    "page_up",
    "arrow_down",
    "arrow_left",
    "arrow_right",
    "arrow_up",
    "num_lock",
    "numpad_0",
    "numpad_1",
    "numpad_2",
    "numpad_3",
    "numpad_4",
    "numpad_5",
    "numpad_6",
    "numpad_7",
    "numpad_8",
    "numpad_9",
    "numpad_add",
    "numpad_backspace",
    "numpad_clear",
    "numpad_clear_entry",
    "numpad_comma",
    "numpad_decimal",
    "numpad_divide",
    "numpad_enter",
    "numpad_equal",
    "numpad_memory_add",
    "numpad_memory_clear",
    "numpad_memory_recall",
    "numpad_memory_store",
    "numpad_memory_subtract",
    "numpad_multiply",
    "numpad_paren_left",
    "numpad_paren_right",
    "numpad_subtract",
    "numpad_separator",
    "escape",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    "f13",
    "f14",
    "f15",
    "f16",
    "f17",
    "f18",
    "f19",
    "f20",
    "f21",
    "f22",
    "f23",
    "f24",
    "f25",
    "fn",
    "fn_lock",
    "print_screen",
    "scroll_lock",
    "pause",
    "browser_back",
    "browser_favorites",
    "browser_forward",
    "browser_home",
    "browser_refresh",
    "browser_search",
    "browser_stop",
    "eject",
    "launch_app_1",
    "launch_app_2",
    "launch_mail",
    "media_play_pause",
    "media_select",
    "media_stop",
    "media_track_next",
    "media_track_previous",
    "power",
    "sleep",
    "audio_volume_down",
    "audio_volume_mute",
    "audio_volume_up",
    "wake_up",
    "copy",
    "cut",
    "paste",
];

/// `KeyA` → `key_a`, `Digit1` → `digit_1`, `F12` → `f12`, `SuperLeft` → `meta_left`.
pub fn code_name(code: KeyCode) -> &'static str {
    let dbg = format!("{code:?}");
    let dbg = match dbg.as_str() {
        "SuperLeft" | "Meta" => "MetaLeft".to_string(),
        "SuperRight" => "MetaRight".to_string(),
        _ => dbg,
    };
    let is_fkey = dbg.len() > 1 && dbg.starts_with('F') && dbg[1..].chars().all(|c| c.is_ascii_digit());
    let mut snake = String::new();
    let mut prev: Option<char> = None;
    for c in dbg.chars() {
        let boundary = match prev {
            None => false,
            Some(p) if c.is_ascii_uppercase() => p.is_ascii_lowercase() || p.is_ascii_digit(),
            Some(p) if c.is_ascii_digit() => !is_fkey && p.is_ascii_alphabetic(),
            _ => false,
        };
        if boundary {
            snake.push('_');
        }
        snake.push(c.to_ascii_lowercase());
        prev = Some(c);
    }
    SERVER_KEYS.iter().find(|k| **k == snake).copied().unwrap_or("unidentified")
}

pub fn mods_string(m: ModifiersState) -> String {
    let mut parts = Vec::new();
    if m.shift_key() {
        parts.push("shift");
    }
    if m.control_key() {
        parts.push("ctrl");
    }
    if m.alt_key() {
        parts.push("alt");
    }
    if m.super_key() {
        parts.push("super");
    }
    parts.join("+")
}

pub fn translate(ev: &WinitKey, mods: ModifiersState) -> KeyEvent {
    let key = match ev.physical_key {
        PhysicalKey::Code(c) => code_name(c),
        PhysicalKey::Unidentified(_) => "unidentified",
    };
    let action = match (ev.state, ev.repeat) {
        (ElementState::Released, _) => "release",
        (ElementState::Pressed, true) => "repeat",
        (ElementState::Pressed, false) => "press",
    };
    // `text` from winit already ignores ctrl, which is what the server expects: it applies
    // ctrl itself from `mods`.
    let text = match ev.state {
        ElementState::Pressed => ev.text.as_ref().map(|t| t.to_string()).unwrap_or_default(),
        ElementState::Released => String::new(),
    };
    let text = if text.chars().all(|c| c.is_control()) { String::new() } else { text };
    let unshifted_codepoint = match ev.key_without_modifiers() {
        Key::Character(s) => s.chars().next().map_or(0, |c| c as i32),
        _ => 0,
    };
    // Shift is consumed when it changed what the key typed (`a` → `A`).
    let shifted =
        mods.shift_key() && !text.is_empty() && text.chars().next().map(|c| c as i32) != Some(unshifted_codepoint);
    KeyEvent {
        key: key.to_string(),
        mods: mods_string(mods),
        consumed_mods: if shifted { "shift".into() } else { String::new() },
        text,
        unshifted_codepoint,
        composing: false,
        action,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(code_name(KeyCode::KeyA), "key_a");
        assert_eq!(code_name(KeyCode::Digit1), "digit_1");
        assert_eq!(code_name(KeyCode::Numpad7), "numpad_7");
        assert_eq!(code_name(KeyCode::F12), "f12");
        assert_eq!(code_name(KeyCode::ArrowLeft), "arrow_left");
        assert_eq!(code_name(KeyCode::ControlLeft), "control_left");
        assert_eq!(code_name(KeyCode::SuperLeft), "meta_left");
        assert_eq!(code_name(KeyCode::LaunchApp1), "launch_app_1");
        assert_eq!(code_name(KeyCode::NumpadMemoryAdd), "numpad_memory_add");
        assert_eq!(code_name(KeyCode::Backquote), "backquote");
        assert_eq!(code_name(KeyCode::Enter), "enter");
    }
}
