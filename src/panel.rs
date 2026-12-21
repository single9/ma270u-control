//! `ma270u panel`：在游標旁開啟的小面板，用滑桿調整常用項目。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use anyhow::{Result, bail};
use gtk::glib;

use crate::config;
use crate::controls::{self, Control, QUICK_KEYS};
use crate::monitor::{Monitor, Values};
use crate::windows::Windows;
use crate::worker::{self, Event, Job, Queue};

const APP_ID: &str = "local.ma270u.Panel";

struct Panel {
    window: gtk::ApplicationWindow,
    sliders: Vec<(&'static Control, gtk::Scale)>,
    status: gtk::Label,
    /// 更新畫面時不可觸發寫入
    is_loading: Cell<bool>,
    queue: Arc<Queue>,
}

impl Panel {
    fn build(app: &adw::Application) -> Rc<Self> {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(16)
            .margin_end(16)
            .build();
        let panel = Rc::new(Self {
            window: gtk::ApplicationWindow::builder()
                .application(app)
                .title("MA270U 亮度")
                .decorated(false)
                .resizable(false)
                .child(&content)
                .build(),
            sliders: QUICK_KEYS
                .iter()
                .map(|name| slider(controls::get(name)))
                .collect(),
            status: gtk::Label::builder()
                .wrap(true)
                .max_width_chars(30)
                .visible(false)
                .build(),
            is_loading: Cell::new(false),
            queue: Arc::new(Queue::default()),
        });
        content.append(&panel.grid());
        content.append(&panel.status);
        content.append(&panel.settings_button());
        panel.connect_sliders();
        panel.connect_close();
        panel.start_worker();
        panel
    }

    fn grid(&self) -> gtk::Grid {
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(6)
            .build();
        for (row, (control, scale)) in (0..).zip(&self.sliders) {
            let label = gtk::Label::builder()
                .label(control.label)
                .xalign(0.0)
                .build();
            grid.attach(&label, 0, row, 1, 1);
            grid.attach(scale, 1, row, 1, 1);
        }
        grid
    }

    fn settings_button(self: &Rc<Self>) -> gtk::Button {
        let button = gtk::Button::builder()
            .label("更多設定")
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

    /// 按 Esc 或點選其他地方就關閉。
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
        // 先隱藏，等最後的值寫入螢幕後才真正結束程式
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
    }

    fn show_status(&self, text: &str) {
        self.status.set_label(text);
        self.status.set_visible(true);
    }

    /// 移到游標旁才顯示，避免先在別處閃一下。
    fn present(&self) {
        let Ok(windows) = Windows::connect() else {
            // Wayland 不允許程式決定視窗位置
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

/// 讀到螢幕的值之前不能操作。
fn slider(control: &'static Control) -> (&'static Control, gtk::Scale) {
    let (min, max) = control.bounds();
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min.into(), max.into(), 1.0);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Right);
    scale.set_size_request(300, -1);
    scale.set_sensitive(false);
    (control, scale)
}

/// 開啟小面板；已經開啟時把它關閉。
pub fn run() -> Result<()> {
    // 視窗類別 (WM_CLASS) 取自程式名稱，用來找到並辨識自己的視窗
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
        // 視窗存在期間要有人持有 Panel，各個 callback 只拿弱參考
        let window = panel.window.clone();
        window.connect_destroy(move |_| {
            // 移入這個 closure，視窗銷毀後才釋放
            let _keep_alive = &panel;
        });
    });
    if app.run_with_args::<&str>(&[]) != glib::ExitCode::SUCCESS {
        bail!("無法開啟小面板");
    }
    Ok(())
}
