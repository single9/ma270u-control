//! UI string translation: English strings in the code are the `msgid`; zh-TW lives in the embedded `po/zh_TW.po`.

use std::collections::HashMap;
use std::env;
use std::sync::OnceLock;

use anyhow::Result;

use crate::config;

type Catalog = HashMap<String, String>;

const ZH_TW: &str = include_str!("../po/zh_TW.po");

static CATALOG: OnceLock<Option<Catalog>> = OnceLock::new();

/// UI language setting.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// Follow the system locale.
    #[default]
    Auto,
    /// English.
    En,
    /// Traditional Chinese (Taiwan).
    ZhTw,
}

impl Language {
    /// Parse a language name, case-insensitively; `None` if unsupported.
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "en" | "en_us" | "en-us" => Some(Self::En),
            "zh" | "zh_tw" | "zh-tw" | "zh_hant" | "zh-hant" => Some(Self::ZhTw),
            _ => None,
        }
    }

    /// Name used for storage and display.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::En => "en",
            Self::ZhTw => "zh-TW",
        }
    }
}

/// One entry of a `.po` file.
#[derive(Default)]
struct Entry {
    id: String,
    text: String,
    is_fuzzy: bool,
}

/// Which field a continuation line is appended to.
#[derive(Default, Clone, Copy, PartialEq)]
enum Field {
    #[default]
    None,
    Id,
    Text,
}

#[derive(Default)]
struct Parser {
    entries: Vec<Entry>,
    entry: Entry,
    field: Field,
}

impl Parser {
    fn line(&mut self, line: &str) {
        if line.starts_with('#') || line.starts_with("msgid ") {
            self.finish();
        }
        if let Some(flags) = line.strip_prefix("#,") {
            self.entry.is_fuzzy |= flags.split(',').any(|flag| flag.trim() == "fuzzy");
        } else if let Some(rest) = line.strip_prefix("msgid ") {
            self.field = Field::Id;
            self.append(rest);
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            self.field = Field::Text;
            self.append(rest);
        } else if line.starts_with('"') {
            self.append(line);
        }
    }

    fn append(&mut self, quoted: &str) {
        let target = match self.field {
            Field::Id => &mut self.entry.id,
            Field::Text => &mut self.entry.text,
            Field::None => return,
        };
        let inner = quoted
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'));
        target.push_str(&unescape(inner.unwrap_or_default()));
    }

    /// Push the previous entry once its `msgstr` has been read.
    fn finish(&mut self) {
        if self.field == Field::Text {
            self.entries.push(std::mem::take(&mut self.entry));
            self.field = Field::None;
        }
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// All entries, including the header and untranslated ones.
fn entries(source: &str) -> Vec<Entry> {
    let mut parser = Parser::default();
    for line in source.lines() {
        parser.line(line.trim());
    }
    parser.finish();
    parser.entries
}

/// Usable translations; skips the header, `fuzzy` entries and empty `msgstr`.
fn parse_po(source: &str) -> Catalog {
    entries(source)
        .into_iter()
        .filter(|e| !e.is_fuzzy && !e.id.is_empty() && !e.text.is_empty())
        .map(|e| (e.id, e.text))
        .collect()
}

/// Returns `true` if the locale name is Traditional Chinese.
fn is_traditional_chinese(locale: &str) -> bool {
    let name = locale.split(['.', '@']).next().unwrap_or_default();
    let name = name.to_ascii_lowercase().replace('-', "_");
    ["zh_tw", "zh_hk", "zh_hant"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Decide whether to use Traditional Chinese from `LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`, in that order.
fn wants_zh_tw(var: impl Fn(&str) -> Option<String>) -> bool {
    let language = var("LANGUAGE").unwrap_or_default();
    for item in language.split(':') {
        if is_traditional_chinese(item) {
            return true;
        }
        let item = item.to_ascii_lowercase();
        if item.starts_with("en") || item == "c" || item == "posix" {
            return false;
        }
    }
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| var(name).filter(|value| !value.is_empty()))
        .is_some_and(|locale| is_traditional_chinese(&locale))
}

/// Check the command-line option, then the saved setting; `Auto` follows the environment variables.
fn use_zh_tw(cli: Option<Language>, saved: Language, var: impl Fn(&str) -> Option<String>) -> bool {
    match cli.unwrap_or(saved) {
        Language::Auto => wants_zh_tw(var),
        Language::En => false,
        Language::ZhTw => true,
    }
}

fn load(is_zh_tw: bool) -> Option<Catalog> {
    is_zh_tw.then(|| parse_po(ZH_TW))
}

fn env_var(name: &str) -> Option<String> {
    env::var(name).ok()
}

/// Set the language of this process; must be called before the first [`tr`] or [`tf`].
///
/// The saved setting is read only when `cli` is `None`; `Some(Language::Auto)` ignores it.
///
/// # Errors
///
/// Returns why the saved setting could not be read. The language is set even then, from the
/// environment variables, so the caller can report the error in that language.
pub fn init(cli: Option<Language>) -> Result<()> {
    // Read the settings before initializing the translation table: error messages use the table too
    let saved = match cli {
        None => config::language(),
        Some(lang) => Ok(lang),
    };
    let lang = saved.as_ref().copied().unwrap_or_default();
    CATALOG.get_or_init(|| load(use_zh_tw(cli, lang, env_var)));
    saved.map(drop)
}

/// Translation table for the current locale; uses only environment variables if [`init`] was not called.
fn catalog() -> Option<&'static Catalog> {
    CATALOG.get_or_init(|| load(wants_zh_tw(env_var))).as_ref()
}

/// Translate a string; returns `msgid` for English locales or missing translations.
pub fn tr(msgid: &'static str) -> &'static str {
    catalog()
        .and_then(|catalog| catalog.get(msgid))
        .map_or(msgid, String::as_str)
}

/// Translate, then replace `{key}` with the matching value.
pub fn tf(msgid: &'static str, args: &[(&str, &str)]) -> String {
    fill(tr(msgid), args)
}

/// Scans only once, so braces in substituted values are not replaced again.
fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((head, tail)) = rest.split_once('{') {
        out.push_str(head);
        let found = tail.split_once('}').and_then(|(key, after)| {
            let (_, value) = args.iter().find(|(name, _)| *name == key)?;
            Some((value, after))
        });
        match found {
            Some((value, after)) => {
                out.push_str(value);
                rest = after;
            }
            None => {
                out.push('{');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn parses_entries_and_skips_unusable_ones() {
        let catalog = parse_po(
            r#"
msgid ""
msgstr "Content-Type: text/plain; charset=UTF-8\n"

# 註解
msgid "one"
msgstr "一"

msgid ""
"two "
"lines"
msgstr ""
"兩"
"行"

msgid "a\n\"b\"\\\t"
msgstr "甲\n\"乙\"\\\t"

#, fuzzy
msgid "guess"
msgstr "猜"

msgid "empty"
msgstr ""
"#,
        );
        let expected = [
            ("one", "一"),
            ("two lines", "兩行"),
            ("a\n\"b\"\\\t", "甲\n\"乙\"\\\t"),
        ];
        let expected: Catalog = expected
            .into_iter()
            .map(|(id, text)| (id.into(), text.into()))
            .collect();
        assert_eq!(catalog, expected);
    }

    fn detect(vars: &[(&str, &str)]) -> bool {
        wants_zh_tw(|name| {
            let found = vars.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).into())
        })
    }

    #[test]
    fn locale_priority() {
        assert!(detect(&[("LANGUAGE", "zh_TW:en"), ("LANG", "C")]));
        assert!(!detect(&[("LANGUAGE", "en:zh_TW"), ("LANG", "zh_TW")]));
        assert!(!detect(&[("LANGUAGE", "C:zh_TW")]));
        assert!(!detect(&[("LANGUAGE", "EN:zh_TW")]));
        assert!(!detect(&[("LANGUAGE", "posix:zh_TW")]));
        assert!(detect(&[("LANGUAGE", "fr:zh_TW")]));
        assert!(detect(&[("LANGUAGE", "fr"), ("LANG", "zh_TW")]));
        assert!(!detect(&[("LC_ALL", "C"), ("LC_MESSAGES", "zh_TW")]));
        assert!(!detect(&[("LC_MESSAGES", "en_US"), ("LANG", "zh_TW")]));
        assert!(detect(&[("LC_ALL", ""), ("LANG", "zh_TW")]));
    }

    #[test]
    fn locale_names() {
        for locale in ["zh_TW.UTF-8", "zh-tw", "zh_HK", "zh_Hant", "zh-Hant@x"] {
            assert!(detect(&[("LANG", locale)]), "{locale}");
        }
        for locale in ["C", "POSIX", "en_US.UTF-8", "zh_CN.UTF-8", ""] {
            assert!(!detect(&[("LANG", locale)]), "{locale}");
        }
        assert!(!detect(&[]));
    }

    #[test]
    fn language_names() {
        let names = [
            (Language::Auto, &["auto", "AUTO"][..]),
            (Language::En, &["en", "en_US", "en-us"][..]),
            (
                Language::ZhTw,
                &["zh", "zh_TW", "zh-tw", "zh_Hant", "zh-hant"][..],
            ),
        ];
        for (lang, texts) in names {
            for text in texts {
                assert_eq!(Language::parse(text), Some(lang), "{text}");
            }
            assert_eq!(Language::parse(lang.as_str()), Some(lang));
        }
        for text in ["", "fr", "zh_CN"] {
            assert_eq!(Language::parse(text), None, "{text}");
        }
    }

    #[test]
    fn language_precedence() {
        use Language::{Auto, En, ZhTw};
        let zh_env = |_: &str| Some("zh_TW".to_string());
        let en_env = |_: &str| Some("en".to_string());
        assert!(!use_zh_tw(Some(En), ZhTw, zh_env));
        assert!(use_zh_tw(Some(ZhTw), En, en_env));
        assert!(use_zh_tw(Some(Auto), En, zh_env));
        assert!(!use_zh_tw(Some(Auto), ZhTw, en_env));
        assert!(!use_zh_tw(None, En, zh_env));
        assert!(use_zh_tw(None, ZhTw, en_env));
        assert!(use_zh_tw(None, Auto, zh_env));
        assert!(!use_zh_tw(None, Auto, en_env));
    }

    #[test]
    fn placeholders_are_substituted() {
        let args = [("a", "{b}"), ("b", "2")];
        assert_eq!(fill("{a}/{b}/{a}", &args), "{b}/2/{b}");
        assert_eq!(fill("{c} { {b}", &args), "{c} { 2");
        assert_eq!(
            tf("{n} items {unknown}", &[("n", "3")]),
            "3 items {unknown}"
        );
    }

    fn placeholders(text: &str) -> BTreeSet<&str> {
        text.split('{')
            .skip(1)
            .filter_map(|part| part.split_once('}').map(|(name, _)| name))
            .collect()
    }

    #[test]
    fn catalog_is_complete() {
        let template = entries(include_str!("../po/ma270u.pot"));
        let catalog = parse_po(ZH_TW);
        assert!(template.len() > 1, "the template must not be empty");
        for entry in template.iter().filter(|e| !e.id.is_empty()) {
            let translated = catalog.get(&entry.id);
            assert!(translated.is_some(), "missing translation: {}", entry.id);
            assert_eq!(
                translated.map(|text| placeholders(text)),
                Some(placeholders(&entry.id)),
                "{}",
                entry.id
            );
        }
    }
}
