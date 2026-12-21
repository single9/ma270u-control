//! 透過 X11 查詢使用中的視窗。Wayland 不允許程式取得這項資訊。

use anyhow::{Context, Result};
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConfigureWindowAux, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

use crate::i18n::tr;

/// 與 X11 伺服器的連線。
pub struct Windows {
    conn: RustConnection,
    root: Window,
    active: Atom,
    clients: Atom,
    work_area: Atom,
}

impl Windows {
    /// 連線到 `DISPLAY` 指定的 X11 伺服器。
    pub fn connect() -> Result<Self> {
        Self::open().context(tr("Cannot connect to X11"))
    }

    fn open() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .context(tr("Screen not found"))?
            .root;
        let atom =
            |name: &[u8]| -> Result<Atom> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        let active = atom(b"_NET_ACTIVE_WINDOW")?;
        let clients = atom(b"_NET_CLIENT_LIST")?;
        let work_area = atom(b"_NET_WORKAREA")?;
        Ok(Self {
            conn,
            root,
            active,
            clients,
            work_area,
        })
    }

    fn list(&self, atom: Atom) -> Result<Vec<Window>, ReplyError> {
        let reply = self
            .conn
            .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, 4096)?
            .reply()?;
        Ok(reply
            .value32()
            .into_iter()
            .flatten()
            .filter(|w| *w != 0)
            .collect())
    }

    /// `WM_CLASS` 的兩個部分 (instance 與 class)；視窗剛關閉時回傳空清單。
    fn classes(&self, w: Window) -> Result<Vec<String>, ReplyError> {
        let reply = self
            .conn
            .get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)?
            .reply();
        match reply {
            Ok(r) => Ok(r
                .value
                .split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect()),
            Err(ReplyError::X11Error(_)) => Ok(vec![]),
            Err(e) => Err(e),
        }
    }

    /// 使用中視窗的類別；沒有使用中的視窗時回傳 `None`。
    /// 錯誤代表與 X11 的連線已中斷，通常是登出。
    pub fn focused(&self) -> Result<Option<Vec<String>>, ReplyError> {
        let Some(&w) = self.list(self.active)?.first() else {
            return Ok(None);
        };
        Ok(Some(self.classes(w)?).filter(|c| !c.is_empty()))
    }

    /// 把指定類別的視窗移到游標旁；視窗還沒出現時回傳 `false`。
    pub fn move_to_pointer(&self, class: &str) -> Result<bool> {
        let mut windows = self.list(self.clients)?.into_iter();
        let Some(window) = windows.find(|w| {
            self.classes(*w)
                .is_ok_and(|list| list.iter().any(|c| c == class))
        }) else {
            return Ok(false);
        };
        let size = self.conn.get_geometry(window)?.reply()?;
        let pointer = self.conn.query_pointer(self.root)?.reply()?;
        let (left, width, top, height) = self.work_area()?;
        let x = popup_origin(pointer.root_x.into(), size.width.into(), left, width);
        let y = popup_origin(pointer.root_y.into(), size.height.into(), top, height);
        let place = ConfigureWindowAux::new().x(x).y(y);
        self.conn.configure_window(window, &place)?.check()?;
        Ok(true)
    }

    /// 扣除桌面面板後的可用範圍：左、寬、上、高。
    fn work_area(&self) -> Result<(i32, i32, i32, i32)> {
        let reply = self
            .conn
            .get_property(false, self.root, self.work_area, AtomEnum::CARDINAL, 0, 4)?
            .reply()?;
        let values: Vec<i32> = reply
            .value32()
            .into_iter()
            .flatten()
            .filter_map(|v| i32::try_from(v).ok())
            .collect();
        if let [left, top, width, height] = *values.as_slice() {
            return Ok((left, width, top, height));
        }
        let root = self.conn.get_geometry(self.root)?.reply()?;
        Ok((0, root.width.into(), 0, root.height.into()))
    }

    /// 目前開啟的程式，不重複。
    pub fn open_classes(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .list(self.clients)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|w| self.classes(w).ok()?.pop())
            .collect();
        out.sort_by_key(|s| s.to_lowercase());
        out.dedup();
        out
    }
}

/// 以游標為中心放置，超出可用範圍時往內移；在面板上點選時會剛好貼著面板。
fn popup_origin(pointer: i32, size: i32, start: i32, length: i32) -> i32 {
    let last = start.saturating_add(length).saturating_sub(size);
    pointer.saturating_sub(size / 2).min(last).max(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_stays_inside_the_work_area() {
        assert_eq!(popup_origin(1000, 400, 0, 3840), 800);
        assert_eq!(popup_origin(3830, 400, 0, 3840), 3440, "右側面板");
        assert_eq!(popup_origin(15, 200, 40, 2120), 40, "上方面板");
        assert_eq!(popup_origin(50, 500, 0, 300), 0, "比可用範圍大");
    }
}
