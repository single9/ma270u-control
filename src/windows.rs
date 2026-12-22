//! Query windows and screen contents through X11. Wayland does not let applications get this information.

use anyhow::{Context, Result, ensure};
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt, EventMask,
    ImageFormat, ImageOrder, Window,
};
use x11rb::rust_connection::RustConnection;

use crate::i18n::tr;

/// Position and size in screen pixels.
#[derive(Clone, Copy)]
pub struct Rect {
    x: i32,
    y: i32,
    width: u16,
    height: u16,
}

/// Captured picture: rows of 4-byte pixels in blue, green, red, unused order.
pub struct Shot {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// `width * height` pixels, row by row from the top.
    pub data: Vec<u8>,
}

/// Connection to the X11 server.
pub struct Windows {
    conn: RustConnection,
    root: Window,
    active: Atom,
    clients: Atom,
    work_area: Atom,
    window_type: Atom,
    desktop: Atom,
}

impl Windows {
    /// Connect to the X11 server named by `DISPLAY`.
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
        let window_type = atom(b"_NET_WM_WINDOW_TYPE")?;
        let desktop = atom(b"_NET_WM_WINDOW_TYPE_DESKTOP")?;
        Ok(Self {
            conn,
            root,
            active,
            clients,
            work_area,
            window_type,
            desktop,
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

    /// Both parts of `WM_CLASS` (instance and class); empty if the window has just closed.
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

    /// Class of the active window; `None` when there is no active window.
    /// An error means the X11 connection is gone, usually because of logout.
    pub fn focused(&self) -> Result<Option<Vec<String>>, ReplyError> {
        let Some(&w) = self.list(self.active)?.first() else {
            return Ok(None);
        };
        Ok(Some(self.classes(w)?).filter(|c| !c.is_empty()))
    }

    /// First window of the given class; `None` if it has not appeared yet.
    pub fn find(&self, class: &str) -> Result<Option<Window>> {
        let mut windows = self.list(self.clients)?.into_iter();
        Ok(windows.find(|w| {
            self.classes(*w)
                .is_ok_and(|list| list.iter().any(|c| c == class))
        }))
    }

    /// Move the window of the given class next to the pointer and return its new place;
    /// `None` if it has not appeared yet.
    pub fn move_to_pointer(&self, class: &str) -> Result<Option<Rect>> {
        let Some(window) = self.find(class)? else {
            return Ok(None);
        };
        let size = self.conn.get_geometry(window)?.reply()?;
        let pointer = self.conn.query_pointer(self.root)?.reply()?;
        let (left, width, top, height) = self.work_area()?;
        let x = popup_origin(pointer.root_x.into(), size.width.into(), left, width);
        let y = popup_origin(pointer.root_y.into(), size.height.into(), top, height);
        let place = ConfigureWindowAux::new().x(x).y(y);
        self.conn.configure_window(window, &place)?.check()?;
        Ok(Some(Rect {
            x,
            y,
            width: size.width,
            height: size.height,
        }))
    }

    /// Capture part of the screen as currently displayed; fails if it is partly off-screen.
    pub fn capture_screen(&self, area: Rect) -> Result<Shot> {
        self.capture(self.root, area)
            .context(tr("Cannot capture the screen"))
    }

    /// Capture the desktop background including parts covered by other windows, which needs a compositor.
    pub fn capture_desktop(&self) -> Result<Shot> {
        let failed = || tr("Cannot capture the screen");
        let mut windows = self.list(self.clients).with_context(failed)?.into_iter();
        let window = windows
            .find(|w| self.is_desktop(*w))
            .context(tr("Screen not found"))?;
        let size = self
            .conn
            .get_geometry(window)
            .with_context(failed)?
            .reply()
            .with_context(failed)?;
        let area = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        self.capture(window, area).with_context(failed)
    }

    fn is_desktop(&self, window: Window) -> bool {
        // Errors mean the window has just closed, so it is not the desktop we want
        self.conn
            .get_property(false, window, self.window_type, AtomEnum::ATOM, 0, 16)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|reply| {
                let mut types = reply.value32().into_iter().flatten();
                types.any(|kind| kind == self.desktop)
            })
    }

    fn capture(&self, window: Window, area: Rect) -> Result<Shot> {
        let failed = || tr("Cannot capture the screen");
        let x = i16::try_from(area.x).with_context(failed)?;
        let y = i16::try_from(area.y).with_context(failed)?;
        let format = ImageFormat::Z_PIXMAP;
        let image = self
            .conn
            .get_image(format, window, x, y, area.width, area.height, !0)
            .with_context(failed)?
            .reply()
            .with_context(failed)?;
        let (width, height) = (usize::from(area.width), usize::from(area.height));
        let order = self.conn.setup().image_byte_order;
        check_format(image.depth, order, image.data.len(), width * height)?;
        Ok(Shot {
            width,
            height,
            data: image.data,
        })
    }

    /// Receive the position changes of a window.
    pub fn track(self, window: Window) -> Result<Tracker> {
        let events = ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
        let failed = || tr("Cannot track the window");
        self.conn
            .change_window_attributes(window, &events)
            .with_context(failed)?
            .check()
            .with_context(failed)?;
        Ok(Tracker {
            windows: self,
            window,
        })
    }

    /// Usable area excluding desktop panels: left, width, top, height.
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

    /// Currently open applications, without duplicates.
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

/// Follows the position of one window.
pub struct Tracker {
    windows: Windows,
    window: Window,
}

impl Tracker {
    /// Top-left corner on the screen, including the invisible border that GTK adds for shadows.
    pub fn origin(&self) -> Result<(i32, i32)> {
        let Windows { conn, root, .. } = &self.windows;
        let failed = || tr("Cannot track the window");
        let at = conn
            .translate_coordinates(self.window, *root, 0, 0)
            .with_context(failed)?
            .reply()
            .with_context(failed)?;
        Ok((at.dst_x.into(), at.dst_y.into()))
    }

    /// Wait until the window moves or resizes and return its latest position.
    pub fn wait(&self) -> Result<(i32, i32)> {
        let failed = || tr("Cannot track the window");
        let conn = &self.windows.conn;
        conn.wait_for_event().with_context(failed)?;
        // Dragging queues many events, but only the current position matters
        while conn.poll_for_event().with_context(failed)?.is_some() {}
        self.origin()
    }
}

/// Only 8 bits per channel in 4-byte BGRX pixels is supported; everything else is too rare.
fn check_format(depth: u8, order: ImageOrder, length: usize, pixels: usize) -> Result<()> {
    ensure!(
        matches!(depth, 24 | 32) && order == ImageOrder::LSB_FIRST && length == pixels * 4,
        "{}",
        tr("Unsupported pixel format")
    );
    Ok(())
}

/// Center on the pointer and shift inward past the usable area, so a click on a panel puts it flush against it.
fn popup_origin(pointer: i32, size: i32, start: i32, length: i32) -> i32 {
    let last = start.saturating_add(length).saturating_sub(size);
    pointer.saturating_sub(size / 2).min(last).max(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bgrx_images_of_the_full_size_are_accepted() {
        let lsb = ImageOrder::LSB_FIRST;
        for depth in [24, 32] {
            assert!(check_format(depth, lsb, 24, 6).is_ok(), "{depth}");
        }
        for (depth, order, length) in [
            (16, lsb, 24),
            (30, lsb, 24),
            (24, ImageOrder::MSB_FIRST, 24),
            (24, lsb, 18),
            (24, lsb, 28),
        ] {
            let error = check_format(depth, order, length, 6).unwrap_err();
            assert_eq!(error.to_string(), tr("Unsupported pixel format"));
        }
    }

    #[test]
    fn popup_stays_inside_the_work_area() {
        assert_eq!(popup_origin(1000, 400, 0, 3840), 800);
        assert_eq!(popup_origin(3830, 400, 0, 3840), 3440, "right panel");
        assert_eq!(popup_origin(15, 200, 40, 2120), 40, "top panel");
        assert_eq!(
            popup_origin(50, 500, 0, 300),
            0,
            "larger than the usable area"
        );
    }
}
