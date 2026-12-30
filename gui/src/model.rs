//! Key and light records (cmd 0x10 / 0x11, 56 bytes): 16-byte header + 5 layers x 8 bytes.
//! Key layer:   [mode, 0, 0, 0, P0, P1, P2, P3]
//! Light layer: [effect | speed<<6, trigger, on_time, off_time, R, G, B, ?]
//! Records are always edited read-modify-write so the header and unknown bytes survive.

use crate::keys::{combo_name, key_name};
use crate::protocol::{LAYERS, PWD_LEN, RECORD};

pub fn layer_range(layer: usize) -> std::ops::Range<usize> {
    assert!(layer < LAYERS);
    16 + 8 * layer..24 + 8 * layer
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// mode 0: one key with modifiers (also "nothing" when both are 0)
    Key { mods: u8, key: u8 },
    /// mode 8: type the text stored in a password slot
    Text { slot: u8, after: u8, interval: u8, lock_case: u8 },
    /// mode 0x80: switch to Fn layer
    FnLayer(u8),
    /// mode 64+N: run script slot N (assumed mapping, not yet confirmed on hardware)
    Script { slot: u8, args: [u8; 4] },
    /// anything else, kept verbatim
    Other { mode: u8, params: [u8; 4] },
}

pub const KEY_MODES: [(u8, &str); 22] = [
    (0, "key"), (1, "keys"), (2, "mouse"), (3, "media"), (4, "tap/hold key"),
    (5, "tap/hold media"), (6, "two-step key"), (7, "key+indicator"), (8, "text"),
    (9, "A+B+C+D"), (10, "loop keys"), (11, "numlock layers"), (12, "lock key"),
    (13, "shortcut x3"), (14, "one-click web"), (15, "gamepad"), (48, "string (Windows)"),
    (59, "axis"), (63, "device option"), (128, "Fn layer"), (129, "SW layer"),
    (130, "bluetooth device"),
];

pub fn mode_name(mode: u8) -> String {
    match mode {
        64..=127 => format!("script slot {}", mode - 64),
        240 => "script (240)".into(),
        _ => KEY_MODES
            .iter()
            .find(|(m, _)| *m == mode)
            .map(|(_, n)| n.to_string())
            .unwrap_or_else(|| format!("mode 0x{mode:02x}")),
    }
}

impl KeyAction {
    pub fn decode(l: &[u8]) -> Self {
        let p = [l[4], l[5], l[6], l[7]];
        match l[0] {
            0x00 => KeyAction::Key { mods: p[0], key: p[1] },
            0x08 => KeyAction::Text { slot: p[0], after: p[1], interval: p[2], lock_case: p[3] },
            0x80 => KeyAction::FnLayer(p[0]),
            m @ 64..=71 => KeyAction::Script { slot: m - 64, args: p },
            mode => KeyAction::Other { mode, params: p },
        }
    }

    /// (mode byte, the 4 params)
    pub fn encode(&self) -> (u8, [u8; 4]) {
        match *self {
            KeyAction::Key { mods, key } => (0x00, [mods, key, 0, 0]),
            KeyAction::Text { slot, after, interval, lock_case } => (0x08, [slot, after, interval, lock_case]),
            KeyAction::FnLayer(l) => (0x80, [l, 0, 0, 0]),
            KeyAction::Script { slot, args } => (64 + slot, args),
            KeyAction::Other { mode, params } => (mode, params),
        }
    }

    /// Write into a layer in place: byte 0 and bytes 4..8; bytes 1..4 are preserved.
    pub fn apply(&self, l: &mut [u8]) {
        let (mode, p) = self.encode();
        l[0] = mode;
        l[4..8].copy_from_slice(&p);
    }

    pub fn describe(&self, passwords: &[[u8; PWD_LEN]]) -> String {
        match self {
            KeyAction::Key { mods: 0, key: 0 } => "(nothing)".into(),
            KeyAction::Key { mods, key } => combo_name(*mods, *key),
            KeyAction::Text { slot, after, .. } => {
                let text = passwords.get(*slot as usize).map(|p| password_text(p));
                let mut s = match text {
                    Some(t) if !t.is_empty() => format!("types \"{t}\""),
                    _ => format!("types text slot {slot} (empty!)"),
                };
                if *after != 0 {
                    s += &format!(" + {}", key_name(*after));
                }
                s
            }
            KeyAction::FnLayer(l) => format!("→ layer {l}"),
            KeyAction::Script { slot, .. } => format!("script {slot}"),
            KeyAction::Other { mode, params } => format!(
                "{} {:02x}:{:02x}:{:02x}:{:02x}",
                mode_name(*mode),
                params[0],
                params[1],
                params[2],
                params[3]
            ),
        }
    }
}

pub fn password_text(rec: &[u8]) -> String {
    let end = rec.iter().position(|&b| b == 0).unwrap_or(rec.len());
    String::from_utf8_lossy(&rec[..end]).into_owned()
}

pub const EFFECTS: [(u8, &str); 11] = [
    (0, "static"), (1, "indicator"), (2, "breathing"), (3, "breathing once"), (4, "wave"),
    (6, "switch"), (7, "switch once"), (8, "blink"), (9, "blink once"), (14, "fade out"),
    (15, "fade in"),
];
pub const TRIGGERS: [(u8, &str); 3] = [(0, "always on"), (1, "while pressed"), (2, "on release")];

pub fn effect_name(e: u8) -> String {
    EFFECTS.iter().find(|x| x.0 == e).map(|x| x.1.to_string()).unwrap_or_else(|| format!("effect {e}"))
}

pub fn trigger_name(t: u8) -> String {
    TRIGGERS.iter().find(|x| x.0 == t).map(|x| x.1.to_string()).unwrap_or_else(|| format!("trigger {t}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Light {
    pub effect: u8,
    pub speed: u8,
    pub trigger: u8,
    pub on_time: u8,
    pub off_time: u8,
    pub rgb: [u8; 3],
    pub extra: u8,
}

impl Light {
    pub fn decode(l: &[u8]) -> Self {
        Light {
            effect: l[0] & 0x3F,
            speed: l[0] >> 6,
            trigger: l[1],
            on_time: l[2],
            off_time: l[3],
            rgb: [l[4], l[5], l[6]],
            extra: l[7],
        }
    }

    pub fn apply(&self, l: &mut [u8]) {
        l[0] = (self.effect & 0x3F) | (self.speed << 6);
        l[1] = self.trigger;
        l[2] = self.on_time;
        l[3] = self.off_time;
        l[4..7].copy_from_slice(&self.rgb);
        l[7] = self.extra;
    }
}

/// Everything the app knows about the connected pad.
#[derive(Clone, Debug, Default)]
pub struct DeviceState {
    pub desc: String,
    pub model: u16,
    pub firmware: u16,
    pub name: String,
    pub keys: Vec<Vec<u8>>,
    pub lights: Vec<Option<Vec<u8>>>,
    pub passwords: Vec<[u8; PWD_LEN]>,
    /// full slot contents (512 bytes each)
    pub scripts: Vec<Vec<u8>>,
}

impl DeviceState {
    pub fn key_action(&self, key: usize, layer: usize) -> KeyAction {
        KeyAction::decode(&self.keys[key][layer_range(layer)])
    }

    pub fn light(&self, key: usize, layer: usize) -> Option<Light> {
        self.lights.get(key)?.as_ref().map(|r| Light::decode(&r[layer_range(layer)]))
    }

    /// (key, layer) pairs that point at a text or script slot.
    pub fn slot_users(&self, script: bool, slot: u8) -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        for (k, rec) in self.keys.iter().enumerate() {
            for layer in 0..LAYERS {
                let hit = match KeyAction::decode(&rec[layer_range(layer)]) {
                    KeyAction::Text { slot: s, .. } => !script && s == slot,
                    KeyAction::Script { slot: s, .. } => script && s == slot,
                    _ => false,
                };
                if hit {
                    v.push((k, layer));
                }
            }
        }
        v
    }
}

/// Factory key record for key `k`, keeping the device's own header: layers 0 and 1 type
/// the digit k+1, layers 2-4 are empty.
pub fn factory_key(current: &[u8], k: usize) -> Vec<u8> {
    let mut r = current[..RECORD].to_vec();
    r[16..].fill(0);
    let digit = if k < 9 { 0x1E + k as u8 } else { 0 };
    for layer in 0..2 {
        r[layer_range(layer)].copy_from_slice(&[0, 0, 0, 0, 0, digit, 0, 0]);
    }
    r
}

/// Factory light record: layer 0 grey #404040 while pressed (on/off 100), other layers off.
pub fn factory_light(current: &[u8]) -> Vec<u8> {
    let mut r = current[..RECORD].to_vec();
    for layer in 0..LAYERS {
        r[layer_range(layer)].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
    }
    r[layer_range(0)].copy_from_slice(&[0x00, 0x01, 0x64, 0x64, 0x40, 0x40, 0x40, 0x01]);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_actions_roundtrip() {
        for a in [
            KeyAction::Key { mods: 0x03, key: 0x68 },
            KeyAction::Text { slot: 2, after: 0x28, interval: 5, lock_case: 0 },
            KeyAction::FnLayer(3),
            KeyAction::Script { slot: 1, args: [1, 2, 3, 4] },
            KeyAction::Other { mode: 3, params: [0xcd, 0, 0, 0] },
        ] {
            let mut l = [0u8, 9, 9, 9, 0, 0, 0, 0];
            a.apply(&mut l);
            assert_eq!(KeyAction::decode(&l), a);
            assert_eq!(&l[1..4], &[9, 9, 9], "bytes 1..4 preserved");
        }
    }

    #[test]
    fn factory_records_match_sayo_factory_json() {
        // header of key 1 from the real device
        let hdr = [1u8, 0, 0, 0, 0x4e, 0x0c, 0xe2, 0x04, 8, 7, 8, 7, 0x64, 0, 0, 0];
        let mut cur = hdr.to_vec();
        cur.resize(RECORD, 0xAA);
        let k = factory_key(&cur, 1);
        assert_eq!(&k[..16], &hdr);
        assert_eq!(&k[16..24], &[0, 0, 0, 0, 0, 0x1f, 0, 0]);
        assert_eq!(&k[24..32], &[0, 0, 0, 0, 0, 0x1f, 0, 0]);
        assert!(k[32..].iter().all(|&b| b == 0));
        let l = factory_light(&cur);
        assert_eq!(&l[16..24], &[0, 1, 0x64, 0x64, 0x40, 0x40, 0x40, 1]);
        assert_eq!(&l[24..32], &[0, 0, 0, 0, 0, 0, 0, 1]);
        let light = Light::decode(&l[16..24]);
        assert_eq!((light.effect, light.trigger, light.rgb), (0, 1, [0x40; 3]));
    }
}
