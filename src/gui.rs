//! GTK 圖形介面；讀寫螢幕都在背景執行緒進行。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::iter;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use adw::prelude::*;
use anyhow::{Error, Result};
use gtk::glib;

use crate::automation::{Rules, format_time, parse_time};
use crate::controls::{self, Choice, Control, Kind};
use crate::monitor::{Monitor, Values};
use crate::windows::Windows;
use crate::{config, profiles};

const APP_ID: &str = "local.ma270u.Control";

enum Job {
    Read,
    Apply(Values),
    /// 讀取目前設定並存成情境
    Capture(String),
}

/// 背景執行緒的一件工作。
enum Task {
    Write(&'static str, i32),
    Job(Job),
}

enum Event {
    Values(Values),
    Captured(String, Values),
    Failed(Error),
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
    fn next(&self) -> Task {
        let mut t = self.lock();
        loop {
            if !t.pending.is_empty() {
                let (name, value) = t.pending.remove(0);
                return Task::Write(name, value);
            }
            if let Some(job) = t.jobs.pop_front() {
                return Task::Job(job);
            }
            t = self.ready.wait(t).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn perform(monitor: &mut Monitor, task: Task) -> Result<Option<Event>> {
    match task {
        Task::Write(name, value) => {
            monitor.write(controls::get(name), value)?;
            // 其他項目不會連帶改變別的設定，不必重新讀取
            if !matches!(name, "mode" | "temp" | "gamma" | "bi") {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(400));
        }
        Task::Job(Job::Read) => {}
        Task::Job(Job::Apply(values)) => monitor.apply(&values)?,
        Task::Job(Job::Capture(name)) => {
            return Ok(Some(Event::Captured(name, monitor.capture()?)));
        }
    }
    Ok(Some(Event::Values(monitor.read_all()?)))
}

/// 沿用已開啟的連線；第一次使用或連線失效後才重新尋找螢幕。
fn connect(slot: &mut Option<Monitor>) -> Result<&mut Monitor> {
    match slot {
        Some(monitor) => Ok(monitor),
        None => Ok(slot.insert(Monitor::open()?)),
    }
}

fn worker(queue: &Queue, events: &async_channel::Sender<Event>) {
    let mut monitor = None;
    loop {
        let task = queue.next();
        let is_read = matches!(task, Task::Job(Job::Read));
        let event = match connect(&mut monitor).and_then(|monitor| perform(monitor, task)) {
            Ok(event) => event,
            Err(e) => {
                if is_read {
                    // 螢幕可能換了接孔，下次重新尋找
                    monitor = None;
                } else {
                    // 寫入失敗，畫面要回到螢幕的實際值
                    queue.submit(Job::Read);
                }
                Some(Event::Failed(e))
            }
        };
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
    auto_page: adw::PreferencesPage,
    auto_groups: RefCell<Vec<adw::PreferencesGroup>>,
    widgets: RefCell<HashMap<&'static str, Widget>>,
    /// 更新畫面時不可觸發寫入
    is_loading: Cell<bool>,
    queue: Arc<Queue>,
}

impl Ui {
    fn build(app: &adw::Application) -> Rc<Self> {
        let queue = Arc::new(Queue::default());
        let stack = adw::ViewStack::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));
        let ui = Rc::new(Self {
            window: adw::ApplicationWindow::builder()
                .application(app)
                .title("MA270U 控制")
                .default_width(600)
                .default_height(760)
                .content(&frame(&queue, &stack, &toasts))
                .build(),
            stack,
            toasts,
            profile_page: adw::PreferencesPage::new(),
            profile_group: RefCell::default(),
            auto_page: adw::PreferencesPage::new(),
            auto_groups: RefCell::default(),
            widgets: RefCell::default(),
            is_loading: Cell::new(false),
            queue,
        });
        ui.add_pages();
        ui.start_worker();
        ui
    }

    fn add_pages(self: &Rc<Self>) {
        let pages = [
            (self.basic_page(), "basic", "常用"),
            (self.color_page(), "color", "進階色彩"),
            (self.profile_page.clone(), "profile", "情境"),
            (self.auto_page.clone(), "auto", "自動化"),
            (self.system_page(), "system", "系統"),
        ];
        for (page, name, title) in pages {
            self.stack.add_titled(&page, Some(name), title);
        }
        self.refresh_profiles();
    }

    /// 讀到螢幕設定之前不開放操作。
    fn start_worker(self: &Rc<Self>) {
        self.stack.set_sensitive(false);
        let (tx, rx) = async_channel::unbounded();
        let queue = self.queue.clone();
        thread::spawn(move || worker(&queue, &tx));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(event) = rx.recv().await {
                let Some(ui) = weak.upgrade() else { break };
                ui.handle(event);
            }
        });
        self.queue.submit(Job::Read);
    }

    fn handle(self: &Rc<Self>, event: Event) {
        match event {
            Event::Values(v) => self.show(&v),
            Event::Failed(e) => self.show_error(&e),
            Event::Captured(name, values) => match profiles::put(&name, values) {
                Ok(()) => self.refresh_profiles(),
                Err(e) => self.show_error(&e),
            },
        }
    }

    fn show_error(&self, e: &Error) {
        self.toast(&format!("{e:#}"));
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

    fn system_page(self: &Rc<Self>) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        self.group(
            &page,
            "畫面",
            "背光控制只在 HDR 模式下有作用",
            &["ama", "rgb-range", "backlight"],
        );
        self.group(&page, "輸入源", "", &["input-auto", "input-scan"]);
        self.group(
            &page,
            "USB-C 與充電",
            "",
            &["usbc-config", "usbc-awake", "charging"],
        );
        self.group(&page, "其他", "", &["led", "res-notice", "language"]);
        page
    }

    /// 修改自動化規則並重新顯示。
    fn edit_rules(self: &Rc<Self>, edit: impl FnOnce(&mut Rules)) {
        let result = Rules::load().and_then(|mut rules| {
            edit(&mut rules);
            rules.save()
        });
        if let Err(e) = result {
            self.show_error(&e);
        }
        self.refresh_auto();
    }

    /// 一筆規則，附刪除按鈕。
    fn rule_row(
        self: &Rc<Self>,
        title: &str,
        subtitle: &str,
        delete: impl Fn(&mut Rules) + 'static,
    ) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(title))
            .subtitle(glib::markup_escape_text(subtitle))
            .build();
        let action = button("刪除");
        action.add_css_class("flat");
        let ui = Rc::downgrade(self);
        action.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.edit_rules(&delete);
            }
        });
        row.add_suffix(&action);
        row
    }

    fn daemon_group(self: &Rc<Self>) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("背景程式")
            .description("自動切換需要背景程式執行；它會在系統匣顯示圖示，滾輪可調整亮度")
            .build();
        let running = adw::SwitchRow::builder()
            .title("執行背景程式")
            .active(config::is_daemon_running())
            .build();
        let ui = Rc::downgrade(self);
        running.connect_active_notify(move |row| {
            if let Some(ui) = ui.upgrade() {
                ui.toggle_daemon(row);
            }
        });
        let autostart = adw::SwitchRow::builder()
            .title("登入時自動啟動")
            .active(config::is_autostart_enabled())
            .build();
        let ui = Rc::downgrade(self);
        autostart.connect_active_notify(move |row| {
            if let (Err(e), Some(ui)) = (config::set_autostart(row.is_active()), ui.upgrade()) {
                ui.show_error(&e);
            }
        });
        group.add(&running);
        group.add(&autostart);
        group
    }

    fn toggle_daemon(self: &Rc<Self>, row: &adw::SwitchRow) {
        let is_wanted = row.is_active();
        if is_wanted == config::is_daemon_running() {
            return;
        }
        let result = if is_wanted {
            config::launch(&["tray"])
        } else {
            config::stop_daemon()
        };
        if let Err(e) = result {
            self.show_error(&e);
        }
        // 等它啟動或結束後，讓開關反映實際狀態
        let (row, ui) = (row.clone(), Rc::downgrade(self));
        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            let is_running = config::is_daemon_running();
            if is_running != is_wanted
                && let Some(ui) = ui.upgrade()
            {
                ui.toast(if is_wanted {
                    "背景程式無法啟動"
                } else {
                    "背景程式沒有結束"
                });
            }
            row.set_active(is_running);
        });
    }

    fn schedule_group(self: &Rc<Self>, rules: &Rules) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("定時切換情境")
            .description("時間到時套用一次，之後仍可手動調整")
            .build();
        for slot in &rules.schedule {
            let minute = slot.minute;
            let delete = move |rules: &mut Rules| {
                rules.remove_slot(minute);
            };
            group.add(&self.rule_row(&format_time(minute), &slot.profile, delete));
        }
        // 檔案有問題時「情境」分頁已經顯示錯誤
        group.add(&self.new_slot_row(profiles::names().unwrap_or_default()));
        group
    }

    fn new_slot_row(self: &Rc<Self>, names: Vec<String>) -> adw::ActionRow {
        let row = adw::ActionRow::builder().title("新增").build();
        if names.is_empty() {
            row.set_subtitle("請先在「情境」分頁儲存情境");
            return row;
        }
        let time = gtk::Entry::builder()
            .placeholder_text("22:00")
            .width_chars(6)
            .max_width_chars(6)
            .valign(gtk::Align::Center)
            .build();
        let menu = drop_down(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let ui = Rc::downgrade(self);
        let entry = time.clone();
        add_suffixes(&row, &time, menu, move |index| {
            let (Some(ui), Some(name)) = (ui.upgrade(), names.get(index)) else {
                return;
            };
            match parse_time(entry.text().trim()) {
                Some(minute) => ui.edit_rules(|rules| rules.set_slot(minute, name)),
                None => ui.toast("時間格式是 22:00"),
            }
        });
        row
    }

    fn app_group(self: &Rc<Self>, rules: &Rules) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("依使用中的程式切換色彩模式")
            .description("離開該程式後會切回原本的模式；清單只列出開啟中的程式")
            .build();
        let mode = controls::get("mode");
        for app in &rules.apps {
            let class = app.class.clone();
            let delete = move |rules: &mut Rules| {
                rules.remove_app(&class);
            };
            group.add(&self.rule_row(&app.class, &mode.describe(app.mode), delete));
        }
        group.add(&self.new_app_row());
        group
    }

    fn new_app_row(self: &Rc<Self>) -> adw::ActionRow {
        let row = adw::ActionRow::builder().title("新增").build();
        let Ok(windows) = Windows::connect() else {
            row.set_subtitle("只有在 X11 桌面才能偵測使用中的程式");
            return row;
        };
        let mut classes = windows.open_classes();
        classes.retain(|class| class != APP_ID);
        let app = drop_down(&classes.iter().map(String::as_str).collect::<Vec<_>>());
        let modes = controls::modes();
        let menu = drop_down(&modes.iter().map(|mode| mode.label).collect::<Vec<_>>());
        let ui = Rc::downgrade(self);
        let picked = app.clone();
        add_suffixes(&row, &app, menu, move |index| {
            let class = classes.get(picked.selected() as usize);
            if let (Some(ui), Some(class), Some(mode)) = (ui.upgrade(), class, modes.get(index)) {
                ui.edit_rules(|rules| rules.set_app(class, mode.value));
            }
        });
        row
    }

    fn refresh_auto(self: &Rc<Self>) {
        for old in self.auto_groups.take() {
            self.auto_page.remove(&old);
        }
        let mut groups = vec![self.daemon_group()];
        match Rules::load() {
            Ok(rules) => groups.extend([self.schedule_group(&rules), self.app_group(&rules)]),
            Err(e) => self.show_error(&e),
        }
        for group in &groups {
            self.auto_page.add(group);
        }
        self.auto_groups.replace(groups);
    }

    fn changed(&self, c: &Control, value: i32) {
        if !self.is_loading.get() {
            self.queue.write(c.name, value);
        }
    }

    fn row(self: &Rc<Self>, control: &'static Control) -> gtk::Widget {
        let (row, widget) = match control.kind {
            Kind::Switch { on, off } => self.switch_row(control, on, off),
            Kind::Choice(list) => self.combo_row(control, list),
            Kind::Range { .. } | Kind::ColorWeak => self.scale_row(control),
        };
        self.widgets.borrow_mut().insert(control.name, widget);
        row
    }

    fn switch_row(
        self: &Rc<Self>,
        control: &'static Control,
        on: i32,
        off: i32,
    ) -> (gtk::Widget, Widget) {
        let row = adw::SwitchRow::builder().title(control.label).build();
        let ui = Rc::downgrade(self);
        row.connect_active_notify(move |row| {
            if let Some(ui) = ui.upgrade() {
                ui.changed(control, if row.is_active() { on } else { off });
            }
        });
        (row.clone().upcast(), Widget::Switch(row))
    }

    fn combo_row(
        self: &Rc<Self>,
        control: &'static Control,
        list: &'static [Choice],
    ) -> (gtk::Widget, Widget) {
        // ComboRow 一定會選一項，所以第一項保留給「未知」
        let labels: Vec<_> = iter::once("—")
            .chain(list.iter().map(|choice| choice.label))
            .collect();
        let row = adw::ComboRow::builder()
            .title(control.label)
            .model(&gtk::StringList::new(&labels))
            .build();
        let ui = Rc::downgrade(self);
        row.connect_selected_notify(move |row| {
            let index = (row.selected() as usize).checked_sub(1);
            let choice = index.and_then(|index| list.get(index));
            let (Some(ui), Some(choice)) = (ui.upgrade(), choice) else {
                return;
            };
            if control.name == "input" && !ui.is_loading.get() {
                ui.confirm_input(control, choice.value);
            } else {
                ui.changed(control, choice.value);
            }
        });
        (row.clone().upcast(), Widget::Combo(row))
    }

    fn scale_row(self: &Rc<Self>, control: &'static Control) -> (gtk::Widget, Widget) {
        let (min, max) = control.bounds();
        let scale =
            gtk::Scale::with_range(gtk::Orientation::Horizontal, min.into(), max.into(), 1.0);
        scale.set_draw_value(true);
        scale.set_value_pos(gtk::PositionType::Right);
        scale.set_size_request(260, -1);
        scale.set_valign(gtk::Align::Center);
        let ui = Rc::downgrade(self);
        scale.connect_value_changed(move |scale| {
            if let Some(ui) = ui.upgrade() {
                ui.changed(control, scale.value().round() as i32);
            }
        });
        let row = adw::ActionRow::builder().title(control.label).build();
        row.add_suffix(&scale);
        (row.upcast(), Widget::Scale(scale))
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
        self.is_loading.set(true);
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
                (Widget::Switch(w), Kind::Switch { on, .. }) => w.set_active(value == *on),
                (Widget::Combo(w), Kind::Choice(list)) => {
                    let index = list
                        .iter()
                        .position(|x| x.value == value)
                        .map_or(0, |i| i + 1);
                    w.set_selected(index as u32);
                }
                (Widget::Combo(_) | Widget::Switch(_), _) => {}
            }
        }
        self.is_loading.set(false);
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
        group.add(&self.save_row());
        match profiles::load() {
            Ok(all) => {
                for (name, values) in all {
                    group.add(&self.profile_row(name, values));
                }
            }
            Err(e) => self.show_error(&e),
        }
        self.profile_page.add(&group);
        self.profile_group.replace(Some(group));
        // 定時的選單列出所有情境
        self.refresh_auto();
    }

    fn save_row(&self) -> adw::EntryRow {
        let row = adw::EntryRow::builder()
            .title("把目前設定存成…")
            .show_apply_button(true)
            .build();
        let queue = self.queue.clone();
        row.connect_apply(move |row| {
            let name = row.text().trim().to_string();
            if !name.is_empty() {
                queue.submit(Job::Capture(name));
            }
        });
        row
    }

    fn profile_row(self: &Rc<Self>, name: String, values: Values) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&name))
            .subtitle(glib::markup_escape_text(&profiles::summary(&values)))
            .build();
        let apply = button("套用");
        let queue = self.queue.clone();
        apply.connect_clicked(move |_| queue.submit(Job::Apply(values.clone())));
        let remove = button("刪除");
        remove.add_css_class("flat");
        let ui = Rc::downgrade(self);
        remove.connect_clicked(move |_| {
            let Some(ui) = ui.upgrade() else { return };
            if let Err(e) = profiles::delete(&name) {
                ui.show_error(&e);
            }
            ui.refresh_profiles();
        });
        row.add_suffix(&apply);
        row.add_suffix(&remove);
        row
    }
}

fn button(label: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .build()
}

/// 標題列、分頁切換與內容。
fn frame(
    queue: &Arc<Queue>,
    stack: &adw::ViewStack,
    content: &impl IsA<gtk::Widget>,
) -> adw::ToolbarView {
    let reload = gtk::Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text("重新讀取螢幕設定")
        .build();
    let queue = queue.clone();
    reload.connect_clicked(move |_| queue.submit(Job::Read));
    let header = adw::HeaderBar::new();
    header.pack_start(&reload);
    let tabs = adw::InlineViewSwitcher::builder()
        .stack(stack)
        .halign(gtk::Align::Center)
        .margin_bottom(6)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.add_top_bar(&tabs);
    view.set_content(Some(content));
    view
}

fn drop_down(labels: &[&str]) -> gtk::DropDown {
    let menu = gtk::DropDown::from_strings(labels);
    menu.set_valign(gtk::Align::Center);
    menu
}

/// 在「新增」列放入：第一個欄位、選單、按鈕。按下時傳入選單的選取位置。
fn add_suffixes(
    row: &adw::ActionRow,
    first: &impl IsA<gtk::Widget>,
    menu: gtk::DropDown,
    add: impl Fn(usize) + 'static,
) {
    let action = button("新增");
    row.add_suffix(first);
    row.add_suffix(&menu);
    row.add_suffix(&action);
    action.connect_clicked(move |_| add(menu.selected() as usize));
}

/// 開啟視窗；已經開啟時把它帶到最前面。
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
    use std::time::Instant;

    use super::*;

    #[test]
    fn queue_coalesces_and_prioritises_writes() {
        let q = Queue::default();
        q.submit(Job::Read);
        q.write("brightness", 1);
        q.write("contrast", 5);
        q.write("brightness", 9);
        assert!(matches!(q.next(), Task::Write("brightness", 9)));
        assert!(matches!(q.next(), Task::Write("contrast", 5)));
        assert!(matches!(q.next(), Task::Job(Job::Read)));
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
        wait_until("讀到螢幕設定", || ui.stack.is_sensitive());
        assert!(ui.queue.lock().pending.is_empty(), "載入時不可觸發寫入");
        check_writes(&ui);

        // 自動化分頁：設定檔裡的規則要能新增與刪除
        ui.edit_rules(|r| r.set_slot(1, "測試"));
        assert!(
            Rules::load()
                .unwrap()
                .schedule
                .iter()
                .any(|s| s.minute == 1)
        );
        ui.edit_rules(|rules| {
            rules.remove_slot(1);
        });
        assert_eq!(ui.auto_groups.borrow().len(), 3);
        if let Some(page) = std::env::var_os("MA270U_SHOW_PAGE") {
            ui.stack.set_visible_child_name(page.to_str().unwrap());
            // 只供截圖，不影響測試結果
            let end = Instant::now() + Duration::from_secs(6);
            wait_until("截圖時間結束", || Instant::now() > end);
        }
    }

    /// 處理介面事件直到條件成立；逾時則測試失敗。
    fn wait_until(what: &str, is_done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !is_done() {
            assert!(Instant::now() < deadline, "等不到：{what}");
            glib::MainContext::default().iteration(false);
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn check_writes(ui: &Rc<Ui>) {
        println!("-- 以下應依序為對比 (最後是 60)、色溫 5、靜音切換");
        let (contrast, temp, mute) = {
            let widgets = ui.widgets.borrow();
            match (&widgets["contrast"], &widgets["temp"], &widgets["mute"]) {
                (Widget::Scale(contrast), Widget::Combo(temp), Widget::Switch(mute)) => {
                    (contrast.clone(), temp.clone(), mute.clone())
                }
                _ => panic!("元件型態不符"),
            }
        };
        let original = contrast.value();
        (51..=60).for_each(|value| contrast.set_value(value.into()));
        temp.set_selected(2);
        mute.set_active(!mute.is_active());
        // 模擬模式沒有真的寫入，色溫觸發重新讀取後應回到螢幕的實際值
        wait_until("重新讀取", || contrast.value() == original);
    }
}
