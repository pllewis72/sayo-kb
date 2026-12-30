//! The pad's script language (Sayo script VM; operands little-endian), compatible with
//! sayo.py's `set-script`, plus a disassembler that turns slot bytes back into statements.
//!
//! Statements are separated by `;` or newlines. `#` starts a comment when it begins a word
//! and is followed by a space (so `LED_COL #ff0000` is a colour, not a comment).
//! Unlike sayo.py, `;` and `#` inside quotes are part of the text.

use crate::keys::{key_name, modifier, tables, usage, MOD_BITS};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    None,
    Mod,
    Key,
    U8,
    Sleep,
    Axis,
    Rgb,
}

/// (mnemonic, opcode, operand kind). SLEEP's opcode depends on the value (06 or 0D).
const OPS: [(&str, u8, Kind); 22] = [
    ("END", 0x00, Kind::None),
    ("NOP", 0x01, Kind::None),
    ("EXIT", 0xFF, Kind::None),
    ("RES", 0xFE, Kind::None),
    ("PRESS_SK", 0x10, Kind::Mod),
    ("PRESS_GK", 0x11, Kind::Key),
    ("PRESS_MK", 0x12, Kind::U8),
    ("PRESS_MU", 0x13, Kind::U8),
    ("RELEASE_SK", 0x18, Kind::Mod),
    ("RELEASE_GK", 0x19, Kind::Key),
    ("RELEASE_MK", 0x1A, Kind::U8),
    ("RELEASE_MU", 0x1B, Kind::U8),
    ("SLEEP", 0x06, Kind::Sleep),
    ("MO_XYZ", 0x21, Kind::Axis),
    ("LED_CTRL", 0xE0, Kind::U8),
    ("LED_COL", 0xE1, Kind::Rgb),
    ("WAIT_IF_RELEASE", 0xF9, Kind::None),
    ("WAIT_IF_PRESS", 0xFA, Kind::None),
    ("EXIT_IF_RELEASE", 0xFB, Kind::None),
    ("EXIT_IF_PRESS", 0xFC, Kind::None),
    ("MODE_JOG", 0xF8, Kind::None),
    ("JMP_TO_SCRIPT", 0xF5, Kind::U8),
];

/// Short help shown in the app.
pub const HELP: &str = "\
TYPE \"text\" [ms]          type text (default 15 ms per key)
PRESS_GK key / RELEASE_GK key   press / release a key (a, enter, f13, 0x68 …)
PRESS_SK mods / RELEASE_SK mods  modifiers, e.g. ctrl|shift
SLEEP ms                  wait (0-65535 ms)
PRESS_MU n / RELEASE_MU n media key by code
PRESS_MK n / RELEASE_MK n mouse button
MO_XYZ axis n             move mouse (axis 0 = x, 1 = y, 2 = scroll)
LED_CTRL n / LED_COL #rrggbb  take LED n (255 = give back) / set its colour
WAIT_IF_PRESS, WAIT_IF_RELEASE   wait while the key is held / released
EXIT_IF_PRESS, EXIT_IF_RELEASE   stop if the key is held / released
JMP_TO_SCRIPT n           continue in script slot n
EXIT                      stop (added automatically at the end)
DB 11 04 …                raw bytes (hex)";

/// shifted character -> the key that types it with shift held
const SHIFTED: [(char, char); 21] = [
    ('!', '1'), ('@', '2'), ('#', '3'), ('$', '4'), ('%', '5'), ('^', '6'), ('&', '7'),
    ('*', '8'), ('(', '9'), (')', '0'), ('_', '-'), ('+', '='), ('{', '['), ('}', ']'),
    ('|', '\\'), (':', ';'), ('"', '\''), ('~', '`'), ('<', ','), ('>', '.'), ('?', '/'),
];

/// Python's int(text, 0): optional sign, 0x / 0o / 0b prefixes, else decimal.
pub fn parse_num(t: &str) -> Result<i64, String> {
    let (neg, s) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let lower = s.to_lowercase();
    let v = if let Some(h) = lower.strip_prefix("0x") {
        i64::from_str_radix(h, 16)
    } else if let Some(o) = lower.strip_prefix("0o") {
        i64::from_str_radix(o, 8)
    } else if let Some(b) = lower.strip_prefix("0b") {
        i64::from_str_radix(b, 2)
    } else {
        lower.parse::<i64>()
    }
    .map_err(|_| format!("not a number: {t:?}"))?;
    Ok(if neg { -v } else { v })
}

fn byte(t: &str) -> Result<u8, String> {
    let v = parse_num(t)?;
    u8::try_from(v).map_err(|_| format!("{t} doesn't fit in a byte (0-255)"))
}

/// Split source into statements of shell-like words (double/single quotes, backslashes).
fn split(src: &str) -> Result<Vec<Vec<String>>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut stmts = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut cur: Option<String> = None;
    let (mut dq, mut sq) = (false, false);
    let mut i = 0;
    let is_end = |c: Option<&char>| matches!(c, None | Some(';') | Some('\n'));
    while i < chars.len() {
        let c = chars[i];
        if sq {
            if c == '\'' { sq = false } else { cur.get_or_insert_default().push(c) }
        } else if dq {
            match c {
                '"' => dq = false,
                '\\' if matches!(chars.get(i + 1), Some('"') | Some('\\')) => {
                    cur.get_or_insert_default().push(chars[i + 1]);
                    i += 1;
                }
                _ => cur.get_or_insert_default().push(c),
            }
        } else {
            match c {
                ';' | '\n' => {
                    words.extend(cur.take());
                    if !words.is_empty() {
                        stmts.push(std::mem::take(&mut words));
                    }
                }
                '#' if cur.is_none()
                    && (is_end(chars.get(i + 1)) || chars[i + 1].is_whitespace()) =>
                {
                    while i + 1 < chars.len() && !is_end(chars.get(i + 1)) {
                        i += 1;
                    }
                }
                c if c.is_whitespace() => words.extend(cur.take()),
                '"' => {
                    dq = true;
                    cur.get_or_insert_default();
                }
                '\'' => {
                    sq = true;
                    cur.get_or_insert_default();
                }
                '\\' if i + 1 < chars.len() => {
                    cur.get_or_insert_default().push(chars[i + 1]);
                    i += 1;
                }
                _ => cur.get_or_insert_default().push(c),
            }
        }
        i += 1;
    }
    if dq || sq {
        return Err("unterminated quote".into());
    }
    words.extend(cur.take());
    if !words.is_empty() {
        stmts.push(words);
    }
    Ok(stmts)
}

fn type_text(text: &str, delay: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for ch in text.chars() {
        let (name, shift) = match ch {
            '\n' => ("enter".to_string(), false),
            ' ' => ("space".to_string(), false),
            c if c.is_ascii_uppercase() => (c.to_ascii_lowercase().to_string(), true),
            c => match SHIFTED.iter().find(|(s, _)| *s == c) {
                Some((_, base)) => (base.to_string(), true),
                None => (c.to_string(), false),
            },
        };
        let k = usage(&name).filter(|_| ch.is_ascii()).ok_or_else(|| format!("can't type {ch:?} in a script"))?;
        if shift {
            out.extend([0x10, 0x02]);
        }
        out.extend([0x11, k, 0x06, delay, 0x19, k, 0x06, delay]);
        if shift {
            out.extend([0x18, 0x02]);
        }
    }
    Ok(out)
}

/// Statements -> bytecode. Always ends with EXIT unless the last statement is EXIT or END.
pub fn assemble(src: &str) -> Result<Vec<u8>, String> {
    let mut code = Vec::new();
    let mut last = String::new();
    for (n, words) in split(src)?.into_iter().enumerate() {
        let op = words[0].to_uppercase();
        let args = &words[1..];
        let ctx = |e: String| format!("statement {} ({}): {e}", n + 1, words.join(" "));
        let arg = |i: usize| args.get(i).map(String::as_str).ok_or_else(|| ctx("missing argument".into()));
        last = op.clone();
        match op.as_str() {
            "TYPE" => {
                let delay = match args.get(1) {
                    Some(d) => byte(d).map_err(ctx)?,
                    None => 15,
                };
                code.extend(type_text(arg(0)?, delay).map_err(ctx)?);
                continue;
            }
            "DB" => {
                for a in args {
                    let v = if a.to_lowercase().starts_with("0x") {
                        byte(a)
                    } else {
                        u8::from_str_radix(a, 16).map_err(|_| format!("bad hex byte {a:?}"))
                    };
                    code.push(v.map_err(ctx)?);
                }
                continue;
            }
            _ => {}
        }
        let Some(&(_, opc, kind)) = OPS.iter().find(|(m, _, _)| *m == op) else {
            let known: Vec<&str> = OPS.iter().map(|o| o.0).collect();
            return Err(ctx(format!("unknown statement; known: TYPE DB {}", known.join(" "))));
        };
        match kind {
            Kind::None => code.push(opc),
            Kind::Sleep => {
                let ms = parse_num(arg(0)?).map_err(ctx)?;
                match ms {
                    0..=255 => code.extend([0x06, ms as u8]),
                    256..=65535 => {
                        code.push(0x0D);
                        code.extend((ms as u16).to_le_bytes());
                    }
                    _ => return Err(ctx("SLEEP takes 0-65535 ms".into())),
                }
            }
            Kind::Key => {
                let a = arg(0)?;
                let k = match usage(a) {
                    Some(k) => k,
                    None => byte(a).map_err(|_| ctx(format!("unknown key {a:?}")))?,
                };
                code.extend([opc, k]);
            }
            Kind::Mod => {
                let mut m = 0u8;
                for part in arg(0)?.split('|') {
                    m |= match modifier(part) {
                        Some(b) => b,
                        None => byte(part).map_err(|_| ctx(format!("unknown modifier {part:?}")))?,
                    };
                }
                code.extend([opc, m]);
            }
            Kind::U8 => code.extend([opc, (parse_num(arg(0)?).map_err(ctx)? & 0xFF) as u8]),
            Kind::Axis => {
                let axis = byte(arg(0)?).map_err(ctx)?;
                let v = (parse_num(arg(1)?).map_err(ctx)? & 0xFF) as u8;
                code.extend([opc, axis, v]);
            }
            Kind::Rgb => {
                let h = arg(0)?.trim_start_matches('#');
                let rgb = u32::from_str_radix(h, 16)
                    .ok()
                    .filter(|_| h.len() == 6)
                    .ok_or_else(|| ctx(format!("colour must be #rrggbb, got {h:?}")))?;
                code.extend([opc, (rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8]);
            }
        }
    }
    if last != "EXIT" && last != "END" {
        code.push(0xFF);
    }
    Ok(code)
}

fn mods_text(m: u8) -> String {
    if m == 0 {
        return "0".into();
    }
    let mut parts: Vec<String> = MOD_BITS.iter().filter(|(_, b)| m & b != 0).map(|(n, _)| n.to_string()).collect();
    if parts.is_empty() {
        parts.push(format!("0x{m:02x}"));
    }
    parts.join("|")
}

/// A key operand that survives re-assembly (names with ; ' \ " # would be misread).
fn key_text(k: u8) -> String {
    let n = key_name(k);
    if !n.starts_with("0x") && usage(&n) == Some(k) && n.chars().all(|c| c.is_ascii_alphanumeric() || "-=[],./+*`".contains(c)) {
        n
    } else {
        format!("0x{k:02x}")
    }
}

/// The character a typed unit produces, if it's something TYPE can express on one line.
fn typed_char(k: u8, shift: bool) -> Option<char> {
    let name = tables().name_of.get(&k)?;
    let base = if k == 0x2C { ' ' } else if name.chars().count() == 1 { name.chars().next()? } else { return None };
    let c = if !shift {
        base
    } else if base.is_ascii_lowercase() {
        base.to_ascii_uppercase()
    } else {
        SHIFTED.iter().find(|(_, b)| *b == base)?.0
    };
    (!c.is_ascii_uppercase() || shift).then_some(c)
}

/// One typed character at `i`: ([10 02] 11 k 06 d 19 k 06 d [18 02]) -> (char, delay, length)
fn typed_unit(c: &[u8], i: usize) -> Option<(char, u8, usize)> {
    let shift = c.get(i..i + 2) == Some(&[0x10, 0x02]);
    let j = if shift { i + 2 } else { i };
    let u = c.get(j..j + 8)?;
    if u[0] != 0x11 || u[2] != 0x06 || u[4] != 0x19 || u[5] != u[1] || u[6] != 0x06 || u[7] != u[3] {
        return None;
    }
    let mut len = j + 8 - i;
    if shift {
        if c.get(j + 8..j + 10) != Some(&[0x18, 0x02]) {
            return None;
        }
        len += 2;
    }
    Some((typed_char(u[1], shift)?, u[3], len))
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Bytecode -> statements that assemble back to the same bytes (trailing zero padding is
/// dropped; unknown bytes become DB).
pub fn disassemble(code: &[u8]) -> String {
    let end = code.iter().rposition(|&b| b != 0).map_or(0, |p| p + 1);
    let c = &code[..end];
    let mut out: Vec<String> = Vec::new();
    let mut raw: Vec<u8> = Vec::new();
    let flush = |raw: &mut Vec<u8>, out: &mut Vec<String>| {
        if !raw.is_empty() {
            out.push(format!("DB {}", raw.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")));
            raw.clear();
        }
    };
    let mut i = 0;
    while i < c.len() {
        // runs of typed characters with the same delay -> TYPE "..."
        if let Some((ch, d, len)) = typed_unit(c, i) {
            let mut text = ch.to_string();
            let mut j = i + len;
            while let Some((ch2, d2, len2)) = typed_unit(c, j) {
                if d2 != d {
                    break;
                }
                text.push(ch2);
                j += len2;
            }
            flush(&mut raw, &mut out);
            out.push(if d == 15 { format!("TYPE {}", quote(&text)) } else { format!("TYPE {} {d}", quote(&text)) });
            i = j;
            continue;
        }
        let op = c[i];
        let a = |n: usize| c.get(i + n).copied();
        let stmt: Option<(String, usize)> = match op {
            0x06 => a(1).map(|n| (format!("SLEEP {n}"), 2)),
            0x0D => match (a(1), a(2)) {
                (Some(lo), Some(hi)) if u16::from_le_bytes([lo, hi]) >= 256 => {
                    Some((format!("SLEEP {}", u16::from_le_bytes([lo, hi])), 3))
                }
                _ => None,
            },
            _ => OPS.iter().find(|o| o.1 == op && o.2 != Kind::Sleep).and_then(|&(m, _, kind)| match kind {
                Kind::None => Some((m.to_string(), 1)),
                Kind::Mod => a(1).map(|v| (format!("{m} {}", mods_text(v)), 2)),
                Kind::Key => a(1).map(|v| (format!("{m} {}", key_text(v)), 2)),
                Kind::U8 => a(1).map(|v| (format!("{m} {v}"), 2)),
                Kind::Axis => match (a(1), a(2)) {
                    (Some(ax), Some(v)) => Some((format!("{m} {ax} {}", v as i8), 3)),
                    _ => None,
                },
                Kind::Rgb => match (a(1), a(2), a(3)) {
                    (Some(r), Some(g), Some(b)) => Some((format!("{m} #{r:02x}{g:02x}{b:02x}"), 4)),
                    _ => None,
                },
                Kind::Sleep => None,
            }),
        };
        match stmt {
            Some((s, len)) => {
                flush(&mut raw, &mut out);
                out.push(s);
                i += len;
            }
            None => {
                raw.push(op);
                i += 1;
            }
        }
    }
    flush(&mut raw, &mut out);
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// Expected bytes produced by sayo.py's assemble() for the same sources.
    #[test]
    fn matches_sayo_py() {
        for (src, want) in crate::script::tests_data::PY_CASES {
            assert_eq!(hex(&assemble(src).unwrap()), *want, "source: {src}");
        }
    }

    #[test]
    fn errors() {
        assert!(assemble("FOO").is_err());
        assert!(assemble("TYPE \"é\"").is_err());
        assert!(assemble("SLEEP 70000").is_err());
        assert!(assemble("LED_COL #fff").is_err());
        assert!(assemble("TYPE \"unterminated").is_err());
        assert!(assemble("PRESS_GK").is_err());
    }

    #[test]
    fn quotes_protect_separators() {
        let a = assemble("TYPE \"a;b # c\"").unwrap();
        assert_eq!(a, assemble("TYPE 'a;b # c'").unwrap());
        assert_eq!(disassemble(&a), "TYPE \"a;b # c\"\nEXIT");
    }

    /// Equal once zero padding is ignored, except that the assembler may add the EXIT
    /// that ends every script (a trailing END can't be told apart from padding).
    fn same_program(original: &[u8], back: &[u8]) -> bool {
        let (a, b) = (strip(original), strip(back));
        a == b || (b.len() == a.len() + 1 && b.starts_with(a) && b.ends_with(&[0xFF]))
    }

    fn strip(b: &[u8]) -> &[u8] {
        &b[..b.iter().rposition(|&x| x != 0).map_or(0, |p| p + 1)]
    }

    #[test]
    fn disassembly_roundtrips() {
        let srcs = [
            "TYPE \"Hello, World! \\\"quoted\\\" back\\\\slash ~`{}|<>?\"; PRESS_GK enter; RELEASE_GK enter",
            "LED_CTRL 2; LED_COL #ff0000; PRESS_GK 3; WAIT_IF_PRESS; RELEASE_GK 3; LED_CTRL 255",
            "PRESS_SK ctrl|shift; PRESS_GK 0x33; SLEEP 300; MO_XYZ 1 -5; TYPE \"slow\" 40; DB 05 02 77; END",
            "PRESS_GK 0x34; RELEASE_GK \\'; JMP_TO_SCRIPT 3",
        ];
        for s in srcs {
            let code = assemble(s).unwrap();
            let text = disassemble(&code);
            assert!(same_program(&code, &assemble(&text).unwrap()), "source: {s}\ndisassembly:\n{text}");
        }
        // arbitrary bytes, including truncated operands at the end
        for seed in 0u32..300 {
            let mut x = seed.wrapping_mul(2654435761);
            let code: Vec<u8> = (0..(seed % 40 + 1))
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    [0x11, 0x19, 0x06, 0x10, 0x18, 0x02, 0x04, 0xE1, 0x0D, 0x21, 0xFF, 0x00, 0x33, 0x34][(x % 14) as usize]
                })
                .collect();
            let text = disassemble(&code);
            assert!(same_program(&code, &assemble(&text).unwrap()), "bytes {code:02x?}\ndisassembly:\n{text}");
        }
    }
}

#[cfg(test)]
#[path = "script_py_cases.rs"]
mod tests_data;
