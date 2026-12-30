//! High-level device access (port of sayo.py's `Sayo` class). Every write is verified by
//! reading it back.

use crate::model::DeviceState;
use crate::protocol::{
    build, parse_reply, Cmd, DevError, FRAME, LAYERS, PWD_LEN, RECORD, SCRIPT_CHUNK,
};
use crate::transport::Transport;
use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, DevError>;

pub struct Sayo {
    t: Box<dyn Transport>,
    /// called with ">> hex" / "<< hex" for every frame when set
    pub trace: Option<Box<dyn FnMut(String) + Send>>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

impl Sayo {
    pub fn new(t: Box<dyn Transport>) -> Self {
        let mut s = Sayo { t, trace: None };
        // drain anything queued from before we connected
        while let Ok(Some(_)) = s.t.read(Duration::from_millis(20)) {}
        s
    }

    pub fn describe(&self) -> String {
        self.t.describe()
    }

    /// Send one command and wait for its reply. With `check`, a "no such index" status
    /// (0x10 with no payload) becomes `DevError::NoIndex`.
    pub fn exchange(&mut self, cmd: Cmd, index: u8, payload: &[u8], timeout: Duration, check: bool) -> Result<Vec<u8>> {
        let frame: [u8; FRAME] = build(cmd, index, payload);
        if let Some(tr) = self.trace.as_mut() {
            tr(format!(">> {}", hex(&frame)));
        }
        self.t.write(&frame)?;
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let Some(r) = self.t.read(left)? else { break };
            if let Some(tr) = self.trace.as_mut() {
                tr(format!("<< {}", hex(&r)));
            }
            match parse_reply(&r, cmd, index) {
                None => continue,
                Some(Err(e)) => return Err(e),
                Some(Ok(rep)) => {
                    // status 0x10 with no payload = index doesn't exist; other statuses
                    // (0, 2, 3, 0x11) appear on valid replies
                    if check && rep.status & 0x10 != 0 && rep.payload.is_empty() {
                        return Err(DevError::NoIndex { cmd, index, status: rep.status });
                    }
                    return Ok(rep.payload);
                }
            }
        }
        Err(DevError::NoReply { cmd, index })
    }

    fn ex(&mut self, cmd: Cmd, index: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.exchange(cmd, index, payload, Duration::from_secs(1), true)
    }

    pub fn read_record(&mut self, cmd: Cmd, index: u8, size: usize) -> Result<Vec<u8>> {
        let d = self.ex(cmd, index, &[])?;
        if d.len() < size {
            return Err(DevError::Invalid(format!(
                "short record ({} bytes) for cmd 0x{:02x} index {index}",
                d.len(),
                cmd as u8
            )));
        }
        Ok(d[..size].to_vec())
    }

    pub fn write_record(&mut self, cmd: Cmd, index: u8, rec: &[u8]) -> Result<()> {
        self.exchange(cmd, index, rec, Duration::from_secs(1), false)?;
        let back = self.read_record(cmd, index, rec.len())?;
        if back != rec {
            return Err(DevError::Mismatch(format!(
                "readback mismatch on cmd 0x{:02x} index {index}:\n  sent {}\n  got  {}",
                cmd as u8,
                hex(rec),
                hex(&back)
            )));
        }
        Ok(())
    }

    /// Count records of `cmd` until the device says the index doesn't exist.
    fn count(&mut self, limit: u8, mut probe: impl FnMut(&mut Self, u8) -> Result<()>) -> Result<u8> {
        for n in 0..limit {
            match probe(self, n) {
                Ok(()) => {}
                Err(DevError::NoIndex { .. }) => return Ok(n),
                Err(e) => return Err(e),
            }
        }
        Ok(limit)
    }

    pub fn count_keys(&mut self) -> Result<u8> {
        self.count(64, |s, n| s.read_record(Cmd::Key, n, RECORD).map(|_| ()))
    }

    pub fn passwords(&mut self) -> Result<Vec<[u8; PWD_LEN]>> {
        let mut out = Vec::new();
        for i in 0..64u8 {
            match self.read_record(Cmd::Password, i, PWD_LEN) {
                Ok(r) => out.push(r.try_into().unwrap()),
                Err(DevError::NoIndex { .. }) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    pub fn write_password(&mut self, slot: u8, rec: &[u8; PWD_LEN]) -> Result<()> {
        self.write_record(Cmd::Password, slot, rec)
    }

    pub fn script_size(&mut self, slot: u8) -> Result<usize> {
        let d = self.ex(Cmd::Script, slot, &[])?;
        if d.len() < 4 {
            return Err(DevError::Invalid(format!("bad script size reply for slot {slot}")));
        }
        Ok(u32::from_le_bytes(d[..4].try_into().unwrap()) as usize)
    }

    pub fn script_slots(&mut self) -> Result<u8> {
        self.count(64, |s, n| s.script_size(n).map(|_| ()))
    }

    pub fn read_script(&mut self, slot: u8, length: Option<usize>) -> Result<Vec<u8>> {
        let size = match length {
            Some(l) => l,
            None => self.script_size(slot)?,
        };
        let mut out = Vec::with_capacity(size);
        while out.len() < size {
            let addr = out.len() as u32;
            let d = self.ex(Cmd::Script, slot, &addr.to_le_bytes())?;
            if d.len() < 5 || u32::from_le_bytes(d[..4].try_into().unwrap()) != addr {
                return Err(DevError::Invalid(format!("bad script read reply at {addr}")));
            }
            out.extend_from_slice(&d[4..]);
        }
        out.truncate(size);
        Ok(out)
    }

    /// Writes go in whole 4-byte words (an unaligned tail byte gets dropped by the
    /// device), so the code is padded with 0x00 (END).
    pub fn write_script(&mut self, slot: u8, code: &[u8]) -> Result<()> {
        let size = self.script_size(slot)?;
        let mut code = code.to_vec();
        code.resize(code.len().div_ceil(4) * 4, 0);
        if code.len() > size {
            return Err(DevError::Invalid(format!(
                "script is {} bytes; the slot holds {size}",
                code.len()
            )));
        }
        for (i, chunk) in code.chunks(SCRIPT_CHUNK).enumerate() {
            let mut p = ((i * SCRIPT_CHUNK) as u32).to_le_bytes().to_vec();
            p.extend_from_slice(chunk);
            self.exchange(Cmd::Script, slot, &p, Duration::from_secs(1), false)?;
        }
        let back = self.read_script(slot, Some(code.len()))?;
        if back != code {
            return Err(DevError::Mismatch(format!(
                "script readback mismatch:\n  sent {}\n  got  {}",
                hex(&code),
                hex(&back)
            )));
        }
        Ok(())
    }

    /// Commit everything in RAM to flash (cmd 0x0d, payload 96 72).
    pub fn save(&mut self) -> Result<()> {
        self.exchange(Cmd::Save, 0, &[0x96, 0x72], Duration::from_secs(3), false).map(|_| ())
    }

    pub fn info(&mut self) -> Result<(u16, u16)> {
        let d = self.exchange(Cmd::Info, 0, &[], Duration::from_secs(1), false)?;
        if d.len() < 4 {
            return Ok((0, 0));
        }
        Ok((u16::from_le_bytes([d[0], d[1]]), u16::from_le_bytes([d[2], d[3]])))
    }

    pub fn name(&mut self) -> Result<String> {
        let d = self.exchange(Cmd::Name, 0, &[], Duration::from_secs(1), false)?;
        let units: Vec<u16> = d.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let s = String::from_utf16_lossy(&units);
        Ok(s.split('\0').next().unwrap_or("").to_string())
    }

    /// Read everything the app shows.
    pub fn read_all(&mut self) -> Result<DeviceState> {
        let (model, firmware) = self.info()?;
        let name = self.name().unwrap_or_default();
        let n = self.count_keys()?;
        let mut keys = Vec::new();
        let mut lights = Vec::new();
        for k in 0..n {
            keys.push(self.read_record(Cmd::Key, k, RECORD)?);
            lights.push(match self.read_record(Cmd::Light, k, RECORD) {
                Ok(r) => Some(r),
                Err(DevError::NoIndex { .. }) => None,
                Err(e) => return Err(e),
            });
        }
        let passwords = self.passwords()?;
        let mut scripts = Vec::new();
        for s in 0..self.script_slots()? {
            scripts.push(self.read_script(s, None)?);
        }
        Ok(DeviceState { desc: self.describe(), model, firmware, name, keys, lights, passwords, scripts })
    }
}

// key/light records: 16-byte header + 5 layers x 8 bytes
const _: () = assert!(16 + 8 * LAYERS == RECORD);
