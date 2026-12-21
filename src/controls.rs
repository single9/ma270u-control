//! 可調整項目與代碼對照。
//!
//! 編碼與電子紙共用 0x27，靠高位元組區分，必須整個 16 位元一起寫入。

pub struct Choice {
    pub key: &'static str,
    pub value: i32,
    pub label: &'static str,
}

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
    /// -10（紅）到 10（綠），0 為關閉
    ColorWeak,
}

pub struct Control {
    pub name: &'static str,
    pub code: u8,
    pub label: &'static str,
    pub kind: Kind,
}

const fn c(key: &'static str, value: i32, label: &'static str) -> Choice {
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

pub const HDR: i32 = 0x23;

pub static CONTROLS: &[Control] = &[
    choice(
        "mode",
        0xDC,
        "色彩模式",
        &[
            c("coding", 0x0227, "編碼"),
            c("epaper", 0x0427, "電子紙"),
            c("mbook", 0x0F, "M-book"),
            c("p3", 0x22, "Display P3"),
            c("srgb", 0x0A, "sRGB"),
            c("cinema", 0x32, "電影"),
            c("game", 0x28, "遊戲"),
            c("hdr", HDR, "HDR"),
            c("user", 0x12, "使用者"),
        ],
    ),
    range("brightness", 0x10, "亮度", 100),
    range("contrast", 0x12, "對比", 100),
    range("sharpness", 0x87, "銳利度", 10),
    range("lowblue", 0x19, "低藍光", 5),
    choice(
        "bi",
        0x81,
        "智慧調光",
        &[
            c("off", 0, "關閉"),
            c("color", 1, "亮度＋色溫"),
            c("brightness", 2, "僅亮度"),
        ],
    ),
    Control {
        name: "bi-sens",
        code: 0xE5,
        label: "調光靈敏度",
        kind: Kind::Range { min: 1, max: 5 },
    },
    range("volume", 0x62, "音量", 50),
    choice(
        "audio",
        0x94,
        "音效模式",
        &[
            c("standard", 1, "標準"),
            c("dialogue", 2, "對話"),
            c("music", 3, "音樂"),
            c("cinema", 4, "電影"),
            c("game", 5, "遊戲"),
        ],
    ),
    switch("mute", 0x8D, "靜音", 1, 2),
    choice(
        "input",
        0x60,
        "輸入源",
        &[
            c("hdmi1", 0x11, "HDMI 1"),
            c("hdmi2", 0x12, "HDMI 2"),
            c("dp", 0x0F, "DisplayPort"),
            c("usbc", 0x15, "USB-C（推測）"),
        ],
    ),
    choice(
        "scale",
        0x86,
        "畫面縮放",
        &[
            c("full", 2, "填滿"),
            c("aspect", 5, "維持比例"),
            c("square", 1, "方形"),
        ],
    ),
    choice(
        "gamut",
        0x5F,
        "色域",
        &[
            c("native", 2, "原生"),
            c("srgb", 0, "sRGB"),
            c("p3", 3, "DCI-P3"),
        ],
    ),
    choice(
        "gamma",
        0x72,
        "Gamma",
        &[
            c("1.8", 0x50, "1.8"),
            c("2.0", 0x64, "2.0"),
            c("2.2", 0x78, "2.2"),
            c("2.4", 0x8C, "2.4"),
            c("2.6", 0xA0, "2.6"),
        ],
    ),
    choice(
        "temp",
        0x14,
        "色溫",
        &[
            c("5000k", 0x04, "5000K"),
            c("6500k", 0x05, "6500K"),
            c("9300k", 0x08, "9300K"),
            c("user", 0x0B, "使用者"),
        ],
    ),
    range("red", 0x16, "紅色增益", 100),
    range("green", 0x18, "綠色增益", 100),
    range("blue", 0x1A, "藍色增益", 100),
    Control {
        name: "colorweak",
        code: 0xFD,
        label: "色弱輔助",
        kind: Kind::ColorWeak,
    },
    range("hue-red", 0x9B, "紅色相", 100),
    range("hue-yellow", 0x9C, "黃色相", 100),
    range("hue-green", 0x9D, "綠色相", 100),
    range("hue-cyan", 0x9E, "青色相", 100),
    range("hue-blue", 0x9F, "藍色相", 100),
    range("hue-magenta", 0xA0, "洋紅色相", 100),
    range("sat-red", 0x59, "紅飽和度", 100),
    range("sat-yellow", 0x5A, "黃飽和度", 100),
    range("sat-green", 0x5B, "綠飽和度", 100),
    range("sat-cyan", 0x5C, "青飽和度", 100),
    range("sat-blue", 0x5D, "藍飽和度", 100),
    range("sat-magenta", 0x5E, "洋紅飽和度", 100),
    // 以下是 OSD 選單裡的設定
    choice(
        "ama",
        0xF0,
        "AMA 反應速度",
        &[
            c("off", 0, "關閉"),
            c("high", 1, "高"),
            c("premium", 2, "最高"),
        ],
    ),
    choice(
        "rgb-range",
        0xEE,
        "RGB 範圍",
        &[
            c("auto", 2, "自動偵測"),
            c("full", 0, "完整 0–255"),
            c("limited", 1, "有限 16–235"),
        ],
    ),
    switch("backlight", 0x13, "背光控制（HDR）", 1, 0),
    switch("input-auto", 0xF6, "自動切換輸入源", 1, 0),
    choice(
        "input-scan",
        0xBE,
        "輸入源掃描時間",
        &[c("short", 0, "短"), c("standard", 1, "標準")],
    ),
    choice(
        "usbc-config",
        0x69,
        "USB-C 設定",
        &[
            c("usb3", 1, "USB 3.2（4K 30 Hz）"),
            c("usb2", 0, "USB 2.0（4K 60 Hz）"),
        ],
    ),
    switch("usbc-awake", 0x6A, "USB-C 保持喚醒", 1, 0),
    switch("charging", 0x68, "關機時持續充電", 1, 0),
    switch("led", 0x67, "電源指示燈", 1, 0),
    switch("res-notice", 0xEF, "解析度提示", 1, 0),
    choice(
        "language",
        0xCC,
        "OSD 語言",
        &[
            c("zh-tw", 0x01, "繁體中文"),
            c("en", 0x02, "English"),
            c("fr", 0x03, "Français"),
            c("de", 0x04, "Deutsch"),
            c("it", 0x05, "Italiano"),
            c("ja", 0x06, "日本語"),
            c("ko", 0x07, "한국어"),
            c("ru", 0x09, "Русский"),
            c("es", 0x0A, "Español"),
            c("sv", 0x0B, "Svenska"),
            c("zh-cn", 0x0D, "简体中文"),
            c("pt", 0x0E, "Português"),
            c("ar", 0x0F, "العربية"),
            c("cs", 0x12, "Čeština"),
            c("nl", 0x14, "Nederlands"),
            c("hu", 0x1A, "Magyar"),
            c("pl", 0x1E, "Polski"),
            c("ro", 0x1F, "Română"),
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

pub fn find(name: &str) -> Option<&'static Control> {
    CONTROLS.iter().find(|c| c.name == name)
}

/// 用於程式內部寫死的名稱。
pub fn get(name: &str) -> &'static Control {
    find(name).unwrap_or_else(|| panic!("未定義的項目 {name}"))
}

impl Control {
    pub fn bounds(&self) -> (i32, i32) {
        match self.kind {
            Kind::Range { min, max } => (min, max),
            Kind::ColorWeak => (-10, 10),
            Kind::Choice(_) | Kind::Switch { .. } => (0, 0),
        }
    }

    pub fn allows(&self, v: i32) -> bool {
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

    pub fn encode(&self, v: i32) -> u16 {
        match self.kind {
            Kind::ColorWeak if v == 0 => 0,
            Kind::ColorWeak => (v.unsigned_abs() as u16) << 8 | if v < 0 { 3 } else { 4 },
            _ => v as u16,
        }
    }

    /// 選項值對應的英文代號。
    pub fn key_of(&self, v: i32) -> Option<&'static str> {
        match self.kind {
            Kind::Choice(list) => list.iter().find(|c| c.value == v).map(|c| c.key),
            _ => None,
        }
    }

    pub fn describe(&self, v: i32) -> String {
        match self.kind {
            Kind::Choice(list) => match list.iter().find(|c| c.value == v) {
                Some(c) => format!("{} ({})", c.label, c.key),
                None => format!("未知 0x{v:02x}"),
            },
            Kind::Switch { on, .. } if v == on => "開 (on)".into(),
            Kind::Switch { off, .. } if v == off => "關 (off)".into(),
            Kind::Switch { .. } => format!("未知 0x{v:02x}"),
            Kind::ColorWeak if v == 0 => "關閉 (off)".into(),
            Kind::ColorWeak => format!("{} {} / 10", if v < 0 { "紅" } else { "綠" }, v.abs()),
            Kind::Range { max, .. } => format!("{v} / {max}"),
        }
    }

    /// 解析命令列的值；`current` 只在 +5 / -5 這種相對值時呼叫。
    pub fn parse(
        &self,
        text: &str,
        current: impl FnOnce() -> Result<i32, String>,
    ) -> Result<i32, String> {
        match self.kind {
            Kind::Choice(list) => list
                .iter()
                .find(|c| c.key == text)
                .map(|c| c.value)
                .ok_or_else(|| {
                    format!(
                        "可用的值：{}",
                        list.iter().map(|c| c.key).collect::<Vec<_>>().join(", ")
                    )
                }),
            Kind::Switch { on, off } => match text {
                "on" => Ok(on),
                "off" => Ok(off),
                _ => Err("可用的值：on, off".into()),
            },
            Kind::ColorWeak => {
                let level = |s: &str| {
                    s.parse::<u8>()
                        .ok()
                        .filter(|n| (1..=10).contains(n))
                        .map(i32::from)
                };
                if text == "off" {
                    Some(0)
                } else if let Some(n) = text.strip_prefix("red") {
                    level(n).map(|n| -n)
                } else {
                    text.strip_prefix("green").and_then(level)
                }
                .ok_or_else(|| "可用的值：off、red1–red10、green1–green10".into())
            }
            Kind::Range { min, max } => {
                let n: i32 = text
                    .parse()
                    .map_err(|_| format!("需要 {min}–{max} 的數字，或 +5 / -5"))?;
                if text.starts_with(['+', '-']) {
                    Ok(current()?.saturating_add(n).clamp(min, max))
                } else {
                    Ok(n)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str, text: &str, cur: i32) -> Result<i32, String> {
        get(name).parse(text, || Ok(cur))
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
        assert!(PROFILE_KEYS.iter().all(|k| find(k).is_some()));
    }

    #[test]
    fn color_weakness_round_trip() {
        let w = get("colorweak");
        assert_eq!(w.encode(-5), 0x0503);
        assert_eq!(w.encode(10), 0x0A04);
        for v in -10..=10 {
            assert_eq!(w.decode(w.encode(v)), v);
        }
    }

    #[test]
    fn mode_keeps_high_byte_but_others_do_not() {
        assert_eq!(get("mode").decode(0x0227), 0x0227);
        assert_eq!(get("input").decode(0x0111), 0x11);
    }

    #[test]
    fn parsing() {
        assert_eq!(parse("brightness", "60", 0), Ok(60));
        assert_eq!(parse("brightness", "+5", 98), Ok(100));
        assert_eq!(parse("bi-sens", "-9", 3), Ok(1));
        assert_eq!(parse("mode", "coding", 0), Ok(0x0227));
        assert_eq!(parse("colorweak", "red3", 0), Ok(-3));
        assert!(parse("colorweak", "red11", 0).is_err());
        assert!(parse("colorweak", "blue3", 0).is_err());
        assert!(parse("mode", "bogus", 0).is_err());
        assert!(parse("brightness", "abc", 0).is_err());
        assert!(!get("volume").allows(60));
        assert!(!get("bi-sens").allows(0));
        assert!(!get("mode").allows(0x27));
    }
}
