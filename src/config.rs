//! `~/.config/ma270u` 底下的檔案，以及背景程式的執行與自動啟動。

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, process, thread};

use anyhow::{Context, Result, bail};
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Map, Value};

use crate::i18n::{Language, tf, tr};

fn config_home() -> Result<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".config")))
        // 延後翻譯：`i18n::init` 讀取設定時還不能初始化翻譯表
        .with_context(|| tr("Home directory not found"))
}

/// 代入 `{path}` 的訊息。
fn path_message(msgid: &'static str, path: &Path) -> String {
    tf(msgid, &[("path", &path.display().to_string())])
}

/// 設定檔的完整路徑。
pub fn path(file: &str) -> Result<PathBuf> {
    Ok(config_home()?.join("ma270u").join(file))
}

/// 檔案不存在時回傳 `None`；損毀時回傳錯誤，避免之後被空設定覆蓋。
pub fn read_json(path: &Path) -> Result<Option<Value>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| path_message("Cannot read {path}", path)),
    };
    let value = serde_json::from_str(&text)
        .with_context(|| path_message("{path}: invalid format", path))?;
    Ok(Some(value))
}

fn replace(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // 先寫暫存檔再換名，中途失敗也不會毀掉原檔
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    fs::rename(tmp, path)
}

/// 覆寫 JSON 檔，必要時建立目錄。
pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    replace(path, &format!("{value:#}\n")).with_context(|| path_message("Cannot save {path}", path))
}

const SETTINGS: &str = "settings.json";

fn read_language(file: &Path) -> Result<Language> {
    let invalid = || path_message("{path}: invalid format", file);
    let Some(value) = read_json(file)? else {
        return Ok(Language::Auto);
    };
    match value.as_object().with_context(invalid)?.get("language") {
        None => Ok(Language::Auto),
        Some(name) => name
            .as_str()
            .and_then(Language::parse)
            .with_context(invalid),
    }
}

fn write_language(file: &Path, lang: Language) -> Result<()> {
    let mut value = read_json(file)?.unwrap_or_else(|| Value::Object(Map::new()));
    value
        .as_object_mut()
        .with_context(|| path_message("{path}: invalid format", file))?
        .insert("language".into(), lang.as_str().into());
    write_json(file, &value)
}

/// 儲存的介面語言；沒有設定時是 [`Language::Auto`]。
pub fn language() -> Result<Language> {
    read_language(&path(SETTINGS)?)
}

/// 儲存介面語言，保留其他設定。
pub fn set_language(lang: Language) -> Result<()> {
    write_language(&path(SETTINGS)?, lang)
}

/// 更新程式後，舊行程的執行檔連結會帶有 " (deleted)"。
fn strip_deleted(exe: PathBuf) -> PathBuf {
    match exe
        .to_str()
        .and_then(|text| text.strip_suffix(" (deleted)"))
    {
        Some(text) => PathBuf::from(text),
        None => exe,
    }
}

fn current_exe() -> Result<PathBuf> {
    env::current_exe()
        .map(strip_deleted)
        .context(tr("Cannot find the program path"))
}

/// 啟動自己的另一個行程，不受目前視窗關閉影響；它結束時呼叫 `on_exit`。
pub fn launch(args: &[&str], on_exit: impl FnOnce() + Send + 'static) -> Result<()> {
    let mut child = Command::new(current_exe()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .context(tr("Cannot start the program"))?;
    // 一定要等待子行程，否則會留下殭屍行程
    thread::spawn(move || {
        if let Err(e) = child.wait() {
            let error = e.to_string();
            eprintln!(
                "{}",
                tf(
                    "Cannot wait for child process: {error}",
                    &[("error", &error)]
                )
            );
        }
        on_exit();
    });
    Ok(())
}

/// 登出後會自動清空的目錄。
fn runtime_path(file: &str) -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(env::temp_dir, PathBuf::from)
        .join(file)
}

fn lock_path() -> PathBuf {
    runtime_path("ma270u-tray.lock")
}

/// 標記檔存在就代表暫停，讓小面板與背景程式共用狀態。
fn pause_path() -> PathBuf {
    runtime_path("ma270u-paused")
}

fn set_marker(path: &Path, is_set: bool) -> io::Result<()> {
    if is_set {
        return File::create(path).map(drop);
    }
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// 自動切換是否暫停。
pub fn is_paused() -> bool {
    pause_path().exists()
}

/// 暫停或繼續自動切換。
pub fn set_paused(is_paused: bool) -> Result<()> {
    set_marker(&pause_path(), is_paused).context(tr("Cannot change the pause state"))
}

fn acquire_lock(path: &Path) -> Result<File> {
    let failed = || path_message("Cannot use {path}", path);
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(failed)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => bail!(tr("The background service is already running")),
        Err(TryLockError::Error(e)) => return Err(e).with_context(failed),
    }
    file.set_len(0).with_context(failed)?;
    write!(file, "{}", process::id()).with_context(failed)?;
    Ok(file)
}

fn lock_owner(path: &Path) -> Option<Pid> {
    let mut file = File::open(path).ok()?;
    // 能取得鎖就代表沒有人持有，檔案是舊的
    if file.try_lock().is_ok() {
        return None;
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    Pid::from_raw(text.trim().parse().ok().filter(|pid| *pid > 1)?)
}

fn stop_owner(path: &Path) -> Result<()> {
    match lock_owner(path) {
        Some(pid) => {
            kill_process(pid, Signal::TERM).context(tr("Cannot stop the background service"))
        }
        None => Ok(()),
    }
}

/// 背景程式的單一執行鎖；回傳的 File 要保留到程式結束。
pub fn acquire_daemon_lock() -> Result<File> {
    acquire_lock(&lock_path())
}

/// 背景程式是否正在執行。
pub fn is_daemon_running() -> bool {
    lock_owner(&lock_path()).is_some()
}

/// 要求背景程式結束；沒有在執行時不做任何事。
pub fn stop_daemon() -> Result<()> {
    stop_owner(&lock_path())
}

fn autostart_path() -> Result<PathBuf> {
    Ok(config_home()?.join("autostart/local.ma270u.Tray.desktop"))
}

fn write_autostart(path: &Path, exe: &Path) -> Result<()> {
    let text = format!(
        "[Desktop Entry]\nType=Application\nName={}\n\
         Comment={}\nExec=\"{}\" tray\nIcon=video-display\n",
        tr("MA270U background service"),
        tr("Tray icon and auto-switching"),
        exe.display()
    );
    replace(path, &text).with_context(|| path_message("Cannot save {path}", path))
}

fn remove_autostart(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(e).with_context(|| path_message("Cannot remove {path}", path))
        }
        _ => Ok(()),
    }
}

/// 登入時是否會自動啟動背景程式。
pub fn is_autostart_enabled() -> bool {
    autostart_path().is_ok_and(|path| path.exists())
}

/// 設定登入時是否自動啟動背景程式。
pub fn set_autostart(is_enabled: bool) -> Result<()> {
    let path = autostart_path()?;
    if is_enabled {
        write_autostart(&path, &current_exe()?)
    } else {
        remove_autostart(&path)
    }
}

/// 測試用的暫存目錄，離開範圍時刪除。
#[cfg(test)]
pub struct TempDir(pub PathBuf);

#[cfg(test)]
impl TempDir {
    pub fn new(name: &str) -> Self {
        let dir = env::temp_dir().join(format!("ma270u-{name}-{}", process::id()));
        fs::create_dir_all(&dir).expect("應能建立暫存目錄");
        Self(dir)
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        // 暫存目錄殘留不影響測試結果
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::sync::{Mutex, PoisonError};

    use super::*;

    /// 建立子行程的瞬間會複製檔案描述子，讓別的測試剛放開的鎖仍被持有，
    /// 所以用到鎖或子行程的測試不能同時執行。
    static LOCK_TESTS: Mutex<()> = Mutex::new(());

    #[test]
    fn json_errors_are_reported() {
        let dir = TempDir::new("json");
        let file = dir.0.join("sub/a.json");
        assert_eq!(read_json(&file).unwrap(), None);
        write_json(&file, &Value::from(1)).unwrap();
        assert_eq!(read_json(&file).unwrap(), Some(Value::from(1)));
        fs::write(&file, "{壞掉").unwrap();
        assert!(read_json(&file).is_err(), "損毀的檔案不可當成空檔");
        assert!(read_json(&dir.0).is_err(), "目錄無法讀取");
        assert!(
            write_json(&file.join("b.json"), &Value::Null).is_err(),
            "上層是檔案，無法寫入"
        );
    }

    #[test]
    fn language_is_saved_and_validated() {
        let dir = TempDir::new("language");
        let file = dir.0.join("settings.json");
        assert_eq!(read_language(&file).unwrap(), Language::Auto);
        write_json(&file, &serde_json::json!({"other": 1})).unwrap();
        assert_eq!(read_language(&file).unwrap(), Language::Auto);
        for lang in [Language::ZhTw, Language::En, Language::Auto] {
            write_language(&file, lang).unwrap();
            assert_eq!(read_language(&file).unwrap(), lang);
        }
        assert_eq!(read_json(&file).unwrap().unwrap()["other"], 1);
        for bad in [r#"{"language":"fr"}"#, r#"{"language":1}"#, "[]", "{"] {
            fs::write(&file, bad).unwrap();
            assert!(read_language(&file).is_err(), "{bad}");
        }
        assert!(write_language(&file, Language::En).is_err(), "損毀的檔案");
        fs::write(&file, "[]").unwrap();
        assert!(write_language(&file, Language::En).is_err(), "不是物件");
    }

    #[test]
    fn lock_is_exclusive_and_released() {
        let _guard = LOCK_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new("lock");
        let path = dir.0.join("lock");
        assert_eq!(lock_owner(&path), None, "檔案不存在");
        let held = acquire_lock(&path).unwrap();
        assert!(acquire_lock(&path).is_err());
        assert_eq!(lock_owner(&path), Some(rustix::process::getpid()));
        held.set_len(0).unwrap();
        assert_eq!(lock_owner(&path), None, "內容不是 PID");
        drop(held);
        assert_eq!(lock_owner(&path), None);
        assert!(acquire_lock(&path).is_ok());
        assert!(acquire_lock(&dir.0).is_err(), "目錄無法開啟");
    }

    #[test]
    fn stop_terminates_only_a_live_owner() {
        let _guard = LOCK_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new("stop");
        let path = dir.0.join("lock");
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        fs::write(&path, child.id().to_string()).unwrap();
        stop_owner(&path).unwrap();
        assert!(
            child.try_wait().unwrap().is_none(),
            "鎖沒有被持有時不可結束任何行程"
        );

        let held = File::open(&path).unwrap();
        held.try_lock().unwrap();
        stop_owner(&path).unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(Signal::TERM.as_raw()));
    }

    #[test]
    fn marker_can_be_set_repeatedly() {
        let dir = TempDir::new("marker");
        let path = dir.0.join("paused");
        for is_set in [false, true, true, false, false] {
            set_marker(&path, is_set).unwrap();
            assert_eq!(path.exists(), is_set);
        }
        assert!(set_marker(&path.join("x/y"), true).is_err(), "目錄不存在");
    }

    #[test]
    fn autostart_file() {
        let dir = TempDir::new("autostart");
        let path = dir.0.join("autostart/x.desktop");
        remove_autostart(&path).expect("檔案不存在時移除不算錯誤");
        write_autostart(&path, Path::new("/opt/ma270u")).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("Exec=\"/opt/ma270u\" tray\n")
        );
        remove_autostart(&path).unwrap();
        assert!(!path.exists());
        assert!(remove_autostart(&dir.0).is_err(), "目錄不能當成檔案移除");
    }

    #[test]
    fn deleted_suffix_is_removed() {
        assert_eq!(
            strip_deleted("/a/b (deleted)".into()),
            PathBuf::from("/a/b")
        );
        assert_eq!(strip_deleted("/a/b".into()), PathBuf::from("/a/b"));
    }
}
