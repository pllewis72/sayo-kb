//! A simulated 2x3 pad that speaks the frame protocol: used by tests and `--demo`.
//! It mimics the behaviour observed on hardware: 6 keys, 16 text slots, 8 script slots of
//! 512 bytes, status 0x10 for missing indexes, and script writes in whole 4-byte words.

use crate::protocol::{checksum, Cmd, FRAME, PWD_LEN, RECORD, REPORT_ID};
use crate::transport::Transport;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
pub struct SimState {
    pub keys: Vec<Vec<u8>>,
    pub lights: Vec<Vec<u8>>,
    pub passwords: Vec<Vec<u8>>,
    pub scripts: Vec<Vec<u8>>,
    pub saves: usize,
}

impl SimState {
    /// Factory state of the real pad (headers copied from it).
    pub fn factory() -> Self {
        let sites = [(0x04e2u16, 0x04e2u16), (0x0c4e, 0x04e2), (0x13ba, 0x04e2), (0x04e2, 0x0c4e), (0x0c4e, 0x0c4e), (0x13ba, 0x0c4e)];
        let mut keys = Vec::new();
        let mut lights = Vec::new();
        for (k, (x, y)) in sites.iter().enumerate() {
            let mut h = vec![1, 0, 0, 0];
            h.extend_from_slice(&x.to_le_bytes());
            h.extend_from_slice(&y.to_le_bytes());
            h.extend_from_slice(&[8, 7, 8, 7, 0x64, 0, 0, 0]);
            h.resize(RECORD, 0);
            keys.push(crate::model::factory_key(&h, k));
            lights.push(crate::model::factory_light(&h));
        }
        SimState {
            keys,
            lights,
            passwords: vec![vec![0; PWD_LEN]; 16],
            scripts: vec![vec![0; 512]; 8],
            saves: 0,
        }
    }

    /// A more interesting state for screenshots and demos.
    pub fn demo() -> Self {
        let mut s = Self::factory();
        let set_key = |s: &mut SimState, k: usize, l: usize, b: [u8; 8]| {
            s.keys[k][16 + 8 * l..24 + 8 * l].copy_from_slice(&b)
        };
        set_key(&mut s, 0, 0, [0, 0, 0, 0, 0x08, 0x68, 0, 0]); // cmd+f13
        set_key(&mut s, 1, 0, [8, 0, 0, 0, 0, 0x28, 0, 0]); // text slot 0 + enter
        set_key(&mut s, 2, 0, [0x80, 0, 0, 0, 1, 0, 0, 0]); // to layer 1
        set_key(&mut s, 3, 0, [0, 0, 0, 0, 0x01, 0x06, 0, 0]); // ctrl+c
        set_key(&mut s, 4, 0, [0, 0, 0, 0, 0x01, 0x19, 0, 0]); // ctrl+v
        set_key(&mut s, 5, 0, [65, 0, 0, 0, 0, 0, 0, 0]); // script 1
        let colors = [[0x00, 0x99, 0xff], [0x00, 0xcc, 0x66], [0xff, 0x88, 0x00], [0x40; 3], [0x40; 3], [0xcc, 0x33, 0xff]];
        for (k, c) in colors.iter().enumerate() {
            s.lights[k][20..23].copy_from_slice(c);
            s.lights[k][17] = if k < 3 { 0 } else { 1 };
        }
        s.passwords[0][..14].copy_from_slice(b"me@example.com");
        let code = crate::script::assemble("TYPE \"Hello from the macropad!\"; PRESS_GK enter; RELEASE_GK enter").unwrap();
        s.scripts[1][..code.len()].copy_from_slice(&code);
        s
    }
}

pub struct SimTransport {
    pub state: Arc<Mutex<SimState>>,
    queue: VecDeque<Vec<u8>>,
}

impl SimTransport {
    pub fn new(state: SimState) -> Self {
        SimTransport { state: Arc::new(Mutex::new(state)), queue: VecDeque::new() }
    }

    fn reply(&mut self, cmd: u8, index: u8, status: u8, payload: &[u8]) {
        let mut f = vec![0u8; FRAME];
        f[0] = REPORT_ID;
        f[1] = 0x12;
        let w = (payload.len() as u16 + 4) | ((status as u16) << 10);
        f[4..6].copy_from_slice(&w.to_le_bytes());
        f[6] = cmd;
        f[7] = index;
        f[8..8 + payload.len()].copy_from_slice(payload);
        let c = checksum(&f);
        f[2..4].copy_from_slice(&c.to_le_bytes());
        self.queue.push_back(f);
    }

    fn handle(&mut self, f: &[u8; FRAME]) {
        let (cmd, index) = (f[6], f[7]);
        let len = (u16::from_le_bytes([f[4], f[5]]) & 0x3FF) as usize - 4;
        let payload = f[8..8 + len].to_vec();
        let i = index as usize;
        let mut st = self.state.lock().unwrap();
        let resp: Option<Vec<u8>> = match cmd {
            c if c == Cmd::Info as u8 => Some(vec![0x06, 0, 0x7a, 0]),
            c if c == Cmd::Name as u8 => {
                Some("SayoDevice 2x3 RGB (demo)".encode_utf16().flat_map(|u| u.to_le_bytes()).collect())
            }
            c if c == Cmd::Save as u8 => {
                st.saves += 1;
                Some(vec![])
            }
            c if c == Cmd::Key as u8 || c == Cmd::Light as u8 || c == Cmd::Password as u8 => {
                let table = match c {
                    0x10 => &mut st.keys,
                    0x11 => &mut st.lights,
                    _ => &mut st.passwords,
                };
                table.get_mut(i).map(|rec| {
                    if !payload.is_empty() {
                        let n = rec.len().min(payload.len());
                        rec[..n].copy_from_slice(&payload[..n]);
                    }
                    rec.clone()
                })
            }
            c if c == Cmd::Script as u8 => st.scripts.get_mut(i).map(|slot| {
                if payload.is_empty() {
                    return (slot.len() as u32).to_le_bytes().to_vec();
                }
                let addr = u32::from_le_bytes(payload[..4].try_into().unwrap()) as usize;
                let data = &payload[4..];
                let data = &data[..data.len() / 4 * 4]; // whole words only, like the real pad
                slot[addr..addr + data.len()].copy_from_slice(data);
                let mut out = (addr as u32).to_le_bytes().to_vec();
                out.extend_from_slice(&slot[addr..(addr + 52).min(slot.len())]);
                out
            }),
            _ => None,
        };
        drop(st);
        match resp {
            Some(p) => self.reply(cmd, index, 0, &p),
            None => self.reply(cmd, index, 0x10, &[]),
        }
    }
}

impl Transport for SimTransport {
    fn write(&mut self, frame: &[u8; FRAME]) -> io::Result<()> {
        assert!(
            ![0x05, 0x06, 0x0e, 0x18].contains(&frame[6]) && frame[0] == REPORT_ID,
            "forbidden frame sent: {frame:02x?}"
        );
        // an unsolicited frame first, to check that it's ignored
        self.queue.push_back({
            let mut u = vec![0u8; FRAME];
            u[0] = REPORT_ID;
            u
        });
        self.handle(frame);
        Ok(())
    }

    fn read(&mut self, _timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        Ok(self.queue.pop_front())
    }

    fn describe(&self) -> String {
        "simulated pad (demo)".into()
    }
}
