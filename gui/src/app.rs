//! The egui interface.

use crate::backup::{self, Backup};
use crate::keys::{self, combo_name, mod_label};
use crate::model::{
    effect_name, mode_name, password_text, trigger_name, DeviceState, KeyAction, Light, EFFECTS,
    TRIGGERS,
};
use crate::protocol::{LAYERS, PWD_LEN};
use crate::script;
use crate::worker::{check_text, Worker};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Id, Layout, Modal, RichText, ScrollArea, Stroke, Ui,
    Vec2, ViewportCommand,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Keys,
    Text,
    Scripts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActionKind {
    Shortcut,
    Text,
    Layer,
    Script,
    Raw,
}

impl ActionKind {
    const ALL: [(ActionKind, &'static str); 5] = [
        (ActionKind::Shortcut, "Key or shortcut"),
        (ActionKind::Text, "Type text"),
        (ActionKind::Layer, "Switch layer"),
        (ActionKind::Script, "Run script"),
        (ActionKind::Raw, "Other (raw bytes)"),
    ];
    fn label(self) -> &'static str {
        Self::ALL.iter().find(|x| x.0 == self).unwrap().1
    }
}

/// (key, layer, key record, light record, text slots) an editor was loaded from
type Snapshot = (usize, usize, Vec<u8>, Option<Vec<u8>>, Vec<[u8; PWD_LEN]>);
type SessionJob = Box<dyn FnOnce(&mut crate::worker::Session) -> crate::worker::JobResult + Send>;

/// Editing buffers for the selected key + layer.
struct KeyEditor {
    loaded: Option<Snapshot>,
    kind: ActionKind,
    mods: u8,
    key: u8,
    text: String,
    text_slot: Option<u8>,
    after: u8,
    interval: u8,
    target_layer: u8,
    script_slot: u8,
    script_args: [u8; 4],
    raw_mode: u8,
    raw_params: [u8; 4],
    light: Option<Light>,
    light_all: bool,
}

impl Default for KeyEditor {
    fn default() -> Self {
        KeyEditor {
            loaded: None,
            kind: ActionKind::Shortcut,
            mods: 0,
            key: 0,
            text: String::new(),
            text_slot: None,
            after: 0,
            interval: 0,
            target_layer: 0,
            script_slot: 0,
            script_args: [0; 4],
            raw_mode: 0,
            raw_params: [0; 4],
            light: None,
            light_all: false,
        }
    }
}

impl KeyEditor {
    fn load(&mut self, st: &DeviceState, key: usize, layer: usize) {
        let light_all = self.light_all;
        *self = KeyEditor { light_all, ..Default::default() };
        let rec = &st.keys[key][crate::model::layer_range(layer)];
        let a = KeyAction::decode(rec);
        let (mode, params) = a.encode();
        self.raw_mode = mode;
        self.raw_params = params;
        match a {
            KeyAction::Key { mods, key } => {
                self.kind = ActionKind::Shortcut;
                self.mods = mods;
                self.key = key;
            }
            KeyAction::Text { slot, after, interval, .. } => {
                self.kind = ActionKind::Text;
                self.text = st.passwords.get(slot as usize).map(|p| password_text(p)).unwrap_or_default();
                self.text_slot = Some(slot);
                self.after = after;
                self.interval = interval;
            }
            KeyAction::FnLayer(l) => {
                self.kind = ActionKind::Layer;
                self.target_layer = l;
            }
            KeyAction::Script { slot, args } => {
                self.kind = ActionKind::Script;
                self.script_slot = slot;
                self.script_args = args;
            }
            KeyAction::Other { .. } => self.kind = ActionKind::Raw,
        }
        self.light = st.light(key, layer);
        self.loaded = Some((key, layer, st.keys[key].clone(), st.lights[key].clone(), st.passwords.clone()));
    }

    fn is_stale(&self, st: &DeviceState, key: usize, layer: usize) -> bool {
        match &self.loaded {
            Some((k, l, rec, light, pw)) => {
                *k != key || *l != layer || st.keys.get(key) != Some(rec) || st.lights.get(key) != Some(light) || st.passwords != *pw
            }
            None => true,
        }
    }
}

enum Confirm {
    Restore { backup: Backup, path: String, save: bool },
    Factory { save: bool },
    ClearText(u8),
    ClearScript(u8),
    Quit,
}

#[derive(PartialEq)]
enum LogKind {
    Info,
    Error,
}

pub struct Options {
    pub demo: bool,
    pub debug: bool,
    pub screenshot: Option<PathBuf>,
    pub tab: Tab,
    pub key: usize,
}

pub struct App {
    worker: Worker,
    state: Option<DeviceState>,
    connected: bool,
    dirty: bool,
    log: Vec<(LogKind, String)>,
    error: Option<String>,
    tab: Tab,
    layer: usize,
    key: usize,
    ed: KeyEditor,
    text_bufs: Vec<String>,
    text_loaded: Vec<[u8; PWD_LEN]>,
    script_sel: usize,
    script_src: String,
    script_loaded: Option<(usize, Vec<u8>)>,
    confirm: Option<Confirm>,
    allow_close: bool,
    demo: bool,
    screenshot: Option<(PathBuf, u32, Arc<AtomicBool>)>,
}

/// readable text colour on a background
fn text_on(bg: Color32) -> Color32 {
    let l = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
    if l > 140.0 { Color32::BLACK } else { Color32::WHITE }
}

fn rgb_hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn hex_bytes(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

fn users_text(users: &[(usize, usize)]) -> String {
    if users.is_empty() {
        return "not used by any key".into();
    }
    let v: Vec<String> = users.iter().map(|(k, l)| format!("key {k} (layer {l})")).collect();
    format!("used by {}", v.join(", "))
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: Options) -> Self {
        let mut worker = Worker::spawn(Some(cc.egui_ctx.clone()), opts.demo, opts.debug);
        worker.run("Connect", |s| s.connect());
        cc.egui_ctx.set_zoom_factor(1.0);
        App {
            worker,
            state: None,
            connected: false,
            dirty: false,
            log: vec![(LogKind::Info, if opts.demo { "Demo mode: using a simulated pad.".into() } else { "Looking for the macropad…".into() })],
            error: None,
            tab: opts.tab,
            layer: 0,
            key: opts.key,
            ed: KeyEditor::default(),
            text_bufs: Vec::new(),
            text_loaded: Vec::new(),
            script_sel: opts.key,
            script_src: String::new(),
            script_loaded: None,
            confirm: None,
            allow_close: false,
            demo: opts.demo,
            screenshot: opts.screenshot.map(|p| (p, 0, Arc::new(AtomicBool::new(false)))),
        }
    }

    fn busy(&self) -> bool {
        self.worker.pending > 0
    }

    fn poll_worker(&mut self) {
        for u in self.worker.poll() {
            match u.result {
                Ok(msg) => self.log.push((LogKind::Info, msg)),
                Err(e) => {
                    self.log.push((LogKind::Error, format!("{}: {e}", u.label)));
                    if u.label == "Connect" || !u.connected {
                        self.error = Some(e);
                    }
                }
            }
            self.state = u.state;
            self.dirty = u.dirty;
            self.connected = u.connected;
        }
        if self.log.len() > 200 {
            self.log.drain(..self.log.len() - 200);
        }
    }

    // ------------------------------------------------------------------ top bar

    fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("Sayo Pad");
            ui.separator();
            match (&self.state, self.connected) {
                (Some(st), true) => {
                    ui.label(RichText::new("●").color(Color32::from_rgb(0x2e, 0xb8, 0x5c)));
                    ui.label(&st.name)
                        .on_hover_text(format!("model 0x{:04x}, firmware 0x{:04x}\n{}", st.model, st.firmware, st.desc));
                }
                _ => {
                    ui.label(RichText::new("●").color(Color32::GRAY));
                    ui.label(if self.busy() { "Connecting…" } else { "Not connected" });
                }
            }
            if self.busy() {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let on = self.connected && !self.busy();
                let save = egui::Button::new(if self.dirty { "💾 Save to flash" } else { "Saved" })
                    .fill(if self.dirty { Color32::from_rgb(0xd9, 0x7a, 0x00) } else { Color32::TRANSPARENT });
                if ui
                    .add_enabled(on && self.dirty, save)
                    .on_hover_text("Changes are written to the pad's memory right away, but are lost when it's unplugged until you save them to flash.")
                    .clicked()
                {
                    self.worker.run("Save", |s| s.save());
                }
                if self.dirty {
                    ui.label(RichText::new("Unsaved changes").color(Color32::from_rgb(0xd9, 0x7a, 0x00)));
                }
                ui.separator();
                ui.menu_button("More ▾", |ui| {
                    if ui.add_enabled(on, egui::Button::new("Back up to file…")).clicked() {
                        self.backup_to_file();
                        ui.close();
                    }
                    if ui.add_enabled(on, egui::Button::new("Restore from file…")).clicked() {
                        self.restore_from_file();
                        ui.close();
                    }
                    ui.separator();
                    if ui.add_enabled(on, egui::Button::new("Reload from pad")).clicked() {
                        self.worker.run("Reload", |s| s.reload());
                        ui.close();
                    }
                    if ui.add_enabled(!self.busy(), egui::Button::new("Reconnect")).clicked() {
                        self.worker.run("Connect", |s| s.connect());
                        ui.close();
                    }
                    ui.separator();
                    if ui.add_enabled(on, egui::Button::new("Reset to factory settings…")).clicked() {
                        self.confirm = Some(Confirm::Factory { save: true });
                        ui.close();
                    }
                });
                if !self.connected && !self.busy() && ui.button("Connect").clicked() {
                    self.worker.run("Connect", |s| s.connect());
                }
            });
        });
    }

    fn backup_to_file(&mut self) {
        let Some(st) = &self.state else { return };
        let name = format!("sayo-backup-{}.json", chrono_like_date());
        if let Some(path) = rfd::FileDialog::new().set_file_name(&name).add_filter("JSON", &["json"]).save_file() {
            let text = backup::to_json(st, &st.desc);
            match std::fs::write(&path, text) {
                Ok(()) => self.log.push((LogKind::Info, format!("Backed up to {}", path.display()))),
                Err(e) => self.log.push((LogKind::Error, format!("Couldn't write {}: {e}", path.display()))),
            }
        }
    }

    fn restore_from_file(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() else { return };
        match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| backup::parse(&t)) {
            Ok(backup) => self.confirm = Some(Confirm::Restore { backup, path: path.display().to_string(), save: true }),
            Err(e) => self.error = Some(format!("Couldn't read {}:\n{e}", path.display())),
        }
    }

    // ------------------------------------------------------------------ keys tab

    fn keys_tab(&mut self, ui: &mut Ui, st: &DeviceState) {
        ui.horizontal(|ui| {
            ui.label("Layer:");
            for l in 0..LAYERS {
                let label = if l == 0 { "0 (normal)".to_string() } else { l.to_string() };
                ui.selectable_value(&mut self.layer, l, label);
            }
            ui.label(RichText::new("ⓘ").weak()).on_hover_text(
                "Each key can do something different on each of 5 layers. Layer 0 is the normal one; \
                 a key set to \"Switch layer\" moves to another.",
            );
        });
        ui.add_space(8.0);
        ui.columns(2, |cols| {
            self.key_grid(&mut cols[0], st);
            ScrollArea::vertical().id_salt("editor").show(&mut cols[1], |ui| {
                self.key_editor(ui, st);
            });
        });
    }

    fn key_grid(&mut self, ui: &mut Ui, st: &DeviceState) {
        let n = st.keys.len();
        let cols = 3;
        let w = ((ui.available_width() - 16.0 - 8.0 * (cols as f32 - 1.0)) / cols as f32).clamp(90.0, 180.0).floor();
        let size = Vec2::new(w, 96.0);
        // roughly how many 15-pt characters fit on a button
        let max_chars = ((w - 16.0) / 8.0) as usize;
        egui::Grid::new("keys").spacing([8.0, 8.0]).show(ui, |ui| {
            for k in 0..n {
                let light = st.light(k, self.layer);
                let action = st.key_action(k, self.layer);
                let (bg, lit_when) = match light {
                    Some(l) if l.trigger == 0 => (Color32::from_rgb(l.rgb[0], l.rgb[1], l.rgb[2]), "always lit"),
                    Some(l) => (
                        Color32::from_rgb(l.rgb[0], l.rgb[1], l.rgb[2]).gamma_multiply(0.35),
                        if l.trigger == 1 { "lit while pressed" } else { "lit on release" },
                    ),
                    None => (ui.visuals().faint_bg_color, ""),
                };
                let opaque = Color32::from_rgb(bg.r(), bg.g(), bg.b());
                let fg = text_on(opaque);
                let label = key_label(&[
                    (format!("Key {k}\n"), 11.0, fg.gamma_multiply(0.8)),
                    (format!("{}\n", shorten(&action.describe(&st.passwords), max_chars)), 15.0, fg),
                    (lit_when.to_string(), 11.0, fg.gamma_multiply(0.8)),
                ]);
                let selected = self.key == k;
                let btn = egui::Button::new(label)
                    .fill(opaque)
                    .corner_radius(CornerRadius::same(10))
                    .stroke(if selected { Stroke::new(3.0, ui.visuals().selection.stroke.color) } else { Stroke::new(1.0, Color32::from_gray(90)) });
                if ui.add_sized(size, btn).on_hover_text(action.describe(&st.passwords)).clicked() {
                    self.key = k;
                }
                if k % cols == cols - 1 {
                    ui.end_row();
                }
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new("The grid matches the pad: keys 0-2 on top, 3-5 below. Click a key to edit it.").weak());
    }

    fn key_editor(&mut self, ui: &mut Ui, st: &DeviceState) {
        let (key, layer) = (self.key.min(st.keys.len().saturating_sub(1)), self.layer);
        self.key = key;
        if self.ed.is_stale(st, key, layer) {
            self.ed.load(st, key, layer);
        }
        let busy = self.busy();
        ui.heading(format!("Key {key} · layer {layer}"));
        ui.label(RichText::new(format!("Now: {}", st.key_action(key, layer).describe(&st.passwords))).weak());
        ui.add_space(6.0);

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("What the key does").strong());
            egui::ComboBox::from_id_salt("kind").selected_text(self.ed.kind.label()).show_ui(ui, |ui| {
                for (k, name) in ActionKind::ALL {
                    ui.selectable_value(&mut self.ed.kind, k, name);
                }
            });
            ui.add_space(4.0);
            let mut apply: Option<SessionJob> = None;
            match self.ed.kind {
                ActionKind::Shortcut => {
                    ui.horizontal_wrapped(|ui| {
                        for bit in [0x01u8, 0x02, 0x04, 0x08] {
                            let mut on = self.ed.mods & bit != 0;
                            if ui.checkbox(&mut on, mod_label(bit)).changed() {
                                self.ed.mods ^= bit;
                            }
                        }
                    });
                    ui.collapsing("Right-hand modifiers", |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for bit in [0x10u8, 0x20, 0x40, 0x80] {
                                let mut on = self.ed.mods & bit != 0;
                                if ui.checkbox(&mut on, mod_label(bit)).changed() {
                                    self.ed.mods ^= bit;
                                }
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Key:");
                        key_combo(ui, "key", &mut self.ed.key, "(none)");
                    });
                    ui.label(format!("Sends: {}", combo_name(self.ed.mods, self.ed.key)));
                    ui.label(RichText::new("Tip: F13-F24 aren't on normal keyboards, so they're good for triggering actions in other apps.").weak().small());
                    let (mods, k) = (self.ed.mods, self.ed.key);
                    if ui.add_enabled(!busy, egui::Button::new("Apply")).clicked() {
                        apply = Some(Box::new(move |s| s.set_key_action(key, layer, KeyAction::Key { mods, key: k })));
                    }
                }
                ActionKind::Text => {
                    ui.label("Text to type (4-32 plain ASCII characters):");
                    ui.add(egui::TextEdit::singleline(&mut self.ed.text).char_limit(PWD_LEN).desired_width(f32::INFINITY));
                    let valid = check_text(&self.ed.text);
                    if let Err(e) = &valid {
                        ui.label(RichText::new(e).color(ui.visuals().warn_fg_color).small());
                    }
                    ui.horizontal(|ui| {
                        ui.label("Then press:");
                        egui::ComboBox::from_id_salt("after")
                            .selected_text(match self.ed.after {
                                0 => "nothing".to_string(),
                                k => keys::key_name(k),
                            })
                            .show_ui(ui, |ui| {
                                for (v, n) in [(0u8, "nothing"), (0x28, "enter"), (0x2B, "tab"), (0x2C, "space")] {
                                    ui.selectable_value(&mut self.ed.after, v, n);
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Delay between characters:");
                        ui.add(egui::DragValue::new(&mut self.ed.interval).range(0..=255));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Store in text slot:");
                        egui::ComboBox::from_id_salt("slot")
                            .selected_text(match self.ed.text_slot {
                                None => "automatic".to_string(),
                                Some(s) => s.to_string(),
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.ed.text_slot, None, "automatic");
                                for (i, p) in st.passwords.iter().enumerate() {
                                    let t = password_text(p);
                                    let label = if t.is_empty() { format!("{i}: (empty)") } else { format!("{i}: {t}") };
                                    ui.selectable_value(&mut self.ed.text_slot, Some(i as u8), label);
                                }
                            });
                    });
                    if let Some(s) = self.ed.text_slot {
                        let others: Vec<_> = st.slot_users(false, s).into_iter().filter(|u| *u != (key, layer)).collect();
                        if !others.is_empty() && password_text(&st.passwords[s as usize]) != self.ed.text {
                            ui.label(RichText::new(format!("Changing slot {s} also changes what {} type.", users_text(&others).trim_start_matches("used by "))).color(ui.visuals().warn_fg_color).small());
                        }
                    }
                    let (text, slot, after, interval) = (self.ed.text.clone(), self.ed.text_slot, self.ed.after, self.ed.interval);
                    if ui.add_enabled(!busy && valid.is_ok(), egui::Button::new("Apply")).clicked() {
                        apply = Some(Box::new(move |s| s.set_text_key(key, layer, text, slot, after, interval)));
                    }
                }
                ActionKind::Layer => {
                    ui.horizontal(|ui| {
                        ui.label("Switch to layer:");
                        for l in 0..LAYERS as u8 {
                            ui.selectable_value(&mut self.ed.target_layer, l, l.to_string());
                        }
                    });
                    ui.label(RichText::new("Remember to give the target layer a key that switches back.").weak().small());
                    let t = self.ed.target_layer;
                    if ui.add_enabled(!busy, egui::Button::new("Apply")).clicked() {
                        apply = Some(Box::new(move |s| s.set_key_action(key, layer, KeyAction::FnLayer(t))));
                    }
                }
                ActionKind::Script => {
                    ui.horizontal(|ui| {
                        ui.label("Script slot:");
                        egui::ComboBox::from_id_salt("sslot").selected_text(self.ed.script_slot.to_string()).show_ui(ui, |ui| {
                            for (i, code) in st.scripts.iter().enumerate() {
                                let n = backup::strip_zeros(code).len();
                                let label = if n == 0 { format!("{i}: (empty)") } else { format!("{i}: {n} bytes") };
                                ui.selectable_value(&mut self.ed.script_slot, i as u8, label);
                            }
                        });
                        if ui.small_button("Edit scripts…").clicked() {
                            self.tab = Tab::Scripts;
                            self.script_sel = self.ed.script_slot as usize;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Arguments:");
                        for a in self.ed.script_args.iter_mut() {
                            ui.add(egui::DragValue::new(a).range(0..=255));
                        }
                    });
                    ui.label(RichText::new("Not yet confirmed on hardware: the app assumes mode 64 + slot runs a script.").color(ui.visuals().warn_fg_color).small());
                    let (slot, args) = (self.ed.script_slot, self.ed.script_args);
                    if ui.add_enabled(!busy, egui::Button::new("Apply")).clicked() {
                        apply = Some(Box::new(move |s| s.set_key_action(key, layer, KeyAction::Script { slot, args })));
                    }
                }
                ActionKind::Raw => {
                    ui.label(RichText::new("For modes the app has no editor for (mouse, media, …). Bytes are hex.").weak().small());
                    ui.horizontal(|ui| {
                        ui.label("Mode:");
                        ui.add(egui::DragValue::new(&mut self.ed.raw_mode).hexadecimal(2, false, true));
                        ui.label(RichText::new(mode_name(self.ed.raw_mode)).weak());
                    });
                    ui.horizontal(|ui| {
                        ui.label("Params:");
                        for p in self.ed.raw_params.iter_mut() {
                            ui.add(egui::DragValue::new(p).hexadecimal(2, false, true));
                        }
                    });
                    let mut l = [0u8; 8];
                    l[0] = self.ed.raw_mode;
                    l[4..].copy_from_slice(&self.ed.raw_params);
                    let a = KeyAction::decode(&l);
                    ui.label(format!("Means: {}", a.describe(&st.passwords)));
                    if ui.add_enabled(!busy, egui::Button::new("Apply")).clicked() {
                        apply = Some(Box::new(move |s| s.set_key_action(key, layer, a)));
                    }
                }
            }
            if let Some(job) = apply {
                self.worker.run(format!("Key {key}"), job);
            }
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Light").strong());
            let Some(light) = self.ed.light.as_mut() else {
                ui.label("This key has no light.");
                return;
            };
            ui.horizontal(|ui| {
                ui.label("Colour:");
                ui.color_edit_button_srgb(&mut light.rgb);
                ui.label(RichText::new(rgb_hex(light.rgb)).monospace());
            });
            ui.horizontal(|ui| {
                ui.label("Lit:");
                egui::ComboBox::from_id_salt("trigger").selected_text(trigger_name(light.trigger)).show_ui(ui, |ui| {
                    for (v, n) in TRIGGERS {
                        ui.selectable_value(&mut light.trigger, v, n);
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label("Effect:");
                egui::ComboBox::from_id_salt("effect").selected_text(effect_name(light.effect)).show_ui(ui, |ui| {
                    for (v, n) in EFFECTS {
                        ui.selectable_value(&mut light.effect, v, n);
                    }
                });
            });
            ui.checkbox(&mut self.ed.light_all, "Apply to all keys (this layer)");
            let l = *light;
            let keys: Vec<usize> = if self.ed.light_all { (0..st.keys.len()).filter(|&k| st.lights[k].is_some()).collect() } else { vec![key] };
            if ui.add_enabled(!busy, egui::Button::new("Apply light")).clicked() {
                self.worker.run("Light", move |s| s.set_light(keys, layer, l));
            }
        });
    }

    // ------------------------------------------------------------------ text slots tab

    fn text_tab(&mut self, ui: &mut Ui, st: &DeviceState) {
        if self.text_loaded != st.passwords {
            self.text_bufs = st.passwords.iter().map(|p| password_text(p)).collect();
            self.text_loaded = st.passwords.clone();
        }
        ui.label("Text slots hold text a key can type. A key stores only the slot number, so several keys can share a slot.");
        ui.add_space(6.0);
        let busy = self.busy();
        ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("texts").striped(true).num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.strong("Slot");
                ui.strong("Text");
                ui.strong("Keys");
                ui.label("");
                ui.end_row();
                for i in 0..st.passwords.len() {
                    let cur = password_text(&st.passwords[i]);
                    ui.label(i.to_string());
                    ui.add_sized([280.0, 22.0], egui::TextEdit::singleline(&mut self.text_bufs[i]).char_limit(PWD_LEN).hint_text("(empty)"));
                    let users = st.slot_users(false, i as u8);
                    ui.label(RichText::new(users_text(&users)).weak());
                    ui.horizontal(|ui| {
                        let buf = self.text_bufs[i].clone();
                        let changed = buf != cur;
                        let valid = buf.is_empty() || check_text(&buf).is_ok();
                        if ui
                            .add_enabled(!busy && changed && valid && !buf.is_empty(), egui::Button::new("Write"))
                            .on_disabled_hover_text(if valid { "Unchanged" } else { "4-32 plain ASCII characters" })
                            .clicked()
                        {
                            let slot = i as u8;
                            self.worker.run(format!("Text slot {i}"), move |s| s.write_password(slot, &buf));
                        }
                        if ui.add_enabled(!busy && !cur.is_empty(), egui::Button::new("Clear")).clicked() {
                            if users.is_empty() {
                                let slot = i as u8;
                                self.worker.run(format!("Text slot {i}"), move |s| s.write_password(slot, ""));
                            } else {
                                self.confirm = Some(Confirm::ClearText(i as u8));
                            }
                        }
                        if changed && ui.small_button("Undo").clicked() {
                            self.text_bufs[i] = cur.clone();
                        }
                    });
                    ui.end_row();
                }
            });
        });
    }

    // ------------------------------------------------------------------ scripts tab

    fn scripts_tab(&mut self, ui: &mut Ui, st: &DeviceState) {
        let sel = self.script_sel.min(st.scripts.len().saturating_sub(1));
        self.script_sel = sel;
        if self.script_loaded.as_ref() != Some(&(sel, st.scripts[sel].clone())) {
            self.script_src = script::disassemble(&st.scripts[sel]);
            self.script_loaded = Some((sel, st.scripts[sel].clone()));
        }
        let busy = self.busy();
        egui::Panel::left("script_list").resizable(false).exact_size(180.0).show(ui, |ui| {
            ui.strong("Script slots");
            ui.add_space(4.0);
            for (i, code) in st.scripts.iter().enumerate() {
                let n = backup::strip_zeros(code).len();
                let users = st.slot_users(true, i as u8);
                let label = format!(
                    "{i}: {}{}",
                    if n == 0 { "empty".to_string() } else { format!("{n} bytes") },
                    if users.is_empty() { "" } else { " ⌨" }
                );
                if ui.selectable_label(sel == i, label).on_hover_text(users_text(&users)).clicked() {
                    self.script_sel = i;
                }
            }
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(format!("Script slot {sel}"));
                ui.label(RichText::new(users_text(&st.slot_users(true, sel as u8))).weak());
            });
            ui.label(RichText::new("Scripts run on the pad itself. Statements are separated by new lines or ;").weak());
            let assembled = script::assemble(&self.script_src);
            let size = st.scripts[sel].len();
            ui.add(
                egui::TextEdit::multiline(&mut self.script_src)
                    .code_editor()
                    .desired_rows(12)
                    .desired_width(f32::INFINITY)
                    .hint_text("TYPE \"Hello!\"\nPRESS_GK enter\nRELEASE_GK enter"),
            );
            match &assembled {
                Ok(code) if code.len() <= size => {
                    ui.label(RichText::new(format!("✓ {} of {size} bytes: {}", code.len(), shorten(&hex_bytes(code), 120))).monospace().small());
                }
                Ok(code) => {
                    ui.label(RichText::new(format!("Too long: {} bytes, the slot holds {size}.", code.len())).color(ui.visuals().error_fg_color));
                }
                Err(e) => {
                    ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
                }
            }
            ui.horizontal(|ui| {
                let unchanged = matches!(&assembled, Ok(c) if backup::strip_zeros(c) == backup::strip_zeros(&st.scripts[sel])
                    || (c.as_slice() == [0xFF] && backup::strip_zeros(&st.scripts[sel]).is_empty()));
                let ok = matches!(&assembled, Ok(c) if c.len() <= size) && !unchanged;
                if ui.add_enabled(!busy && ok, egui::Button::new(format!("Write to slot {sel}"))).clicked() {
                    let code = assembled.clone().unwrap();
                    let slot = sel as u8;
                    self.worker.run(format!("Script slot {sel}"), move |s| s.write_script(slot, code));
                }
                if ui.button("Revert").on_hover_text("Show what's in the slot now").clicked() {
                    self.script_loaded = None;
                }
                let empty = backup::strip_zeros(&st.scripts[sel]).is_empty();
                if ui.add_enabled(!busy && !empty, egui::Button::new("Clear slot")).clicked() {
                    self.confirm = Some(Confirm::ClearScript(sel as u8));
                }
            });
            ui.label(
                RichText::new("Note: script slots seem to keep their contents across unplugging even without Save.")
                    .small()
                    .weak(),
            );
            ui.add_space(6.0);
            ui.collapsing("Statement reference", |ui| {
                ui.label(RichText::new(script::HELP).monospace().small());
            });
        });
    }

    // ------------------------------------------------------------------ dialogs

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(e) = self.error.clone() {
            let r = Modal::new(Id::unique("error")).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.heading("Problem");
                ui.add_space(4.0);
                ui.label(e);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Try again").clicked() {
                        self.error = None;
                        self.worker.run("Connect", |s| s.connect());
                    }
                    if ui.button("Close").clicked() {
                        self.error = None;
                    }
                });
            });
            if r.should_close() {
                self.error = None;
            }
        }
        let Some(c) = self.confirm.take() else { return };
        let mut keep = true;
        let mut next: Option<Confirm> = None;
        Modal::new(Id::unique("confirm")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            match c {
                Confirm::Restore { ref backup, ref path, mut save } => {
                    ui.heading("Restore backup?");
                    ui.label(format!("Write the settings from\n{path}\nto the pad? Only things that differ are written."));
                    if backup.passwords.is_none() {
                        ui.label(RichText::new("This backup has no text or script slots; they'll be left as they are.").weak());
                    }
                    ui.checkbox(&mut save, "Save to flash afterwards");
                    ui.horizontal(|ui| {
                        if ui.button("Restore").clicked() {
                            let b = backup.clone();
                            self.worker.run("Restore", move |s| s.apply_backup(&b, save));
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                    if keep {
                        next = Some(Confirm::Restore { backup: backup.clone(), path: path.clone(), save });
                    }
                }
                Confirm::Factory { mut save } => {
                    ui.heading("Reset to factory settings?");
                    ui.label("Keys 0-5 will type 1-6 again, all lights go back to grey while pressed, and all text and script slots are emptied.");
                    ui.label(RichText::new("Tip: back up first (More ▾ → Back up to file…) if you might want your setup back.").weak());
                    ui.checkbox(&mut save, "Save to flash afterwards");
                    ui.horizontal(|ui| {
                        if ui.button("Reset").clicked() {
                            if let Some(st) = &self.state {
                                let b = backup::factory(st);
                                self.worker.run("Factory reset", move |s| s.apply_backup(&b, save));
                            }
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                    if keep {
                        next = Some(Confirm::Factory { save });
                    }
                }
                Confirm::ClearText(slot) | Confirm::ClearScript(slot) => {
                    let script = matches!(c, Confirm::ClearScript(_));
                    let what = if script { "script" } else { "text" };
                    let users = self.state.as_ref().map(|s| s.slot_users(script, slot)).unwrap_or_default();
                    ui.heading(format!("Clear {what} slot {slot}?"));
                    if !users.is_empty() {
                        ui.label(format!(
                            "It's {}. Those keys will do nothing until you give them a new job.",
                            users_text(&users)
                        ));
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Clear").clicked() {
                            if script {
                                self.worker.run(format!("Script slot {slot}"), move |s| s.clear_script(slot));
                            } else {
                                self.worker.run(format!("Text slot {slot}"), move |s| s.write_password(slot, ""));
                            }
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                    if keep {
                        next = Some(c);
                    }
                }
                Confirm::Quit => {
                    ui.heading("Save before quitting?");
                    ui.label("Your changes are in the pad's memory but not saved to flash, so they'll be lost when it's unplugged.");
                    ui.horizontal(|ui| {
                        if ui.button("Save and quit").clicked() {
                            self.worker.run("Save", |s| s.save());
                            self.worker.wait();
                            self.allow_close = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                            keep = false;
                        }
                        if ui.button("Quit without saving").clicked() {
                            self.allow_close = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                            keep = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                    if keep {
                        next = Some(Confirm::Quit);
                    }
                }
            }
        });
        self.confirm = next;
    }

    fn screenshot_step(&mut self, ctx: &egui::Context) {
        let ready = self.state.is_some() && !self.busy();
        let Some((path, frames, done)) = &mut self.screenshot else { return };
        if done.load(Ordering::SeqCst) {
            self.allow_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if ready {
            *frames += 1;
        }
        ctx.request_repaint();
        if *frames == 10 {
            let (path, done, ctx2) = (path.clone(), done.clone(), ctx.clone());
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                if let Err(e) = save_png(&path, &img) {
                    eprintln!("screenshot failed: {e}");
                }
                done.store(true, Ordering::SeqCst);
                ctx2.request_repaint();
            })));
        }
    }
}

fn shorten(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>()) }
}

/// A multi-line, centred button label with a size and colour per line.
fn key_label(lines: &[(String, f32, Color32)]) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob { halign: Align::Center, ..Default::default() };
    for (text, size, color) in lines {
        job.append(
            text,
            0.0,
            egui::TextFormat { font_id: egui::FontId::proportional(*size), color: *color, ..Default::default() },
        );
    }
    job
}

fn key_combo(ui: &mut Ui, id: &str, value: &mut u8, none: &str) {
    let text = if *value == 0 { none.to_string() } else { keys::key_name(*value) };
    egui::ComboBox::from_id_salt(id).selected_text(text).height(320.0).show_ui(ui, |ui| {
        ui.selectable_value(value, 0, none);
        for (name, u) in &keys::tables().ordered {
            ui.selectable_value(value, *u, name.as_str());
        }
    });
}

fn save_png(path: &std::path::Path, img: &egui::ColorImage) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), img.resolution()[0] as u32, img.resolution()[1] as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    let data: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
    w.write_image_data(&data).map_err(|e| e.to_string())
}

/// yyyy-mm-dd without pulling in a date crate
fn chrono_like_date() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = (secs / 86400) as i64;
    // civil-from-days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_worker();

        if ctx.input(|i| i.viewport().close_requested()) && self.dirty && !self.allow_close && !self.demo {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(Confirm::Quit);
        }

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("log").resizable(true).default_size(90.0).show(ui, |ui| {
            ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                for (kind, msg) in &self.log {
                    let t = RichText::new(msg).small();
                    ui.label(if *kind == LogKind::Error { t.color(ui.visuals().error_fg_color) } else { t.weak() });
                }
            });
        });
        egui::CentralPanel::default().show(ui, |ui| {
            let Some(st) = self.state.clone() else {
                ui.centered_and_justified(|ui| {
                    if self.busy() {
                        ui.label("Reading the pad…");
                    } else {
                        ui.label("No macropad connected. Plug it in and press Connect.");
                    }
                });
                return;
            };
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Keys, RichText::new("Keys & lights").size(15.0));
                ui.selectable_value(&mut self.tab, Tab::Text, RichText::new("Text slots").size(15.0));
                ui.selectable_value(&mut self.tab, Tab::Scripts, RichText::new("Scripts").size(15.0));
            });
            ui.separator();
            match self.tab {
                Tab::Keys => self.keys_tab(ui, &st),
                Tab::Text => self.text_tab(ui, &st),
                Tab::Scripts => self.scripts_tab(ui, &st),
            }
        });
        self.dialogs(&ctx);
        self.screenshot_step(&ctx);
    }
}
