//! `ma270u tray`：系統匣圖示、定時切換情境、依使用中的程式切換色彩模式。

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, mem};

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use ksni::{MenuItem, Orientation, ToolTip};

use crate::automation::{AppSwitcher, Rules, Slot, Switch};
use crate::controls::{self, Kind};
use crate::monitor::Monitor;
use crate::windows::Windows;
use crate::{config, profiles};

const TICK: Duration = Duration::from_secs(1);
/// 找不到螢幕時的重試間隔
const RETRY: Duration = Duration::from_secs(30);

enum Command {
    Brightness(i32),
    Profile(String),
    Mode(i32),
    Pause(bool),
    Open,
    Quit,
}

struct Icon {
    tx: Sender<Command>,
    brightness: Option<i32>,
    profiles: Vec<String>,
    paused: bool,
}

impl Icon {
    fn send(&self, c: Command) {
        // 接收端只會在程式結束時消失
        let _ = self.tx.send(c);
    }
}

fn item(label: impl Into<String>, action: impl Fn() -> Command + Send + 'static) -> MenuItem<Icon> {
    StandardItem {
        // 底線在選單中代表快速鍵，要重複才會顯示
        label: label.into().replace('_', "__"),
        activate: Box::new(move |t: &mut Icon| t.send(action())),
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        "local.ma270u.Tray".into()
    }
    fn title(&self) -> String {
        "MA270U 控制".into()
    }
    fn icon_name(&self) -> String {
        "video-display".into()
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: match self.brightness {
                Some(v) => format!("MA270U 亮度 {v}（滾輪可調整）"),
                None => "MA270U：未連線".into(),
            },
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Command::Open);
    }
    fn scroll(&mut self, delta: i32, orientation: Orientation) {
        if orientation == Orientation::Vertical && delta != 0 {
            // 各桌面的單位不同（1 或 120），只取方向；往上捲是負值
            self.send(Command::Brightness(-5 * delta.signum()));
        }
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let Kind::Choice(modes) = controls::get("mode").kind else {
            unreachable!()
        };
        let mut menu = vec![
            item("調亮 10", || Command::Brightness(10)),
            item("調暗 10", || Command::Brightness(-10)),
            MenuItem::Separator,
        ];
        if !self.profiles.is_empty() {
            let list = self.profiles.iter().cloned();
            menu.push(
                SubMenu {
                    label: "情境".into(),
                    submenu: list
                        .map(|p| item(p.clone(), move || Command::Profile(p.clone())))
                        .collect(),
                    ..Default::default()
                }
                .into(),
            );
        }
        menu.extend([
            SubMenu {
                label: "色彩模式".into(),
                submenu: modes
                    .iter()
                    .map(|m| item(m.label, || Command::Mode(m.value)))
                    .collect(),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "暫停自動切換".into(),
                checked: self.paused,
                activate: Box::new(|t: &mut Self| {
                    t.paused = !t.paused;
                    t.send(Command::Pause(t.paused));
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            item("開啟控制視窗", || Command::Open),
            item("結束", || Command::Quit),
        ]);
        menu
    }
}

/// 以當地時間累計的分鐘數
fn local_minutes() -> i64 {
    // SAFETY: time 與 localtime_r 只寫入傳入的區域變數。
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        (now + tm.tm_gmtoff) / 60
    }
}

fn modified(file: &str) -> Option<SystemTime> {
    fs::metadata(config::path(file).ok()?).ok()?.modified().ok()
}

/// 執行規則時需要的螢幕操作，測試時以假的實作取代。
trait Display {
    fn mode(&mut self) -> Result<i32, String>;
    fn set_mode(&mut self, mode: i32) -> Result<(), String>;
    fn apply_profile(&mut self, name: &str) -> Result<(), String>;
}

#[derive(Default)]
struct Screen {
    monitor: Option<Monitor>,
    retry_at: Option<Instant>,
}

impl Screen {
    fn with<T>(&mut self, f: impl FnOnce(&Monitor) -> Result<T, String>) -> Result<T, String> {
        let result = match &self.monitor {
            Some(m) => f(m),
            None => Monitor::open().and_then(|m| f(self.monitor.insert(m))),
        };
        self.retry_at = None;
        if result.is_err() {
            // 螢幕可能換了接孔或進入睡眠，之後重新尋找
            self.monitor = None;
            self.retry_at = Some(Instant::now() + RETRY);
        }
        result
    }

    fn resting(&self) -> bool {
        self.retry_at.is_some_and(|t| Instant::now() < t)
    }

    fn brightness(&mut self) -> Option<i32> {
        self.with(|m| m.read(controls::get("brightness")))
            .ok()
            .flatten()
    }

    fn adjust_brightness(&mut self, delta: i32) -> Result<(), String> {
        let c = controls::get("brightness");
        self.with(|m| {
            let now = m.read(c)?.ok_or("目前模式不支援亮度")?;
            m.write(c, (now + delta).clamp(0, 100))
        })
    }
}

impl Display for Screen {
    fn mode(&mut self) -> Result<i32, String> {
        self.with(|m| {
            m.read(controls::get("mode"))?
                .ok_or_else(|| "讀不到色彩模式".into())
        })
    }
    fn set_mode(&mut self, mode: i32) -> Result<(), String> {
        self.with(|m| m.write(controls::get("mode"), mode))
    }
    fn apply_profile(&mut self, name: &str) -> Result<(), String> {
        let values = profiles::find(name)?;
        self.with(|m| m.apply(&values))
    }
}

#[derive(Default)]
struct Engine {
    rules: Rules,
    /// 已套用（或不必套用）的定時項目，與它開始的時刻
    current: Option<(i64, Slot)>,
    apps: AppSwitcher,
    /// 進入程式規則前的模式
    previous: Option<i32>,
}

impl Engine {
    /// 啟動時若有兩筆以上的定時，就套用目前時段；只有一筆時不動，等到指定時間。
    fn start(rules: Rules, now: i64) -> Self {
        let current = if rules.schedule.len() < 2 {
            rules.effective(now).map(|(at, s)| (at, s.clone()))
        } else {
            None
        };
        Self {
            rules,
            current,
            ..Default::default()
        }
    }

    /// 編輯規則時不立刻改變畫面，從下一個時間點開始生效。
    fn reload(&mut self, rules: Rules, now: i64) {
        self.current = rules.effective(now).map(|(at, s)| (at, s.clone()));
        self.rules = rules;
    }

    fn step(&mut self, d: &mut impl Display, now: i64, wanted: Option<i32>) -> Result<(), String> {
        match self.apps.step(wanted) {
            Some(Switch::Enter(mode)) => {
                if self.previous.is_none() {
                    self.previous = Some(d.mode()?);
                }
                // 模式被螢幕拒絕（例如沒有 HDR 訊號）時不要一直重試
                let result = d.set_mode(mode);
                self.apps.active = Some(mode);
                result?;
            }
            Some(Switch::Leave) => {
                // 使用者中途自己換過模式的話，尊重使用者的選擇
                if d.mode()? == self.apps.active.unwrap_or_default()
                    && let Some(previous) = self.previous
                {
                    d.set_mode(previous)?;
                }
                self.apps.active = None;
                self.previous = None;
            }
            None => {}
        }
        // 程式規則生效期間先不動，離開後再補套用，以免把值寫進別的模式
        if self.apps.active.is_none() {
            let due = self.rules.effective(now).map(|(at, s)| (at, s.clone()));
            if due != self.current {
                if let Some((_, slot)) = &due {
                    d.apply_profile(&slot.profile)?;
                }
                self.current = due;
            }
        }
        Ok(())
    }
}

fn profile_names() -> Vec<String> {
    profiles::load()
        .unwrap_or_default()
        .into_iter()
        .map(|(n, _)| n)
        .collect()
}

pub fn run() -> Result<(), String> {
    let _lock = config::acquire_daemon_lock()?;
    let windows = Windows::connect()
        .inspect_err(|e| eprintln!("{e}，不會依程式切換模式"))
        .ok();
    let (tx, rx) = mpsc::channel();
    let mut screen = Screen::default();
    let icon = Icon {
        tx,
        brightness: screen.brightness(),
        profiles: profile_names(),
        paused: false,
    };
    // 登入時面板可能比較晚啟動，所以不要求系統匣已經存在
    let tray: Handle<Icon> = icon
        .assume_sni_available(true)
        .spawn()
        .map_err(|e| format!("無法建立系統匣圖示：{e}"))?;

    let rules = Rules::load().unwrap_or_else(|e| {
        eprintln!("{e}");
        Rules::default()
    });
    let mut engine = Engine::start(rules, local_minutes());
    let (mut rules_at, mut profiles_at) = (modified("automation.json"), modified("profiles.json"));
    let (mut paused, mut wanted, mut next_tick) = (false, None, Instant::now());
    let mut last_error = String::new();

    loop {
        let first = match rx.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        // 連續捲動滾輪時合併成一次寫入
        let mut delta = 0;
        let mut result = Ok(());
        let mut touched = false;
        for command in first.into_iter().chain(rx.try_iter().collect::<Vec<_>>()) {
            touched = true;
            match command {
                Command::Brightness(d) => delta += d,
                Command::Profile(name) => result = screen.apply_profile(&name),
                Command::Mode(mode) => result = screen.set_mode(mode),
                Command::Pause(p) => paused = p,
                Command::Open => result = config::launch(&[]),
                Command::Quit => {
                    tray.shutdown().wait();
                    return Ok(());
                }
            }
        }
        if delta != 0 {
            result = screen.adjust_brightness(delta);
        }

        if Instant::now() >= next_tick {
            next_tick = Instant::now() + TICK;
            let at = modified("automation.json");
            if at != rules_at {
                rules_at = at;
                match Rules::load() {
                    Ok(r) => engine.reload(r, local_minutes()),
                    Err(e) => eprintln!("{e}"),
                }
            }
            let at = modified("profiles.json");
            if at != profiles_at {
                profiles_at = at;
                tray.update(|t| t.profiles = profile_names());
            }
            if let Some(w) = &windows {
                // 登出後不要殘留，否則下次登入會無法啟動
                let focused = w.focused().map_err(|e| format!("X11 連線中斷：{e}"))?;
                // 點選面板或桌面時沒有使用中的視窗，維持原狀
                if let Some(classes) = focused {
                    wanted = engine.rules.mode_for(&classes);
                }
            }
            if !paused && !screen.resting() {
                let before = (engine.current.clone(), engine.apps.active);
                if let Err(e) = engine.step(&mut screen, local_minutes(), wanted) {
                    result = Err(e);
                }
                touched |= before != (engine.current.clone(), engine.apps.active);
            }
        }

        if touched {
            let brightness = screen.brightness();
            tray.update(|t| t.brightness = brightness);
        }
        if let Err(e) = result
            && e != last_error
        {
            eprintln!("{e}");
            last_error = e;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        mode: i32,
        fail: bool,
        log: Vec<String>,
    }
    impl Display for Fake {
        fn mode(&mut self) -> Result<i32, String> {
            Ok(self.mode)
        }
        fn set_mode(&mut self, mode: i32) -> Result<(), String> {
            self.log.push(format!("mode {mode}"));
            if self.fail {
                return Err("拒絕".into());
            }
            self.mode = mode;
            Ok(())
        }
        fn apply_profile(&mut self, name: &str) -> Result<(), String> {
            self.log.push(name.into());
            if self.fail {
                Err("離線".into())
            } else {
                Ok(())
            }
        }
    }

    fn rules() -> Rules {
        let mut r = Rules::default();
        r.set_slot(420, "日");
        r.set_slot(1320, "夜");
        r
    }

    #[test]
    fn schedule_applies_once_per_slot() {
        let (mut e, mut d) = (Engine::start(rules(), 600), Fake::default());
        for minute in [600, 601, 1319, 1320, 1321, 1440 + 30, 1440 + 420] {
            e.step(&mut d, minute, None).unwrap();
        }
        assert_eq!(d.log, ["日", "夜", "日"]);
    }

    #[test]
    fn single_slot_waits_and_editing_does_not_apply() {
        let mut one = Rules::default();
        one.set_slot(1320, "夜");
        let (mut e, mut d) = (Engine::start(one, 600), Fake::default());
        e.step(&mut d, 600, None).unwrap();
        e.reload(rules(), 600);
        e.step(&mut d, 600, None).unwrap();
        assert!(d.log.is_empty());
        e.step(&mut d, 1320, None).unwrap();
        assert_eq!(d.log, ["夜"]);
    }

    #[test]
    fn single_slot_fires_every_day() {
        let (mut e, mut d) = (Engine::default(), Fake::default());
        let mut one = Rules::default();
        one.set_slot(1320, "夜");
        e.reload(one, 600);
        for now in [600, 1319, 1320, 1321, 1440 + 600, 1440 + 1320, 1440 + 1330] {
            e.step(&mut d, now, None).unwrap();
        }
        assert_eq!(d.log, ["夜", "夜"]);
    }

    #[test]
    fn failed_schedule_is_retried() {
        let (mut e, mut d) = (
            Engine::start(rules(), 600),
            Fake {
                fail: true,
                ..Default::default()
            },
        );
        assert!(e.step(&mut d, 600, None).is_err());
        d.fail = false;
        e.step(&mut d, 600, None).unwrap();
        assert_eq!(d.log, ["日", "日"]);
    }

    #[test]
    fn app_rule_restores_mode_and_defers_schedule() {
        let (mut e, mut d) = (
            Engine::start(rules(), 600),
            Fake {
                mode: 1,
                ..Default::default()
            },
        );
        e.step(&mut d, 600, None).unwrap();
        for (minute, w) in [
            (1319, Some(9)),
            (1319, Some(9)),
            (1320, Some(9)),
            (1320, None),
            (1320, None),
        ] {
            e.step(&mut d, minute, w).unwrap();
        }
        assert_eq!(d.log, ["日", "mode 9", "mode 1", "夜"]);
    }

    #[test]
    fn manual_mode_change_is_respected() {
        let (mut e, mut d) = (
            Engine::default(),
            Fake {
                mode: 1,
                ..Default::default()
            },
        );
        e.step(&mut d, 0, Some(9)).unwrap();
        e.step(&mut d, 0, Some(9)).unwrap();
        d.mode = 3;
        e.step(&mut d, 0, None).unwrap();
        e.step(&mut d, 0, None).unwrap();
        assert_eq!((d.mode, d.log.len()), (3, 1));
    }

    #[test]
    fn rejected_mode_is_not_retried() {
        let (mut e, mut d) = (
            Engine::default(),
            Fake {
                mode: 1,
                fail: true,
                ..Default::default()
            },
        );
        let errors = (0..5)
            .filter(|_| e.step(&mut d, 0, Some(9)).is_err())
            .count();
        assert_eq!((errors, d.log.len()), (1, 1));
    }
}
