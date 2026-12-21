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
use crate::windows::Windows;
use crate::worker::{self, Event, Job, Queue};
use crate::{config, profiles};

const APP_ID: &str = "local.ma270u.Panel";

struct Panel {
    window: gtk::ApplicationWindow,
    sliders: Vec<(&'static Control, gtk::Scale)>,
    modes: Vec<(i32, gtk::ToggleButton)>,
    current_mode: Cell<Option<i32>>,
    status: gtk::Label,
    spinner: gtk::Spinner,
    /// Updating the widgets must not trigger writes
    is_loading: Cell<bool>,
    queue: Arc<Queue>,
}

impl Panel {
    fn build(app: &adw::Application) -> Rc<Self> {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(16)
            .margin_end(16)
            .build();
        let panel = Rc::new(Self {
            window: gtk::ApplicationWindow::builder()
                .application(app)
                .title(tr("MA270U Panel"))
                .decorated(false)
                .resizable(false)
                .child(&content)
                .build(),
            sliders: QUICK_KEYS
                .iter()
                .map(|name| slider(controls::get(name)))
                .collect(),
            modes: mode_buttons(),
            current_mode: Cell::new(None),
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
        content.append(&self.grid());
        content.append(&heading(tr("Color Mode")));
        content.append(&button_grid(self.modes.iter().map(|(_, button)| button)));
        self.add_profiles(content);
        if config::is_daemon_running() {
            content.append(&self.pause_row());
        }
        content.append(&self.status);
        content.append(&self.bottom_row());
    }

    fn grid(&self) -> gtk::Grid {
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(6)
            .build();
        for (row, (control, scale)) in (0..).zip(&self.sliders) {
            let label = gtk::Label::builder()
                .label(control.display_label())
                .xalign(0.0)
                .build();
            grid.attach(&label, 0, row, 1, 1);
            grid.attach(scale, 1, row, 1, 1);
        }
        grid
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
        // Scroll when there are many profiles so the panel does not grow taller than the screen
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(140)
            .child(&button_grid(&buttons))
            .build();
        content.append(&heading(tr("Profiles")));
        content.append(&scroll);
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
        row.append(&label);
        row.append(&switch);
        row
    }

    fn connect_modes(self: &Rc<Self>) {
        for (mode, button) in &self.modes {
            let (mode, panel) = (*mode, Rc::downgrade(self));
            button.connect_clicked(move |_| {
                let Some(panel) = panel.upgrade() else { return };
                // Do not rewrite the current mode, to avoid flicker
                if panel.current_mode.get() != Some(mode) {
                    panel.status.set_visible(false);
                    panel.queue.write("mode", mode);
                }
            });
        }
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
            self.show_mode(values.get("mode").copied());
        }
    }

    fn show_mode(&self, current: Option<i32>) {
        self.current_mode.set(current);
        for (mode, button) in &self.modes {
            button.set_sensitive(true);
            button.set_active(Some(*mode) == current);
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
        let window = self.window.downgrade();
        let deadline = Instant::now() + Duration::from_secs(1);
        glib::timeout_add_local(Duration::from_millis(10), move || {
            let Some(window) = window.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let is_placed = windows.move_to_pointer(APP_ID).unwrap_or_else(|e| {
                eprintln!("{e:#}");
                true
            });
            if !is_placed && Instant::now() < deadline {
                return glib::ControlFlow::Continue;
            }
            window.set_opacity(1.0);
            glib::ControlFlow::Break
        });
    }
}

fn heading(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class("heading");
    label
}

/// Buttons of equal width, three per row.
fn button_grid<'a, W: IsA<gtk::Widget>>(buttons: impl IntoIterator<Item = &'a W>) -> gtk::Grid {
    let grid = gtk::Grid::builder()
        .column_homogeneous(true)
        .column_spacing(6)
        .row_spacing(6)
        .build();
    for (index, button) in (0..).zip(buttons) {
        grid.attach(button, index % 3, index / 3, 1, 1);
    }
    grid
}

/// Radio buttons for color modes; disabled until the current mode has been read.
fn mode_buttons() -> Vec<(i32, gtk::ToggleButton)> {
    let mut buttons: Vec<(i32, gtk::ToggleButton)> = Vec::new();
    for mode in controls::modes() {
        let button = gtk::ToggleButton::builder()
            .label(mode.display_label())
            .sensitive(false)
            .build();
        button.set_group(buttons.first().map(|(_, first)| first));
        buttons.push((mode.value, button));
    }
    buttons
}

/// Disabled until the value has been read from the monitor.
fn slider(control: &'static Control) -> (&'static Control, gtk::Scale) {
    let (min, max) = control.bounds();
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min.into(), max.into(), 1.0);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Right);
    scale.set_size_request(300, -1);
    scale.set_hexpand(true);
    scale.set_sensitive(false);
    (control, scale)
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
