//! A background thread that owns the device. The UI sends jobs (closures over a
//! `Session`); each job's result and a fresh copy of the state come back as an `Update`.
//!
//! All writes go to the pad's RAM and are verified by readback; `save` commits to flash.

use crate::backup::{strip_zeros, Backup};
use crate::device::Sayo;
use crate::model::{layer_range, DeviceState, KeyAction, Light};
use crate::protocol::{Cmd, DevError, PWD_LEN};
use std::sync::mpsc::{channel, Receiver, Sender};

pub struct Session {
    dev: Option<Sayo>,
    pub state: Option<DeviceState>,
    /// something was written since the last save to flash
    pub dirty: bool,
    demo: bool,
    debug: bool,
}

pub type JobResult = Result<String, String>;
type Job = Box<dyn FnOnce(&mut Session) -> JobResult + Send>;

pub struct Update {
    pub label: String,
    pub result: JobResult,
    pub state: Option<DeviceState>,
    pub dirty: bool,
    pub connected: bool,
}

/// Validate text for a text slot: 4-32 printable ASCII characters (device limit).
pub fn check_text(text: &str) -> Result<(), String> {
    if !(4..=PWD_LEN).contains(&text.len()) || !text.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) {
        return Err(format!("Text must be 4-{PWD_LEN} plain ASCII characters (device limit)."));
    }
    Ok(())
}

impl Session {
    fn err(&mut self, e: DevError) -> String {
        if matches!(e, DevError::Io(_)) {
            // the transport failed: the pad was probably unplugged
            self.dev = None;
            self.state = None;
            return format!("Lost the connection to the pad ({e}). Plug it back in and press Connect.");
        }
        e.to_string()
    }

    fn dev(&mut self) -> Result<&mut Sayo, String> {
        self.dev.as_mut().ok_or_else(|| "Not connected.".to_string())
    }

    fn st(&mut self) -> Result<&mut DeviceState, String> {
        self.state.as_mut().ok_or_else(|| "Not connected.".to_string())
    }

    /// Run a device operation, turning transport failures into a disconnect.
    fn with_dev<T>(&mut self, f: impl FnOnce(&mut Sayo) -> Result<T, DevError>) -> Result<T, String> {
        let r = f(self.dev()?);
        r.map_err(|e| self.err(e))
    }

    pub fn connect(&mut self) -> JobResult {
        self.dev = None;
        self.state = None;
        let t = if self.demo {
            Box::new(crate::sim::SimTransport::new(crate::sim::SimState::demo())) as Box<dyn crate::transport::Transport>
        } else {
            crate::transport::open().map_err(|e| e.to_string())?
        };
        let mut d = Sayo::new(t);
        if self.debug {
            d.trace = Some(Box::new(|s| eprintln!("{s}")));
        }
        self.dev = Some(d);
        let st = self.with_dev(|d| d.read_all())?;
        let msg = format!("Connected to {} ({} keys) via {}", st.name, st.keys.len(), st.desc);
        self.state = Some(st);
        self.dirty = false;
        Ok(msg)
    }

    pub fn reload(&mut self) -> JobResult {
        let st = self.with_dev(|d| d.read_all())?;
        self.state = Some(st);
        Ok("Reloaded everything from the pad.".into())
    }

    fn write_key_record(&mut self, key: usize, rec: Vec<u8>) -> Result<(), String> {
        self.with_dev(|d| d.write_record(Cmd::Key, key as u8, &rec))?;
        self.st()?.keys[key] = rec;
        self.dirty = true;
        Ok(())
    }

    pub fn set_key_action(&mut self, key: usize, layer: usize, action: KeyAction) -> JobResult {
        let mut rec = self.st()?.keys.get(key).cloned().ok_or("no such key")?;
        action.apply(&mut rec[layer_range(layer)]);
        self.write_key_record(key, rec)?;
        let st = self.st()?;
        Ok(format!("Key {key}, layer {layer}: {}", action.describe(&st.passwords)))
    }

    pub fn set_light(&mut self, keys: Vec<usize>, layer: usize, light: Light) -> JobResult {
        for &key in &keys {
            let mut rec = self.st()?.lights.get(key).cloned().flatten().ok_or(format!("key {key} has no light"))?;
            light.apply(&mut rec[layer_range(layer)]);
            self.with_dev(|d| d.write_record(Cmd::Light, key as u8, &rec))?;
            self.st()?.lights[key] = Some(rec);
            self.dirty = true;
        }
        let which = if keys.len() == 1 { format!("key {}", keys[0]) } else { "all keys".into() };
        Ok(format!(
            "Light of {which}, layer {layer}: #{:02x}{:02x}{:02x}, {}, {}",
            light.rgb[0],
            light.rgb[1],
            light.rgb[2],
            crate::model::effect_name(light.effect),
            crate::model::trigger_name(light.trigger)
        ))
    }

    pub fn write_password(&mut self, slot: u8, text: &str) -> JobResult {
        if !text.is_empty() {
            check_text(text)?;
        }
        let mut rec = [0u8; PWD_LEN];
        rec[..text.len()].copy_from_slice(text.as_bytes());
        self.with_dev(|d| d.write_password(slot, &rec))?;
        *self.st()?.passwords.get_mut(slot as usize).ok_or("no such slot")? = rec;
        self.dirty = true;
        Ok(if text.is_empty() { format!("Text slot {slot} cleared.") } else { format!("Text slot {slot} = {text:?}") })
    }

    /// Make a key type `text` (like `sayo.py set-text`): reuse a slot that already holds
    /// the text, else the first empty one, unless a slot is given.
    pub fn set_text_key(&mut self, key: usize, layer: usize, text: String, slot: Option<u8>, after: u8, interval: u8) -> JobResult {
        check_text(&text)?;
        let st = self.st()?;
        let texts: Vec<String> = st.passwords.iter().map(|p| crate::model::password_text(p)).collect();
        let slot = match slot {
            Some(s) => s,
            None => texts
                .iter()
                .position(|t| *t == text)
                .or_else(|| texts.iter().position(|t| t.is_empty()))
                .ok_or("All text slots are in use; pick one explicitly.")? as u8,
        };
        if texts.get(slot as usize).map(String::as_str) != Some(text.as_str()) {
            self.write_password(slot, &text)?;
        }
        self.set_key_action(key, layer, KeyAction::Text { slot, after, interval, lock_case: 0 })
    }

    pub fn write_script(&mut self, slot: u8, code: Vec<u8>) -> JobResult {
        let old = self.st()?.scripts.get(slot as usize).cloned().ok_or("no such script slot")?;
        // overwrite any leftover bytes of a longer old script with zeros
        let mut padded = code.clone();
        padded.resize(code.len().max(strip_zeros(&old).len()), 0);
        self.with_dev(|d| d.write_script(slot, &padded))?;
        let st = self.st()?;
        let s = &mut st.scripts[slot as usize];
        let n = padded.len().div_ceil(4) * 4;
        let len = s.len();
        s[..n.min(len)].fill(0);
        s[..padded.len()].copy_from_slice(&padded);
        self.dirty = true;
        Ok(format!("Script slot {slot}: wrote {} bytes.", code.len()))
    }

    pub fn clear_script(&mut self, slot: u8) -> JobResult {
        let size = self.st()?.scripts.get(slot as usize).map(Vec::len).ok_or("no such script slot")?;
        self.with_dev(|d| d.write_script(slot, &vec![0; size]))?;
        self.st()?.scripts[slot as usize].fill(0);
        self.dirty = true;
        Ok(format!("Script slot {slot} cleared."))
    }

    /// Write everything in `b` that differs from the pad (like `sayo.py restore`).
    pub fn apply_backup(&mut self, b: &Backup, save: bool) -> JobResult {
        let mut changed = Vec::new();
        for (cmd, map, name) in [(Cmd::Key, &b.keys, "key"), (Cmd::Light, &b.lights, "light")] {
            for (&k, rec) in map {
                let cur = {
                    let st = self.st()?;
                    match cmd {
                        Cmd::Key => st.keys.get(k as usize).cloned(),
                        _ => st.lights.get(k as usize).cloned().flatten(),
                    }
                };
                let Some(cur) = cur else { continue };
                if cur != *rec {
                    self.with_dev(|d| d.write_record(cmd, k, rec))?;
                    let st = self.st()?;
                    match cmd {
                        Cmd::Key => st.keys[k as usize] = rec.clone(),
                        _ => st.lights[k as usize] = Some(rec.clone()),
                    }
                    self.dirty = true;
                    changed.push(format!("{name} {k}"));
                }
            }
        }
        if let Some(pw) = &b.passwords {
            for (&k, rec) in pw {
                if self.st()?.passwords.get(k as usize).is_some_and(|c| c != rec) {
                    self.with_dev(|d| d.write_password(k, rec))?;
                    self.st()?.passwords[k as usize] = *rec;
                    self.dirty = true;
                    changed.push(format!("text slot {k}"));
                }
            }
        }
        if let Some(sc) = &b.scripts {
            for (&k, code) in sc {
                let Some(cur) = self.st()?.scripts.get(k as usize).cloned() else { continue };
                if strip_zeros(&cur) != strip_zeros(code) {
                    let mut full = code.clone();
                    full.resize(cur.len(), 0);
                    self.with_dev(|d| d.write_script(k, &full))?;
                    self.st()?.scripts[k as usize] = full;
                    self.dirty = true;
                    changed.push(format!("script slot {k}"));
                }
            }
        }
        let mut msg = if changed.is_empty() {
            "Nothing to change: the pad already matches.".to_string()
        } else {
            format!("Restored {}.", changed.join(", "))
        };
        if b.passwords.is_none() && b.scripts.is_none() {
            msg += " (This backup has no text or script slots; those were left as they are.)";
        }
        if save {
            msg += " ";
            msg += &self.save()?;
        }
        Ok(msg)
    }

    pub fn save(&mut self) -> JobResult {
        self.with_dev(|d| d.save())?;
        self.dirty = false;
        Ok("Saved to flash: the settings now survive unplugging.".into())
    }
}

pub struct Worker {
    tx: Sender<(String, Job)>,
    rx: Receiver<Update>,
    pub pending: usize,
}

impl Worker {
    pub fn spawn(ctx: Option<eframe::egui::Context>, demo: bool, debug: bool) -> Self {
        let (tx, jobs) = channel::<(String, Job)>();
        let (out, rx) = channel();
        std::thread::spawn(move || {
            let mut s = Session { dev: None, state: None, dirty: false, demo, debug };
            for (label, job) in jobs {
                let result = job(&mut s);
                let u = Update {
                    label,
                    result,
                    state: s.state.clone(),
                    dirty: s.dirty,
                    connected: s.dev.is_some() && s.state.is_some(),
                };
                if out.send(u).is_err() {
                    break;
                }
                if let Some(c) = &ctx {
                    c.request_repaint();
                }
            }
        });
        Worker { tx, rx, pending: 0 }
    }

    pub fn run(&mut self, label: impl Into<String>, job: impl FnOnce(&mut Session) -> JobResult + Send + 'static) {
        if self.tx.send((label.into(), Box::new(job))).is_ok() {
            self.pending += 1;
        }
    }

    pub fn poll(&mut self) -> Vec<Update> {
        let v: Vec<Update> = self.rx.try_iter().collect();
        self.pending = self.pending.saturating_sub(v.len());
        v
    }

    /// Block until all queued jobs finish (for tests and --probe).
    pub fn wait(&mut self) -> Vec<Update> {
        let mut v = Vec::new();
        while self.pending > 0 {
            match self.rx.recv() {
                Ok(u) => {
                    self.pending -= 1;
                    v.push(u)
                }
                Err(_) => break,
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::password_text;

    fn session() -> Worker {
        let mut w = Worker::spawn(None, true, false);
        w.run("connect", |s| s.connect());
        let u = w.wait();
        assert!(u[0].result.is_ok(), "{:?}", u[0].result);
        w
    }

    fn last(w: &mut Worker) -> Update {
        w.wait().pop().unwrap()
    }

    #[test]
    fn edits_are_written_and_verified() {
        let mut w = session();
        w.run("key", |s| s.set_key_action(0, 1, KeyAction::Key { mods: 0x08, key: 0x69 }));
        let u = last(&mut w);
        assert!(u.result.is_ok() && u.dirty);
        assert_eq!(u.state.unwrap().key_action(0, 1), KeyAction::Key { mods: 0x08, key: 0x69 });

        w.run("text", |s| s.set_text_key(3, 0, "hello there".into(), None, 0x28, 0));
        let st = last(&mut w).state.unwrap();
        let KeyAction::Text { slot, after, .. } = st.key_action(3, 0) else { panic!() };
        assert_eq!((password_text(&st.passwords[slot as usize]).as_str(), after), ("hello there", 0x28));
        assert_eq!(slot, 1, "slot 0 holds demo text, so the first empty slot is 1");

        w.run("bad text", |s| s.set_text_key(3, 0, "abc".into(), None, 0, 0));
        assert!(last(&mut w).result.is_err());

        w.run("light", |s| {
            let mut l = s.state.as_ref().unwrap().light(2, 0).unwrap();
            l.rgb = [1, 2, 3];
            s.set_light(vec![0, 1, 2, 3, 4, 5], 0, l)
        });
        let st = last(&mut w).state.unwrap();
        assert!((0..6).all(|k| st.light(k, 0).unwrap().rgb == [1, 2, 3]));

        // a long script, then a short one: leftover bytes must be cleared
        let long = crate::script::assemble("TYPE \"a fairly long piece of text here\"").unwrap();
        w.run("script", move |s| s.write_script(4, long));
        let short = crate::script::assemble("TYPE \"x\"").unwrap();
        w.run("script", {
            let short = short.clone();
            move |s| s.write_script(4, short)
        });
        let st = last(&mut w).state.unwrap();
        assert_eq!(strip_zeros(&st.scripts[4]), &short[..]);
        // and the state we keep matches what the pad really holds
        w.run("reload", |s| s.reload());
        let fresh = last(&mut w).state.unwrap();
        assert_eq!(fresh.scripts, st.scripts);
        assert_eq!(fresh.keys, st.keys);
        assert_eq!(fresh.lights, st.lights);

        w.run("save", |s| s.save());
        assert!(!last(&mut w).dirty);
    }

    #[test]
    fn factory_reset_and_backup_restore() {
        let mut w = session();
        w.run("snapshot", |s| Ok(crate::backup::to_json(s.state.as_ref().unwrap(), "t")));
        let before = last(&mut w).result.unwrap();
        w.run("factory", |s| {
            let b = crate::backup::factory(s.state.as_ref().unwrap());
            s.apply_backup(&b, true)
        });
        let u = last(&mut w);
        assert!(u.result.as_ref().unwrap().contains("Saved"), "{:?}", u.result);
        let st = u.state.unwrap();
        for k in 0..6 {
            assert_eq!(st.key_action(k, 0), KeyAction::Key { mods: 0, key: 0x1E + k as u8 });
            assert_eq!(st.light(k, 0).unwrap().rgb, [0x40; 3]);
        }
        assert!(st.passwords.iter().all(|p| p == &[0; PWD_LEN]));
        assert!(st.scripts.iter().all(|s| s.iter().all(|&b| b == 0)));
        // restoring the earlier backup brings the demo state back exactly
        let b = crate::backup::parse(&before).unwrap();
        w.run("restore", move |s| s.apply_backup(&b, false));
        w.run("snapshot", |s| Ok(crate::backup::to_json(s.state.as_ref().unwrap(), "t")));
        assert_eq!(last(&mut w).result.unwrap(), before);
    }
}
