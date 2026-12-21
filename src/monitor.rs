//! 以項目名稱讀寫螢幕，負責白名單檢查與寫入後驗證。

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::controls::{self, CONTROLS, Control, HDR, PROFILE_KEYS};
use crate::ddc::{self, Bus, Reply};

pub type Values = BTreeMap<String, i32>;

pub struct Monitor {
    bus: Bus,
    /// 設定 MA270U_DRY_RUN 時只印出、不寫入螢幕
    dry: bool,
}

impl Monitor {
    pub fn open() -> Result<Self, String> {
        let dry = std::env::var_os("MA270U_DRY_RUN").is_some_and(|v| !v.is_empty());
        Ok(Self {
            bus: ddc::find("MA270U")?,
            dry,
        })
    }

    /// 目前模式不支援的項目回傳 None。
    pub fn read(&self, c: &Control) -> Result<Option<i32>, String> {
        match self.bus.get(c.code) {
            Ok(Reply::Value(raw)) => Ok(Some(c.decode(raw))),
            Ok(Reply::Unsupported) => Ok(None),
            Err(e) => Err(format!("讀取{}失敗：{e}", c.label)),
        }
    }

    pub fn read_many<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<Values, String> {
        let mut out = Values::new();
        for name in names {
            if let Some(v) = self.read(controls::get(name))? {
                out.insert(name.into(), v);
            }
        }
        Ok(out)
    }

    /// 讀取要存成情境的值；連續兩次相同才採用，避免把偶發的誤讀存下來。
    pub fn capture(&self) -> Result<Values, String> {
        let read = || self.read_many(PROFILE_KEYS.iter().copied());
        let mut last = read()?;
        for _ in 0..4 {
            let again = read()?;
            if again == last {
                return Ok(last);
            }
            last = again;
        }
        Err("螢幕的設定一直在變動，請稍後再儲存".into())
    }

    pub fn read_all(&self) -> Result<Values, String> {
        self.read_many(CONTROLS.iter().map(|c| c.name))
    }

    pub fn write(&self, c: &Control, v: i32) -> Result<(), String> {
        if !c.allows(v) {
            return Err(format!("{}：不允許的值 {v}", c.label));
        }
        let raw = c.encode(v);
        if self.dry {
            println!("[dry-run] {:02x} = {raw}", c.code);
            return Ok(());
        }
        self.bus
            .set(c.code, raw)
            .map_err(|e| format!("{}寫入失敗：{e}", c.label))?;
        // 切換縮放後螢幕很快就回報新值，但接著會忙碌約 2 秒並丟棄寫入，
        // 所以要先等過這段時間；切換模式也需要較久才會生效。
        let (settle, limit, step) = match c.name {
            "scale" => (3000, 5000, 500),
            "mode" => (0, 2500, 400),
            _ => (0, 400, 30),
        };
        sleep(Duration::from_millis(settle));
        let start = Instant::now();
        let mut seen = Ok(None);
        while start.elapsed() < Duration::from_millis(limit) {
            sleep(Duration::from_millis(step));
            seen = self.read(c);
            if seen == Ok(Some(v)) {
                return Ok(());
            }
        }
        seen?;
        let hint = if c.name == "mode" && v == HDR {
            "，需要 HDR 訊號"
        } else {
            ""
        };
        Err(format!("螢幕沒有接受 {}：{}{hint}", c.label, c.describe(v)))
    }

    pub fn apply(&self, values: &Values) -> Result<(), String> {
        for name in PROFILE_KEYS {
            let Some(&v) = values.get(*name) else {
                continue;
            };
            let c = controls::get(name);
            if c.name == "mode" {
                // 已在同一模式就不重寫，避免畫面閃動
                if self.read(c)? == Some(v) {
                    continue;
                }
                self.write(c, v)?;
                sleep(Duration::from_millis(500));
            } else {
                self.write(c, v)?;
            }
        }
        Ok(())
    }
}
