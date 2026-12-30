//! HID usage ids and modifier masks (same names as sayo.py).

use std::collections::HashMap;
use std::sync::OnceLock;

/// Modifier mask bits: 01 LCtrl, 02 LShift, 04 LAlt, 08 LGui, 10 RCtrl, 20 RShift, 40 RAlt, 80 RGui.
pub const MOD_BITS: [(&str, u8); 8] = [
    ("ctrl", 0x01),
    ("shift", 0x02),
    ("alt", 0x04),
    ("gui", 0x08),
    ("rctrl", 0x10),
    ("rshift", 0x20),
    ("ralt", 0x40),
    ("rgui", 0x80),
];

const MOD_ALIASES: [(&str, u8); 17] = [
    ("ctrl", 0x01), ("lctrl", 0x01), ("control", 0x01), ("shift", 0x02), ("lshift", 0x02),
    ("alt", 0x04), ("lalt", 0x04), ("gui", 0x08), ("win", 0x08), ("super", 0x08), ("meta", 0x08),
    ("cmd", 0x08), ("rctrl", 0x10), ("rshift", 0x20), ("ralt", 0x40), ("altgr", 0x40), ("rgui", 0x80),
];

/// Label for a modifier in the UI (macOS calls Gui "Cmd" and Alt "Option").
pub fn mod_label(bit: u8) -> &'static str {
    let mac = cfg!(target_os = "macos");
    match bit {
        0x01 => "Ctrl",
        0x02 => "Shift",
        0x04 => if mac { "Option" } else { "Alt" },
        0x08 => if mac { "Cmd" } else { "Super" },
        0x10 => "Right Ctrl",
        0x20 => "Right Shift",
        0x40 => if mac { "Right Option" } else { "Right Alt" },
        0x80 => if mac { "Right Cmd" } else { "Right Super" },
        _ => "?",
    }
}

pub struct KeyTables {
    /// every accepted name (including aliases) -> usage
    pub by_name: HashMap<String, u8>,
    /// usage -> canonical name (first name listed, as in sayo.py's HID_NAME)
    pub name_of: HashMap<u8, String>,
    /// (canonical name, usage) in a sensible order for drop-downs
    pub ordered: Vec<(String, u8)>,
}

pub fn tables() -> &'static KeyTables {
    static T: OnceLock<KeyTables> = OnceLock::new();
    T.get_or_init(|| {
        // (name, usage, canonical?)
        let mut list: Vec<(String, u8, bool)> = Vec::new();
        for (i, c) in ('a'..='z').enumerate() {
            list.push((c.to_string(), 0x04 + i as u8, true));
        }
        for (i, c) in "1234567890".chars().enumerate() {
            list.push((c.to_string(), 0x1E + i as u8, true));
        }
        for i in 0..12u8 {
            list.push((format!("f{}", i + 1), 0x3A + i, true));
        }
        for i in 0..12u8 {
            list.push((format!("f{}", i + 13), 0x68 + i, true));
        }
        let named: [(&str, u8); 54] = [
            ("enter", 0x28), ("return", 0x28), ("esc", 0x29), ("escape", 0x29),
            ("backspace", 0x2A), ("tab", 0x2B), ("space", 0x2C), ("minus", 0x2D), ("-", 0x2D),
            ("equal", 0x2E), ("=", 0x2E), ("[", 0x2F), ("]", 0x30), ("\\", 0x31), (";", 0x33),
            ("'", 0x34), ("`", 0x35), (",", 0x36), (".", 0x37), ("/", 0x38), ("capslock", 0x39),
            ("printscreen", 0x46), ("scrolllock", 0x47), ("pause", 0x48), ("insert", 0x49),
            ("home", 0x4A), ("pageup", 0x4B), ("delete", 0x4C), ("del", 0x4C), ("end", 0x4D),
            ("pagedown", 0x4E), ("right", 0x4F), ("left", 0x50), ("down", 0x51), ("up", 0x52),
            ("numlock", 0x53), ("kp/", 0x54), ("kp*", 0x55), ("kp-", 0x56), ("kp+", 0x57),
            ("kpenter", 0x58), ("kp.", 0x63), ("menu", 0x65), ("application", 0x65),
            ("kp1", 0x59), ("kp2", 0x5A), ("kp3", 0x5B), ("kp4", 0x5C), ("kp5", 0x5D),
            ("kp6", 0x5E), ("kp7", 0x5F), ("kp8", 0x60), ("kp9", 0x61), ("kp0", 0x62),
        ];
        let mut seen = std::collections::HashSet::new();
        for (n, u) in named {
            list.push((n.to_string(), u, seen.insert(u)));
        }
        let mut by_name = HashMap::new();
        let mut name_of = HashMap::new();
        let mut ordered = Vec::new();
        for (n, u, canon) in list {
            by_name.insert(n.clone(), u);
            if canon && !name_of.contains_key(&u) {
                name_of.insert(u, n.clone());
                ordered.push((n, u));
            }
        }
        KeyTables { by_name, name_of, ordered }
    })
}

pub fn usage(name: &str) -> Option<u8> {
    tables().by_name.get(&name.to_lowercase()).copied()
}

pub fn key_name(usage: u8) -> String {
    tables().name_of.get(&usage).cloned().unwrap_or_else(|| format!("0x{usage:02x}"))
}

pub fn modifier(name: &str) -> Option<u8> {
    MOD_ALIASES.iter().find(|(n, _)| *n == name.to_lowercase()).map(|(_, m)| *m)
}

/// "ctrl+shift+f13" -> (mask, usage)
#[cfg(test)]
pub fn parse_combo(text: &str) -> Result<(u8, u8), String> {
    let (mut mask, mut key) = (0u8, 0u8);
    for part in text.to_lowercase().replace(' ', "").split('+').filter(|p| !p.is_empty()) {
        if let Some(m) = modifier(part) {
            mask |= m;
        } else if let Some(u) = usage(part).or_else(|| {
            part.strip_prefix("0x").and_then(|h| u8::from_str_radix(h, 16).ok())
        }) {
            if key != 0 {
                return Err(format!("only one non-modifier key allowed: {text:?}"));
            }
            key = u;
        } else {
            return Err(format!("unknown key {part:?}"));
        }
    }
    Ok((mask, key))
}

/// (mask, usage) -> "ctrl+shift+f13", using platform labels for the Gui key.
pub fn combo_name(mask: u8, usage: u8) -> String {
    let mut parts: Vec<String> = MOD_BITS
        .iter()
        .filter(|(_, b)| mask & b != 0)
        .map(|(n, _)| match (*n, cfg!(target_os = "macos")) {
            ("gui", true) => "cmd".to_string(),
            ("rgui", true) => "rcmd".to_string(),
            (n, _) => n.to_string(),
        })
        .collect();
    if usage != 0 {
        parts.push(key_name(usage));
    }
    if parts.is_empty() { "(nothing)".into() } else { parts.join("+") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_sayo_py() {
        assert_eq!(usage("a"), Some(0x04));
        assert_eq!(usage("1"), Some(0x1E));
        assert_eq!(usage("0"), Some(0x27));
        assert_eq!(usage("f13"), Some(0x68));
        assert_eq!(usage("F24"), Some(0x73));
        assert_eq!(usage("kp0"), Some(0x62));
        assert_eq!(key_name(0x28), "enter");
        assert_eq!(key_name(0x2D), "minus");
        assert_eq!(key_name(0x4C), "delete");
        assert_eq!(key_name(0x65), "menu");
        assert_eq!(parse_combo("Ctrl+Shift+F13"), Ok((0x03, 0x68)));
        assert_eq!(parse_combo("cmd+0x68"), Ok((0x08, 0x68)));
        assert!(parse_combo("a+b").is_err());
        assert!(parse_combo("nope").is_err());
        // every usage has exactly one canonical entry
        let t = tables();
        let mut u: Vec<u8> = t.ordered.iter().map(|x| x.1).collect();
        u.sort();
        u.dedup();
        assert_eq!(u.len(), t.ordered.len());
    }
}
