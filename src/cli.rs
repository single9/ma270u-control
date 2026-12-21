//! 命令列介面。

use anyhow::{Context, Result, bail};

use crate::automation::{Rules, format_time, parse_mode, parse_time};
use crate::controls::{self, CONTROLS, Control, Kind};
use crate::monitor::Monitor;
use crate::windows::Windows;
use crate::{daemon, panel, profiles};

const USAGE: &str = "\
BenQ MA270U 控制工具；不帶參數會開啟圖形介面

用法：
  ma270u get [項目...]              讀取目前設定
  ma270u set 項目 值                例：set brightness 60、set volume +5、set mode coding
  ma270u profile list
  ma270u profile save|apply|delete 名稱
  ma270u tray                       背景程式：系統匣圖示與自動切換
  ma270u panel                      在游標旁開啟亮度小面板，可綁定快速鍵
  ma270u schedule [add 22:00 情境 | delete 22:00]
  ma270u app [add 程式 色彩模式 | delete 程式]
  ma270u windows                    列出開啟中的程式名稱，供 app 使用

項目：";

fn usage() -> String {
    let mut out = USAGE.to_string();
    for control in CONTROLS {
        let values = match control.kind {
            Kind::Range { min, max } => format!("{min}–{max}"),
            Kind::Switch { .. } => "on, off".into(),
            Kind::ColorWeak => "off、red1–red10、green1–green10".into(),
            Kind::Choice(list) => controls::keys(list),
        };
        out += &format!("\n  {:12} {} ({values})", control.name, control.label);
    }
    out
}

fn lookup(name: &str) -> Result<&'static Control> {
    controls::find(name)
        .with_context(|| format!("沒有「{name}」這個項目，執行 ma270u --help 查看清單"))
}

fn minute(text: &str) -> Result<u16> {
    parse_time(text).context("時間格式是 22:00")
}

fn unknown() -> Result<()> {
    bail!("看不懂的指令\n\n{}", usage())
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
            .map_or("目前模式不支援".into(), |value| {
                control.describe(value)
            });
        println!("{:12} {}：{value}", control.name, control.label);
    }
    Ok(())
}

fn set(name: &str, text: &str) -> Result<()> {
    let control = lookup(name)?;
    let mut monitor = Monitor::open()?;
    let value = control.parse(text, || {
        monitor
            .read(control)?
            .with_context(|| format!("目前模式不支援{}", control.label))
    })?;
    monitor.write(control, value)
}

fn profile(args: &[&str]) -> Result<()> {
    match *args {
        ["list"] => {
            for (name, values) in profiles::load()? {
                println!("{name}：{}", profiles::summary(&values));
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
                bail!("沒有 {time} 的定時");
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
                bail!("沒有「{class}」的規則");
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
