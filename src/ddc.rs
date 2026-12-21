//! 直接透過 /dev/i2c-* 收發 DDC/CI 封包，不依賴 ddcutil。

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

const DDC_ADDR: u16 = 0x37;
const EDID_ADDR: u16 = 0x50;
const I2C_RDWR: libc::c_ulong = 0x0707;
const I2C_M_RD: u16 = 0x0001;
const RETRIES: usize = 8;

#[repr(C)]
struct I2cMsg {
    addr: u16,
    flags: u16,
    len: u16,
    buf: *mut u8,
}

#[repr(C)]
struct I2cRdwr {
    msgs: *mut I2cMsg,
    nmsgs: u32,
}

/// 螢幕對讀取的回應。
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Reply {
    Value(u16),
    Unsupported,
}

fn checksum(seed: u8, bytes: &[u8]) -> u8 {
    bytes.iter().fold(seed, |acc, b| acc ^ b)
}

fn packet(payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x51, 0x80 | payload.len() as u8];
    p.extend_from_slice(payload);
    p.push(checksum(0x6E, &p));
    p
}

/// 解析讀取回應；雜訊、空回應或校驗錯誤都回傳 None，由呼叫端重試。
fn parse_reply(code: u8, r: &[u8; 11]) -> Option<Reply> {
    if r[0] != 0x6E || r[1] != 0x88 || r[2] != 0x02 || r[4] != code {
        return None;
    }
    if checksum(0x50, &r[..10]) != r[10] {
        return None;
    }
    match r[3] {
        0 => Some(Reply::Value(u16::from_be_bytes([r[8], r[9]]))),
        1 => Some(Reply::Unsupported),
        _ => None,
    }
}

/// 從 EDID 的描述區塊取出螢幕名稱。
fn edid_name(edid: &[u8]) -> Option<String> {
    if edid.len() < 128 || edid[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] {
        return None;
    }
    edid[54..126]
        .chunks(18)
        .find(|d| d[..4] == [0, 0, 0, 0xFC])
        .map(|d| String::from_utf8_lossy(&d[5..]).trim().to_string())
}

pub struct Bus {
    file: File,
}

impl Bus {
    fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        Ok(Self { file })
    }

    fn transfer(&self, addr: u16, flags: u16, buf: &mut [u8]) -> io::Result<()> {
        let mut msg = I2cMsg {
            addr,
            flags,
            len: buf.len() as u16,
            buf: buf.as_mut_ptr(),
        };
        let mut data = I2cRdwr {
            msgs: &mut msg,
            nmsgs: 1,
        };
        // SAFETY: msg 與 buf 在整個 ioctl 期間都有效，len 等於 buf 的長度。
        let rc = unsafe { libc::ioctl(self.file.as_raw_fd(), I2C_RDWR as _, &mut data) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// 避免與其他 DDC 程式（包含 ddcutil）交錯收發。
    fn locked<T>(&self, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let fd = self.file.as_raw_fd();
        // SAFETY: fd 由 self.file 持有，呼叫期間不會關閉。
        if unsafe { libc::flock(fd, libc::LOCK_EX) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let out = f();
        // SAFETY: 同上。
        unsafe { libc::flock(fd, libc::LOCK_UN) };
        out
    }

    pub fn get(&self, code: u8) -> io::Result<Reply> {
        self.locked(|| {
            let mut last = io::Error::other("螢幕沒有正確回應");
            for attempt in 0..RETRIES {
                let mut buf = [0u8; 11];
                let result = self
                    .transfer(DDC_ADDR, 0, &mut packet(&[0x01, code]))
                    .and_then(|()| {
                        sleep(Duration::from_millis(40 + 15 * attempt as u64));
                        self.transfer(DDC_ADDR, I2C_M_RD, &mut buf)
                    });
                match result {
                    Ok(()) => {
                        if let Some(reply) = parse_reply(code, &buf) {
                            return Ok(reply);
                        }
                    }
                    Err(e) => last = e,
                }
                sleep(Duration::from_millis(40));
            }
            Err(last)
        })
    }

    pub fn set(&self, code: u8, value: u16) -> io::Result<()> {
        self.locked(|| {
            let [hi, lo] = value.to_be_bytes();
            let mut last = Ok(());
            for _ in 0..RETRIES {
                last = self.transfer(DDC_ADDR, 0, &mut packet(&[0x03, code, hi, lo]));
                sleep(Duration::from_millis(50));
                if last.is_ok() {
                    break;
                }
            }
            last
        })
    }

    fn read_edid(&self) -> io::Result<[u8; 128]> {
        self.locked(|| {
            let mut edid = [0u8; 128];
            self.transfer(EDID_ADDR, 0, &mut [0])?;
            self.transfer(EDID_ADDR, I2C_M_RD, &mut edid)?;
            Ok(edid)
        })
    }
}

/// 只碰顯示卡的 I2C 匯流排，不去探測主機板上的其他裝置。
fn is_display_bus(sys: &Path) -> bool {
    let Ok(real) = fs::canonicalize(sys) else {
        return false;
    };
    real.ancestors()
        .find_map(|p| fs::read_to_string(p.join("class")).ok())
        .is_some_and(|class| class.starts_with("0x03"))
}

/// 尋找指定型號的螢幕。
pub fn find(model: &str) -> Result<Bus, String> {
    let mut buses: Vec<(u32, PathBuf)> = fs::read_dir("/sys/bus/i2c/devices")
        .map_err(|e| format!("無法列出 I2C 裝置：{e}"))?
        .flatten()
        .filter_map(|e| {
            Some((
                e.file_name().to_str()?.strip_prefix("i2c-")?.parse().ok()?,
                e.path(),
            ))
        })
        .collect();
    buses.sort();
    let (mut denied, mut missing) = (false, true);
    for (n, sys) in buses {
        if !is_display_bus(&sys) {
            continue;
        }
        match Bus::open(Path::new(&format!("/dev/i2c-{n}"))) {
            Ok(bus) => {
                missing = false;
                let name = bus.read_edid().ok().and_then(|e| edid_name(&e));
                if name.is_some_and(|n| n.split_whitespace().any(|w| w == model)) {
                    return Ok(bus);
                }
            }
            Err(e) => {
                denied |= e.kind() == io::ErrorKind::PermissionDenied;
                missing &= e.kind() == io::ErrorKind::NotFound;
            }
        }
    }
    Err(if denied {
        "沒有 I2C 裝置的讀寫權限，請安裝 data/60-ma270u-i2c.rules（見 README）".into()
    } else if missing {
        "找不到顯示卡的 /dev/i2c-*，請先載入 i2c-dev 核心模組".into()
    } else {
        format!("找不到 {model}，請確認螢幕已連接並開啟 DDC/CI")
    })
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
        // DDC/CI 規格中讀取亮度的標準封包
        assert_eq!(packet(&[0x01, 0x10]), [0x51, 0x82, 0x01, 0x10, 0xAC]);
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
            "別的代碼的回應"
        );
        let mut bad = reply(0, 0x10, 50);
        bad[9] ^= 1;
        assert_eq!(parse_reply(0x10, &bad), None, "校驗錯誤");
        assert_eq!(
            parse_reply(0x10, &[0x6E, 0x80, 0xBE, 0, 0, 0, 0, 0, 0, 0, 0]),
            None,
            "空回應"
        );
    }

    #[test]
    fn name_from_edid() {
        let mut e = [0u8; 128];
        e[1..7].fill(0xFF);
        e[72..77].copy_from_slice(&[0, 0, 0, 0xFC, 0]);
        e[77..90].copy_from_slice(b"BenQ MA270U\n ");
        assert_eq!(edid_name(&e).as_deref(), Some("BenQ MA270U"));
        assert_eq!(edid_name(&[0; 128]), None);
    }
}
