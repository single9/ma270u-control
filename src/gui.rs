use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use crate::controls::{self, Control, Kind, MUTED, UNMUTED};
use crate::monitor::{Monitor, Values};
use crate::profiles;

const APP_ID: &str = "local.ma270u.Control";

enum Job {
    Read,
    Apply(Values),
    /// 讀取目前設定並存成情境
    Capture(String),
}

enum Event {
    Values(Values),
    Captured(String, Values),
    Error(String),
}

#[derive(Default)]
struct Tasks {
    /// 同一項目只保留最後的值，拖動滑桿時不會塞住
    pending: Vec<(&'static str, i32)>,
    jobs: VecDeque<Job>,
}

#[derive(Default)]
struct Queue {
    tasks: Mutex<Tasks>,
    ready: Condvar,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Tasks> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self, name: &'static str, value: i32) {
        let mut t = self.lock();
        match t.pending.iter_mut().find(|(n, _)| *n == name) {
            Some(p) => p.1 = value,
            None => t.pending.push((name, value)),
        }
        self.ready.notify_one();
    }

    fn submit(&self, job: Job) {
        self.lock().jobs.push_back(job);
        self.ready.notify_one();
    }

    /// 等待下一件工作；寫入優先於其他工作。
    fn next(&self) -> Result<(&'static str, i32), Job> {
        let mut t = self.lock();
        loop {
            if !t.pending.is_empty() {
                return Ok(t.pending.remove(0));
            }
            if let Some(job) = t.jobs.pop_front() {
                return Err(job);
            }
            t = self.ready.wait(t).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn worker(queue: &Queue, events: &async_channel::Sender<Event>) {
    let mut monitor: Option<Monitor> = None;
    loop {
        let task = queue.next();
        let reading = matches!(task, Err(Job::Read));
        let result = (|| {
            let mon = match &mut monitor {
                Some(m) => m,
                None => monitor.insert(Monitor::open()?),
            };
            match task {
                Ok((name, value)) => {
                    mon.write(controls::get(name), value)?;
                    // 這幾項會連帶改變其他設定
                    if matches!(name, "mode" | "temp" | "gamma" | "bi") {
                        thread::sleep(Duration::from_millis(400));
                        return Ok(Some(Event::Values(mon.read_all()?)));
                    }
                    Ok(None)
                }
                Err(Job::Read) => Ok(Some(Event::Values(mon.read_all()?))),
                Err(Job::Apply(values)) => {
                    mon.apply(&values)?;
                    Ok(Some(Event::Values(mon.read_all()?)))
                }
                Err(Job::Capture(name)) => Ok(Some(Event::Captured(name, mon.capture()?))),
            }
        })();
        let event = result.unwrap_or_else(|e: String| {
            if reading {
                // 螢幕可能換了接孔，下次重新尋找
                monitor = None;
            } else {
                // 寫入失敗，畫面要回到螢幕的實際值
                queue.submit(Job::Read);
            }
            Some(Event::Error(e))
        });
        if let Some(event) = event
            && events.send_blocking(event).is_err()
        {
            return;
        }
    }
}

enum Widget {
    Scale(gtk::Scale),
    Combo(adw::ComboRow),
    Switch(adw::SwitchRow),
}

struct Ui {
    window: adw::ApplicationWindow,
    stack: adw::ViewStack,
    toasts: adw::ToastOverlay,
    profile_page: adw::PreferencesPage,
    profile_group: RefCell<Option<adw::PreferencesGroup>>,
    widgets: RefCell<HashMap<&'static str, Widget>>,
    /// 更新畫面時不可觸發寫入
    loading: Cell<bool>,
    queue: Arc<Queue>,
}

impl Ui {
    fn build(app: &adw::Application) -> Rc<Self> {
        let queue = Arc::new(Queue::default());
        let stack = adw::ViewStack::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));

        let reload = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("重新讀取螢幕設定")
            .build();
        let header = adw::HeaderBar::new();
        header.pack_start(&reload);
        let tabs = adw::InlineViewSwitcher::builder()
            .stack(&stack)
            .halign(gtk::Align::Center)
            .margin_bottom(6)
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&tabs);
        view.set_content(Some(&toasts));

        let ui = Rc::new(Self {
            window: adw::ApplicationWindow::builder()
                .application(app)
                .title("MA270U 控制")
                .default_width(600)
                .default_height(760)
                .content(&view)
                .build(),
            stack,
            toasts,
            profile_page: adw::PreferencesPage::new(),
            profile_group: RefCell::default(),
            widgets: RefCell::default(),
            loading: Cell::new(false),
            queue,
        });
        ui.stack.add_titled(&ui.basic_page(), Some("basic"), "常用");
        ui.stack
            .add_titled(&ui.color_page(), Some("color"), "進階色彩");
        ui.stack
            .add_titled(&ui.profile_page, Some("profile"), "情境");
        ui.refresh_profiles();
        ui.stack.set_sensitive(false);

        let queue = ui.queue.clone();
        reload.connect_clicked(move |_| queue.submit(Job::Read));

        let (tx, rx) = async_channel::unbounded();
        let queue = ui.queue.clone();
        thread::spawn(move || worker(&queue, &tx));
        let weak = Rc::downgrade(&ui);
        glib::spawn_future_local(async move {
            while let Ok(event) = rx.recv().await {
                let Some(ui) = weak.upgrade() else { break };
                ui.handle(event);
            }
        });
        ui.queue.submit(Job::Read);
        ui
    }

    fn handle(self: &Rc<Self>, event: Event) {
        match event {
            Event::Values(v) => self.show(&v),
            Event::Error(e) => self.toast(&e),
            Event::Captured(name, values) => match profiles::put(&name, values) {
                Ok(()) => self.refresh_profiles(),
                Err(e) => self.toast(&e),
            },
        }
    }

    fn toast(&self, text: &str) {
        let toast = adw::Toast::builder()
            .title(glib::markup_escape_text(text))
            .timeout(5)
            .build();
        self.toasts.add_toast(toast);
    }

    fn group(
        self: &Rc<Self>,
        page: &adw::PreferencesPage,
        title: &str,
        about: &str,
        names: &[&str],
    ) {
        let group = adw::PreferencesGroup::builder()
            .title(title)
            .description(about)
            .build();
        for name in names {
            group.add(&self.row(controls::get(name)));
        }
        page.add(&group);
    }

    fn basic_page(self: &Rc<Self>) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        self.group(
            &page,
            "畫面",
            "",
            &["mode", "brightness", "contrast", "sharpness", "lowblue"],
        );
        self.group(
            &page,
            "智慧調光",
            "依環境光自動調整；開啟時亮度可能會自動變動",
            &["bi", "bi-sens"],
        );
        self.group(&page, "聲音", "", &["volume", "audio", "mute"]);
        self.group(&page, "訊號", "", &["input", "scale"]);
        page
    }

    fn color_page(self: &Rc<Self>) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        self.group(
            &page,
            "色調",
            "色域、Gamma 與預設色溫只在「使用者」模式下有效",
            &["gamut", "gamma", "temp", "red", "green", "blue"],
        );
        self.group(
            &page,
            "色弱輔助",
            "往左加強紅色，往右加強綠色，0 為關閉",
            &["colorweak"],
        );
        let hue = [
            "hue-red",
            "hue-yellow",
            "hue-green",
            "hue-cyan",
            "hue-blue",
            "hue-magenta",
        ];
        self.group(&page, "六軸色相", "", &hue);
        let sat = [
            "sat-red",
            "sat-yellow",
            "sat-green",
            "sat-cyan",
            "sat-blue",
            "sat-magenta",
        ];
        self.group(&page, "六軸飽和度", "", &sat);
        page
    }

    fn changed(&self, c: &Control, value: i32) {
        if !self.loading.get() {
            self.queue.write(c.name, value);
        }
    }

    fn row(self: &Rc<Self>, c: &'static Control) -> gtk::Widget {
        let ui = Rc::downgrade(self);
        let (row, widget) = match c.kind {
            Kind::Choice(_) if c.name == "mute" => {
                let row = adw::SwitchRow::builder().title(c.label).build();
                row.connect_active_notify(move |r| {
                    if let Some(ui) = ui.upgrade() {
                        ui.changed(c, if r.is_active() { MUTED } else { UNMUTED });
                    }
                });
                (row.clone().upcast(), Widget::Switch(row))
            }
            Kind::Choice(list) => {
                // ComboRow 一定會選一項，所以第一項保留給「未知」
                let labels: Vec<_> = std::iter::once("—")
                    .chain(list.iter().map(|x| x.label))
                    .collect();
                let row = adw::ComboRow::builder()
                    .title(c.label)
                    .model(&gtk::StringList::new(&labels))
                    .build();
                row.connect_selected_notify(move |r| {
                    let Some(ui) = ui.upgrade() else { return };
                    let picked = (r.selected() as usize)
                        .checked_sub(1)
                        .and_then(|i| list.get(i));
                    match picked {
                        Some(x) if c.name == "input" && !ui.loading.get() => {
                            ui.confirm_input(c, x.value)
                        }
                        Some(x) => ui.changed(c, x.value),
                        None => {}
                    }
                });
                (row.clone().upcast(), Widget::Combo(row))
            }
            Kind::Range { .. } | Kind::ColorWeak => {
                let (min, max) = c.bounds();
                let scale = gtk::Scale::with_range(
                    gtk::Orientation::Horizontal,
                    min.into(),
                    max.into(),
                    1.0,
                );
                scale.set_draw_value(true);
                scale.set_value_pos(gtk::PositionType::Right);
                scale.set_size_request(260, -1);
                scale.set_valign(gtk::Align::Center);
                scale.connect_value_changed(move |s| {
                    if let Some(ui) = ui.upgrade() {
                        ui.changed(c, s.value().round() as i32);
                    }
                });
                let row = adw::ActionRow::builder().title(c.label).build();
                row.add_suffix(&scale);
                (row.upcast(), Widget::Scale(scale))
            }
        };
        self.widgets.borrow_mut().insert(c.name, widget);
        row
    }

    /// 切到沒有訊號的輸入源會看不到畫面，先確認。
    fn confirm_input(self: &Rc<Self>, c: &'static Control, value: i32) {
        let dialog = adw::AlertDialog::new(
            Some("切換輸入源？"),
            Some("切換後若該輸入源沒有訊號，需要用螢幕上的按鍵切回來。"),
        );
        dialog.add_responses(&[("cancel", "取消"), ("ok", "切換")]);
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        let ui = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            let Some(ui) = ui.upgrade() else { return };
            if response == "ok" {
                ui.changed(c, value);
            } else {
                ui.queue.submit(Job::Read);
            }
        });
        dialog.present(Some(&self.window));
    }

    fn show(&self, values: &Values) {
        self.loading.set(true);
        let pending: Vec<_> = self.queue.lock().pending.iter().map(|(n, _)| *n).collect();
        for (name, widget) in self.widgets.borrow().iter() {
            if pending.contains(name) {
                continue;
            }
            let value = values.get(*name).copied();
            let (as_widget, kind): (&gtk::Widget, _) = match widget {
                Widget::Scale(w) => (w.upcast_ref(), &controls::get(name).kind),
                Widget::Combo(w) => (w.upcast_ref(), &controls::get(name).kind),
                Widget::Switch(w) => (w.upcast_ref(), &controls::get(name).kind),
            };
            as_widget.set_sensitive(value.is_some());
            let Some(value) = value else { continue };
            match (widget, kind) {
                (Widget::Scale(w), _) => w.set_value(value.into()),
                (Widget::Switch(w), _) => w.set_active(value == MUTED),
                (Widget::Combo(w), Kind::Choice(list)) => {
                    let index = list
                        .iter()
                        .position(|x| x.value == value)
                        .map_or(0, |i| i + 1);
                    w.set_selected(index as u32);
                }
                (Widget::Combo(_), _) => {}
            }
        }
        self.loading.set(false);
        self.stack.set_sensitive(true);
    }

    fn refresh_profiles(self: &Rc<Self>) {
        if let Some(old) = self.profile_group.take() {
            self.profile_page.remove(&old);
        }
        let group = adw::PreferencesGroup::builder()
            .title("情境")
            .description("儲存色彩模式、智慧調光、亮度、對比、銳利度與低藍光，一鍵套用")
            .build();
        let entry = adw::EntryRow::builder()
            .title("把目前設定存成…")
            .show_apply_button(true)
            .build();
        let queue = self.queue.clone();
        entry.connect_apply(move |e| {
            let name = e.text().trim().to_string();
            if !name.is_empty() {
                queue.submit(Job::Capture(name));
            }
        });
        group.add(&entry);
        let all = profiles::load().unwrap_or_else(|e| {
            self.toast(&e);
            vec![]
        });
        for (name, values) in all {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&name))
                .subtitle(glib::markup_escape_text(&profiles::summary(&values)))
                .build();
            let apply = gtk::Button::builder()
                .label("套用")
                .valign(gtk::Align::Center)
                .build();
            let queue = self.queue.clone();
            apply.connect_clicked(move |_| queue.submit(Job::Apply(values.clone())));
            let remove = gtk::Button::builder()
                .label("刪除")
                .valign(gtk::Align::Center)
                .build();
            remove.add_css_class("flat");
            let ui = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                let Some(ui) = ui.upgrade() else { return };
                if let Err(e) = profiles::delete(&name) {
                    ui.toast(&e);
                }
                ui.refresh_profiles();
            });
            row.add_suffix(&apply);
            row.add_suffix(&remove);
            group.add(&row);
        }
        self.profile_page.add(&group);
        self.profile_group.replace(Some(group));
    }
}

pub fn run() -> ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    // 視窗存在期間要有人持有 Ui，各個 callback 只拿弱參考
    let current: Rc<RefCell<Option<Rc<Ui>>>> = Rc::default();
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
        let ui = Ui::build(app);
        ui.window.present();
        current.replace(Some(ui));
    });
    if app.run_with_args::<&str>(&[]) == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_coalesces_and_prioritises_writes() {
        let q = Queue::default();
        q.submit(Job::Read);
        q.write("brightness", 1);
        q.write("contrast", 5);
        q.write("brightness", 9);
        assert!(matches!(q.next(), Ok(("brightness", 9))));
        assert!(matches!(q.next(), Ok(("contrast", 5))));
        assert!(matches!(q.next(), Err(Job::Read)));
    }

    /// 需要桌面環境與螢幕，所以預設略過：
    /// `MA270U_DRY_RUN=1 cargo test gui_flow -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn gui_flow() {
        assert!(
            std::env::var_os("MA270U_DRY_RUN").is_some(),
            "必須用模擬模式執行"
        );
        adw::init().unwrap();
        let app = adw::Application::builder()
            .application_id("local.ma270u.Test")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let ui = Ui::build(&app);
        ui.window.present();
        let spin = |ms| {
            let end = std::time::Instant::now() + Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                glib::MainContext::default().iteration(false);
                thread::sleep(Duration::from_millis(2));
            }
        };
        spin(5000);
        assert!(ui.stack.is_sensitive(), "沒有讀到螢幕設定");
        assert!(ui.queue.lock().pending.is_empty(), "載入時不可觸發寫入");

        println!("-- 以下應依序為對比（最後是 60）、色溫 5、靜音切換");
        if let Some(Widget::Scale(w)) = ui.widgets.borrow().get("contrast") {
            (51..=60).for_each(|v| w.set_value(v.into()));
        }
        spin(300);
        if let Some(Widget::Combo(w)) = ui.widgets.borrow().get("temp") {
            w.set_selected(2);
        }
        if let Some(Widget::Switch(w)) = ui.widgets.borrow().get("mute") {
            w.set_active(!w.is_active());
        }
        spin(4000);
        let Widget::Scale(contrast) = &ui.widgets.borrow()["contrast"] else {
            panic!()
        };
        assert_ne!(contrast.value(), 60.0, "重新讀取後應回到螢幕的實際值");
    }
}
