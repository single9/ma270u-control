//! GTK GUI; all monitor reads and writes happen on the background thread.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::iter;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use anyhow::Error;
use gtk::glib;

use crate::automation::{Rules, format_time, parse_time};
use crate::backdrop::DesktopGlass;
use crate::controls::{self, Choice, Control, Kind};
use crate::i18n::{Language, tr};
use crate::monitor::{Monitor, Values};
use crate::widgets::{self, ModeTiles};
use crate::windows::Windows;
use crate::worker::{self, Event, Job, Queue};
use crate::{backdrop, config, profiles};

const APP_ID: &str = "local.ma270u.Control";

enum Widget {
    Scale(gtk::Scale),
    Combo(adw::ComboRow),
    Switch(adw::SwitchRow),
    Modes(Rc<ModeTiles>),
}

struct Ui {
    window: adw::ApplicationWindow,
    stack: adw::ViewStack,
    sidebar: gtk::ListBox,
    /// Shown as long as the monitor cannot be read
    banner: adw::Banner,
    toasts: adw::ToastOverlay,
    profile_page: adw::PreferencesPage,
    profile_group: RefCell<Option<adw::PreferencesGroup>>,
    auto_page: adw::PreferencesPage,
    auto_groups: RefCell<Vec<adw::PreferencesGroup>>,
    widgets: RefCell<HashMap<&'static str, Widget>>,
    spinner: gtk::Spinner,
    glass: Rc<DesktopGlass>,
    /// Updating the widgets must not trigger writes
    is_loading: Cell<bool>,
    queue: Arc<Queue>,
}

impl Ui {
    fn new(app: &adw::Application) -> Self {
        let queue = Arc::new(Queue::default());
        let stack = adw::ViewStack::builder().enable_transitions(true).build();
        let sidebar = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let banner = adw::Banner::builder()
            .button_label(tr("Reload monitor settings"))
            .build();
        let spinner = gtk::Spinner::builder().visible(false).build();
        let glass = DesktopGlass::new();
        Self {
            window: adw::ApplicationWindow::builder()
                .application(app)
                .title(tr("MA270U Control"))
                .default_width(880)
                .default_height(780)
                .build(),
            stack,
            sidebar,
            banner,
            glass,
            toasts: adw::ToastOverlay::new(),
            profile_page: adw::PreferencesPage::new(),
            profile_group: RefCell::default(),
            auto_page: adw::PreferencesPage::new(),
            auto_groups: RefCell::default(),
            widgets: RefCell::default(),
            spinner,
            is_loading: Cell::new(false),
            queue,
        }
    }

    fn build(app: &adw::Application) -> Rc<Self> {
        let ui = Rc::new(Self::new(app));
        let panes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        panes.append(&sidebar_pane(&ui.sidebar));
        panes.append(&ui.content_pane());
        ui.window
            .set_content(Some(&backdrop::layered(&ui.glass.layer, &panes)));
        ui.window.add_css_class("glass-window");
        ui.add_pages();
        ui.connect_sidebar();
        ui.glass.start(APP_ID);
        ui.start_worker();
        ui
    }

    /// Header bar with the page title, error banner and the pages.
    fn content_pane(&self) -> adw::ToolbarView {
        self.toasts.set_child(Some(&self.stack));
        let reload = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text(tr("Reload monitor settings"))
            .build();
        let jobs = self.queue.clone();
        reload.connect_clicked(move |_| jobs.submit(Job::Read));
        let jobs = self.queue.clone();
        self.banner
            .connect_button_clicked(move |_| jobs.submit(Job::Read));
        let title = adw::WindowTitle::default();
        let shown = title.clone();
        self.stack.connect_visible_child_notify(move |stack| {
            let page = stack.visible_child().map(|child| stack.page(&child));
            shown.set_title(&page.and_then(|page| page.title()).unwrap_or_default());
        });
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .title_widget(&title)
            .build();
        header.pack_start(&reload);
        header.pack_start(&self.spinner);
        let view = adw::ToolbarView::builder()
            .content(&self.toasts)
            .hexpand(true)
            .css_classes(["glass-content"])
            .build();
        view.add_top_bar(&header);
        view.add_top_bar(&self.banner);
        view
    }

    fn add_pages(self: &Rc<Self>) {
        let pages = [
            (
                self.basic_page(),
                "basic",
                tr("Basic"),
                "video-display-symbolic",
            ),
            (
                self.color_page(),
                "color",
                tr("Advanced Color"),
                "preferences-color-symbolic",
            ),
            (
                self.profile_page.clone(),
                "profile",
                tr("Profiles"),
                "starred-symbolic",
            ),
            (
                self.auto_page.clone(),
                "auto",
                tr("Automation"),
                "alarm-symbolic",
            ),
            (
                self.system_page(),
                "system",
                tr("System"),
                "emblem-system-symbolic",
            ),
        ];
        for (page, name, title, icon) in pages {
            self.stack.add_titled(&page, Some(name), title);
            self.sidebar.append(&sidebar_row(name, title, icon));
        }
        self.refresh_profiles();
    }

    /// Keep the selected sidebar row and the visible page the same; the row name is the page name.
    fn connect_sidebar(&self) {
        let stack = self.stack.clone();
        self.sidebar.connect_row_selected(move |_, row| {
            if let Some(row) = row {
                stack.set_visible_child_name(&row.widget_name());
            }
        });
        let sidebar = self.sidebar.clone();
        let select = move |stack: &adw::ViewStack| {
            let page = stack.visible_child_name().unwrap_or_default();
            let mut rows = (0..).map_while(|index| sidebar.row_at_index(index));
            sidebar.select_row(rows.find(|row| row.widget_name() == page).as_ref());
        };
        select(&self.stack);
        self.stack.connect_visible_child_name_notify(select);
    }

    /// Controls stay disabled until the monitor settings have been read.
    fn start_worker(self: &Rc<Self>) {
        self.stack.set_sensitive(false);
        let weak = Rc::downgrade(self);
        let handle = move |event| match weak.upgrade() {
            Some(ui) => {
                ui.handle(event);
                true
            }
            None => false,
        };
        worker::start(&self.queue, Monitor::read_all, handle, || {});
    }

    fn handle(self: &Rc<Self>, event: Event) {
        match event {
            Event::Values(v) => {
                self.banner.set_revealed(false);
                self.show(&v);
            }
            // Nothing has been read yet, so a passing message would leave an unexplained disabled page
            Event::Failed(e) if !self.stack.is_sensitive() => {
                self.banner
                    .set_title(&glib::markup_escape_text(&format!("{e:#}")));
                self.banner.set_revealed(true);
            }
            Event::Failed(e) => self.show_error(&e),
            Event::Busy(is_busy) => {
                self.spinner.set_spinning(is_busy);
                self.spinner.set_visible(is_busy);
            }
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
        page.add(&self.mode_group());
        self.group(
            &page,
            tr("Picture"),
            "",
            &["brightness", "contrast", "sharpness", "lowblue"],
        );
        self.group(
            &page,
            tr("Brightness Intelligence"),
            tr("Adjusts to ambient light; brightness may change on its own while enabled"),
            &["bi", "bi-sens"],
        );
        self.group(&page, tr("Sound"), "", &["volume", "audio", "mute"]);
        self.group(&page, tr("Signal"), "", &["input", "scale"]);
        page
    }

    fn mode_group(self: &Rc<Self>) -> adw::PreferencesGroup {
        let control = controls::get("mode");
        let tiles = ModeTiles::new();
        let ui = Rc::downgrade(self);
        tiles.connect_picked(move |mode| {
            if let Some(ui) = ui.upgrade() {
                ui.changed(control, mode);
            }
        });
        let group = adw::PreferencesGroup::builder()
            .title(control.display_label())
            .build();
        group.add(&tiles.grid);
        self.widgets
            .borrow_mut()
            .insert(control.name, Widget::Modes(tiles));
        group
    }

    fn color_page(self: &Rc<Self>) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        self.group(
            &page,
            tr("Tone"),
            tr("Color gamut, gamma and color temperature presets only work in \"User\" mode"),
            &["gamut", "gamma", "temp", "red", "green", "blue"],
        );
        self.group(
            &page,
            tr("Color Weakness Aid"),
            tr("Move left to enhance red, right to enhance green; 0 is off"),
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
        self.group(&page, tr("Six-Axis Hue"), "", &hue);
        let sat = [
            "sat-red",
            "sat-yellow",
            "sat-green",
            "sat-cyan",
            "sat-blue",
            "sat-magenta",
        ];
        self.group(&page, tr("Six-Axis Saturation"), "", &sat);
        page
    }

    fn system_page(self: &Rc<Self>) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        self.group(
            &page,
            tr("Picture"),
            tr("Backlight control only works in HDR mode"),
            &["ama", "rgb-range", "backlight"],
        );
        self.group(&page, tr("Input Source"), "", &["input-auto", "input-scan"]);
        self.group(
            &page,
            tr("USB-C and Charging"),
            "",
            &["usbc-config", "usbc-awake", "charging"],
        );
        self.group(&page, tr("Other"), "", &["led", "res-notice", "language"]);
        page.add(&self.interface_group());
        page
    }

    /// Settings of the application itself; not in `widgets` since they have no VCP code.
    fn interface_group(self: &Rc<Self>) -> adw::PreferencesGroup {
        const CHOICES: [Language; 3] = [Language::Auto, Language::En, Language::ZhTw];
        let labels = [tr("System Default"), "English", "繁體中文"];
        let row = adw::ComboRow::builder()
            .title(tr("Interface Language"))
            .model(&gtk::StringList::new(&labels))
            .build();
        // A broken file shows as the system default; saving a choice reports the error
        let saved = config::language().unwrap_or_default();
        let index = CHOICES.iter().position(|lang| *lang == saved);
        row.set_selected(index.unwrap_or_default() as u32);
        // Connect only after the current value is selected, so only user changes trigger it
        let ui = Rc::downgrade(self);
        row.connect_selected_notify(move |row| {
            let lang = CHOICES.get(row.selected() as usize);
            if let (Some(ui), Some(lang)) = (ui.upgrade(), lang) {
                ui.save_language(*lang);
            }
        });
        let group = adw::PreferencesGroup::builder()
            .title(tr("Interface"))
            .build();
        group.add(&row);
        group
    }

    fn save_language(&self, lang: Language) {
        match config::set_language(lang) {
            Ok(()) => self.toast(tr("Restart the app to apply the language change")),
            Err(e) => self.show_error(&e),
        }
    }

    /// Edit the automation rules and redisplay them.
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

    /// A rule with a delete button.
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
        let action = delete_button();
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
            .title(tr("Background Service"))
            .description(tr("Auto-switching needs the background service; scroll on its tray icon to adjust brightness"))
            .build();
        let running = adw::SwitchRow::builder()
            .title(tr("Run background service"))
            .active(config::is_daemon_running())
            .build();
        let ui = Rc::downgrade(self);
        running.connect_active_notify(move |row| {
            if let Some(ui) = ui.upgrade() {
                ui.toggle_daemon(row);
            }
        });
        let autostart = adw::SwitchRow::builder()
            .title(tr("Start at login"))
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
            config::launch(&["tray"], || {})
        } else {
            config::stop_daemon()
        };
        if let Err(e) = result {
            self.show_error(&e);
        }
        // Once it has started or exited, make the switch reflect the actual state
        let (row, ui) = (row.clone(), Rc::downgrade(self));
        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            let is_running = config::is_daemon_running();
            if is_running != is_wanted
                && let Some(ui) = ui.upgrade()
            {
                ui.toast(if is_wanted {
                    tr("The background service failed to start")
                } else {
                    tr("The background service did not stop")
                });
            }
            row.set_active(is_running);
        });
    }

    fn schedule_group(self: &Rc<Self>, rules: &Rules) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(tr("Scheduled Profile Switching"))
            .description(tr(
                "Applied once at the set time; you can still adjust manually afterwards",
            ))
            .build();
        for slot in &rules.schedule {
            let minute = slot.minute;
            let delete = move |rules: &mut Rules| {
                rules.remove_slot(minute);
            };
            group.add(&self.rule_row(&format_time(minute), &slot.profile, delete));
        }
        // If the file is broken, the "Profiles" tab already shows the error
        group.add(&self.new_slot_row(profiles::names().unwrap_or_default()));
        group
    }

    fn new_slot_row(self: &Rc<Self>, names: Vec<String>) -> adw::ActionRow {
        let row = adw::ActionRow::builder().title(tr("Add")).build();
        if names.is_empty() {
            row.set_subtitle(tr("Save a profile on the \"Profiles\" page first"));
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
                None => ui.toast(tr("Time format is 22:00")),
            }
        });
        row
    }

    fn app_group(self: &Rc<Self>, rules: &Rules) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(tr("Color Mode by Active App"))
            .description(tr(
                "Switches back when you leave the app; only open apps are listed",
            ))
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
        let row = adw::ActionRow::builder().title(tr("Add")).build();
        let Ok(windows) = Windows::connect() else {
            row.set_subtitle(tr("App detection only works on X11 desktops"));
            return row;
        };
        let mut classes = windows.open_classes();
        classes.retain(|class| class != APP_ID);
        let app = drop_down(&classes.iter().map(String::as_str).collect::<Vec<_>>());
        let modes = controls::modes();
        let menu = drop_down(&modes.iter().map(Choice::display_label).collect::<Vec<_>>());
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
        let row = adw::SwitchRow::builder()
            .title(control.display_label())
            .build();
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
        // A ComboRow always selects something, so the first item is reserved for "unknown"
        let labels: Vec<_> = iter::once("—")
            .chain(list.iter().map(Choice::display_label))
            .collect();
        let row = adw::ComboRow::builder()
            .title(control.display_label())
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
        let scale = widgets::slider(control);
        widgets::ignore_wheel(&scale);
        scale.set_draw_value(true);
        scale.set_value_pos(gtk::PositionType::Right);
        scale.set_size_request(320, -1);
        let ui = Rc::downgrade(self);
        scale.connect_value_changed(move |scale| {
            if let Some(ui) = ui.upgrade() {
                ui.changed(control, scale.value().round() as i32);
            }
        });
        let row = adw::ActionRow::builder()
            .title(control.display_label())
            .build();
        row.add_suffix(&scale);
        (row.upcast(), Widget::Scale(scale))
    }

    /// Switching to an input with no signal blanks the screen, so confirm first.
    fn confirm_input(self: &Rc<Self>, c: &'static Control, value: i32) {
        let dialog = adw::AlertDialog::new(
            Some(tr("Switch input source?")),
            Some(tr(
                "If the new input has no signal, you must switch back with the buttons on the monitor.",
            )),
        );
        dialog.add_responses(&[("cancel", tr("Cancel")), ("ok", tr("Switch"))]);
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
        let pending = self.queue.pending_names();
        for (name, widget) in self.widgets.borrow().iter() {
            if pending.contains(name) {
                continue;
            }
            let value = values.get(*name).copied();
            let kind = &controls::get(name).kind;
            let as_widget: &gtk::Widget = match widget {
                Widget::Scale(w) => w.upcast_ref(),
                Widget::Combo(w) => w.upcast_ref(),
                Widget::Switch(w) => w.upcast_ref(),
                Widget::Modes(w) => w.grid.upcast_ref(),
            };
            as_widget.set_sensitive(value.is_some());
            let Some(value) = value else { continue };
            match (widget, kind) {
                (Widget::Scale(w), _) => w.set_value(value.into()),
                (Widget::Modes(w), _) => w.show(Some(value)),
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
            .title(tr("Profiles"))
            .description(tr("Save color mode, brightness intelligence, brightness, contrast, sharpness and low blue light, then apply in one click"))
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
        // The scheduling menu lists all profiles
        self.refresh_auto();
    }

    fn save_row(&self) -> adw::EntryRow {
        let row = adw::EntryRow::builder()
            .title(tr("Save current settings as…"))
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
        let apply = button(tr("Apply"));
        let queue = self.queue.clone();
        apply.connect_clicked(move |_| queue.submit(Job::Apply(values.clone())));
        let remove = delete_button();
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

fn delete_button() -> gtk::Button {
    // Text instead of user-trash-symbolic: some icon themes (e.g. elementary-xfce) render that SVG blank under GTK 4.22
    gtk::Button::builder()
        .label(tr("Delete"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build()
}

fn sidebar_row(name: &str, title: &str, icon: &str) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.append(&gtk::Image::from_icon_name(icon));
    content.append(&gtk::Label::new(Some(title)));
    gtk::ListBoxRow::builder()
        .name(name)
        .child(&content)
        .build()
}

fn sidebar_pane(sidebar: &gtk::ListBox) -> adw::ToolbarView {
    let header = adw::HeaderBar::builder()
        .show_end_title_buttons(false)
        .build();
    let view = adw::ToolbarView::builder()
        .content(sidebar)
        .width_request(210)
        .css_classes(["glass-sidebar"])
        .build();
    view.add_top_bar(&header);
    view
}

fn drop_down(labels: &[&str]) -> gtk::DropDown {
    let menu = gtk::DropDown::from_strings(labels);
    menu.set_valign(gtk::Align::Center);
    menu
}

/// Fill an "add" row with the first field, a menu and a button. The menu selection is passed on click.
fn add_suffixes(
    row: &adw::ActionRow,
    first: &impl IsA<gtk::Widget>,
    menu: gtk::DropDown,
    add: impl Fn(usize) + 'static,
) {
    let action = button(tr("Add"));
    row.add_suffix(first);
    row.add_suffix(&menu);
    row.add_suffix(&action);
    action.connect_clicked(move |_| add(menu.selected() as usize));
}

/// Open the window; bring it to the front if it is already open.
pub fn run() -> ExitCode {
    // The window class (WM_CLASS) comes from the program name and identifies our own window
    glib::set_prgname(Some(APP_ID));
    let app = adw::Application::builder().application_id(APP_ID).build();
    // Something must own Ui while the window exists; callbacks only hold weak references
    let current: Rc<RefCell<Option<Rc<Ui>>>> = Rc::default();
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
        widgets::install_style();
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
    use std::thread;
    use std::time::Instant;

    use super::*;

    /// Needs a desktop session and a monitor, so it is skipped by default:
    /// `MA270U_DRY_RUN=1 cargo test gui_flow -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn gui_flow() {
        assert!(
            std::env::var_os("MA270U_DRY_RUN").is_some(),
            "must run in dry-run mode"
        );
        adw::init().unwrap();
        widgets::install_style();
        let app = adw::Application::builder()
            .application_id("local.ma270u.Test")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let ui = Ui::build(&app);
        ui.window.present();
        wait_until("monitor settings loaded", || ui.stack.is_sensitive());
        assert!(!ui.queue.has_pending(), "loading must not trigger writes");
        check_writes(&ui);

        // Automation tab: rules from the config file can be added and removed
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
            // Only for screenshots, does not affect the test result
            let end = Instant::now() + Duration::from_secs(6);
            wait_until("screenshot time over", || Instant::now() > end);
        }
    }

    /// Handle UI events until the condition holds; fail the test on timeout.
    fn wait_until(what: &str, is_done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !is_done() {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            glib::MainContext::default().iteration(false);
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn check_writes(ui: &Rc<Ui>) {
        println!("-- expected in order: contrast (ending at 60), color temperature 5, mute toggle");
        let (contrast, temp, mute) = {
            let widgets = ui.widgets.borrow();
            match (&widgets["contrast"], &widgets["temp"], &widgets["mute"]) {
                (Widget::Scale(contrast), Widget::Combo(temp), Widget::Switch(mute)) => {
                    (contrast.clone(), temp.clone(), mute.clone())
                }
                _ => panic!("widget type mismatch"),
            }
        };
        let original = contrast.value();
        (51..=60).for_each(|value| contrast.set_value(value.into()));
        temp.set_selected(2);
        mute.set_active(!mute.is_active());
        // Dry-run mode writes nothing, so the reload triggered by color temperature restores the real value
        wait_until("reload", || contrast.value() == original);
    }
}
