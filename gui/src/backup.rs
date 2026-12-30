//! Backup files, in the same JSON format as `sayo.py backup` (either tool can restore the
//! other's files):
//! `{"device": "...", "keys": {"0": hex}, "lights": {...}, "passwords": {...}, "scripts": {...}}`
//! Scripts are stored with trailing zeros stripped.

use crate::model::DeviceState;
use crate::protocol::{PWD_LEN, RECORD};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err(format!("odd-length hex string ({} chars)", s.len()));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| format!("bad hex {:?}", &s[i..i + 2])))
        .collect()
}

pub fn strip_zeros(b: &[u8]) -> &[u8] {
    &b[..b.iter().rposition(|&x| x != 0).map_or(0, |p| p + 1)]
}

pub fn to_json(st: &DeviceState, description: &str) -> String {
    let table = |items: Vec<(usize, String)>| -> Value {
        Value::Object(items.into_iter().map(|(k, v)| (k.to_string(), Value::String(v))).collect::<Map<_, _>>())
    };
    let v = json!({
        "device": description,
        "keys": table(st.keys.iter().enumerate().map(|(k, r)| (k, hex(r))).collect()),
        "lights": table(st.lights.iter().enumerate().filter_map(|(k, r)| r.as_ref().map(|r| (k, hex(r)))).collect()),
        "passwords": table(st.passwords.iter().enumerate().map(|(k, r)| (k, hex(r))).collect()),
        "scripts": table(st.scripts.iter().enumerate().map(|(k, r)| (k, hex(strip_zeros(r)))).collect()),
    });
    serde_json::to_string_pretty(&v).unwrap()
}

/// What a backup file contains. Missing sections (older sayo.py backups had no slots) are
/// left untouched on restore.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Backup {
    pub keys: BTreeMap<u8, Vec<u8>>,
    pub lights: BTreeMap<u8, Vec<u8>>,
    pub passwords: Option<BTreeMap<u8, [u8; PWD_LEN]>>,
    pub scripts: Option<BTreeMap<u8, Vec<u8>>>,
}

fn section(v: &Value, name: &str) -> Result<Option<BTreeMap<u8, Vec<u8>>>, String> {
    let Some(obj) = v.get(name) else { return Ok(None) };
    let obj = obj.as_object().ok_or(format!("\"{name}\" isn't an object"))?;
    let mut out = BTreeMap::new();
    for (k, h) in obj {
        let idx: u8 = k.parse().map_err(|_| format!("bad index {k:?} in \"{name}\""))?;
        let h = h.as_str().ok_or(format!("\"{name}\".{k} isn't a string"))?;
        out.insert(idx, unhex(h).map_err(|e| format!("\"{name}\".{k}: {e}"))?);
    }
    Ok(Some(out))
}

pub fn parse(text: &str) -> Result<Backup, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not a valid backup file: {e}"))?;
    let mut b = Backup {
        keys: section(&v, "keys")?.unwrap_or_default(),
        lights: section(&v, "lights")?.unwrap_or_default(),
        ..Default::default()
    };
    for (name, map) in [("keys", &b.keys), ("lights", &b.lights)] {
        if let Some((k, r)) = map.iter().find(|(_, r)| r.len() != RECORD) {
            return Err(format!("\"{name}\".{k} is {} bytes, expected {RECORD}", r.len()));
        }
    }
    if let Some(p) = section(&v, "passwords")? {
        let mut out = BTreeMap::new();
        for (k, r) in p {
            let arr: [u8; PWD_LEN] = r.try_into().map_err(|_| format!("\"passwords\".{k} isn't {PWD_LEN} bytes"))?;
            out.insert(k, arr);
        }
        b.passwords = Some(out);
    }
    b.scripts = section(&v, "scripts")?;
    if b.keys.is_empty() && b.lights.is_empty() && b.passwords.is_none() && b.scripts.is_none() {
        return Err("the file has no keys, lights, passwords or scripts".into());
    }
    Ok(b)
}

/// A backup that resets the pad to factory settings, built from the pad's own headers.
pub fn factory(st: &DeviceState) -> Backup {
    use crate::model::{factory_key, factory_light};
    Backup {
        keys: st.keys.iter().enumerate().map(|(k, r)| (k as u8, factory_key(r, k))).collect(),
        lights: st
            .lights
            .iter()
            .enumerate()
            .filter_map(|(k, r)| r.as_ref().map(|r| (k as u8, factory_light(r))))
            .collect(),
        passwords: Some((0..st.passwords.len() as u8).map(|i| (i, [0; PWD_LEN])).collect()),
        scripts: Some((0..st.scripts.len() as u8).map(|i| (i, Vec::new())).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_sayo_py_factory_file() {
        let text = include_str!("../../sayo-factory.json");
        let b = parse(text).unwrap();
        assert_eq!(b.keys.len(), 6);
        assert_eq!(b.lights.len(), 6);
        assert_eq!(b.passwords.as_ref().unwrap().len(), 16);
        assert!(b.scripts.as_ref().unwrap().values().all(|s| s.is_empty()));
        assert_eq!(&b.keys[&2][16..24], &[0, 0, 0, 0, 0, 0x20, 0, 0]);
    }

    #[test]
    fn roundtrip_and_factory_matches_file() {
        let st = DeviceState {
            keys: parse(include_str!("../../sayo-factory.json")).unwrap().keys.into_values().collect(),
            lights: parse(include_str!("../../sayo-factory.json")).unwrap().lights.into_values().map(Some).collect(),
            passwords: vec![[0; PWD_LEN]; 16],
            scripts: vec![vec![0; 512]; 8],
            ..Default::default()
        };
        let b = parse(&to_json(&st, "test")).unwrap();
        assert_eq!(b, factory(&st), "factory() reproduces sayo-factory.json");
        assert!(parse("{}").is_err());
        assert!(parse("{\"keys\": {\"0\": \"abc\"}}").is_err());
    }
}
