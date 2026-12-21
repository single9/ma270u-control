//! `ma270u tray`：系統匣圖示、定時切換情境、依使用中的程式切換色彩模式。

use std::ops::ControlFlow;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, iter};

use anyhow::{Context, Result, anyhow};
use gtk::glib;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use ksni::{MenuItem, Orientation, ToolTip};

use crate::automation::{AppSwitcher, Rules, Slot, Switch};
use crate::controls;
use crate::i18n::{tf, tr};
use crate::monitor::Monitor;
use crate::windows::Windows;
use crate::{config, profiles};

const TICK: Duration = Duration::from_secs(1);
/// 選單裡的亮度選項
const BRIGHTNESS_LEVELS: [i32; 6] = [100, 75, 50, 25, 10, 0];
/// 本工具視窗的類別開頭
const OWN_CLASS: &str = "local.ma270u.";
/// 找不到螢幕時的重試間隔
const RETRY: Duration = Duration::from_secs(30);

enum Command {
    /// 相對調整
    Brightness(i32),
    SetBrightness(i32),
    /// 開啟小面板
    Panel,
    /// 其他程式改了設定，重新讀取亮度
    Refresh,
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
    is_paused: bool,
}

impl Icon {
    fn send(&self, command: Command) {
        // 接收端只會在程式結束時消失，這時不需要再處理指令
        let _ = self.tx.send(command);
    }

    fn pause_item(&self) -> MenuItem<Self> {
        CheckmarkItem {
            label: tr("Pause auto-switching").into(),
            checked: self.is_paused,
            activate: Box::new(|icon: &mut Self| {
                icon.is_paused = !icon.is_paused;
                icon.send(Command::Pause(icon.is_paused));
            }),
            ..Default::default()
        }
        .into()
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

/// 沒有項目時停用，避免開啟空的選單。
fn submenu(label: &str, items: Vec<MenuItem<Icon>>) -> MenuItem<Icon> {
    SubMenu {
        label: label.into(),
        enabled: !items.is_empty(),
        submenu: items,
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        "local.ma270u.Tray".into()
    }
    fn title(&self) -> String {
        tr("MA270U Control").into()
    }
    fn icon_name(&self) -> String {
        "video-display".into()
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: match self.brightness {
                Some(v) => tf(
                    "MA270U brightness {value} (click to open the panel, scroll to adjust)",
                    &[("value", &v.to_string())],
                ),
                None => tr("MA270U: not connected").into(),
            },
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Command::Panel);
    }
    fn scroll(&mut self, delta: i32, orientation: Orientation) {
        if orientation == Orientation::Vertical && delta != 0 {
            // 各桌面的單位不同 (1 或 120)，只取方向；往上捲是負值
            self.send(Command::Brightness(-5 * delta.signum()));
        }
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let profiles = self.profiles.iter().cloned();
        let profiles =
            profiles.map(|name| item(name.clone(), move || Command::Profile(name.clone())));
        let modes = controls::modes().iter();
        let modes = modes.map(|mode| item(mode.display_label(), || Command::Mode(mode.value)));
        let levels = BRIGHTNESS_LEVELS.iter();
        let levels = levels.map(|level| item(level.to_string(), || Command::SetBrightness(*level)));
        vec![
            item(tr("Open panel"), || Command::Panel),
            submenu(tr("Brightness"), levels.collect()),
            MenuItem::Separator,
            submenu(tr("Profiles"), profiles.collect()),
            submenu(tr("Color Mode"), modes.collect()),
            self.pause_item(),
            MenuItem::Separator,
            item(tr("Open control window"), || Command::Open),
            item(tr("Quit"), || Command::Quit),
        ]
    }
}

/// 以當地時間累計的分鐘數
fn local_minutes() -> Result<i64> {
    let now = glib::DateTime::now_local().context(tr("Cannot get the current time"))?;
    Ok(now
        .to_unix()
        .saturating_add(now.utc_offset().as_seconds())
        .div_euclid(60))
}

fn modified(file: &str) -> Option<SystemTime> {
    fs::metadata(config::path(file).ok()?).ok()?.modified().ok()
}

/// 執行規則時需要的螢幕操作，測試時以假的實作取代。
trait Display {
    fn mode(&mut self) -> Result<i32>;
    fn set_mode(&mut self, mode: i32) -> Result<()>;
    fn apply_profile(&mut self, name: &str) -> Result<()>;
}

#[derive(Default)]
struct Screen {
    monitor: Option<Monitor>,
    retry_at: Option<Instant>,
}

impl Screen {
    fn with<T>(&mut self, f: impl FnOnce(&mut Monitor) -> Result<T>) -> Result<T> {
        let result = match &mut self.monitor {
            Some(monitor) => f(monitor),
            None => Monitor::open().and_then(|monitor| f(self.monitor.insert(monitor))),
        };
        self.retry_at = None;
        if result.is_err() {
            // 螢幕可能換了接孔或進入睡眠，之後重新尋找
            self.monitor = None;
            self.retry_at = Some(Instant::now() + RETRY);
        }
        result
    }

    fn is_resting(&self) -> bool {
        self.retry_at.is_some_and(|t| Instant::now() < t)
    }

    fn brightness(&mut self) -> Option<i32> {
        self.with(|m| m.read(controls::get("brightness")))
            .ok()
            .flatten()
    }

    fn set_brightness(&mut self, level: i32) -> Result<()> {
        self.with(|monitor| monitor.write(controls::get("brightness"), level))
    }

    fn adjust_brightness(&mut self, delta: i32) -> Result<()> {
        let c = controls::get("brightness");
        self.with(|m| {
            let now = m.read(c)?.with_context(|| {
                let args = [("label", c.display_label())];
                tf("{label} is not supported in the current mode", &args)
            })?;
            m.write(c, now.saturating_add(delta).clamp(0, 100))
        })
    }
}

impl Display for Screen {
    fn mode(&mut self) -> Result<i32> {
        self.with(|m| {
            m.read(controls::get("mode"))?
                .context(tr("Cannot read the color mode"))
        })
    }
    fn set_mode(&mut self, mode: i32) -> Result<()> {
        self.with(|m| m.write(controls::get("mode"), mode))
    }
    fn apply_profile(&mut self, name: &str) -> Result<()> {
        let values = profiles::find(name)?;
        self.with(|m| m.apply(&values))
    }
}

#[derive(Default)]
struct Engine {
    rules: Rules,
    /// 已套用 (或不必套用) 的定時項目，與它開始的時刻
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

    fn step(&mut self, display: &mut impl Display, now: i64, wanted: Option<i32>) -> Result<()> {
        match self.apps.step(wanted) {
            Some(Switch::Enter(mode)) => self.enter(display, mode)?,
            Some(Switch::Leave) => self.leave(display)?,
            None => {}
        }
        // 程式規則生效期間先不動，離開後再補套用，以免把值寫進別的模式
        if self.apps.active.is_some() {
            return Ok(());
        }
        self.apply_due(display, now)
    }

    fn enter(&mut self, display: &mut impl Display, mode: i32) -> Result<()> {
        if self.previous.is_none() {
            self.previous = Some(display.mode()?);
        }
        // 模式被螢幕拒絕 (例如沒有 HDR 訊號) 時不要一直重試
        self.apps.active = Some(mode);
        display.set_mode(mode)
    }

    fn leave(&mut self, display: &mut impl Display) -> Result<()> {
        // 使用者中途自己換過模式的話，尊重使用者的選擇
        if let Some(previous) = self.previous
            && Some(display.mode()?) == self.apps.active
        {
            display.set_mode(previous)?;
        }
        self.apps.active = None;
        self.previous = None;
        Ok(())
    }

    fn apply_due(&mut self, display: &mut impl Display, now: i64) -> Result<()> {
        let due = self
            .rules
            .effective(now)
            .map(|(at, slot)| (at, slot.clone()));
        if due != self.current {
            if let Some((_, slot)) = &due {
                display.apply_profile(&slot.profile)?;
            }
            self.current = due;
        }
        Ok(())
    }
}

/// 設定檔的修改時間，用來發現其他程式改了規則或情境。
#[derive(Default, PartialEq, Clone, Copy)]
struct FileTimes {
    rules: Option<SystemTime>,
    profiles: Option<SystemTime>,
}

impl FileTimes {
    fn now() -> Self {
        Self {
            rules: modified("automation.json"),
            profiles: modified("profiles.json"),
        }
    }
}

struct Daemon {
    tx: Sender<Command>,
    tray: Handle<Icon>,
    windows: Option<Windows>,
    screen: Screen,
    engine: Engine,
    files: FileTimes,
    is_paused: bool,
    /// 使用中的程式對應的模式
    wanted: Option<i32>,
    last_error: String,
}

impl Daemon {
    fn new(tx: Sender<Command>) -> Result<Self> {
        let mut screen = Screen::default();
        let files = FileTimes::now();
        let icon = Icon {
            tx: tx.clone(),
            brightness: screen.brightness(),
            profiles: profiles::names().unwrap_or_else(|e| warn_default(&e)),
            is_paused: false,
        };
        // 登入時面板可能比較晚啟動，所以不要求系統匣已經存在
        let tray = icon
            .assume_sni_available(true)
            .spawn()
            .context(tr("Cannot create the tray icon"))?;
        let rules = Rules::load().unwrap_or_else(|e| warn_default(&e));
        Ok(Self {
            tx,
            tray,
            windows: Windows::connect()
                .inspect_err(|e| {
                    let args = [("error", &*format!("{e:#}"))];
                    eprintln!("{}", tf("{error}; color mode will not follow apps", &args));
                })
                .ok(),
            screen,
            engine: Engine::start(rules, local_minutes()?),
            files,
            is_paused: false,
            wanted: None,
            last_error: String::new(),
        })
    }

    /// 只印出與上次不同的錯誤，避免每秒重複。
    fn report(&mut self, result: Result<()>) {
        let Err(e) = result else { return };
        let text = format!("{e:#}");
        if text != self.last_error {
            eprintln!("{text}");
            self.last_error = text;
        }
    }

    fn open_panel(&self) -> Result<()> {
        let tx = self.tx.clone();
        config::launch(&["panel"], move || {
            // 背景程式已結束時不需要更新
            let _ = tx.send(Command::Refresh);
        })
    }

    fn show_brightness(&mut self) {
        let brightness = self.screen.brightness();
        self.tray.update(|icon| icon.brightness = brightness);
    }

    fn handle(&mut self, commands: impl IntoIterator<Item = Command>) -> ControlFlow<()> {
        // 連續捲動滾輪時合併成一次寫入
        let mut delta: i32 = 0;
        for command in commands {
            let result = match command {
                Command::Brightness(step) => {
                    delta = delta.saturating_add(step);
                    Ok(())
                }
                Command::Profile(name) => self.screen.apply_profile(&name),
                Command::Mode(mode) => self.screen.set_mode(mode),
                Command::Pause(is_paused) => config::set_paused(is_paused),
                Command::SetBrightness(level) => self.screen.set_brightness(level),
                Command::Panel => self.open_panel(),
                Command::Refresh => Ok(()),
                Command::Open => config::launch(&[], || {}),
                Command::Quit => return ControlFlow::Break(()),
            };
            self.report(result);
        }
        if delta != 0 {
            let result = self.screen.adjust_brightness(delta);
            self.report(result);
        }
        self.show_brightness();
        ControlFlow::Continue(())
    }

    fn reload_files(&mut self) {
        let files = FileTimes::now();
        let old = std::mem::replace(&mut self.files, files);
        if files.profiles != old.profiles {
            let result = self.reload_profiles();
            self.report(result);
        }
        if files.rules != old.rules {
            let result = self.reload_rules();
            self.report(result);
        }
    }

    /// 小面板也能暫停自動切換，選單的勾選要跟著更新。
    fn sync_pause(&mut self) {
        let is_paused = config::is_paused();
        if is_paused != self.is_paused {
            self.is_paused = is_paused;
            self.tray.update(|icon| icon.is_paused = is_paused);
        }
    }

    fn reload_profiles(&mut self) -> Result<()> {
        let names = profiles::names()?;
        self.tray.update(|icon| icon.profiles = names);
        Ok(())
    }

    fn reload_rules(&mut self) -> Result<()> {
        self.engine.reload(Rules::load()?, local_minutes()?);
        Ok(())
    }

    /// 錯誤代表 X11 連線中斷，通常是登出。
    fn detect_app(&mut self) -> Result<()> {
        let Some(windows) = &self.windows else {
            return Ok(());
        };
        // 點選桌面或本工具的視窗時維持原狀，否則調整亮度會被當成離開程式
        let focused = windows.focused().context(tr("X11 connection lost"))?;
        if let Some(classes) = focused.filter(|classes| !is_own_window(classes)) {
            self.wanted = self.engine.rules.mode_for(&classes);
        }
        Ok(())
    }

    fn run_rules(&mut self) -> Result<()> {
        if self.is_paused || self.screen.is_resting() {
            return Ok(());
        }
        let before = (self.engine.current.clone(), self.engine.apps.active);
        let result = self
            .engine
            .step(&mut self.screen, local_minutes()?, self.wanted);
        if before != (self.engine.current.clone(), self.engine.apps.active) {
            self.show_brightness();
        }
        result
    }

    /// 每秒執行一次；回傳錯誤時應結束程式。
    fn tick(&mut self) -> Result<()> {
        self.reload_files();
        self.sync_pause();
        // 登出後不要殘留，否則下次登入會無法啟動
        self.detect_app()?;
        let result = self.run_rules();
        self.report(result);
        Ok(())
    }
}

fn is_own_window(classes: &[String]) -> bool {
    classes.iter().any(|class| class.starts_with(OWN_CLASS))
}

/// 設定檔有問題時仍要能啟動，先用空的內容。
fn warn_default<T: Default>(e: &anyhow::Error) -> T {
    eprintln!("{e:#}");
    T::default()
}

/// 執行背景程式，直到使用者結束或登出。
pub fn run() -> Result<()> {
    let _lock = config::acquire_daemon_lock()?;
    // 重新啟動後一律恢復自動切換
    config::set_paused(false)?;
    let (tx, rx) = mpsc::channel();
    let mut daemon = Daemon::new(tx)?;
    let mut next_tick = Instant::now();
    loop {
        match rx.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
            Ok(first) => {
                let commands: Vec<_> = iter::once(first).chain(rx.try_iter()).collect();
                if daemon.handle(commands).is_break() {
                    daemon.tray.shutdown().wait();
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                next_tick = Instant::now() + TICK;
                daemon.tick()?;
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(anyhow!(tr("The tray icon has stopped")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::bail;

    use super::*;

    #[derive(Default)]
    struct Fake {
        mode: i32,
        fail: bool,
        log: Vec<String>,
    }
    impl Display for Fake {
        fn mode(&mut self) -> Result<i32> {
            Ok(self.mode)
        }
        fn set_mode(&mut self, mode: i32) -> Result<()> {
            self.log.push(format!("mode {mode}"));
            if self.fail {
                bail!("拒絕");
            }
            self.mode = mode;
            Ok(())
        }
        fn apply_profile(&mut self, name: &str) -> Result<()> {
            self.log.push(name.into());
            if self.fail {
                Err(anyhow!("離線"))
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
    fn own_windows_are_recognised() {
        assert!(is_own_window(&[
            "ma270u".into(),
            "local.ma270u.Panel".into()
        ]));
        assert!(!is_own_window(&["mpv".into()]));
        assert!(!is_own_window(&[]));
    }

    #[test]
    fn brightness_levels_are_allowed() {
        let control = controls::get("brightness");
        assert!(
            BRIGHTNESS_LEVELS
                .iter()
                .all(|level| control.encode(*level).is_some())
        );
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
