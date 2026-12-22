//! Read and write the monitor by control name, with allow-list checks and verification after writes.

use std::collections::BTreeMap;
use std::iter;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::controls::{self, CONTROLS, Control, HDR, PROFILE_KEYS, QUICK_KEYS};
use crate::ddc::{self, Bus, Reply, VcpBus};
use crate::i18n::{tf, tr};

/// Value for each control name.
pub type Values = BTreeMap<String, i32>;

/// Timing for confirming the result of a write (milliseconds).
struct Timing {
    settle: u64,
    limit: u64,
    step: u64,
}

impl Timing {
    fn of(control: &Control) -> Self {
        // After a scaling change the monitor reports the new value quickly, but then stays busy for about 2 s
        // and drops writes, so wait that out first; mode changes also take longer to apply.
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

/// Accept a value only after two identical reads in a row, so a stray misread is not trusted.
fn read_stable(mut read: impl FnMut() -> Result<Values>) -> Result<Values> {
    let mut last = read()?;
    for _ in 0..4 {
        let again = read()?;
        if again == last {
            return Ok(last);
        }
        last = again;
    }
    bail!(tr(
        "The monitor settings keep changing; try saving again later"
    ))
}

/// A connected MA270U.
pub struct Monitor<B = Bus> {
    bus: B,
    /// When `MA270U_DRY_RUN` is set, only print and do not write to the monitor
    is_dry_run: bool,
    /// How to wait for the monitor to apply a change; tests replace it with no waiting
    pause: fn(Duration),
}

impl Monitor<Bus> {
    /// Find and connect to the monitor.
    pub fn open() -> Result<Self> {
        Ok(Self {
            bus: ddc::find("MA270U")?,
            is_dry_run: std::env::var_os("MA270U_DRY_RUN").is_some_and(|v| !v.is_empty()),
            pause: sleep,
        })
    }
}

impl<B: VcpBus> Monitor<B> {
    /// Returns `None` for controls the current mode does not support.
    pub fn read(&mut self, control: &Control) -> Result<Option<i32>> {
        let reply = self.bus.get(control.code).with_context(|| {
            tf(
                "Failed to read {label}",
                &[("label", control.display_label())],
            )
        })?;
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

    /// Read the values to be saved in a profile.
    pub fn capture(&mut self) -> Result<Values> {
        read_stable(|| self.read_many(PROFILE_KEYS.iter().map(|name| controls::get(name))))
    }

    /// Read every control the current mode supports.
    pub fn read_all(&mut self) -> Result<Values> {
        self.read_many(CONTROLS)
    }

    /// Read only the controls on the small panel, much faster than reading everything.
    pub fn read_quick(&mut self) -> Result<Values> {
        let names = iter::once(&"mode").chain(QUICK_KEYS);
        self.read_many(names.map(|name| controls::get(name)))
    }

    /// Write and read back to confirm; fails if the monitor did not accept the value.
    pub fn write(&mut self, control: &Control, value: i32) -> Result<()> {
        let Some(raw) = control.encode(value) else {
            let args = [
                ("label", control.display_label()),
                ("value", &value.to_string()),
            ];
            bail!(tf("{label}: value {value} is not allowed", &args));
        };
        if self.is_dry_run {
            println!("[dry-run] {:02x} = {raw}", control.code);
            return Ok(());
        }
        self.bus.set(control.code, raw).with_context(|| {
            tf(
                "Failed to write {label}",
                &[("label", control.display_label())],
            )
        })?;
        self.confirm(control, value)
    }

    fn confirm(&mut self, control: &Control, value: i32) -> Result<()> {
        let timing = Timing::of(control);
        if timing.settle > 0 {
            (self.pause)(Duration::from_millis(timing.settle));
        }
        let mut waited = 0u64;
        let mut last_read = Ok(None);
        while waited < timing.limit {
            (self.pause)(Duration::from_millis(timing.step));
            waited += timing.step;
            last_read = self.read(control);
            if matches!(last_read, Ok(Some(actual)) if actual == value) {
                return Ok(());
            }
        }
        last_read?;
        let template = if control.name == "mode" && value == HDR {
            "The monitor did not accept {label}: {value} (an HDR signal is required)"
        } else {
            "The monitor did not accept {label}: {value}"
        };
        let args = [
            ("label", control.display_label()),
            ("value", &control.describe(value)),
        ];
        bail!(tf(template, &args))
    }

    /// Apply a profile.
    pub fn apply(&mut self, values: &Values) -> Result<()> {
        for name in PROFILE_KEYS {
            let Some(&value) = values.get(*name) else {
                continue;
            };
            let control = controls::get(name);
            let is_mode = control.name == "mode";
            // Do not rewrite the current mode, to avoid flicker
            if is_mode && self.read(control)? == Some(value) {
                continue;
            }
            self.write(control, value)?;
            if is_mode {
                (self.pause)(Duration::from_millis(500));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io;

    use super::*;

    /// Fake monitor: answers from `script` first, then reports the last written value.
    #[derive(Default)]
    struct MockBus {
        /// `None` means a failed read; the last entry repeats forever
        script: VecDeque<Option<Reply>>,
        registers: BTreeMap<u8, u16>,
        reads: usize,
        writes: Vec<(u8, u16)>,
        fails_writes: bool,
    }

    impl VcpBus for MockBus {
        fn get(&mut self, code: u8) -> io::Result<Reply> {
            self.reads += 1;
            let scripted = if self.script.len() > 1 {
                self.script.pop_front()
            } else {
                self.script.front().copied()
            };
            match scripted {
                Some(reply) => reply.ok_or_else(|| io::Error::other("bus error")),
                None => Ok(self
                    .registers
                    .get(&code)
                    .map_or(Reply::Unsupported, |&v| Reply::Value(v))),
            }
        }

        fn set(&mut self, code: u8, value: u16) -> io::Result<()> {
            if self.fails_writes {
                return Err(io::Error::other("bus error"));
            }
            self.writes.push((code, value));
            self.registers.insert(code, value);
            Ok(())
        }
    }

    impl<B: VcpBus> Monitor<B> {
        fn with_bus(bus: B, is_dry_run: bool) -> Self {
            Self {
                bus,
                is_dry_run,
                pause: |_| {},
            }
        }
    }

    fn scripted(script: &[Option<Reply>]) -> Monitor<MockBus> {
        let bus = MockBus {
            script: script.iter().copied().collect(),
            ..MockBus::default()
        };
        Monitor::with_bus(bus, false)
    }

    fn error_text(result: Result<()>) -> String {
        format!("{:#}", result.unwrap_err())
    }

    #[test]
    fn read_decodes_reply_and_adds_context() {
        let brightness = controls::get("brightness");
        let mut monitor = scripted(&[Some(Reply::Value(42))]);
        assert_eq!(monitor.read(brightness).unwrap(), Some(42));
        let mut monitor = scripted(&[Some(Reply::Unsupported)]);
        assert_eq!(monitor.read(brightness).unwrap(), None);
        let error = scripted(&[None]).read(brightness).unwrap_err();
        let context = tf(
            "Failed to read {label}",
            &[("label", brightness.display_label())],
        );
        assert_eq!(format!("{error:#}"), format!("{context}: bus error"));
    }

    #[test]
    fn write_rejects_out_of_range_value() {
        let mut monitor = scripted(&[]);
        let volume = controls::get("volume");
        let args = [("label", volume.display_label()), ("value", "60")];
        let expected = tf("{label}: value {value} is not allowed", &args);
        assert_eq!(error_text(monitor.write(volume, 60)), expected);
        assert!(monitor.bus.writes.is_empty());
    }

    #[test]
    fn dry_run_never_touches_the_bus() {
        let mut monitor = Monitor::with_bus(MockBus::default(), true);
        monitor.write(controls::get("brightness"), 30).unwrap();
        assert!(monitor.bus.writes.is_empty());
        assert_eq!(monitor.bus.reads, 0);
    }

    #[test]
    fn write_waits_until_readback_matches() {
        let stale = Some(Reply::Value(10));
        let mut monitor = scripted(&[stale, stale, Some(Reply::Value(30))]);
        monitor.write(controls::get("brightness"), 30).unwrap();
        assert_eq!(monitor.bus.writes, [(0x10, 30)]);
        assert_eq!(monitor.bus.reads, 3);
    }

    #[test]
    fn write_fails_when_screen_keeps_old_value() {
        let brightness = controls::get("brightness");
        let mut monitor = scripted(&[Some(Reply::Value(10))]);
        let error = error_text(monitor.write(brightness, 30));
        let args = [("label", brightness.display_label()), ("value", "30 / 100")];
        let expected = tf("The monitor did not accept {label}: {value}", &args);
        assert_eq!(error, expected);

        let mode = controls::get("mode");
        let mut monitor = scripted(&[Some(Reply::Value(0x0227))]);
        let error = error_text(monitor.write(mode, HDR));
        let args = [
            ("label", mode.display_label()),
            ("value", &mode.describe(HDR)),
        ];
        let expected = tf(
            "The monitor did not accept {label}: {value} (an HDR signal is required)",
            &args,
        );
        assert_eq!(error, expected);
    }

    #[test]
    fn write_reports_bus_error_without_reading_back() {
        let brightness = controls::get("brightness");
        let mut monitor = scripted(&[]);
        monitor.bus.fails_writes = true;
        let error = error_text(monitor.write(brightness, 30));
        let context = tf(
            "Failed to write {label}",
            &[("label", brightness.display_label())],
        );
        assert_eq!(error, format!("{context}: bus error"));
        assert_eq!(monitor.bus.reads, 0);
    }

    #[test]
    fn write_reports_readback_error() {
        let mut monitor = scripted(&[None]);
        let error = error_text(monitor.write(controls::get("brightness"), 30));
        assert!(error.contains("bus error"), "{error}");
    }

    #[test]
    fn apply_writes_mode_only_when_it_differs() {
        let values: Values = [
            ("mode", 0x22),
            ("bi", 0),
            ("brightness", 30),
            ("contrast", 40),
            ("sharpness", 5),
            ("lowblue", 2),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect();
        let others = [(0x81, 0), (0x10, 30), (0x12, 40), (0x87, 5), (0x19, 2)];

        let mut monitor = scripted(&[]);
        monitor.bus.registers.insert(0xDC, 0x22);
        monitor.apply(&values).unwrap();
        assert_eq!(monitor.bus.writes, others);

        let mut monitor = scripted(&[]);
        monitor.bus.registers.insert(0xDC, 0x0227);
        monitor.apply(&values).unwrap();
        assert_eq!(monitor.bus.writes.first(), Some(&(0xDC, 0x22)));
        assert_eq!(monitor.bus.writes.get(1..), Some(&others[..]));
    }

    fn feed(readings: &[i32]) -> Result<Values> {
        let mut readings = readings.iter();
        read_stable(|| {
            let value = readings.next().context("monitor offline")?;
            Ok(Values::from([("brightness".into(), *value)]))
        })
    }

    #[test]
    fn stable_reading_needs_two_equal_results() {
        assert_eq!(feed(&[5, 5]).unwrap()["brightness"], 5);
        assert_eq!(feed(&[100, 51, 51]).unwrap()["brightness"], 51);
        assert!(
            feed(&[1, 2, 3, 4, 5, 5]).is_err(),
            "must give up if the value keeps changing"
        );
        assert!(feed(&[1]).is_err(), "a failed read must be reported");
    }
}
