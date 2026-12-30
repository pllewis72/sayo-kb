//! Moving 64-byte frames to and from the pad's config interface.
//!
//! * macOS (and Windows): hidapi, opened non-exclusively (`macos-shared-device`).
//! * Linux: hidraw if the kernel bound the interface, otherwise usbfs. The kernel's usbhid
//!   probe of interface 1 usually times out (~36 s after plugging in), leaving no hidraw node,
//!   so usbfs is the normal path. Same logic as `sayo.py`, which was tested on hardware.

use crate::protocol::{DevError, FRAME};
use std::io;
use std::time::Duration;

pub trait Transport: Send {
    fn write(&mut self, frame: &[u8; FRAME]) -> io::Result<()>;
    /// One frame, or `None` after `timeout` with nothing to read.
    fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>>;
    fn describe(&self) -> String;
}

pub fn open() -> Result<Box<dyn Transport>, DevError> {
    imp::open()
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::*;
    use crate::protocol::{REPORT_ID, VID};
    use hidapi::{HidApi, HidDevice};

    pub struct Hid {
        _api: HidApi,
        dev: HidDevice,
        desc: String,
    }

    pub fn open() -> Result<Box<dyn Transport>, DevError> {
        let api = HidApi::new().map_err(|e| DevError::Open(format!("hidapi init failed: {e}")))?;
        let infos: Vec<_> = api.device_list().filter(|d| d.vendor_id() == VID).collect();
        if infos.is_empty() {
            return Err(DevError::Open("No SayoDevice (USB vendor 8089) found. Is it plugged in?".into()));
        }
        // Prefer the 0xFF11 config collection, then interface 1, then any vendor page.
        let score = |d: &hidapi::DeviceInfo| {
            (d.usage_page() == 0xFF11, d.interface_number() == 1, d.usage_page() >= 0xFF00)
        };
        let best = *infos.iter().max_by_key(|d| score(d)).unwrap();
        if score(best) == (false, false, false) {
            let list: Vec<String> = infos
                .iter()
                .map(|d| {
                    format!(
                        "  {} usage_page=0x{:04x} interface={}",
                        d.path().to_string_lossy(),
                        d.usage_page(),
                        d.interface_number()
                    )
                })
                .collect();
            return Err(DevError::Open(format!(
                "Found a SayoDevice, but not its config interface:\n{}",
                list.join("\n")
            )));
        }
        let desc = format!("{} (hidapi)", best.path().to_string_lossy());
        let dev = best.open_device(&api).map_err(|e| {
            let s = e.to_string();
            if cfg!(target_os = "macos") {
                DevError::Open(format!(
                    "macOS refused to open the macropad ({s}).\n\n\
                     Its config interface also carries a keyboard, so macOS needs \
                     Input Monitoring permission:\nSystem Settings → Privacy & Security → \
                     Input Monitoring → enable this app (or the terminal you started it from), \
                     then quit and reopen it."
                ))
            } else {
                DevError::Open(format!("couldn't open the macropad: {s}"))
            }
        })?;
        Ok(Box::new(Hid { _api: api, dev, desc }))
    }

    impl Transport for Hid {
        fn write(&mut self, frame: &[u8; FRAME]) -> io::Result<()> {
            self.dev.write(frame).map(|_| ()).map_err(io::Error::other)
        }

        fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
            let mut buf = [0u8; FRAME + 1];
            let ms = timeout.as_millis().clamp(1, i32::MAX as u128) as i32;
            let n = self.dev.read_timeout(&mut buf, ms).map_err(io::Error::other)?;
            if n == 0 {
                return Ok(None);
            }
            let mut data = buf[..n].to_vec();
            if data[0] != REPORT_ID && n < FRAME {
                data.insert(0, REPORT_ID); // some backends strip the report id
            }
            Ok(Some(data))
        }

        fn describe(&self) -> String {
            self.desc.clone()
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use crate::protocol::VID;
    use std::ffi::CString;
    use std::fs;
    use std::path::{Path, PathBuf};

    const UDEV_HINT: &str = "Install a udev rule so your user may access it:\n\
        echo 'SUBSYSTEMS==\"usb\", ATTRS{idVendor}==\"8089\", MODE=\"0660\", TAG+=\"uaccess\"' \
        | sudo tee /etc/udev/rules.d/70-sayodevice.rules\n\
        sudo udevadm control --reload && sudo udevadm trigger\n\
        then unplug the pad, plug it back in and wait about 40 seconds.";

    fn read_attr(p: &Path) -> Option<String> {
        fs::read_to_string(p).ok().map(|s| s.trim().to_string())
    }

    fn sorted_glob(dir: &Path, prefix: &str) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix)))
            .collect();
        v.sort();
        v
    }

    /// endpoint addresses listed in sysfs as ep_XX directories
    fn endpoints(intf: &Path) -> Vec<u8> {
        sorted_glob(intf, "ep_")
            .iter()
            .filter_map(|p| u8::from_str_radix(&p.file_name()?.to_str()?[3..], 16).ok())
            .collect()
    }

    /// (sysfs device dir, config interface dir)
    fn find_device() -> Result<(PathBuf, PathBuf), DevError> {
        let vid = format!("{VID:04x}");
        for dev in sorted_glob(Path::new("/sys/bus/usb/devices"), "") {
            if read_attr(&dev.join("idVendor")).as_deref() != Some(vid.as_str()) {
                continue;
            }
            let name = dev.file_name().unwrap().to_string_lossy().to_string();
            for intf in sorted_glob(&dev, &format!("{name}:")) {
                if read_attr(&intf.join("bInterfaceClass")).as_deref() != Some("03") {
                    continue;
                }
                // the config interface has an OUT endpoint; the keyboard interface doesn't
                if endpoints(&intf).iter().any(|&e| e < 0x80) {
                    return Ok((dev, intf));
                }
            }
        }
        Err(DevError::Open("No SayoDevice (USB vendor 8089) with a config interface found. Is it plugged in?".into()))
    }

    fn open_fd(path: &str, flags: libc::c_int) -> Result<libc::c_int, DevError> {
        let c = CString::new(path).unwrap();
        let fd = unsafe { libc::open(c.as_ptr(), flags | libc::O_CLOEXEC) };
        if fd < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::PermissionDenied {
                return Err(DevError::Open(format!("Permission denied on {path}.\n{UDEV_HINT}")));
            }
            return Err(DevError::Open(format!("couldn't open {path}: {e}")));
        }
        Ok(fd)
    }

    pub fn open() -> Result<Box<dyn Transport>, DevError> {
        let (dev, intf) = find_device()?;
        // hidraw node, if the kernel managed to bind the interface
        let hidraw = sorted_glob(&intf, "").iter().flat_map(|hid| sorted_glob(&hid.join("hidraw"), "hidraw")).next();
        if let Some(raw) = hidraw {
            let path = format!("/dev/{}", raw.file_name().unwrap().to_string_lossy());
            let fd = open_fd(&path, libc::O_RDWR | libc::O_NONBLOCK)?;
            return Ok(Box::new(Hidraw { fd, desc: format!("{path} (hidraw)") }));
        }
        Usbfs::open(&dev, &intf).map(|t| Box::new(t) as Box<dyn Transport>)
    }

    fn poll_in(fd: libc::c_int, timeout: Duration) -> io::Result<bool> {
        let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let ms = timeout.as_millis().min(i32::MAX as u128) as libc::c_int;
        let r = unsafe { libc::poll(&mut p, 1, ms) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(r > 0)
    }

    struct Hidraw {
        fd: libc::c_int,
        desc: String,
    }

    impl Transport for Hidraw {
        fn write(&mut self, frame: &[u8; FRAME]) -> io::Result<()> {
            let n = unsafe { libc::write(self.fd, frame.as_ptr().cast(), FRAME) };
            if n < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
        }

        fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
            if !poll_in(self.fd, timeout)? {
                return Ok(None);
            }
            let mut buf = [0u8; FRAME];
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), FRAME) };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Some(buf[..n as usize].to_vec()))
        }

        fn describe(&self) -> String {
            self.desc.clone()
        }
    }

    impl Drop for Hidraw {
        fn drop(&mut self) {
            unsafe { libc::close(self.fd) };
        }
    }

    // linux/usbdevice_fs.h
    #[repr(C)]
    struct BulkTransfer {
        ep: libc::c_uint,
        len: libc::c_uint,
        timeout: libc::c_uint,
        data: *mut libc::c_void,
    }

    const fn ioc(dir: u64, nr: u64, size: usize) -> u64 {
        (dir << 30) | ((size as u64) << 16) | ((b'U' as u64) << 8) | nr
    }
    const USBDEVFS_BULK: u64 = ioc(3, 2, std::mem::size_of::<BulkTransfer>());
    const USBDEVFS_CLAIMINTERFACE: u64 = ioc(2, 15, std::mem::size_of::<libc::c_uint>());
    const USBDEVFS_RELEASEINTERFACE: u64 = ioc(2, 16, std::mem::size_of::<libc::c_uint>());

    struct Usbfs {
        fd: libc::c_int,
        iface: libc::c_uint,
        ep_in: u8,
        ep_out: u8,
        desc: String,
    }

    impl Usbfs {
        fn open(dev: &Path, intf: &Path) -> Result<Self, DevError> {
            let num = |name: &str| -> Result<u32, DevError> {
                read_attr(&dev.join(name))
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| DevError::Open(format!("can't read {name} of {}", dev.display())))
            };
            let path = format!("/dev/bus/usb/{:03}/{:03}", num("busnum")?, num("devnum")?);
            let fd = open_fd(&path, libc::O_RDWR)?;
            let iface = read_attr(&intf.join("bInterfaceNumber"))
                .and_then(|s| u32::from_str_radix(&s, 16).ok())
                .unwrap_or(1);
            let eps = endpoints(intf);
            let ep_out = eps.iter().copied().find(|&e| e < 0x80).unwrap_or(0x03);
            let ep_in = eps.iter().copied().find(|&e| e >= 0x80).unwrap_or(0x82);
            let r = unsafe { libc::ioctl(fd, USBDEVFS_CLAIMINTERFACE as _, &iface) };
            if r < 0 {
                let e = io::Error::last_os_error();
                unsafe { libc::close(fd) };
                return Err(DevError::Open(format!(
                    "couldn't claim interface {iface} of {path}: {e}\n\
                     If the pad was just plugged in, wait about 40 seconds and try again."
                )));
            }
            Ok(Usbfs { fd, iface, ep_in, ep_out, desc: format!("{path} interface {iface} (usbfs)") })
        }

        fn xfer(&mut self, ep: u8, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
            let mut req = BulkTransfer {
                ep: ep as libc::c_uint,
                len: buf.len() as libc::c_uint,
                timeout: timeout.as_millis().clamp(1, u32::MAX as u128) as libc::c_uint,
                data: buf.as_mut_ptr().cast(),
            };
            let n = unsafe { libc::ioctl(self.fd, USBDEVFS_BULK as _, &mut req) };
            if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
        }
    }

    impl Transport for Usbfs {
        fn write(&mut self, frame: &[u8; FRAME]) -> io::Result<()> {
            let mut buf = *frame;
            self.xfer(self.ep_out, &mut buf, Duration::from_secs(1)).map(|_| ())
        }

        fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
            let mut buf = [0u8; FRAME];
            match self.xfer(self.ep_in, &mut buf, timeout) {
                Ok(n) => Ok(Some(buf[..n].to_vec())),
                Err(e) if matches!(e.raw_os_error(), Some(libc::ETIMEDOUT) | Some(libc::ETIME)) => Ok(None),
                Err(e) => Err(e),
            }
        }

        fn describe(&self) -> String {
            self.desc.clone()
        }
    }

    impl Drop for Usbfs {
        fn drop(&mut self) {
            unsafe {
                libc::ioctl(self.fd, USBDEVFS_RELEASEINTERFACE as _, &self.iface);
                libc::close(self.fd);
            }
        }
    }
}
