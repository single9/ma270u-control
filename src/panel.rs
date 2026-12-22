//! `ma270u panel`: a small panel opened next to the pointer with the common tray actions.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use anyhow::{Result, bail};
use gtk::glib;

use crate::controls::{self, Control, QUICK_KEYS};
use crate::i18n::tr;
use crate::monitor::{Monitor, Values};
use crate::widgets::{self, ModeTiles, button_grid};
use crate::windows::Windows;
use crate::worker::{self, Event, Job, Queue};
use crate::{backdrop, config, profiles};

const APP_ID: &str = "local.ma270u.Panel";

struct Panel {
    window: gtk::ApplicationWindow,
    sliders: Vec<(&'static Control, gtk::Scale)>,
    modes: Rc<ModeTiles>,
    /// Blurred screen contents beneath the panel
    glass: gtk::Picture,
    status: gtk::Label,
    spinner: gtk::Spinner,
    /// Updating the widgets must not trigger writes
    is_loading: Cell<bool>,
    queue: Arc<Queue>,
}

impl Panel {
    fn build(app: &adw::Application) -> Rc<Self> {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
        let glass = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Fill)
            .build();
        let panel = Rc::new(Self {
            window: gtk::ApplicationWindow::builder()
                .application(app)
                .title(tr("MA270U Panel"))
                .decorated(false)
                .resizable(false)
                .child(&sheet(&glass, &content))
                .css_classes(["glass-panel"])
                .build(),
            sliders: QUICK_KEYS
                .iter()
                .map(|name| {
                    let control = controls::get(name);
                    let scale = widgets::slider(control);
                    // Until the value has been read from the monitor
                    scale.set_sensitive(false);
                    (control, scale)
                })
                .collect(),
            modes: ModeTiles::new(),
            glass,
            status: gtk::Label::builder()
                .wrap(true)
                .max_width_chars(30)
                .visible(false)
                .build(),
            spinner: gtk::Spinner::builder()
                .halign(gtk::Align::End)
                .visible(false)
                .build(),
            is_loading: Cell::new(false),
            queue: Arc::new(Queue::default()),
        });
        panel.fill(&content);
        panel.connect_sliders();
        panel.connect_modes();
        panel.connect_close();
        panel.start_worker();
        panel
    }

    fn fill(self: &Rc<Self>, content: &gtk::Box) {
        content.append(&self.slider_tile());
        content.append(&section(tr("Color Mode"), &self.modes.grid));
        self.add_profiles(content);
        if config::is_daemon_running() {
            content.append(&self.pause_row());
        }
        content.append(&self.status);
        content.append(&self.bottom_row());
    }

    fn slider_tile(&self) -> gtk::Box {
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 10);
        tile.add_css_class("glass-tile");
        for (control, scale) in &self.sliders {
            tile.append(&slider_block(control, scale));
        }
        tile
    }

    /// The busy indicator overlays the right side so that "More Settings" stays centered.
    fn bottom_row(self: &Rc<Self>) -> gtk::Overlay {
        let row = gtk::Overlay::builder()
            .child(&self.settings_button())
            .build();
        row.add_overlay(&self.spinner);
        row
    }

    fn settings_button(self: &Rc<Self>) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(tr("More settings"))
            .has_frame(false)
            .build();
        let panel = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            let Some(panel) = panel.upgrade() else { return };
            match config::launch(&[], || {}) {
                Ok(()) => panel.window.close(),
                Err(e) => panel.show_status(&format!("{e:#}")),
            }
        });
        button
    }

    fn add_profiles(self: &Rc<Self>, content: &gtk::Box) {
        let profiles = match profiles::load() {
            Ok(profiles) if profiles.is_empty() => return,
            Ok(profiles) => profiles,
            Err(e) => return self.show_status(&format!("{e:#}")),
        };
        let buttons: Vec<_> = profiles
            .into_iter()
            .map(|(name, values)| self.profile_button(&name, values))
            .collect();
        let grid = button_grid(&buttons);
        if buttons.len() <= 9 {
            content.append(&section(tr("Profiles"), &grid));
            return;
        }
        // Scroll when there are many profiles so the panel does not grow taller than the screen
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(150)
            .child(&grid)
            .build();
        content.append(&section(tr("Profiles"), &scroll));
    }

    fn profile_button(self: &Rc<Self>, name: &str, values: Values) -> gtk::Button {
        let label = gtk::Label::builder()
            .label(name)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let button = gtk::Button::builder()
            .child(&label)
            .tooltip_text(name)
            .build();
        let panel = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(panel) = panel.upgrade() {
                panel.status.set_visible(false);
                panel.queue.submit(Job::Apply(values.clone()));
            }
        });
        button
    }

    fn pause_row(self: &Rc<Self>) -> gtk::Box {
        let label = gtk::Label::builder()
            .label(tr("Pause auto-switching"))
            .xalign(0.0)
            .hexpand(true)
            .build();
        let switch = gtk::Switch::builder()
            .active(config::is_paused())
            .valign(gtk::Align::Center)
            .build();
        let panel = Rc::downgrade(self);
        switch.connect_active_notify(move |switch| {
            if let (Err(e), Some(panel)) = (config::set_paused(switch.is_active()), panel.upgrade())
            {
                panel.show_status(&format!("{e:#}"));
            }
        });
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("glass-tile");
        row.append(&label);
        row.append(&switch);
        row
    }

    fn connect_modes(self: &Rc<Self>) {
        let panel = Rc::downgrade(self);
        self.modes.connect_picked(move |mode| {
            if let Some(panel) = panel.upgrade() {
                panel.status.set_visible(false);
                panel.queue.write("mode", mode);
            }
        });
    }

    fn connect_sliders(self: &Rc<Self>) {
        for (control, scale) in &self.sliders {
            let (name, panel) = (control.name, Rc::downgrade(self));
            scale.connect_value_changed(move |scale| {
                let Some(panel) = panel.upgrade() else { return };
                if !panel.is_loading.get() {
                    panel.queue.write(name, scale.value().round() as i32);
                }
            });
        }
    }

    /// Close on Esc or a click elsewhere.
    fn connect_close(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        let window = self.window.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape
                && let Some(window) = window.upgrade()
            {
                window.close();
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);
        self.window.connect_is_active_notify(|window| {
            if !window.is_active() {
                window.close();
            }
        });
        // Hide first, and quit only after the last value has been written to the monitor
        let queue = self.queue.clone();
        self.window.connect_close_request(move |window| {
            window.set_visible(false);
            queue.submit(Job::Stop);
            glib::Propagation::Stop
        });
    }

    fn start_worker(self: &Rc<Self>) {
        let panel = Rc::downgrade(self);
        let handle = move |event| {
            let Some(panel) = panel.upgrade() else {
                return false;
            };
            match event {
                Event::Values(values) => panel.show(&values),
                Event::Failed(e) => panel.show_status(&format!("{e:#}")),
                Event::Captured(..) => {}
                Event::Busy(is_busy) => {
                    panel.spinner.set_spinning(is_busy);
                    panel.spinner.set_visible(is_busy);
                }
            }
            true
        };
        let window = self.window.clone();
        worker::start(&self.queue, Monitor::read_quick, handle, move || {
            window.destroy()
        });
    }

    fn show(&self, values: &Values) {
        self.is_loading.set(true);
        let pending = self.queue.pending_names();
        for (control, scale) in &self.sliders {
            let value = values.get(control.name);
            scale.set_sensitive(value.is_some());
            if let Some(value) = value
                && !pending.contains(&control.name)
            {
                scale.set_value((*value).into());
            }
        }
        self.is_loading.set(false);
        if !pending.contains(&"mode") {
            self.modes.show(values.get("mode").copied());
        }
    }

    fn show_status(&self, text: &str) {
        self.status.set_label(text);
        self.status.set_visible(true);
    }

    /// Show only after moving next to the pointer, to avoid flashing somewhere else first.
    fn present(&self) {
        let Ok(windows) = Windows::connect() else {
            // Wayland does not let applications choose their window position
            self.window.present();
            return;
        };
        self.window.set_opacity(0.0);
        self.window.present();
        let (window, glass) = (self.window.downgrade(), self.glass.clone());
        let deadline = Instant::now() + Duration::from_secs(1);
        glib::timeout_add_local(Duration::from_millis(10), move || {
            let Some(window) = window.upgrade() else {
                return glib::ControlFlow::Break;
            };
            match windows.move_to_pointer(APP_ID) {
                Ok(None) if Instant::now() < deadline => return glib::ControlFlow::Continue,
                Ok(None) => {}
                // Still transparent, so the capture shows what is beneath
                Ok(Some(area)) => {
                    if backdrop::is_wanted()
                        && let Ok(shot) = windows.capture_screen(area)
                    {
                        glass.set_paintable(Some(&backdrop::frosted(&shot)));
                    }
                }
                Err(e) => eprintln!("{e:#}"),
            }
            window.set_opacity(1.0);
            glib::ControlFlow::Break
        });
    }
}

/// The rounded sheet that carries everything on the panel.
fn sheet(glass: &gtk::Picture, content: &gtk::Box) -> gtk::Overlay {
    content.add_css_class("glass-tint");
    let sheet = backdrop::layered(glass, content);
    sheet.add_css_class("glass-sheet");
    if !gtk::gdk::Display::default().is_some_and(|d| d.is_composited()) {
        sheet.add_css_class("square");
    }
    sheet
}

/// Content beneath a small heading.
fn section(title: &str, child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let label = gtk::Label::builder().label(title).xalign(0.0).build();
    label.add_css_class("caption-heading");
    label.add_css_class("dim-label");
    let section = gtk::Box::new(gtk::Orientation::Vertical, 8);
    section.append(&label);
    section.append(child);
    section
}

/// Icon, name and current value above the slider.
fn slider_block(control: &Control, scale: &gtk::Scale) -> gtk::Box {
    let icon = match control.name {
        "brightness" => "display-brightness-symbolic",
        "lowblue" => "weather-clear-night-symbolic",
        _ => "audio-volume-high-symbolic",
    };
    let name = gtk::Label::builder()
        .label(control.display_label())
        .xalign(0.0)
        .hexpand(true)
        .build();
    // Unknown until the value has been read
    let value = gtk::Label::new(Some("—"));
    value.add_css_class("numeric");
    value.add_css_class("dim-label");
    let label = value.clone();
    let show = move |scale: &gtk::Scale| label.set_label(&scale.value().round().to_string());
    let show_change = show.clone();
    scale.connect_value_changed(show_change);
    // A value equal to the initial one emits no change
    scale.connect_sensitive_notify(show);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.append(&gtk::Image::from_icon_name(icon));
    header.append(&name);
    header.append(&value);
    let block = gtk::Box::new(gtk::Orientation::Vertical, 2);
    block.append(&header);
    block.append(scale);
    block
}

/// Open the panel; close it if it is already open.
pub fn run() -> Result<()> {
    // The window class (WM_CLASS) comes from the program name and identifies our own window
    glib::set_prgname(Some(APP_ID));
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.close();
            return;
        }
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
        widgets::install_style();
        let panel = Panel::build(app);
        panel.present();
        // Something must own Panel while the window exists; callbacks only hold weak references
        let window = panel.window.clone();
        window.connect_destroy(move |_| {
            // Moved into this closure, released when the window is destroyed
            let _keep_alive = &panel;
        });
    });
    if app.run_with_args::<&str>(&[]) != glib::ExitCode::SUCCESS {
        bail!(tr("Cannot open the panel"));
    }
    Ok(())
}
