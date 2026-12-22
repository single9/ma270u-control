//! Command-line interface.

use anyhow::{Context, Result, bail};

use crate::automation::{Rules, format_time, parse_mode, parse_time};
use crate::controls::{self, CONTROLS, Control, Kind};
use crate::i18n::{Language, tf, tr};
use crate::monitor::Monitor;
use crate::windows::Windows;
use crate::{config, daemon, panel, profiles};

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
  ma270u lang [auto|en|zh-TW]       show or save the interface language
  ma270u --lang LANG [command]      use auto, en or zh-TW for this run only

Controls:";

/// Usage errors of `--lang`.
#[derive(Debug, PartialEq, Eq)]
pub enum LangError {
    /// No language name follows.
    Missing,
    /// Unsupported language name.
    Invalid(String),
}

impl LangError {
    /// Message for the user.
    pub fn message(&self) -> String {
        match self {
            Self::Missing => tr("--lang needs a value: auto, en or zh-TW").into(),
            Self::Invalid(value) => unsupported(value),
        }
    }
}

fn unsupported(value: &str) -> String {
    tf(
        "Unsupported language \"{value}\"; use auto, en or zh-TW",
        &[("value", value)],
    )
}

/// Take `--lang` before the subcommand, returning the language and remaining arguments; the last one wins.
/// The language is `None` when the option is absent, unlike an explicit `--lang auto`.
pub fn split_lang(mut args: &[String]) -> Result<(Option<Language>, &[String]), LangError> {
    let mut lang = None;
    while let Some((first, mut rest)) = args.split_first() {
        let value = if first == "--lang" {
            let (value, after) = rest.split_first().ok_or(LangError::Missing)?;
            rest = after;
            value.as_str()
        } else if let Some(value) = first.strip_prefix("--lang=") {
            value
        } else {
            break;
        };
        let parsed = Language::parse(value).ok_or_else(|| LangError::Invalid(value.into()))?;
        lang = Some(parsed);
        args = rest;
    }
    Ok((lang, args))
}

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

fn save_language(value: &str, save: impl FnOnce(Language) -> Result<()>) -> Result<()> {
    let lang = Language::parse(value).with_context(|| unsupported(value))?;
    save(lang)
}

fn language(args: &[&str]) -> Result<()> {
    match *args {
        [] => println!("{}", config::language()?.as_str()),
        [value] => save_language(value, config::set_language)?,
        _ => return unknown(),
    }
    Ok(())
}

fn windows() -> Result<()> {
    for class in Windows::connect()?.open_classes() {
        println!("{class}");
    }
    Ok(())
}

/// Run a command-line command; `args` excludes the program name.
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
        ["lang", rest @ ..] => language(rest)?,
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
        assert!(profile(&["save"]).is_err(), "missing name");
    }

    fn split(args: &[&str]) -> Result<(Option<Language>, Vec<String>), LangError> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).into()).collect();
        split_lang(&args).map(|(lang, rest)| (lang, rest.to_vec()))
    }

    #[test]
    fn lang_option_is_split_from_the_command() {
        let get = vec!["get".to_string()];
        assert_eq!(split(&["get"]), Ok((None, get.clone())));
        assert_eq!(
            split(&["--lang", "auto", "get"]),
            Ok((Some(Language::Auto), get.clone()))
        );
        assert_eq!(
            split(&["--lang", "en", "get"]),
            Ok((Some(Language::En), get.clone()))
        );
        assert_eq!(split(&["--lang=en", "get"]), Ok((Some(Language::En), get)));
        assert_eq!(
            split(&["--lang", "zh-TW"]),
            Ok((Some(Language::ZhTw), vec![]))
        );
        assert_eq!(split(&["--lang"]), Err(LangError::Missing));
        for args in [&["--lang", "fr"][..], &["--lang=fr"]] {
            assert_eq!(split(args), Err(LangError::Invalid("fr".into())));
        }
        assert!(LangError::Invalid("fr".into()).message().contains("fr"));
    }

    #[test]
    fn lang_command_saves_only_valid_values() {
        let mut saved = None;
        save_language("zh-tw", |lang| {
            saved = Some(lang);
            Ok(())
        })
        .unwrap();
        assert_eq!(saved, Some(Language::ZhTw));
        assert!(save_language("fr", |_| bail!("must not write")).is_err());
        assert!(save_language("en", |_| bail!("write failed")).is_err());
        assert!(run(&["lang".into(), "en".into(), "x".into()]).is_err());
    }

    #[test]
    fn usage_lists_every_control() {
        let usage = usage();
        assert!(CONTROLS.iter().all(|control| usage.contains(control.name)));
    }
}
