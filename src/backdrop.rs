//! Frosted glass: a blurred copy of what is behind the window, drawn as its background.
//!
//! X11 compositors such as xfwm4 cannot blur, so the program does it. The main window shows the
//! desktop background, the short-lived tray panel shows the screen beneath it.

use std::cell::Cell;
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::windows::{Shot, Tracker, Windows};

/// Screen pixels per blurred pixel, in both directions.
const SHRINK: usize = 8;
/// Blur radius in shrunken pixels, applied three times to approximate a Gaussian blur.
const RADIUS: usize = 5;
/// Color boost that keeps the glass lively beneath the tint.
const SATURATION: f32 = 1.6;

type Pixel = [f32; 3];

/// Shrunken picture, row by row.
struct Image {
    width: usize,
    height: usize,
    pixels: Vec<Pixel>,
}

impl Image {
    /// Average each `SHRINK`-sized square; a remainder at the right and bottom edge gets its own pixels.
    fn shrink(shot: &Shot) -> Self {
        let width = shot.width.div_ceil(SHRINK).max(1);
        let stride = (shot.width * 4).max(1);
        let pixels: Vec<Pixel> = shot
            .data
            .chunks(stride * SHRINK)
            .flat_map(|rows| shrink_rows(rows, stride, width))
            .collect();
        Self {
            width,
            height: pixels.len() / width,
            pixels,
        }
    }

    /// Blur horizontally and swap the axes, so that calling it twice blurs both directions.
    fn blur_and_transpose(&self) -> Self {
        let rows: Vec<Vec<Pixel>> = self
            .pixels
            .chunks(self.width.max(1))
            .map(|row| (0..row.len()).map(|x| average_around(row, x)).collect())
            .collect();
        let pixels = (0..self.width)
            .flat_map(|x| rows.iter().filter_map(move |row| row.get(x).copied()))
            .collect();
        Self {
            width: self.height,
            height: self.width,
            pixels,
        }
    }

    fn frosted(shot: &Shot) -> Self {
        let blurred = (0..6).fold(Self::shrink(shot), |image, _| image.blur_and_transpose());
        Self {
            pixels: blurred.pixels.into_iter().map(saturate).collect(),
            ..blurred
        }
    }

    fn rgb(&self) -> Vec<u8> {
        let channels = self.pixels.iter().flatten();
        // `as` saturates to 0..=255
        channels.map(|value| value.round() as u8).collect()
    }
}

/// Average up to `SHRINK` rows of BGRX pixels into one row of `width` pixels.
fn shrink_rows(rows: &[u8], stride: usize, width: usize) -> Vec<Pixel> {
    let mut sums = vec![([0_u32; 3], 0_u32); width];
    for row in rows.chunks(stride) {
        for ((sum, count), square) in sums.iter_mut().zip(row.chunks(SHRINK * 4)) {
            for [b, g, r, _] in square.as_chunks::<4>().0 {
                let [red, green, blue] = sum;
                *red += u32::from(*r);
                *green += u32::from(*g);
                *blue += u32::from(*b);
                *count += 1;
            }
        }
    }
    sums.into_iter()
        .map(|(sum, count)| sum.map(|total| total as f32 / count.max(1) as f32))
        .collect()
}

/// Mean of the pixels within `RADIUS` of `x`, fewer at the edges.
fn average_around(row: &[Pixel], x: usize) -> Pixel {
    let near = row
        .iter()
        .take(x + RADIUS + 1)
        .skip(x.saturating_sub(RADIUS));
    let count = near.len().max(1) as f32;
    near.fold([0.0; 3], |[r, g, b], [r2, g2, b2]| [r + r2, g + g2, b + b2])
        .map(|sum| sum / count)
}

fn saturate([r, g, b]: Pixel) -> Pixel {
    let gray = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    [r, g, b].map(|value| (gray + (value - gray) * SATURATION).clamp(0.0, 255.0))
}

/// `None` for an empty image, which GDK does not accept.
fn texture(image: &Image) -> Option<gdk::Texture> {
    if image.width == 0 || image.height == 0 {
        return None;
    }
    let texture = gdk::MemoryTexture::new(
        image.width as i32,
        image.height as i32,
        gdk::MemoryFormat::R8g8b8,
        &glib::Bytes::from_owned(image.rgb()),
        image.width * 3,
    );
    Some(texture.upcast())
}

/// Whether translucent surfaces are wanted; high contrast mode needs solid backgrounds.
pub fn is_wanted() -> bool {
    !adw::StyleManager::default().is_high_contrast()
}

/// Whether GTK talks to an X server, including XWayland only when that backend was chosen.
pub fn is_x11() -> bool {
    gdk::Display::default().is_some_and(|d| d.type_().name() == "GdkX11Display")
}

/// Whether translucent windows show what is beneath them.
pub fn is_composited() -> bool {
    gdk::Display::default().is_some_and(|d| d.is_composited())
}

/// Whether frosted glass can and should be drawn. Uncomposited windows would capture themselves.
pub fn is_available() -> bool {
    is_x11() && is_composited() && is_wanted()
}

/// Blurred picture that stretches with its container; `None` if the capture is empty.
pub fn frosted(shot: &Shot) -> Option<gdk::Texture> {
    texture(&Image::frosted(shot))
}

/// Picture layer beneath `content`; the content alone decides the size.
pub fn layered(
    background: &impl IsA<gtk::Widget>,
    content: &impl IsA<gtk::Widget>,
) -> gtk::Overlay {
    background.set_can_target(false);
    let layers = gtk::Overlay::builder()
        .overflow(gtk::Overflow::Hidden)
        .build();
    layers.add_overlay(background);
    layers.add_overlay(content);
    layers.set_measure_overlay(content, true);
    layers
}

/// Blurred desktop background that stays in place while the window moves over it.
pub struct DesktopGlass {
    /// Layer to put beneath the window content.
    pub layer: gtk::Fixed,
    picture: gtk::Picture,
    /// Size of the captured desktop, in screen pixels
    image_size: Cell<(i32, i32)>,
    /// Window position on the screen, in screen pixels; unknown until tracked
    origin: Cell<Option<(i32, i32)>>,
}

impl DesktopGlass {
    /// Create an empty layer; nothing is drawn before [`Self::start`].
    pub fn new() -> Rc<Self> {
        let layer = gtk::Fixed::new();
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Fill)
            // Hidden until placed, so that it never shows at the wrong position
            .visible(false)
            .build();
        layer.put(&picture, 0.0, 0.0);
        Rc::new(Self {
            layer,
            picture,
            image_size: Cell::default(),
            origin: Cell::default(),
        })
    }

    /// Fill the layer once the window of the given class appears. Without X11 or a compositor
    /// the layer stays empty and the window keeps its solid background.
    pub fn start(self: &Rc<Self>, class: &'static str) {
        if !is_available() {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        // The receiver sees a closed channel if capturing fails
        thread::spawn(move || {
            let shot = Windows::connect().and_then(|windows| windows.capture_desktop());
            match shot {
                Ok(shot) => {
                    let size = (shot.width as i32, shot.height as i32);
                    // Fails only when the window is already closed
                    let _ = tx.send_blocking((size, Image::frosted(&shot)));
                }
                Err(e) => eprintln!("{e:#}"),
            }
        });
        let glass = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let (Ok((size, image)), Some(glass)) = (rx.recv().await, glass.upgrade()) {
                glass.fill(size, &image);
                glass.track(class);
            }
        });
    }

    fn fill(&self, size: (i32, i32), image: &Image) {
        self.image_size.set(size);
        self.picture.set_paintable(texture(image).as_ref());
    }

    /// Wait for the window to appear, then follow its position.
    fn track(self: &Rc<Self>, class: &'static str) {
        // Without tracking the picture stays hidden and the window keeps its solid background
        let Ok(connection) = Windows::connect() else {
            return;
        };
        let mut connection = Some(connection);
        let glass = Rc::downgrade(self);
        let deadline = Instant::now() + Duration::from_secs(5);
        glib::timeout_add_local(Duration::from_millis(30), move || {
            let (Some(glass), Some(windows)) = (glass.upgrade(), connection.as_ref()) else {
                return glib::ControlFlow::Break;
            };
            match windows.find(class) {
                Ok(None) if Instant::now() < deadline => return glib::ControlFlow::Continue,
                Ok(Some(window)) => {
                    // A window that cannot be tracked leaves the picture hidden
                    if let Some(tracker) = connection.take().and_then(|w| w.track(window).ok()) {
                        glass.follow(tracker);
                    }
                }
                // Not found in time or disconnected: the picture stays hidden
                Ok(None) | Err(_) => {}
            }
            glib::ControlFlow::Break
        });
    }

    fn follow(self: &Rc<Self>, tracker: Tracker) {
        // On failure the next move reports the position
        if let Ok(origin) = tracker.origin() {
            self.origin.set(Some(origin));
            self.place();
        }
        let glass = Rc::downgrade(self);
        self.layer.connect_scale_factor_notify(move |_| {
            if let Some(glass) = glass.upgrade() {
                glass.place();
            }
        });
        // The shadow around the window disappears when maximized, which moves the content
        if let Some(surface) = self.layer.native().and_then(|native| native.surface()) {
            let glass = Rc::downgrade(self);
            surface.connect_layout(move |_, _, _| {
                let glass = glass.clone();
                glib::idle_add_local_once(move || {
                    if let Some(glass) = glass.upgrade() {
                        glass.place();
                    }
                });
            });
        }
        let rx = watch(tracker);
        let glass = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(origin) = rx.recv().await {
                let Some(glass) = glass.upgrade() else { return };
                glass.origin.set(Some(origin));
                glass.place();
            }
        });
    }

    fn place(&self) {
        let (Some(native), Some((x, y))) = (self.layer.native(), self.origin.get()) else {
            return;
        };
        let (inset_x, inset_y) = native.surface_transform();
        let factor = self.layer.scale_factor().max(1);
        let (width, height) = self.image_size.get();
        self.picture
            .set_size_request(width / factor, height / factor);
        let scale = f64::from(factor);
        let offset = graphene::Point::new(
            -(f64::from(x) / scale + inset_x) as f32,
            -(f64::from(y) / scale + inset_y) as f32,
        );
        let transform = gsk::Transform::new().translate(&offset);
        self.layer
            .set_child_transform(&self.picture, Some(&transform));
        self.picture.set_visible(true);
    }
}

/// Send the window position after every move, from a thread that blocks on X11 events.
fn watch(tracker: Tracker) -> async_channel::Receiver<(i32, i32)> {
    let (tx, rx) = async_channel::unbounded();
    // Ends when the X11 connection breaks or the UI is gone
    thread::spawn(move || {
        while let Ok(origin) = tracker.wait() {
            if tx.send_blocking(origin).is_err() {
                return;
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(width: usize, height: usize, bgrx: impl Fn(usize) -> [u8; 4]) -> Shot {
        Shot {
            width,
            height,
            data: (0..width * height).flat_map(bgrx).collect(),
        }
    }

    #[test]
    fn shrinking_keeps_partial_squares_and_swaps_channels() {
        let image = Image::shrink(&shot(20, 9, |_| [10, 20, 30, 0]));
        assert_eq!((image.width, image.height), (3, 2));
        assert!(image.pixels.iter().all(|p| *p == [30.0, 20.0, 10.0]));
    }

    #[test]
    fn frosting_keeps_the_shape_and_flat_colors() {
        let image = Image::frosted(&shot(160, 80, |_| [90, 90, 90, 0]));
        assert_eq!((image.width, image.height), (20, 10));
        assert_eq!(image.rgb(), vec![90; 20 * 10 * 3]);
    }

    #[test]
    fn frosting_softens_edges() {
        let half = |i: usize| if i % 320 < 160 { [0; 4] } else { [255; 4] };
        let rgb = Image::frosted(&shot(320, 16, half)).rgb();
        let row: Vec<u8> = rgb.iter().copied().step_by(3).take(40).collect();
        assert!(row.is_sorted(), "{row:?}");
        assert!((100..155).contains(&row[20]), "{row:?}");
    }

    #[test]
    fn saturation_boosts_colors_within_range() {
        let [r, g, b] = saturate([120.0, 100.0, 80.0]);
        assert!(r > 120.0 && b < 80.0 && r > g && g > b, "{r} {g} {b}");
        assert_eq!(saturate([255.0, 0.0, 0.0]), [255.0, 0.0, 0.0]);
        assert_eq!(saturate([0.0, 255.0, 255.0]), [0.0, 255.0, 255.0]);
    }

    #[test]
    fn empty_capture_does_not_panic() {
        let image = Image::frosted(&shot(0, 0, |_| [0; 4]));
        assert!(image.rgb().is_empty());
    }
}
