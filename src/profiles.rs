//! 情境檔：~/.config/ma270u/profiles.json，格式與 Python 版相同。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::monitor::Values;
use crate::{config, controls};

pub type Profiles = Vec<(String, Values)>;

fn path() -> Result<PathBuf, String> {
    config::path("profiles.json")
}

fn load_from(path: &Path) -> Result<Profiles, String> {
    let map = match config::read_json(path)? {
        None => return Ok(vec![]),
        Some(Value::Object(map)) => map,
        Some(_) => return Err(format!("{} 格式錯誤", path.display())),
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

fn save_to(path: &Path, profiles: &Profiles) -> Result<(), String> {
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

pub fn load() -> Result<Profiles, String> {
    load_from(&path()?)
}

/// 新增或覆蓋同名情境。
pub fn put(name: &str, values: Values) -> Result<(), String> {
    let mut all = load()?;
    match all.iter_mut().find(|(n, _)| n == name) {
        Some(p) => p.1 = values,
        None => all.push((name.into(), values)),
    }
    save_to(&path()?, &all)
}

pub fn find(name: &str) -> Result<Values, String> {
    load()?
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v)
        .ok_or_else(|| format!("沒有名為「{name}」的情境"))
}

pub fn delete(name: &str) -> Result<(), String> {
    let mut all = load()?;
    let before = all.len();
    all.retain(|(n, _)| n != name);
    if all.len() == before {
        return Err(format!("沒有名為「{name}」的情境"));
    }
    save_to(&path()?, &all)
}

pub fn summary(values: &Values) -> String {
    controls::PROFILE_KEYS
        .iter()
        .filter_map(|k| values.get(*k).map(|v| (controls::get(k), *v)))
        .map(|(c, v)| format!("{} {}", c.label, c.describe(v)))
        .collect::<Vec<_>>()
        .join("、")
}

#[cfg(test)]
mod tests {
    use std::{env, fs};

    use super::*;

    #[test]
    fn round_trip_and_errors() {
        let dir = env::temp_dir().join(format!("ma270u-test-{}", std::process::id()));
        let file = dir.join("profiles.json");
        assert_eq!(load_from(&file), Ok(vec![]));
        let all = vec![
            (
                "夜間".to_string(),
                Values::from([("mode".into(), 0x0227), ("brightness".into(), 20)]),
            ),
            ("A".to_string(), Values::from([("contrast".into(), 50)])),
        ];
        save_to(&file, &all).unwrap();
        assert_eq!(load_from(&file), Ok(all));
        fs::write(&file, r#"{"x": {"mode": 551, "不存在": 1}}"#).unwrap();
        assert_eq!(load_from(&file).unwrap()[0].1.len(), 1, "略過不認得的項目");
        fs::write(&file, "{壞掉").unwrap();
        assert!(
            load_from(&file).is_err(),
            "損毀時不可當成空檔，否則會被覆蓋"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
