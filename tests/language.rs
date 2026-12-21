//! End-to-end test of the UI language; only runs commands that do not touch the monitor.

use std::process::Command;
use std::{env, fs, process};

#[test]
fn saved_language_and_option_take_effect() {
    let dir = env::temp_dir().join(format!("ma270u-lang-e2e-{}", process::id()));
    fs::create_dir_all(dir.join("ma270u")).unwrap();
    fs::write(dir.join("ma270u/settings.json"), r#"{"language":"zh-TW"}"#).unwrap();
    let stderr = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ma270u"))
            .args(args)
            .env("XDG_CONFIG_HOME", &dir)
            .env("LANGUAGE", "C")
            .output()
            .unwrap();
        String::from_utf8(output.stderr).unwrap()
    };
    let saved = stderr(&["bogus"]);
    let overridden = stderr(&["--lang", "en", "bogus"]);
    fs::remove_dir_all(&dir).unwrap();
    assert!(saved.contains("看不懂的指令"), "{saved}");
    assert!(overridden.contains("Unrecognized command"), "{overridden}");
}
