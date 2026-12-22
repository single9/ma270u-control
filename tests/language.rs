//! End-to-end test of the UI language; only runs commands that do not touch the monitor.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, process};

/// Temporary configuration directory containing the given `settings.json`.
fn config_dir(name: &str, settings: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!("ma270u-{name}-{}", process::id()));
    fs::create_dir_all(dir.join("ma270u")).unwrap();
    fs::write(dir.join("ma270u/settings.json"), settings).unwrap();
    dir
}

fn stderr(dir: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_ma270u"))
        .args(args)
        .env("XDG_CONFIG_HOME", dir)
        .env("LANGUAGE", "C")
        .output()
        .unwrap();
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn saved_language_and_option_take_effect() {
    let dir = config_dir("lang-e2e", r#"{"language":"zh-TW"}"#);
    let saved = stderr(&dir, &["bogus"]);
    let overridden = stderr(&dir, &["--lang", "en", "bogus"]);
    let auto = stderr(&dir, &["--lang", "auto", "bogus"]);
    fs::remove_dir_all(&dir).unwrap();
    assert!(saved.contains("看不懂的指令"), "{saved}");
    assert!(overridden.contains("Unrecognized command"), "{overridden}");
    assert!(auto.contains("Unrecognized command"), "{auto}");
}

#[test]
fn corrupt_settings_are_reported_once() {
    let dir = config_dir("lang-corrupt", "{");
    let shown = stderr(&dir, &["lang"]);
    let saved = stderr(&dir, &["lang", "en"]);
    let other = stderr(&dir, &["bogus"]);
    fs::remove_dir_all(&dir).unwrap();
    for output in [shown, saved] {
        assert_eq!(output.matches("settings.json").count(), 1, "{output}");
    }
    assert_eq!(other.matches("settings.json").count(), 1, "{other}");
}
