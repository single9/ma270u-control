//! `ma270u tray`: tray icon, scheduled profile switching, and color mode switching by active application.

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
/// Brightness choices in the menu
const BRIGHTNESS_LEVELS: [i32; 6] = [100, 75, 50, 25, 10, 0];
/// Class prefix of this tool's own windows
const OWN_CLASS: &str = "local.ma270u.";
/// Retry interval when the monitor is not found
const RETRY: Duration = Duration::from_secs(30);

enum Command {
    /// Relative adjustment
    Brightness(i32),
    SetBrightness(i32),
    /// Open the small panel
    Panel,
    /// Another program changed a setting; reload the brightness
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
        // The receiver goes away only when the program ends, when no more commands matter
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
        // An underscore marks a mnemonic in menus, so it must be doubled to be shown
        label: label.into().replace('_', "__"),
        activate: Box::new(move |t: &mut Icon| t.send(action())),
        ..Default::default()
    }
    .into()
}

/// Disable when there are no items, to avoid opening an empty menu.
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
            // Units differ between desktops (1 or 120), so use only the direction; scrolling up is negative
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

/// Minutes accumulated in local time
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

/// Monitor operations needed to run the rules, replaced by a fake in tests.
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
            // The monitor may have moved to another port or gone to sleep; search again later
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
    /// The scheduled entry already applied (or not needed) and the time it started
    current: Option<(i64, Slot)>,
    apps: AppSwitcher,
    /// Mode in use before the application rule
    previous: Option<i32>,
}

impl Engine {
    /// Apply the current slot at startup if there are two or more; with only one, wait for its time.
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

    /// Editing rules does not change the screen at once; it takes effect from the next time point.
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
        // Hold off while an application rule is active and apply later, to avoid writing into another mode
        if self.apps.active.is_some() {
            return Ok(());
        }
        self.apply_due(display, now)
    }

    fn enter(&mut self, display: &mut impl Display, mode: i32) -> Result<()> {
        if self.previous.is_none() {
            self.previous = Some(display.mode()?);
        }
        // Do not keep retrying when the monitor rejects the mode (e.g. no HDR signal)
        self.apps.active = Some(mode);
        display.set_mode(mode)
    }

    fn leave(&mut self, display: &mut impl Display) -> Result<()> {
        // If the user changed the mode themselves in the meantime, respect that choice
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

/// Modification times of the config files, to notice rule or profile changes by other programs.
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
    /// Mode for the active application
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
        // The panel may start late at login, so do not require the tray to exist yet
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

    /// Print only errors that differ from the last one, to avoid repeating every second.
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
            // No update is needed once the daemon has exited
            let _ = tx.send(Command::Refresh);
        })
    }

    fn show_brightness(&mut self) {
        let brightness = self.screen.brightness();
        self.tray.update(|icon| icon.brightness = brightness);
    }

    fn handle(&mut self, commands: impl IntoIterator<Item = Command>) -> ControlFlow<()> {
        // Merge continuous wheel scrolling into one write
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

    /// The panel can also pause automatic switching, so the menu check mark must follow.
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

    /// An error means the X11 connection is gone, usually because of logout.
    fn detect_app(&mut self) -> Result<()> {
        let Some(windows) = &self.windows else {
            return Ok(());
        };
        // Keep the state when the desktop or our own window is clicked, or adjusting brightness would count as leaving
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

    /// Run once per second; the program should exit on error.
    fn tick(&mut self) -> Result<()> {
        self.reload_files();
        self.sync_pause();
        // Do not linger after logout, or the next login cannot start it
        self.detect_app()?;
        let result = self.run_rules();
        self.report(result);
        Ok(())
    }
}

fn is_own_window(classes: &[String]) -> bool {
    classes.iter().any(|class| class.starts_with(OWN_CLASS))
}

/// Must still start when a config file is broken, using empty content first.
fn warn_default<T: Default>(e: &anyhow::Error) -> T {
    eprintln!("{e:#}");
    T::default()
}

/// Run the daemon until the user quits or logs out.
pub fn run() -> Result<()> {
    let _lock = config::acquire_daemon_lock()?;
    // Automatic switching is always resumed after a restart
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
                bail!("rejected");
            }
            self.mode = mode;
            Ok(())
        }
        fn apply_profile(&mut self, name: &str) -> Result<()> {
            self.log.push(name.into());
            if self.fail {
                Err(anyhow!("offline"))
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
