//! SayoDevice "v2" config protocol: 64-byte frames with report id 0x21.
//!
//! ```text
//! [0]   0x21 report id
//! [1]   0x12 echo (replies: 0x12; unsolicited frames use 0x00)
//! [2:4] checksum u16 LE = sum of all 32 LE u16 words of the frame, with this field set to 0
//! [4:6] u16 LE: low 10 bits = payload_len + 4, high 6 bits = status
//! [6]   command   [7] index   [8:] payload
//! ```

use std::fmt;

pub const VID: u16 = 0x8089;
pub const FRAME: usize = 64;
pub const REPORT_ID: u8 = 0x21;
pub const ECHO: u8 = 0x12;
pub const RECORD: usize = 56;
pub const LAYERS: usize = 5;
pub const PWD_LEN: usize = 32;
pub const SCRIPT_CHUNK: usize = 52;

/// Every command this program can send.
///
/// Safety: device lock/unlock (0x05/0x06), reboot/recovery/bootloader (0x0e), the unknown
/// 0x18, and anything with report id 0x02 deliberately have no representation, so no code
/// path can ever send them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Cmd {
    Info = 0x00,
    Name = 0x01,
    Save = 0x0D,
    Key = 0x10,
    Light = 0x11,
    Password = 0x16,
    Script = 0x1A,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevError {
    /// Status 0x10 with no payload: the index doesn't exist (used to count keys and slots).
    NoIndex { cmd: Cmd, index: u8, status: u8 },
    NoReply { cmd: Cmd, index: u8 },
    BadChecksum { cmd: Cmd },
    Mismatch(String),
    /// Transport-level failure: the device is probably gone.
    Io(String),
    /// Couldn't find or open the device; the text explains what to do.
    Open(String),
    Invalid(String),
}

impl fmt::Display for DevError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DevError::NoIndex { cmd, index, status } => {
                write!(f, "cmd 0x{:02x} index {index}: status 0x{status:02x}", *cmd as u8)
            }
            DevError::NoReply { cmd, index } => {
                write!(f, "no reply to cmd 0x{:02x} index {index}", *cmd as u8)
            }
            DevError::BadChecksum { cmd } => write!(f, "bad checksum in reply to cmd 0x{:02x}", *cmd as u8),
            DevError::Mismatch(s) | DevError::Io(s) | DevError::Open(s) | DevError::Invalid(s) => {
                f.write_str(s)
            }
        }
    }
}

impl std::error::Error for DevError {}

impl From<std::io::Error> for DevError {
    fn from(e: std::io::Error) -> Self {
        DevError::Io(e.to_string())
    }
}

fn word(f: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([f[i], f[i + 1]])
}

/// Sum of the 32 little-endian u16 words, with the checksum field counted as 0.
/// Frames shorter than 64 bytes are treated as zero-padded.
pub fn checksum(frame: &[u8]) -> u16 {
    let mut f = [0u8; FRAME];
    let n = frame.len().min(FRAME);
    f[..n].copy_from_slice(&frame[..n]);
    f[2] = 0;
    f[3] = 0;
    (0..32).fold(0u16, |s, i| s.wrapping_add(word(&f, 2 * i)))
}

pub fn build(cmd: Cmd, index: u8, payload: &[u8]) -> [u8; FRAME] {
    assert!(payload.len() <= FRAME - 8, "payload too long");
    let mut f = [0u8; FRAME];
    f[0] = REPORT_ID;
    f[1] = ECHO;
    f[4..6].copy_from_slice(&(payload.len() as u16 + 4).to_le_bytes());
    f[6] = cmd as u8;
    f[7] = index;
    f[8..8 + payload.len()].copy_from_slice(payload);
    let c = checksum(&f);
    f[2..4].copy_from_slice(&c.to_le_bytes());
    f
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u8,
    pub payload: Vec<u8>,
}

/// Interpret a frame read from the device as the reply to (cmd, index).
/// `None` = not ours (unsolicited frame or a reply to something else); keep reading.
pub fn parse_reply(r: &[u8], cmd: Cmd, index: u8) -> Option<Result<Reply, DevError>> {
    if r.len() < 8 || r[0] != REPORT_ID || r[1] == 0x00 {
        return None;
    }
    if (r[6], r[7]) != (cmd as u8, index) {
        return None;
    }
    let w = word(r, 4);
    let (length, status) = ((w & 0x3FF) as usize, (w >> 10) as u8);
    if checksum(r) != word(r, 2) {
        return Some(Err(DevError::BadChecksum { cmd }));
    }
    let end = (8 + length.saturating_sub(4)).min(r.len());
    Some(Ok(Reply { status, payload: r[8..end].to_vec() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_matches_python() {
        // python3 -c "import sayo; print(sayo.build(0x10, 2).hex())"
        let f = build(Cmd::Key, 2, &[]);
        assert_eq!(&f[..8], &[0x21, 0x12, 0x35, 0x14, 0x04, 0x00, 0x10, 0x02]);
        let f = build(Cmd::Password, 3, b"abcd");
        assert_eq!(&f[..12], &[0x21, 0x12, 0x03, 0xdc, 0x08, 0x00, 0x16, 0x03, b'a', b'b', b'c', b'd']);
        let mut p = vec![0x34, 0, 0, 0];
        p.extend(0u8..52);
        let f = build(Cmd::Script, 1, &p);
        assert_eq!(&f[..8], &[0x21, 0x12, 0x35, 0xba, 0x3c, 0x00, 0x1a, 0x01]);
        assert_eq!(&f[8..], &p[..]);
    }

    #[test]
    fn parse_roundtrip_and_filtering() {
        let mut f = build(Cmd::Password, 3, b"abcd");
        assert_eq!(
            parse_reply(&f, Cmd::Password, 3).unwrap().unwrap(),
            Reply { status: 0, payload: b"abcd".to_vec() }
        );
        assert!(parse_reply(&f, Cmd::Password, 4).is_none());
        assert!(parse_reply(&f, Cmd::Key, 3).is_none());
        f[1] = 0; // unsolicited
        assert!(parse_reply(&f, Cmd::Password, 3).is_none());
        let mut g = build(Cmd::Password, 3, b"abcd");
        g[9] ^= 1;
        assert!(matches!(parse_reply(&g, Cmd::Password, 3), Some(Err(DevError::BadChecksum { .. }))));
    }
}
