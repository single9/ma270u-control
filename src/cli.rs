use crate::controls::{self, CONTROLS, Kind};
use crate::monitor::Monitor;
use crate::profiles;

const USAGE: &str = "\
BenQ MA270U 控制工具；不帶參數會開啟圖形介面

用法：
  ma270u get [項目...]              讀取目前設定
  ma270u set 項目 值                例：set brightness 60、set volume +5、set mode coding
  ma270u profile list
  ma270u profile save|apply|delete 名稱

項目：";

fn usage() -> String {
    let mut out = USAGE.to_string();
    for c in CONTROLS {
        let values = match c.kind {
            Kind::Range { min, max } => format!("{min}–{max}"),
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
            let all = profiles::load()?;
            let (_, values) = all
                .iter()
                .find(|(n, _)| n == name)
                .ok_or_else(|| format!("沒有名為「{name}」的情境"))?;
            Monitor::open()?.apply(values)?;
        }
        ["profile", "delete", name] => profiles::delete(name)?,
        _ => return Err(format!("看不懂的指令\n\n{}", usage())),
    }
    Ok(())
}
