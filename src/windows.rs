//! 透過 X11 查詢使用中的視窗。Wayland 不允許程式取得這項資訊。

use anyhow::{Context, Result};
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

/// 與 X11 伺服器的連線。
pub struct Windows {
    conn: RustConnection,
    root: Window,
    active: Atom,
    clients: Atom,
}

impl Windows {
    /// 連線到 `DISPLAY` 指定的 X11 伺服器。
    pub fn connect() -> Result<Self> {
        Self::open().context("無法連線到 X11")
    }

    fn open() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots.get(screen).context("找不到螢幕")?.root;
        let atom =
            |name: &[u8]| -> Result<Atom> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        let active = atom(b"_NET_ACTIVE_WINDOW")?;
        let clients = atom(b"_NET_CLIENT_LIST")?;
        Ok(Self {
            conn,
            root,
            active,
            clients,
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
