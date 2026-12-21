use crate::automation::{Rules, format_time, parse_time};
use crate::controls::{self, CONTROLS, Kind};
use crate::monitor::Monitor;
use crate::windows::Windows;
use crate::{daemon, profiles};

const USAGE: &str = "\
BenQ MA270U 控制工具；不帶參數會開啟圖形介面

用法：
  ma270u get [項目...]              讀取目前設定
  ma270u set 項目 值                例：set brightness 60、set volume +5、set mode coding
  ma270u profile list
  ma270u profile save|apply|delete 名稱
  ma270u tray                       背景程式：系統匣圖示與自動切換
  ma270u schedule [add 22:00 情境 | delete 22:00]
  ma270u app [add 程式 色彩模式 | delete 程式]
  ma270u windows                    列出開啟中的程式名稱，供 app 使用

項目：";

fn usage() -> String {
    let mut out = USAGE.to_string();
    for c in CONTROLS {
        let values = match c.kind {
            Kind::Range { min, max } => format!("{min}–{max}"),
            Kind::Switch { .. } => "on, off".into(),
            Kind::ColorWeak => "off、red1–red10、green1–green10".into(),
            Kind::Choice(list) => list.iter().map(|c| c.key).collect::<Vec<_>>().join(", "),
        };
        out += &format!("\n  {:12} {}（{values}）", c.name, c.label);
    }
    out
}

fn lookup(name: &str) -> Result<&'static controls::Control, String> {
    controls::find(name)
        .ok_or_else(|| format!("沒有「{name}」這個項目，執行 ma270u --help 查看清單"))
}

fn minute(text: &str) -> Result<u16, String> {
    parse_time(text).ok_or_else(|| "時間格式是 22:00".into())
}

pub fn run(args: &[String]) -> Result<(), String> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["-h" | "--help" | "help"] => println!("{}", usage()),
        ["-V" | "--version"] => println!("ma270u {}", env!("CARGO_PKG_VERSION")),
        ["get", ref names @ ..] => {
            let list = if names.is_empty() {
                CONTROLS.iter().collect()
            } else {
                names
                    .iter()
                    .map(|n| lookup(n))
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mon = Monitor::open()?;
            for c in list {
                let v = mon
                    .read(c)?
                    .map_or("目前模式不支援".into(), |v| c.describe(v));
                println!("{:12} {}：{v}", c.name, c.label);
            }
        }
        ["set", name, value] => {
            let c = lookup(name)?;
            let mon = Monitor::open()?;
            let v = c.parse(value, || {
                mon.read(c)?
                    .ok_or_else(|| format!("目前模式不支援{}", c.label))
            })?;
            mon.write(c, v)?;
        }
        ["profile", "list"] => {
            for (name, values) in profiles::load()? {
                println!("{name}：{}", profiles::summary(&values));
            }
        }
        ["profile", "save", name] => {
            profiles::put(name, Monitor::open()?.capture()?)?;
        }
        ["profile", "apply", name] => {
            Monitor::open()?.apply(&profiles::find(name)?)?;
        }
        ["profile", "delete", name] => profiles::delete(name)?,
        ["tray"] => daemon::run()?,
        ["windows"] => Windows::connect()?
            .open_classes()
            .iter()
            .for_each(|c| println!("{c}")),
        ["schedule"] => {
            for s in Rules::load()?.schedule {
                println!("{} {}", format_time(s.minute), s.profile);
            }
        }
        ["schedule", "add", time, profile] => {
            profiles::find(profile)?;
            let mut rules = Rules::load()?;
            rules.set_slot(minute(time)?, profile);
            rules.save()?;
        }
        ["schedule", "delete", time] => {
            let (mut rules, t) = (Rules::load()?, minute(time)?);
            if !rules.schedule.iter().any(|s| s.minute == t) {
                return Err(format!("沒有 {time} 的定時"));
            }
            rules.schedule.retain(|s| s.minute != t);
            rules.save()?;
        }
        ["app"] => {
            for a in Rules::load()?.apps {
                println!("{} {}", a.class, controls::get("mode").describe(a.mode));
            }
        }
        ["app", "add", class, mode] => {
            let mode = controls::get("mode").parse(mode, || Err(String::new()))?;
            let mut rules = Rules::load()?;
            rules.set_app(class, mode);
            rules.save()?;
        }
        ["app", "delete", class] => {
            let mut rules = Rules::load()?;
            let before = rules.apps.len();
            rules.apps.retain(|a| !a.class.eq_ignore_ascii_case(class));
            if rules.apps.len() == before {
                return Err(format!("沒有「{class}」的規則"));
            }
            rules.save()?;
        }
        _ => return Err(format!("看不懂的指令\n\n{}", usage())),
    }
    Ok(())
}
