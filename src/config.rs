//! ~/.config/ma270u 底下的檔案，以及背景程式的執行與自動啟動。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, process, thread};

use serde_json::Value;

fn config_home() -> Result<PathBuf, String> {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|h| h.join(".config")))
        .ok_or_else(|| "找不到家目錄".into())
}

pub fn path(file: &str) -> Result<PathBuf, String> {
    Ok(config_home()?.join("ma270u").join(file))
}

/// 檔案不存在時回傳 None；損毀時回傳錯誤，避免之後被空設定覆蓋。
pub fn read_json(path: &Path) -> Result<Option<Value>, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("無法讀取 {}：{e}", path.display())),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{} 格式錯誤：{e}", path.display()))
}

fn replace(path: &Path, text: &str) -> Result<(), String> {
    let write = || -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // 先寫暫存檔再換名，中途失敗也不會毀掉原檔
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, text)?;
        fs::rename(tmp, path)
    };
    write().map_err(|e| format!("無法儲存 {}：{e}", path.display()))
}

pub fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    replace(path, &format!("{value:#}\n"))
}

/// 程式本身的路徑；更新後舊行程的連結會帶有 " (deleted)"。
fn exe() -> Result<PathBuf, String> {
    let p = env::current_exe().map_err(|e| format!("找不到程式路徑：{e}"))?;
    let text = p.to_string_lossy();
    Ok(text
        .strip_suffix(" (deleted)")
        .map_or_else(|| p.clone(), PathBuf::from))
}

/// 啟動自己的另一個行程，不受目前視窗關閉影響。
pub fn launch(args: &[&str]) -> Result<(), String> {
    let mut child = Command::new(exe()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("無法啟動：{e}"))?;
    thread::spawn(move || child.wait());
    Ok(())
}

fn lock_path() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(env::temp_dir, PathBuf::from)
        .join("ma270u-tray.lock")
}

fn try_lock(file: &File) -> bool {
    // SAFETY: fd 由 file 持有，呼叫期間有效。
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// 背景程式的單一執行鎖；回傳的 File 要保留到程式結束。
pub fn acquire_daemon_lock() -> Result<File, String> {
    let path = lock_path();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("無法建立 {}：{e}", path.display()))?;
    if !try_lock(&file) {
        return Err("背景程式已經在執行".into());
    }
    file.set_len(0)
        .and_then(|()| write!(file, "{}", process::id()))
        .map_err(|e| format!("無法寫入 {}：{e}", path.display()))?;
    Ok(file)
}

/// 執行中的背景程式 PID。鎖沒被持有就代表檔案是舊的。
pub fn daemon_pid() -> Option<i32> {
    let mut file = File::open(lock_path()).ok()?;
    if try_lock(&file) {
        return None;
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    text.trim().parse().ok().filter(|pid| *pid > 1)
}

pub fn stop_daemon() {
    if let Some(pid) = daemon_pid() {
        // SAFETY: 單純送出訊號；pid 來自仍被持有的鎖檔。
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
}

fn autostart_path() -> Result<PathBuf, String> {
    Ok(config_home()?.join("autostart/local.ma270u.Tray.desktop"))
}

pub fn autostart_enabled() -> bool {
    autostart_path().is_ok_and(|p| p.exists())
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let path = autostart_path()?;
    if on {
        let exe = exe()?;
        let text = format!(
            "[Desktop Entry]\nType=Application\nName=MA270U 背景程式\n\
             Comment=系統匣圖示與自動切換\nExec=\"{}\" tray\nIcon=video-display\n",
            exe.display()
        );
        return replace(&path, &text);
    }
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(format!("無法移除 {}：{e}", path.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 會停止執行中的背景程式並改寫自動啟動檔，所以預設略過；
    /// 執行時要把 XDG_CONFIG_HOME 指到暫存目錄。
    #[test]
    #[ignore]
    fn autostart_and_stop() {
        assert!(env::var_os("XDG_CONFIG_HOME").is_some());
        set_autostart(true).unwrap();
        assert!(autostart_enabled());
        set_autostart(false).unwrap();
        set_autostart(false).unwrap();
        assert!(!autostart_enabled());
        set_autostart(true).unwrap();

        assert!(daemon_pid().is_some(), "請先執行 ma270u tray");
        stop_daemon();
        thread::sleep(std::time::Duration::from_secs(1));
        assert_eq!(daemon_pid(), None);
    }
}
