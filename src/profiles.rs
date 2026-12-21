//! 情境檔：`~/.config/ma270u/profiles.json`，格式與 Python 版相同。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

use crate::i18n::{tf, tr};
use crate::monitor::Values;
use crate::{config, controls};

/// 情境名稱與內容，保留檔案中的順序。
pub type Profiles = Vec<(String, Values)>;

fn path() -> Result<PathBuf> {
    config::path("profiles.json")
}

fn load_from(path: &Path) -> Result<Profiles> {
    let map = match config::read_json(path)? {
        None => return Ok(vec![]),
        Some(Value::Object(map)) => map,
        Some(_) => bail!(tf(
            "{path}: invalid format",
            &[("path", &path.display().to_string())]
        )),
    };
    Ok(map
        .into_iter()
        .map(|(name, v)| {
            let values = v
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| controls::find(k).is_some())
                .filter_map(|(k, v)| Some((k.clone(), i32::try_from(v.as_i64()?).ok()?)))
                .collect();
            (name, values)
        })
        .collect())
}

fn save_to(path: &Path, profiles: &Profiles) -> Result<()> {
    let map: Map<String, Value> = profiles
        .iter()
        .map(|(n, v)| {
            (
                n.clone(),
                v.iter()
                    .map(|(k, x)| (k.clone(), Value::from(*x)))
                    .collect(),
            )
        })
        .collect();
    config::write_json(path, &Value::Object(map))
}

/// 所有情境；檔案不存在時是空的。
pub fn load() -> Result<Profiles> {
    load_from(&path()?)
}

/// 所有情境的名稱。
pub fn names() -> Result<Vec<String>> {
    Ok(load()?.into_iter().map(|(name, _)| name).collect())
}

/// 新增或覆蓋同名情境。
pub fn put(name: &str, values: Values) -> Result<()> {
    let mut all = load()?;
    match all.iter_mut().find(|(n, _)| n == name) {
        Some(p) => p.1 = values,
        None => all.push((name.into(), values)),
    }
    save_to(&path()?, &all)
}

/// 依名稱取得情境。
pub fn find(name: &str) -> Result<Values> {
    load()?
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v)
        .with_context(|| missing(name))
}

fn missing(name: &str) -> String {
    tf("No profile named \"{name}\"", &[("name", name)])
}

/// 刪除情境；不存在時回傳錯誤。
pub fn delete(name: &str) -> Result<()> {
    let mut all = load()?;
    let before = all.len();
    all.retain(|(n, _)| n != name);
    if all.len() == before {
        bail!(missing(name));
    }
    save_to(&path()?, &all)
}

/// 情境內容的一行說明。
pub fn summary(values: &Values) -> String {
    controls::PROFILE_KEYS
        .iter()
        .filter_map(|k| values.get(*k).map(|v| (controls::get(k), *v)))
        .map(|(c, v)| format!("{} {}", c.display_label(), c.describe(v)))
        .collect::<Vec<_>>()
        .join(tr(", "))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::config::TempDir;

    #[test]
    fn round_trip_and_errors() {
        let dir = TempDir::new("profiles");
        let file = dir.0.join("profiles.json");
        assert_eq!(load_from(&file).unwrap(), vec![]);
        let all = vec![
            (
                "夜間".to_string(),
                Values::from([("mode".into(), 0x0227), ("brightness".into(), 20)]),
            ),
            ("A".to_string(), Values::from([("contrast".into(), 50)])),
        ];
        save_to(&file, &all).unwrap();
        assert_eq!(load_from(&file).unwrap(), all);
        fs::write(&file, r#"{"x": {"mode": 551, "不存在": 1}}"#).unwrap();
        assert_eq!(load_from(&file).unwrap()[0].1.len(), 1, "略過不認得的項目");
        fs::write(&file, "{壞掉").unwrap();
        assert!(
            load_from(&file).is_err(),
            "損毀時不可當成空檔，否則會被覆蓋"
        );
        fs::write(&file, "[]").unwrap();
        assert!(load_from(&file).is_err(), "最外層必須是物件");
    }
}
