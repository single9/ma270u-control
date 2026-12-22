//! Widgets and styling shared by the main window and the tray panel.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::controls::{self, Control};

/// Load the application style sheet; call once after GTK has started.
pub fn install_style() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// Thick slider covering the range of the control.
pub fn slider(control: &Control) -> gtk::Scale {
    let (min, max) = control.bounds();
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min.into(), max.into(), 1.0);
    scale.add_css_class("pill-slider");
    scale.set_valign(gtk::Align::Center);
    scale.update_property(&[gtk::accessible::Property::Label(control.display_label())]);
    scale
}

/// Stop the wheel from changing the value, so scrolling a page over a slider does not write to the monitor.
pub fn ignore_wheel(scale: &gtk::Scale) {
    let controllers: Vec<_> = scale
        .observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|item| item.downcast::<gtk::EventControllerScroll>().ok())
        .collect();
    for controller in &controllers {
        scale.remove_controller(controller);
    }
}

/// Buttons of equal width, three per row.
pub fn button_grid<'a, W: IsA<gtk::Widget>>(buttons: impl IntoIterator<Item = &'a W>) -> gtk::Grid {
    let grid = gtk::Grid::builder()
        .column_homogeneous(true)
        .column_spacing(8)
        .row_spacing(8)
        .build();
    for (index, button) in (0..).zip(buttons) {
        button.add_css_class("mode-tile");
        button.set_hexpand(true);
        grid.attach(button, index % 3, index / 3, 1, 1);
    }
    grid
}

/// Color modes as radio buttons; disabled until the current mode has been read.
pub struct ModeTiles {
    /// The buttons, to put in a container.
    pub grid: gtk::Grid,
    buttons: Vec<(i32, gtk::ToggleButton)>,
    current: Cell<Option<i32>>,
}

impl ModeTiles {
    /// Create one button per color mode, none selected.
    pub fn new() -> Rc<Self> {
        let mut buttons: Vec<(i32, gtk::ToggleButton)> = Vec::new();
        for mode in controls::modes() {
            let button = gtk::ToggleButton::builder()
                .label(mode.display_label())
                .build();
            button.set_group(buttons.first().map(|(_, first)| first));
            buttons.push((mode.value, button));
        }
        let grid = button_grid(buttons.iter().map(|(_, button)| button));
        grid.set_sensitive(false);
        Rc::new(Self {
            grid,
            buttons,
            current: Cell::new(None),
        })
    }

    /// Call `pick` when the user chooses another mode. The current mode is not reported, to avoid
    /// flicker from rewriting it.
    pub fn connect_picked(self: &Rc<Self>, pick: impl Fn(i32) + 'static) {
        let pick = Rc::new(pick);
        for (mode, button) in &self.buttons {
            let (mode, pick, tiles) = (*mode, pick.clone(), Rc::downgrade(self));
            button.connect_clicked(move |_| {
                if let Some(tiles) = tiles.upgrade()
                    && tiles.current.replace(Some(mode)) != Some(mode)
                {
                    pick(mode);
                }
            });
        }
    }

    /// Display the mode read from the monitor; `None` selects nothing.
    pub fn show(&self, current: Option<i32>) {
        self.current.set(current);
        self.grid.set_sensitive(true);
        for (mode, button) in &self.buttons {
            button.set_active(Some(*mode) == current);
        }
    }
}
