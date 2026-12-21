//! 自動化規則 (`~/.config/ma270u/automation.json`) 與切換邏輯；這裡不接觸螢幕。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::i18n::{tf, tr};
use crate::{config, controls};

const DAY: i64 = 24 * 60;

/// 每天在固定時間套用的情境。
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    /// 一天中的第幾分鐘
    pub minute: u16,
    pub profile: String,
}

/// 使用某個程式時要切換的色彩模式。
#[derive(Debug, Clone, PartialEq)]
pub struct AppRule {
    /// 視窗的 `WM_CLASS`，不分大小寫
    pub class: String,
    pub mode: i32,
}

/// 所有自動化規則。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Rules {
    pub schedule: Vec<Slot>,
    pub apps: Vec<AppRule>,
}

/// 解析 22:00 這種時間，回傳一天中的第幾分鐘。
pub fn parse_time(text: &str) -> Option<u16> {
    let (h, m) = text.split_once(':')?;
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then(|| h * 60 + m)
}

/// 一天中的第幾分鐘轉成 22:00。
pub fn format_time(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// 色彩模式的英文代號轉成值。
pub fn parse_mode(key: &str) -> Result<i32> {
    controls::get("mode").parse(key, || {
        bail!(tr("Color mode does not support relative values"))
    })
}

fn entries<'a>(json: &'a Value, key: &str) -> Result<&'a [Value]> {
    match json.get(key) {
        Some(Value::Array(list)) => Ok(list),
        Some(_) => bail!(tf("{key} must be an array", &[("key", key)])),
        None => Ok(&[]),
    }
}

fn text<'a>(entry: &'a Value, key: &str) -> Result<&'a str> {
    entry
        .get(key)
        .and_then(Value::as_str)
        .with_context(|| tf("Missing {key}", &[("key", key)]))
}

impl Rules {
    fn path() -> Result<PathBuf> {
        config::path("automation.json")
    }

    /// 讀取規則；檔案不存在時是空的。
    pub fn load() -> Result<Self> {
        Self::load_from(&Self::path()?)
    }

    /// 儲存規則；執行中的背景程式會自動重新讀取。
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path()?)
    }

    fn load_from(path: &Path) -> Result<Self> {
        match config::read_json(path)? {
            Some(json) => Self::from_json(&json).with_context(|| {
                let path = path.display().to_string();
                tf("{path}: invalid format", &[("path", &path)])
            }),
            None => Ok(Self::default()),
        }
    }

    fn from_json(json: &Value) -> Result<Self> {
        let mut rules = Self::default();
        for entry in entries(json, "schedule")? {
            let minute = parse_time(text(entry, "time")?).context(tr("Time format is 22:00"))?;
            rules.set_slot(minute, text(entry, "profile")?);
        }
        for entry in entries(json, "apps")? {
            rules.set_app(text(entry, "class")?, parse_mode(text(entry, "mode")?)?);
        }
        Ok(rules)
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        let schedule: Vec<Value> = self
            .schedule
            .iter()
            .map(|s| json!({"time": format_time(s.minute), "profile": s.profile}))
            .collect();
        let apps: Vec<Value> = self
            .apps
            .iter()
            .map(|a| json!({"class": a.class, "mode": controls::get("mode").key_of(a.mode)}))
            .collect();
        config::write_json(path, &json!({"schedule": schedule, "apps": apps}))
    }

    /// 同一時間只保留一筆。
    pub fn set_slot(&mut self, minute: u16, profile: &str) {
        self.schedule.retain(|s| s.minute != minute);
        self.schedule.push(Slot {
            minute,
            profile: profile.into(),
        });
        self.schedule.sort_by_key(|s| s.minute);
    }

    /// 移除指定時間的項目，回傳是否存在。
    pub fn remove_slot(&mut self, minute: u16) -> bool {
        let before = self.schedule.len();
        self.schedule.retain(|slot| slot.minute != minute);
        self.schedule.len() != before
    }

    /// 移除指定程式的規則，回傳是否存在。
    pub fn remove_app(&mut self, class: &str) -> bool {
        let before = self.apps.len();
        self.apps
            .retain(|app| !app.class.eq_ignore_ascii_case(class));
        self.apps.len() != before
    }

    /// 同一程式只保留一筆。
    pub fn set_app(&mut self, class: &str, mode: i32) {
        self.apps.retain(|a| !a.class.eq_ignore_ascii_case(class));
        self.apps.push(AppRule {
            class: class.into(),
            mode,
        });
    }

    /// 這個時刻應該生效的項目，以及它開始的時刻。
    /// `now` 是累計分鐘數；今天還沒到第一筆時，沿用昨天的最後一筆。
    pub fn effective(&self, now: i64) -> Option<(i64, &Slot)> {
        let (midnight, minute) = (now - now.rem_euclid(DAY), now.rem_euclid(DAY));
        match self
            .schedule
            .iter()
            .rfind(|s| i64::from(s.minute) <= minute)
        {
            Some(s) => Some((midnight + i64::from(s.minute), s)),
            None => self
                .schedule
                .last()
                .map(|s| (midnight - DAY + i64::from(s.minute), s)),
        }
    }

    /// 視窗類別符合規則時要使用的模式。
    pub fn mode_for(&self, classes: &[String]) -> Option<i32> {
        self.apps
            .iter()
            .find(|a| classes.iter().any(|c| c.eq_ignore_ascii_case(&a.class)))
            .map(|a| a.mode)
    }
}

/// 色彩模式的切換動作。
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Switch {
    /// 進入指定模式
    Enter(i32),
    /// 離開規則，回到先前的模式
    Leave,
}

/// 依使用中的程式決定何時切換。切換視窗時畫面會閃，所以同一結果要連續兩次才算數。
#[derive(Default)]
pub struct AppSwitcher {
    candidate: Option<i32>,
    /// 目前生效的規則模式
    pub active: Option<i32>,
}

impl AppSwitcher {
    /// 傳入這次偵測到的規則模式，回傳需要執行的切換。
    pub fn step(&mut self, wanted: Option<i32>) -> Option<Switch> {
        let is_stable = self.candidate == wanted;
        self.candidate = wanted;
        if !is_stable || wanted == self.active {
            return None;
        }
        Some(wanted.map_or(Switch::Leave, Switch::Enter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TempDir;

    #[test]
    fn times() {
        assert_eq!(parse_time("22:05"), Some(1325));
        assert_eq!(parse_time("7:00"), Some(420));
        for bad in ["24:00", "12:60", "9999:00", "12", "-1:00", "a:b", ""] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
        assert_eq!(format_time(425), "07:05");
    }

    #[test]
    fn schedule_wraps_around_midnight() {
        let mut r = Rules::default();
        assert_eq!(r.effective(0), None);
        r.set_slot(22 * 60, "夜間");
        r.set_slot(7 * 60, "編碼");
        let at = |h: i64, m: i64| {
            r.effective(10 * DAY + h * 60 + m)
                .unwrap()
                .1
                .profile
                .as_str()
        };
        assert_eq!(at(3, 0), "夜間");
        assert_eq!(at(7, 0), "編碼");
        assert_eq!(at(21, 59), "編碼");
        assert_eq!(at(22, 0), "夜間");
        assert_eq!(r.effective(10 * DAY + 60).unwrap().0, 9 * DAY + 22 * 60);
        r.set_slot(7 * 60, "夜間");
        assert_eq!(r.schedule.len(), 2, "同一時間應覆蓋");
    }

    #[test]
    fn app_switching_is_debounced() {
        let mut s = AppSwitcher::default();
        assert_eq!(s.step(None), None);
        assert_eq!(s.step(Some(5)), None, "第一次只是候選");
        assert_eq!(s.step(None), None, "只是經過");
        assert_eq!(s.step(Some(5)), None);
        assert_eq!(s.step(Some(5)), Some(Switch::Enter(5)));
        assert_eq!(s.step(Some(5)), Some(Switch::Enter(5)), "尚未成功就要再試");
        s.active = Some(5);
        assert_eq!(s.step(Some(5)), None);
        assert_eq!(s.step(None), None);
        assert_eq!(s.step(None), Some(Switch::Leave));
    }

    #[test]
    fn file_round_trip() {
        let dir = TempDir::new("automation");
        let file = dir.0.join("automation.json");
        assert_eq!(Rules::load_from(&file).unwrap(), Rules::default());
        let mut r = Rules::default();
        r.set_slot(420, "編碼");
        r.set_app("mpv", 0x32);
        r.save_to(&file).unwrap();
        assert_eq!(Rules::load_from(&file).unwrap(), r);
        assert_eq!(r.mode_for(&["x".into(), "MPV".into()]), Some(0x32));
        assert_eq!(r.mode_for(&["mpv2".into()]), None);
    }

    #[test]
    fn removal_reports_whether_it_existed() {
        let mut rules = Rules::default();
        rules.set_slot(420, "編碼");
        rules.set_app("mpv", 0x32);
        assert!(!rules.remove_slot(421) && !rules.remove_app("vlc"));
        assert!(rules.remove_slot(420) && rules.remove_app("MPV"));
        assert_eq!(rules, Rules::default());
    }

    #[test]
    fn invalid_rules_are_rejected() {
        for bad in [
            json!({"schedule": [{"time": "25:00", "profile": "x"}]}),
            json!({"schedule": [{"time": "12:00"}]}),
            json!({"schedule": {}}),
            json!({"apps": [{"class": "mpv", "mode": "bogus"}]}),
            json!({"apps": [{"mode": "cinema"}]}),
        ] {
            assert!(Rules::from_json(&bad).is_err(), "{bad}");
        }
        assert_eq!(Rules::from_json(&json!({})).unwrap(), Rules::default());
    }
}
