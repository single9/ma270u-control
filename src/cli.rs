//! 命令列介面。

use anyhow::{Context, Result, bail};

use crate::automation::{Rules, format_time, parse_mode, parse_time};
use crate::controls::{self, CONTROLS, Control, Kind};
use crate::i18n::{tf, tr};
use crate::monitor::Monitor;
use crate::windows::Windows;
use crate::{daemon, panel, profiles};

const USAGE: &str = "\
BenQ MA270U control tool; run without arguments to open the GUI

Usage:
  ma270u get [control...]           read current settings
  ma270u set CONTROL VALUE          e.g. set brightness 60, set volume +5, set mode coding
  ma270u profile list
  ma270u profile save|apply|delete NAME
  ma270u tray                       background service: tray icon and auto-switching
  ma270u panel                      open the small panel at the pointer; bindable to a shortcut
  ma270u schedule [add 22:00 PROFILE | delete 22:00]
  ma270u app [add APP MODE | delete APP]
  ma270u windows                    list names of open apps, for use with app

Controls:";

fn usage() -> String {
    let mut out = tr(USAGE).to_string();
    for control in CONTROLS {
        let values = match control.kind {
            Kind::Range { min, max } => format!("{min}–{max}"),
            Kind::Switch { .. } => "on, off".into(),
            Kind::ColorWeak => tr("off, red1–red10, green1–green10").into(),
            Kind::Choice(list) => controls::keys(list),
        };
        let label = control.display_label();
        out += &format!("\n  {:12} {label} ({values})", control.name);
    }
    out
}

fn lookup(name: &str) -> Result<&'static Control> {
    controls::find(name).with_context(|| {
        tf(
            "No control named \"{name}\"; run ma270u --help to see the list",
            &[("name", name)],
        )
    })
}

fn minute(text: &str) -> Result<u16> {
    parse_time(text).context(tr("Time format is 22:00"))
}

fn unknown() -> Result<()> {
    bail!("{}\n\n{}", tr("Unrecognized command"), usage())
}

fn get(names: &[&str]) -> Result<()> {
    let list: Vec<&Control> = if names.is_empty() {
        CONTROLS.iter().collect()
    } else {
        names
            .iter()
            .map(|name| lookup(name))
            .collect::<Result<_>>()?
    };
    let mut monitor = Monitor::open()?;
    for control in list {
        let value = monitor
            .read(control)?
            .map_or(tr("Not supported in the current mode").into(), |value| {
                control.describe(value)
            });
        let args = [
            ("key", &*format!("{:12}", control.name)),
            ("label", control.display_label()),
            ("value", &value),
        ];
        println!("{}", tf("{key} {label}: {value}", &args));
    }
    Ok(())
}

fn set(name: &str, text: &str) -> Result<()> {
    let control = lookup(name)?;
    let mut monitor = Monitor::open()?;
    let value = control.parse(text, || {
        monitor.read(control)?.with_context(|| {
            let args = [("label", control.display_label())];
            tf("{label} is not supported in the current mode", &args)
        })
    })?;
    monitor.write(control, value)
}

fn profile(args: &[&str]) -> Result<()> {
    match *args {
        ["list"] => {
            for (name, values) in profiles::load()? {
                let args = [("name", &*name), ("value", &profiles::summary(&values))];
                println!("{}", tf("{name}: {value}", &args));
            }
            Ok(())
        }
        ["save", name] => profiles::put(name, Monitor::open()?.capture()?),
        ["apply", name] => {
            let values = profiles::find(name)?;
            Monitor::open()?.apply(&values)
        }
        ["delete", name] => profiles::delete(name),
        _ => unknown(),
    }
}

fn schedule(args: &[&str]) -> Result<()> {
    let mut rules = Rules::load()?;
    match *args {
        [] => {
            for slot in &rules.schedule {
                println!("{} {}", format_time(slot.minute), slot.profile);
            }
            return Ok(());
        }
        ["add", time, profile] => {
            profiles::find(profile)?;
            rules.set_slot(minute(time)?, profile);
        }
        ["delete", time] => {
            let minute = minute(time)?;
            if !rules.remove_slot(minute) {
                bail!(tf("No schedule entry at {time}", &[("time", time)]));
            }
        }
        _ => return unknown(),
    }
    rules.save()
}

fn app(args: &[&str]) -> Result<()> {
    let mut rules = Rules::load()?;
    match *args {
        [] => {
            let mode = controls::get("mode");
            for rule in &rules.apps {
                println!("{} {}", rule.class, mode.describe(rule.mode));
            }
            return Ok(());
        }
        ["add", class, mode] => rules.set_app(class, parse_mode(mode)?),
        ["delete", class] => {
            if !rules.remove_app(class) {
                bail!(tf("No rule for \"{class}\"", &[("class", class)]));
            }
        }
        _ => return unknown(),
    }
    rules.save()
}

fn windows() -> Result<()> {
    for class in Windows::connect()?.open_classes() {
        println!("{class}");
    }
    Ok(())
}

/// 執行命令列指令；`args` 不含程式名稱。
pub fn run(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["-h" | "--help" | "help"] => println!("{}", usage()),
        ["-V" | "--version"] => println!("ma270u {}", env!("CARGO_PKG_VERSION")),
        ["get", names @ ..] => get(names)?,
        ["set", name, value] => set(name, value)?,
        ["profile", rest @ ..] => profile(rest)?,
        ["schedule", rest @ ..] => schedule(rest)?,
        ["app", rest @ ..] => app(rest)?,
        ["tray"] => daemon::run()?,
        ["panel"] => panel::run()?,
        ["windows"] => windows()?,
        _ => unknown()?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_arguments_are_rejected() {
        assert!(lookup("brightness").is_ok());
        assert!(lookup("bogus").is_err());
        assert!(minute("25:00").is_err());
        assert!(run(&["bogus".into()]).is_err());
        assert!(profile(&["save"]).is_err(), "缺少名稱");
    }

    #[test]
    fn usage_lists_every_control() {
        let usage = usage();
        assert!(CONTROLS.iter().all(|control| usage.contains(control.name)));
    }
}
