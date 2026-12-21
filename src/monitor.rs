//! 以項目名稱讀寫螢幕，負責白名單檢查與寫入後驗證。

use std::collections::BTreeMap;
use std::iter;
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::controls::{self, CONTROLS, Control, HDR, PROFILE_KEYS, QUICK_KEYS};
use crate::ddc::{self, Bus, Reply};

/// 項目名稱對應的值。
pub type Values = BTreeMap<String, i32>;

/// 寫入後確認結果的時間安排 (毫秒)。
struct Timing {
    settle: u64,
    limit: u64,
    step: u64,
}

impl Timing {
    fn of(control: &Control) -> Self {
        // 切換縮放後螢幕很快就回報新值，但接著會忙碌約 2 秒並丟棄寫入，
        // 所以要先等過這段時間；切換模式也需要較久才會生效。
        let (settle, limit, step) = match control.name {
            "scale" => (3000, 5000, 500),
            "mode" => (0, 2500, 400),
            _ => (0, 400, 30),
        };
        Self {
            settle,
            limit,
            step,
        }
    }
}

/// 連續兩次讀到相同的值才採用，避免把偶發的誤讀當真。
fn read_stable(mut read: impl FnMut() -> Result<Values>) -> Result<Values> {
    let mut last = read()?;
    for _ in 0..4 {
        let again = read()?;
        if again == last {
            return Ok(last);
        }
        last = again;
    }
    bail!("螢幕的設定一直在變動，請稍後再儲存")
}

/// 已連線的 MA270U。
pub struct Monitor {
    bus: Bus,
    /// 設定 `MA270U_DRY_RUN` 時只印出、不寫入螢幕
    is_dry_run: bool,
}

impl Monitor {
    /// 尋找並連線到螢幕。
    pub fn open() -> Result<Self> {
        Ok(Self {
            bus: ddc::find("MA270U")?,
            is_dry_run: std::env::var_os("MA270U_DRY_RUN").is_some_and(|v| !v.is_empty()),
        })
    }

    /// 目前模式不支援的項目回傳 `None`。
    pub fn read(&mut self, control: &Control) -> Result<Option<i32>> {
        let reply = self
            .bus
            .get(control.code)
            .with_context(|| format!("讀取{}失敗", control.label))?;
        Ok(match reply {
            Reply::Value(raw) => Some(control.decode(raw)),
            Reply::Unsupported => None,
        })
    }

    fn read_many(&mut self, list: impl IntoIterator<Item = &'static Control>) -> Result<Values> {
        let mut values = Values::new();
        for control in list {
            if let Some(value) = self.read(control)? {
                values.insert(control.name.into(), value);
            }
        }
        Ok(values)
    }

    /// 讀取要存成情境的值。
    pub fn capture(&mut self) -> Result<Values> {
        read_stable(|| self.read_many(PROFILE_KEYS.iter().map(|name| controls::get(name))))
    }

    /// 讀取目前模式支援的所有項目。
    pub fn read_all(&mut self) -> Result<Values> {
        self.read_many(CONTROLS)
    }

    /// 只讀取小面板上的項目，比讀取全部快得多。
    pub fn read_quick(&mut self) -> Result<Values> {
        let names = iter::once(&"mode").chain(QUICK_KEYS);
        self.read_many(names.map(|name| controls::get(name)))
    }

    /// 寫入並讀回確認；螢幕沒有接受時回傳錯誤。
    pub fn write(&mut self, control: &Control, value: i32) -> Result<()> {
        let Some(raw) = control.encode(value) else {
            bail!("{}：不允許的值 {value}", control.label);
        };
        if self.is_dry_run {
            println!("[dry-run] {:02x} = {raw}", control.code);
            return Ok(());
        }
        self.bus
            .set(control.code, raw)
            .with_context(|| format!("{}寫入失敗", control.label))?;
        self.confirm(control, value)
    }

    fn confirm(&mut self, control: &Control, value: i32) -> Result<()> {
        let timing = Timing::of(control);
        sleep(Duration::from_millis(timing.settle));
        let start = Instant::now();
        let mut last_read = Ok(None);
        while start.elapsed() < Duration::from_millis(timing.limit) {
            sleep(Duration::from_millis(timing.step));
            last_read = self.read(control);
            if matches!(last_read, Ok(Some(actual)) if actual == value) {
                return Ok(());
            }
        }
        last_read?;
        let is_hdr = control.name == "mode" && value == HDR;
        let hint = if is_hdr { "，需要 HDR 訊號" } else { "" };
        bail!(
            "螢幕沒有接受 {}：{}{hint}",
            control.label,
            control.describe(value)
        )
    }

    /// 套用情境。
    pub fn apply(&mut self, values: &Values) -> Result<()> {
        for name in PROFILE_KEYS {
            let Some(&value) = values.get(*name) else {
                continue;
            };
            let control = controls::get(name);
            let is_mode = control.name == "mode";
            // 已在同一模式就不重寫，避免畫面閃動
            if is_mode && self.read(control)? == Some(value) {
                continue;
            }
            self.write(control, value)?;
            if is_mode {
                sleep(Duration::from_millis(500));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(readings: &[i32]) -> Result<Values> {
        let mut readings = readings.iter();
        read_stable(|| {
            let value = readings.next().context("螢幕離線")?;
            Ok(Values::from([("brightness".into(), *value)]))
        })
    }

    #[test]
    fn stable_reading_needs_two_equal_results() {
        assert_eq!(feed(&[5, 5]).unwrap()["brightness"], 5);
        assert_eq!(feed(&[100, 51, 51]).unwrap()["brightness"], 51);
        assert!(feed(&[1, 2, 3, 4, 5, 5]).is_err(), "一直變動時要放棄");
        assert!(feed(&[1]).is_err(), "讀取失敗要回報");
    }
}
