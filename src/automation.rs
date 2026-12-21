//! 自動化規則（~/.config/ma270u/automation.json）與切換邏輯；這裡不接觸螢幕。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{config, controls};

const DAY: i64 = 24 * 60;

#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    /// 一天中的第幾分鐘
    pub minute: u16,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppRule {
    /// 視窗的 WM_CLASS，不分大小寫
    pub class: String,
    pub mode: i32,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Rules {
    pub schedule: Vec<Slot>,
    pub apps: Vec<AppRule>,
}

pub fn parse_time(text: &str) -> Option<u16> {
    let (h, m) = text.split_once(':')?;
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

pub fn format_time(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

impl Rules {
    pub fn path() -> Result<PathBuf, String> {
        config::path("automation.json")
    }

    pub fn load() -> Result<Self, String> {
        Self::load_from(&Self::path()?)
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path()?)
    }

    fn load_from(path: &Path) -> Result<Self, String> {
        let Some(v) = config::read_json(path)? else {
            return Ok(Self::default());
        };
        let bad = |what: &str| format!("{} 的{what}格式錯誤", path.display());
        let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
        let mut rules = Self::default();
        for e in list("schedule") {
            let slot = (|| Some((parse_time(e["time"].as_str()?)?, e["profile"].as_str()?)))();
            let (minute, profile) = slot.ok_or_else(|| bad("定時"))?;
            rules.set_slot(minute, profile);
        }
        for e in list("apps") {
            let rule = (|| {
                let mode = controls::get("mode")
                    .parse(e["mode"].as_str()?, || Err(String::new()))
                    .ok()?;
                Some((e["class"].as_str()?, mode))
            })();
            let (class, mode) = rule.ok_or_else(|| bad("程式規則"))?;
            rules.set_app(class, mode);
        }
        Ok(rules)
    }

    fn save_to(&self, path: &Path) -> Result<(), String> {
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

    pub fn mode_for(&self, classes: &[String]) -> Option<i32> {
        self.apps
            .iter()
            .find(|a| classes.iter().any(|c| c.eq_ignore_ascii_case(&a.class)))
            .map(|a| a.mode)
    }
}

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
    stable: bool,
    pub active: Option<i32>,
}

impl AppSwitcher {
    pub fn step(&mut self, wanted: Option<i32>) -> Option<Switch> {
        self.stable = self.candidate == wanted;
        self.candidate = wanted;
        if !self.stable || wanted == self.active {
            return None;
        }
        Some(wanted.map_or(Switch::Leave, Switch::Enter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(parse_time("22:05"), Some(1325));
        assert_eq!(parse_time("7:00"), Some(420));
        for bad in ["24:00", "12:60", "12", "-1:00", "a:b", ""] {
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
        let dir = std::env::temp_dir().join(format!("ma270u-auto-{}", std::process::id()));
        let file = dir.join("automation.json");
        assert_eq!(Rules::load_from(&file), Ok(Rules::default()));
        let mut r = Rules::default();
        r.set_slot(420, "編碼");
        r.set_app("mpv", 0x32);
        r.save_to(&file).unwrap();
        assert_eq!(Rules::load_from(&file), Ok(r.clone()));
        assert_eq!(r.mode_for(&["x".into(), "MPV".into()]), Some(0x32));
        assert_eq!(r.mode_for(&["mpv2".into()]), None);
        std::fs::write(
            &file,
            r#"{"schedule": [{"time": "25:00", "profile": "x"}]}"#,
        )
        .unwrap();
        assert!(Rules::load_from(&file).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
