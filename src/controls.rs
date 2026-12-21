//! 可調整項目與 VCP 碼對照。
//!
//! 編碼與電子紙共用 0x27，靠高位元組區分，必須整個 16 位元一起寫入。

use anyhow::{Context, Result, bail};

use crate::i18n::{tf, tr};

/// 選項清單中的一項。
pub struct Choice {
    pub key: &'static str,
    pub value: i32,
    /// 英文名稱 (`msgid`)；顯示時用 `display_label`
    pub label: &'static str,
}

impl Choice {
    /// 目前語系的名稱。
    pub fn display_label(&self) -> &'static str {
        tr(self.label)
    }
}

/// 項目的值型態。
pub enum Kind {
    Range {
        min: i32,
        max: i32,
    },
    Choice(&'static [Choice]),
    Switch {
        on: i32,
        off: i32,
    },
    /// -10 (紅) 到 10 (綠)，0 為關閉
    ColorWeak,
}

/// 一個可調整的項目。
pub struct Control {
    pub name: &'static str,
    pub code: u8,
    /// 英文名稱 (`msgid`)；顯示時用 `display_label`
    pub label: &'static str,
    pub kind: Kind,
}

const fn option(key: &'static str, value: i32, label: &'static str) -> Choice {
    Choice { key, value, label }
}
const fn range(name: &'static str, code: u8, label: &'static str, max: i32) -> Control {
    Control {
        name,
        code,
        label,
        kind: Kind::Range { min: 0, max },
    }
}
const fn choice(
    name: &'static str,
    code: u8,
    label: &'static str,
    list: &'static [Choice],
) -> Control {
    Control {
        name,
        code,
        label,
        kind: Kind::Choice(list),
    }
}

const fn switch(name: &'static str, code: u8, label: &'static str, on: i32, off: i32) -> Control {
    Control {
        name,
        code,
        label,
        kind: Kind::Switch { on, off },
    }
}

/// 需要 HDR 訊號才能切換的色彩模式。
pub const HDR: i32 = 0x23;

/// 所有項目，也是 `ma270u get` 的列出順序。
pub static CONTROLS: &[Control] = &[
    choice(
        "mode",
        0xDC,
        "Color Mode",
        &[
            option("coding", 0x0227, "Coding"),
            option("epaper", 0x0427, "ePaper"),
            option("mbook", 0x0F, "M-book"),
            option("p3", 0x22, "Display P3"),
            option("srgb", 0x0A, "sRGB"),
            option("cinema", 0x32, "Cinema"),
            option("game", 0x28, "Game"),
            option("hdr", HDR, "HDR"),
            option("user", 0x12, "User"),
        ],
    ),
    range("brightness", 0x10, "Brightness", 100),
    range("contrast", 0x12, "Contrast", 100),
    range("sharpness", 0x87, "Sharpness", 10),
    range("lowblue", 0x19, "Low Blue Light", 5),
    choice(
        "bi",
        0x81,
        "Brightness Intelligence",
        &[
            option("off", 0, "Off"),
            option("color", 1, "Brightness + Color Temperature"),
            option("brightness", 2, "Brightness Only"),
        ],
    ),
    Control {
        name: "bi-sens",
        code: 0xE5,
        label: "Dimming Sensitivity",
        kind: Kind::Range { min: 1, max: 5 },
    },
    range("volume", 0x62, "Volume", 50),
    choice(
        "audio",
        0x94,
        "Audio Mode",
        &[
            option("standard", 1, "Standard"),
            option("dialogue", 2, "Dialogue"),
            option("music", 3, "Music"),
            option("cinema", 4, "Cinema"),
            option("game", 5, "Game"),
        ],
    ),
    switch("mute", 0x8D, "Mute", 1, 2),
    choice(
        "input",
        0x60,
        "Input Source",
        &[
            option("hdmi1", 0x11, "HDMI 1"),
            option("hdmi2", 0x12, "HDMI 2"),
            option("dp", 0x0F, "DisplayPort"),
            option("usbc", 0x15, "USB-C (unverified)"),
        ],
    ),
    choice(
        "scale",
        0x86,
        "Display Scaling",
        &[
            option("full", 2, "Fill"),
            option("aspect", 5, "Keep Aspect Ratio"),
            option("square", 1, "Square"),
        ],
    ),
    choice(
        "gamut",
        0x5F,
        "Color Gamut",
        &[
            option("native", 2, "Native"),
            option("srgb", 0, "sRGB"),
            option("p3", 3, "DCI-P3"),
        ],
    ),
    choice(
        "gamma",
        0x72,
        "Gamma",
        &[
            option("1.8", 0x50, "1.8"),
            option("2.0", 0x64, "2.0"),
            option("2.2", 0x78, "2.2"),
            option("2.4", 0x8C, "2.4"),
            option("2.6", 0xA0, "2.6"),
        ],
    ),
    choice(
        "temp",
        0x14,
        "Color Temperature",
        &[
            option("5000k", 0x04, "5000K"),
            option("6500k", 0x05, "6500K"),
            option("9300k", 0x08, "9300K"),
            option("user", 0x0B, "User"),
        ],
    ),
    range("red", 0x16, "Red Gain", 100),
    range("green", 0x18, "Green Gain", 100),
    range("blue", 0x1A, "Blue Gain", 100),
    Control {
        name: "colorweak",
        code: 0xFD,
        label: "Color Weakness Aid",
        kind: Kind::ColorWeak,
    },
    range("hue-red", 0x9B, "Red Hue", 100),
    range("hue-yellow", 0x9C, "Yellow Hue", 100),
    range("hue-green", 0x9D, "Green Hue", 100),
    range("hue-cyan", 0x9E, "Cyan Hue", 100),
    range("hue-blue", 0x9F, "Blue Hue", 100),
    range("hue-magenta", 0xA0, "Magenta Hue", 100),
    range("sat-red", 0x59, "Red Saturation", 100),
    range("sat-yellow", 0x5A, "Yellow Saturation", 100),
    range("sat-green", 0x5B, "Green Saturation", 100),
    range("sat-cyan", 0x5C, "Cyan Saturation", 100),
    range("sat-blue", 0x5D, "Blue Saturation", 100),
    range("sat-magenta", 0x5E, "Magenta Saturation", 100),
    // 以下是 OSD 選單裡的設定
    choice(
        "ama",
        0xF0,
        "AMA Response Time",
        &[
            option("off", 0, "Off"),
            option("high", 1, "High"),
            option("premium", 2, "Premium"),
        ],
    ),
    choice(
        "rgb-range",
        0xEE,
        "RGB Range",
        &[
            option("auto", 2, "Auto Detect"),
            option("full", 0, "Full 0–255"),
            option("limited", 1, "Limited 16–235"),
        ],
    ),
    switch("backlight", 0x13, "Backlight Control (HDR)", 1, 0),
    switch("input-auto", 0xF6, "Auto Input Switching", 1, 0),
    choice(
        "input-scan",
        0xBE,
        "Input Scan Time",
        &[
            option("short", 0, "Short"),
            option("standard", 1, "Standard"),
        ],
    ),
    choice(
        "usbc-config",
        0x69,
        "USB-C Configuration",
        &[
            option("usb3", 1, "USB 3.2 (4K 30 Hz)"),
            option("usb2", 0, "USB 2.0 (4K 60 Hz)"),
        ],
    ),
    switch("usbc-awake", 0x6A, "Keep USB-C Awake", 1, 0),
    switch("charging", 0x68, "Charge While Off", 1, 0),
    switch("led", 0x67, "Power LED", 1, 0),
    switch("res-notice", 0xEF, "Resolution Notice", 1, 0),
    choice(
        "language",
        0xCC,
        "OSD Language",
        &[
            option("zh-tw", 0x01, "繁體中文"),
            option("en", 0x02, "English"),
            option("fr", 0x03, "Français"),
            option("de", 0x04, "Deutsch"),
            option("it", 0x05, "Italiano"),
            option("ja", 0x06, "日本語"),
            option("ko", 0x07, "한국어"),
            option("ru", 0x09, "Русский"),
            option("es", 0x0A, "Español"),
            option("sv", 0x0B, "Svenska"),
            option("zh-cn", 0x0D, "简体中文"),
            option("pt", 0x0E, "Português"),
            option("ar", 0x0F, "العربية"),
            option("cs", 0x12, "Čeština"),
            option("nl", 0x14, "Nederlands"),
            option("hu", 0x1A, "Magyar"),
            option("pl", 0x1E, "Polski"),
            option("ro", 0x1F, "Română"),
        ],
    ),
];

/// 情境儲存的項目，也是套用順序：先切模式，其他值才會寫進正確的模式。
pub const PROFILE_KEYS: &[&str] = &[
    "mode",
    "bi",
    "brightness",
    "contrast",
    "sharpness",
    "lowblue",
];

/// 系統匣小面板上的滑桿。
pub const QUICK_KEYS: &[&str] = &["brightness", "lowblue", "volume"];

/// 依名稱尋找；用於使用者輸入與設定檔。
pub fn find(name: &str) -> Option<&'static Control> {
    CONTROLS.iter().find(|c| c.name == name)
}

/// 色彩模式的選項。
pub fn modes() -> &'static [Choice] {
    match find("mode").map(|control| &control.kind) {
        Some(Kind::Choice(list)) => list,
        _ => &[],
    }
}

/// 用於程式內部寫死的名稱；外部輸入請用 `find`。
#[expect(
    clippy::panic,
    reason = "名稱都是程式內的常數，寫錯會在第一次執行時就發現"
)]
pub fn get(name: &str) -> &'static Control {
    find(name).unwrap_or_else(|| panic!("undefined control {name}"))
}

impl Control {
    /// 目前語系的名稱。
    pub fn display_label(&self) -> &'static str {
        tr(self.label)
    }

    /// 滑桿的範圍；選項與開關沒有範圍。
    pub fn bounds(&self) -> (i32, i32) {
        match self.kind {
            Kind::Range { min, max } => (min, max),
            Kind::ColorWeak => (-10, 10),
            Kind::Choice(_) | Kind::Switch { .. } => (0, 0),
        }
    }

    fn allows(&self, v: i32) -> bool {
        match self.kind {
            Kind::Choice(list) => list.iter().any(|c| c.value == v),
            Kind::Switch { on, off } => v == on || v == off,
            _ => (self.bounds().0..=self.bounds().1).contains(&v),
        }
    }

    /// 螢幕原始值轉成工具使用的值。
    pub fn decode(&self, raw: u16) -> i32 {
        let [hi, lo] = raw.to_be_bytes().map(i32::from);
        match self.kind {
            Kind::ColorWeak => match lo {
                3 => -hi,
                4 => hi,
                _ => 0,
            },
            // 只有色彩模式的高位元組有意義
            Kind::Choice(_) if self.name != "mode" => lo,
            Kind::Switch { .. } => lo,
            _ => i32::from(raw),
        }
    }

    /// 轉成要寫入螢幕的值；不在允許範圍內時回傳 `None`。
    pub fn encode(&self, value: i32) -> Option<u16> {
        if !self.allows(value) {
            return None;
        }
        match self.kind {
            Kind::ColorWeak if value == 0 => Some(0),
            Kind::ColorWeak => {
                let level = u8::try_from(value.unsigned_abs()).ok()?;
                let color = if value < 0 { 3 } else { 4 };
                Some(u16::from_be_bytes([level, color]))
            }
            _ => u16::try_from(value).ok(),
        }
    }

    /// 選項值對應的英文代號。
    pub fn key_of(&self, v: i32) -> Option<&'static str> {
        match self.kind {
            Kind::Choice(list) => list.iter().find(|c| c.value == v).map(|c| c.key),
            _ => None,
        }
    }

    /// 給人看的值。
    pub fn describe(&self, v: i32) -> String {
        let unknown = || tf("Unknown 0x{value}", &[("value", &format!("{v:02x}"))]);
        match self.kind {
            Kind::Choice(list) => match list.iter().find(|c| c.value == v) {
                Some(c) => format!("{} ({})", c.display_label(), c.key),
                None => unknown(),
            },
            Kind::Switch { on, .. } if v == on => tr("On (on)").into(),
            Kind::Switch { off, .. } if v == off => tr("Off (off)").into(),
            Kind::Switch { .. } => unknown(),
            Kind::ColorWeak if v == 0 => format!("{} (off)", tr("Off")),
            Kind::ColorWeak => {
                let template = if v < 0 {
                    "Red {level} / 10"
                } else {
                    "Green {level} / 10"
                };
                tf(template, &[("level", &v.unsigned_abs().to_string())])
            }
            Kind::Range { max, .. } => format!("{v} / {max}"),
        }
    }

    /// 解析命令列的值；`current` 只在 +5 / -5 這種相對值時呼叫。
    pub fn parse(&self, text: &str, current: impl FnOnce() -> Result<i32>) -> Result<i32> {
        match self.kind {
            Kind::Choice(list) => match list.iter().find(|choice| choice.key == text) {
                Some(choice) => Ok(choice.value),
                None => bail!(allowed(&keys(list))),
            },
            Kind::Switch { on, off } => match text {
                "on" => Ok(on),
                "off" => Ok(off),
                _ => bail!(allowed("on, off")),
            },
            Kind::ColorWeak => parse_color_weak(text)
                .with_context(|| allowed(tr("off, red1–red10, green1–green10"))),
            Kind::Range { min, max } => {
                let number: i32 = text.parse().with_context(|| {
                    let bounds = [("min", &*min.to_string()), ("max", &*max.to_string())];
                    tf("Expected a number from {min} to {max}, or +5 / -5", &bounds)
                })?;
                if text.starts_with(['+', '-']) {
                    Ok(current()?.saturating_add(number).clamp(min, max))
                } else {
                    Ok(number)
                }
            }
        }
    }
}

fn allowed(values: &str) -> String {
    tf("Allowed values: {values}", &[("values", values)])
}

/// 以逗號列出選項的英文代號。
pub fn keys(list: &[Choice]) -> String {
    list.iter()
        .map(|choice| choice.key)
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_color_weak(text: &str) -> Option<i32> {
    let level = |digits: &str| {
        let level: i32 = digits.parse().ok()?;
        (1..=10).contains(&level).then_some(level)
    };
    if text == "off" {
        return Some(0);
    }
    match text.strip_prefix("red") {
        Some(digits) => level(digits).map(|level| -level),
        None => text.strip_prefix("green").and_then(level),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str, text: &str, cur: i32) -> Option<i32> {
        get(name).parse(text, || Ok(cur)).ok()
    }

    #[test]
    fn names_and_codes_are_unique() {
        for (i, a) in CONTROLS.iter().enumerate() {
            for b in &CONTROLS[i + 1..] {
                assert!(
                    a.name != b.name && a.code != b.code,
                    "{} / {}",
                    a.name,
                    b.name
                );
            }
        }
        assert!(
            PROFILE_KEYS
                .iter()
                .chain(QUICK_KEYS)
                .all(|k| find(k).is_some())
        );
    }

    #[test]
    fn color_weakness_round_trip() {
        let w = get("colorweak");
        assert_eq!(w.encode(-5), Some(0x0503));
        assert_eq!(w.encode(10), Some(0x0A04));
        for v in -10..=10 {
            assert_eq!(w.encode(v).map(|raw| w.decode(raw)), Some(v));
        }
    }

    #[test]
    fn mode_keeps_high_byte_but_others_do_not() {
        assert_eq!(get("mode").decode(0x0227), 0x0227);
        assert_eq!(get("input").decode(0x0111), 0x11);
    }

    #[test]
    fn parsing() {
        assert_eq!(parse("brightness", "60", 0), Some(60));
        assert_eq!(parse("brightness", "+5", 98), Some(100));
        assert_eq!(parse("bi-sens", "-9", 3), Some(1));
        assert_eq!(parse("mode", "coding", 0), Some(0x0227));
        assert_eq!(parse("colorweak", "red3", 0), Some(-3));
        assert!(parse("colorweak", "red11", 0).is_none());
        assert!(parse("colorweak", "blue3", 0).is_none());
        assert!(parse("mode", "bogus", 0).is_none());
        assert!(parse("brightness", "abc", 0).is_none());
        assert!(parse("mute", "maybe", 0).is_none());
        let offline = get("volume").parse("+1", || bail!("螢幕離線"));
        assert!(offline.is_err(), "讀不到目前的值時不可猜測");
    }

    #[test]
    fn modes_are_listed() {
        assert!(modes().iter().any(|mode| mode.value == HDR));
    }

    #[test]
    fn out_of_range_is_not_encoded() {
        assert_eq!(get("volume").encode(60), None);
        assert_eq!(get("bi-sens").encode(0), None);
        assert_eq!(get("mode").encode(0x27), None);
    }
}
