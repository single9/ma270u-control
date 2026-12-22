//! Send and receive DDC/CI packets directly over `/dev/i2c-*`, without `ddcutil`.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use i2cdev::core::{I2CMessage, I2CTransfer};
use i2cdev::linux::{LinuxI2CBus, LinuxI2CMessage};

use crate::i18n::{tf, tr};

const DDC_ADDR: u16 = 0x37;
const EDID_ADDR: u16 = 0x50;
const EDID_HEADER: [u8; 8] = [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];
const RETRIES: u64 = 8;

/// The monitor's reply to a read.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Reply {
    Value(u16),
    Unsupported,
}

fn checksum(seed: u8, bytes: &[u8]) -> u8 {
    bytes.iter().fold(seed, |acc, b| acc ^ b)
}

fn packet<const N: usize>(payload: [u8; N]) -> Vec<u8> {
    // The DDC/CI length field has only 7 bits; the payload here is at most 4 bytes
    let mut packet = vec![0x51, 0x80 | N as u8];
    packet.extend(payload);
    packet.push(checksum(0x6E, &packet));
    packet
}

/// Parse a read reply; noise, empty replies and bad checksums return `None` for the caller to retry.
fn parse_reply(code: u8, reply: &[u8; 11]) -> Option<Reply> {
    let [0x6E, 0x88, 0x02, result, replied_code, _, _, _, hi, lo, sum] = *reply else {
        return None;
    };
    let (_, body) = reply.split_last()?;
    if replied_code != code || checksum(0x50, body) != sum {
        return None;
    }
    match result {
        0 => Some(Reply::Value(u16::from_be_bytes([hi, lo]))),
        1 => Some(Reply::Unsupported),
        _ => None,
    }
}

/// Extract the monitor name from the EDID descriptor blocks.
fn edid_name(edid: &[u8]) -> Option<String> {
    if !edid.starts_with(&EDID_HEADER) {
        return None;
    }
    edid.get(54..126)?
        .chunks(18)
        .find_map(|block| block.strip_prefix(&[0, 0, 0, 0xFC, 0]))
        .map(|name| String::from_utf8_lossy(name).trim().to_string())
}

/// Interface for reading and writing VCP codes, replaced by a fake in tests.
pub trait VcpBus {
    /// Read a VCP code.
    fn get(&mut self, code: u8) -> io::Result<Reply>;
    /// Write a VCP code.
    fn set(&mut self, code: u8, value: u16) -> io::Result<()>;
}

impl VcpBus for Bus {
    fn get(&mut self, code: u8) -> io::Result<Reply> {
        Bus::get(self, code)
    }

    fn set(&mut self, code: u8, value: u16) -> io::Result<()> {
        Bus::set(self, code, value)
    }
}

/// DDC/CI channel to one monitor.
pub struct Bus {
    i2c: LinuxI2CBus,
    /// Another open file of the same device, used only for locking
    lock: File,
}

impl Bus {
    fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            i2c: LinuxI2CBus::new(path)?,
            lock: File::open(path)?,
        })
    }

    fn send(&mut self, addr: u16, data: &[u8]) -> io::Result<()> {
        let message = LinuxI2CMessage::write(data).with_address(addr);
        self.i2c.transfer(&mut [message])?;
        Ok(())
    }

    fn receive(&mut self, addr: u16, buf: &mut [u8]) -> io::Result<()> {
        let message = LinuxI2CMessage::read(buf).with_address(addr);
        self.i2c.transfer(&mut [message])?;
        Ok(())
    }

    /// Lock the bus to avoid interleaving with other DDC programs (including `ddcutil`).
    fn locked<T>(&mut self, action: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
        self.lock.lock()?;
        let result = action(self);
        self.lock.unlock()?;
        result
    }

    fn request(&mut self, code: u8, delay: Duration) -> io::Result<Option<Reply>> {
        let mut buf = [0; 11];
        self.send(DDC_ADDR, &packet([0x01, code]))?;
        sleep(delay);
        self.receive(DDC_ADDR, &mut buf)?;
        Ok(parse_reply(code, &buf))
    }

    /// Read a VCP code, retrying automatically on noise.
    pub fn get(&mut self, code: u8) -> io::Result<Reply> {
        self.locked(|bus| {
            let mut last = io::Error::other(tr("The monitor did not respond correctly"));
            for attempt in 0..RETRIES {
                match bus.request(code, Duration::from_millis(40 + 15 * attempt)) {
                    Ok(Some(reply)) => return Ok(reply),
                    Ok(None) => {}
                    Err(e) => last = e,
                }
                sleep(Duration::from_millis(40));
            }
            Err(last)
        })
    }

    /// Write a VCP code; the monitor does not report acceptance, so read it back to confirm.
    pub fn set(&mut self, code: u8, value: u16) -> io::Result<()> {
        let [hi, lo] = value.to_be_bytes();
        let request = packet([0x03, code, hi, lo]);
        self.locked(|bus| {
            let mut last = Ok(());
            for _ in 0..RETRIES {
                last = bus.send(DDC_ADDR, &request);
                sleep(Duration::from_millis(50));
                if last.is_ok() {
                    break;
                }
            }
            last
        })
    }

    fn read_edid(&mut self) -> io::Result<[u8; 128]> {
        self.locked(|bus| {
            let mut edid = [0; 128];
            bus.send(EDID_ADDR, &[0])?;
            bus.receive(EDID_ADDR, &mut edid)?;
            Ok(edid)
        })
    }

    fn is_model(&mut self, model: &str) -> bool {
        // It is normal for a port without a monitor to have no readable EDID
        let name = self.read_edid().ok().and_then(|edid| edid_name(&edid));
        name.is_some_and(|name| name.split_whitespace().any(|word| word == model))
    }
}

/// Touch only graphics card I2C buses, never probing other devices on the motherboard.
fn is_display_bus(sys: &Path) -> bool {
    let Ok(real) = fs::canonicalize(sys) else {
        return false;
    };
    real.ancestors()
        .find_map(|dir| fs::read_to_string(dir.join("class")).ok())
        .is_some_and(|class| class.starts_with("0x03"))
}

/// I2C device files of graphics cards, sorted by number.
fn display_buses() -> Result<Vec<PathBuf>> {
    let mut numbers: Vec<u32> = fs::read_dir("/sys/bus/i2c/devices")
        .context(tr("Failed to list I2C devices"))?
        .flatten()
        .filter(|entry| is_display_bus(&entry.path()))
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()?
                .strip_prefix("i2c-")?
                .parse()
                .ok()
        })
        .collect();
    numbers.sort_unstable();
    Ok(numbers
        .into_iter()
        .map(|n| PathBuf::from(format!("/dev/i2c-{n}")))
        .collect())
}

/// Find a monitor of the given model.
pub fn find(model: &str) -> Result<Bus> {
    let mut is_denied = false;
    let mut is_missing = true;
    for path in display_buses()? {
        match Bus::open(&path) {
            Ok(mut bus) => {
                if bus.is_model(model) {
                    return Ok(bus);
                }
                is_missing = false;
            }
            Err(e) => {
                is_denied |= e.kind() == io::ErrorKind::PermissionDenied;
                is_missing &= e.kind() == io::ErrorKind::NotFound;
            }
        }
    }
    if is_denied {
        bail!(tr(
            "No read/write permission for the I2C device; install data/60-ma270u-i2c.rules (see README)"
        ));
    }
    if is_missing {
        bail!(tr(
            "No graphics card /dev/i2c-* found; load the i2c-dev kernel module first"
        ));
    }
    bail!(tf(
        "{model} not found; check that the monitor is connected and DDC/CI is enabled",
        &[("model", model)]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(result: u8, code: u8, value: u16) -> [u8; 11] {
        let [hi, lo] = value.to_be_bytes();
        let mut r = [0x6E, 0x88, 0x02, result, code, 0, 0, 100, hi, lo, 0];
        r[10] = checksum(0x50, &r[..10]);
        r
    }

    #[test]
    fn request_checksum() {
        // Standard DDC/CI packet for reading brightness
        assert_eq!(packet([0x01, 0x10]), [0x51, 0x82, 0x01, 0x10, 0xAC]);
    }

    #[test]
    fn replies() {
        assert_eq!(
            parse_reply(0xDC, &reply(0, 0xDC, 0x0227)),
            Some(Reply::Value(0x0227))
        );
        assert_eq!(
            parse_reply(0x72, &reply(1, 0x72, 0)),
            Some(Reply::Unsupported)
        );
        assert_eq!(
            parse_reply(0x10, &reply(0, 0x12, 50)),
            None,
            "reply for another VCP code"
        );
        let mut bad = reply(0, 0x10, 50);
        bad[9] ^= 1;
        assert_eq!(parse_reply(0x10, &bad), None, "bad checksum");
        assert_eq!(
            parse_reply(0x10, &[0x6E, 0x80, 0xBE, 0, 0, 0, 0, 0, 0, 0, 0]),
            None,
            "empty reply"
        );
    }

    #[test]
    fn name_from_edid() {
        let mut e = [0u8; 128];
        e[1..7].fill(0xFF);
        e[72..77].copy_from_slice(&[0, 0, 0, 0xFC, 0]);
        e[77..90].copy_from_slice(b"BenQ MA270U\n ");
        assert_eq!(edid_name(&e).as_deref(), Some("BenQ MA270U"));
        assert_eq!(edid_name(&[0; 128]), None, "no EDID header");
        assert_eq!(edid_name(&e[..100]), None, "incomplete data");
        assert_eq!(edid_name(&[]), None);
    }
}
