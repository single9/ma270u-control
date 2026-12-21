//! Profile file: `~/.config/ma270u/profiles.json`, same format as the Python version.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

use crate::i18n::{tf, tr};
use crate::monitor::Values;
use crate::{config, controls};

/// Profile names and contents, in file order.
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

/// All profiles; empty if the file does not exist.
pub fn load() -> Result<Profiles> {
    load_from(&path()?)
}

/// Names of all profiles.
pub fn names() -> Result<Vec<String>> {
    Ok(load()?.into_iter().map(|(name, _)| name).collect())
}

/// Add a profile, overwriting one with the same name.
pub fn put(name: &str, values: Values) -> Result<()> {
    let mut all = load()?;
    match all.iter_mut().find(|(n, _)| n == name) {
        Some(p) => p.1 = values,
        None => all.push((name.into(), values)),
    }
    save_to(&path()?, &all)
}

/// Get a profile by name.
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

/// Delete a profile; fails if it does not exist.
pub fn delete(name: &str) -> Result<()> {
    let mut all = load()?;
    let before = all.len();
    all.retain(|(n, _)| n != name);
    if all.len() == before {
        bail!(missing(name));
    }
    save_to(&path()?, &all)
}

/// One-line description of a profile's contents.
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
        assert_eq!(
            load_from(&file).unwrap()[0].1.len(),
            1,
            "unknown controls are skipped"
        );
        fs::write(&file, "{壞掉").unwrap();
        assert!(
            load_from(&file).is_err(),
            "a corrupt file must not count as empty, or it gets overwritten"
        );
        fs::write(&file, "[]").unwrap();
        assert!(load_from(&file).is_err(), "the top level must be an object");
    }
}
