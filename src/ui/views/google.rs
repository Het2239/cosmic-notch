//! The Calendar and Mail tabs (plan.md 4.8, 4.9). Both show the same
//! sign-in page until Google is connected: first the setup steps and a
//! "Choose client file" button, then "Sign in", which finishes in the browser.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use tokio::sync::mpsc::UnboundedSender;

use crate::google::{Command, Status, auth, calendar::Event, gmail::Inbox, tasks::Task};

/// Most height a list takes before it scrolls.
const MAX_LIST_H: i32 = 300;
/// Show "Join" from this long before a meeting starts.
const JOIN_EARLY: i64 = 15 * 60;
/// Most tasks listed; the rest are behind "more in Google Tasks".
const MAX_TASKS: usize = 8;
const TASKS_WEB: &str = "https://tasks.google.com/";
const CALENDAR_WEB: &str = "https://calendar.google.com/";
const GMAIL_WEB: &str = "https://mail.google.com/mail/u/0/#inbox";
const CONSOLE: &str = "https://console.cloud.google.com/apis/credentials";

/// The sign-in page, one per tab.
struct SignIn {
    root: gtk::Box,
    title: gtk::Label,
    body: gtk::Label,
    note: gtk::Label,
    primary: gtk::Button,
    secondary: gtk::Button,
}

/// What the sign-in page shows.
#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Account(Status),
    /// Waiting for the browser.
    Waiting,
}

struct Shared {
    cmd: UnboundedSender<Command>,
    shown: RefCell<Shown>,
    on_resize: Box<dyn Fn()>,
}

impl Shared {
    fn choose_client(self: &Rc<Self>, then: impl Fn(Result<(), String>) + 'static) {
        let filter = gtk::FileFilter::new();
        filter.add_suffix("json");
        filter.set_name(Some("Google client (JSON)"));
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title("Choose the Google client file")
            .accept_label("Use")
            .filters(&filters)
            .modal(false)
            .build();
        if let Some(dl) = glib::user_special_dir(glib::UserDirectory::Downloads) {
            dialog.set_initial_folder(Some(&gio::File::for_path(dl)));
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            let Ok(file) = dialog.open_future(None::<&gtk::Window>).await else { return };
            let result = match file.load_contents_future().await {
                Ok((bytes, _)) => {
                    let json = String::from_utf8_lossy(&bytes).into_owned();
                    match auth::Client::from_json(&json) {
                        Ok(_) => {
                            me.sign_in(Some(json));
                            Ok(())
                        }
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e.to_string()),
            };
            then(result);
        });
    }

    fn sign_in(&self, json: Option<String>) {
        if self.cmd.send(Command::SignIn(json)).is_ok() {
            self.shown.replace(Shown::Waiting);
        }
    }
}

impl SignIn {
    fn new(kind: &str) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.set_margin_top(6);
        root.set_margin_start(16);
        root.set_margin_end(16);
        let icon = gtk::Image::from_icon_name(if kind == "mail" { "mail-unread-symbolic" } else { "x-office-calendar-symbolic" });
        icon.set_pixel_size(30);
        icon.add_css_class("gc-signin-icon");
        let title = gtk::Label::new(None);
        title.add_css_class("cc-title");
        let body = gtk::Label::new(None);
        body.add_css_class("gc-sub");
        body.set_wrap(true);
        body.set_justify(gtk::Justification::Center);
        body.set_max_width_chars(60);
        let note = gtk::Label::new(None);
        note.add_css_class("notch-error");
        note.set_wrap(true);
        note.set_max_width_chars(60);
        note.set_justify(gtk::Justification::Center);
        note.set_visible(false);
        let primary = gtk::Button::new();
        primary.add_css_class("notch-pill-button");
        primary.add_css_class("gc-primary");
        let secondary = gtk::Button::new();
        secondary.add_css_class("notch-pill-button");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Center);
        buttons.set_margin_top(4);
        buttons.append(&primary);
        buttons.append(&secondary);
        for w in [icon.upcast_ref::<gtk::Widget>(), title.upcast_ref(), body.upcast_ref(), note.upcast_ref(), buttons.upcast_ref()] {
            root.append(w);
        }
        Self { root, title, body, note, primary, secondary }
    }

    fn show(&self, shown: &Shown, kind: &str) {
        let what = if kind == "mail" { "your inbox" } else { "your calendar" };
        self.primary.set_sensitive(true);
        self.secondary.set_visible(true);
        match shown {
            Shown::Account(Status::NotSetUp) => {
                self.title.set_label("Connect your Google account");
                self.body.set_label(
                    "The notch talks to Google with your own OAuth client: in Google Cloud, make a project, \
                     turn on the Calendar and Gmail APIs, and create a “Desktop app” client. \
                     Download its JSON file and choose it here.",
                );
                self.primary.set_label("Choose client file…");
                self.secondary.set_label("Open Google Cloud");
            }
            Shown::Account(Status::SignedOut(_)) => {
                self.title.set_label("Sign in to Google");
                self.body.set_label(&format!("To see {what} here. Google asks in your browser; the sign-in is kept in the system keyring."));
                self.primary.set_label("Sign in");
                self.secondary.set_label("Use another client file…");
            }
            Shown::Account(Status::SignedIn) => {}
            Shown::Waiting => {
                self.title.set_label("Finish in your browser");
                self.body.set_label("Choose your account and allow access, then come back here.");
                self.primary.set_label("Waiting for Google…");
                self.primary.set_sensitive(false);
                self.secondary.set_visible(false);
            }
        }
        if let Shown::Account(Status::SignedOut(m)) = shown {
            self.set_note((!m.is_empty()).then_some(m.as_str()));
        }
    }

    fn set_note(&self, note: Option<&str>) {
        self.note.set_label(note.unwrap_or(""));
        self.note.set_visible(note.is_some());
    }

    fn connect(&self, shared: &Rc<Shared>, on_change: Rc<dyn Fn()>) {
        let (sh, change, note) = (shared.clone(), on_change.clone(), self.note.clone());
        self.primary.connect_clicked(move |_| {
            let not_set_up = *sh.shown.borrow() == Shown::Account(Status::NotSetUp);
            if not_set_up {
                let (change2, note) = (change.clone(), note.clone());
                sh.choose_client(move |r| {
                    if let Err(e) = r {
                        note.set_label(&e);
                        note.set_visible(true);
                    }
                    change2();
                });
            } else {
                sh.sign_in(None);
                change();
            }
        });
        let (sh, change, note) = (shared.clone(), on_change, self.note.clone());
        self.secondary.connect_clicked(move |_| {
            let not_set_up = *sh.shown.borrow() == Shown::Account(Status::NotSetUp);
            if not_set_up {
                crate::ui::launch(&["xdg-open", CONSOLE]);
            } else {
                let (change2, note) = (change.clone(), note.clone());
                sh.choose_client(move |r| {
                    if let Err(e) = r {
                        note.set_label(&e);
                        note.set_visible(true);
                    }
                    change2();
                });
            }
        });
    }
}

/// Both tabs; the notch feeds them `google::Update`s.
pub struct GoogleViews {
    pub calendar: gtk::Stack,
    pub mail: gtk::Stack,
    shared: Rc<Shared>,
    cal_signin: SignIn,
    mail_signin: SignIn,

    // Calendar
    cal_list: gtk::Box,
    cal_error: gtk::Label,
    sign_out: gtk::Button,
    sign_out_armed: Rc<Cell<bool>>,
    events: RefCell<Vec<Event>>,
    tasks: RefCell<Result<Vec<Task>, String>>,
    /// Ticked off here, until Google's list catches up.
    ticked: Rc<RefCell<std::collections::HashSet<String>>>,
    military: Cell<bool>,

    // Mail
    mail_title: gtk::Label,
    mail_list: gtk::Box,
    mail_error: gtk::Label,
    inbox: RefCell<Option<Inbox>>,
}

impl GoogleViews {
    /// `on_summarise`: the Mail tab's "Summarise" button (opens the AI tab).
    pub fn new(cmd: UnboundedSender<Command>, on_resize: impl Fn() + 'static, on_summarise: impl Fn() + 'static) -> Rc<Self> {
        let shared = Rc::new(Shared { cmd, shown: RefCell::new(Shown::Account(Status::SignedIn)), on_resize: Box::new(on_resize) });

        // ---- Calendar ----
        let cal_signin = SignIn::new("calendar");
        let today = gtk::Label::new(None);
        today.add_css_class("cc-title");
        today.set_xalign(0.0);
        today.set_hexpand(true);
        let refresh = icon_button("view-refresh-symbolic", "Check now");
        let open_cal = icon_button("web-browser-symbolic", "Open Google Calendar");
        open_cal.connect_clicked(|_| crate::ui::launch(&["xdg-open", CALENDAR_WEB]));
        let sign_out = icon_button("system-log-out-symbolic", "Sign out of Google");
        let cal_head = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        cal_head.append(&today);
        cal_head.append(&refresh);
        cal_head.append(&open_cal);
        cal_head.append(&sign_out);
        let cal_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let cal_error = error_label();
        let cal_page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        cal_page.append(&cal_head);
        cal_page.append(&cal_error);
        cal_page.append(&scroller(&cal_list));
        let calendar = stack(&cal_signin.root, &cal_page);

        // ---- Mail ----
        let mail_signin = SignIn::new("mail");
        let mail_title = gtk::Label::new(Some("Inbox"));
        mail_title.add_css_class("cc-title");
        mail_title.set_xalign(0.0);
        mail_title.set_hexpand(true);
        let summarise = gtk::Button::with_label("✦ Summarise");
        summarise.add_css_class("notch-chip");
        summarise.add_css_class("gc-summarise");
        summarise.set_valign(gtk::Align::Center);
        summarise.set_tooltip_text(Some("Ask the AI to sum up your unread mail"));
        summarise.connect_clicked(move |_| on_summarise());
        let mail_refresh = icon_button("view-refresh-symbolic", "Check now");
        let open_mail = icon_button("web-browser-symbolic", "Open Gmail");
        open_mail.connect_clicked(|_| crate::ui::launch(&["xdg-open", GMAIL_WEB]));
        let mail_head = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        mail_head.append(&mail_title);
        mail_head.append(&summarise);
        mail_head.append(&mail_refresh);
        mail_head.append(&open_mail);
        let mail_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mail_error = error_label();
        let mail_page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        mail_page.append(&mail_head);
        mail_page.append(&mail_error);
        mail_page.append(&scroller(&mail_list));
        let mail = stack(&mail_signin.root, &mail_page);

        let v = Rc::new(Self {
            calendar,
            mail,
            shared,
            cal_signin,
            mail_signin,
            cal_list,
            cal_error,
            sign_out,
            sign_out_armed: Rc::default(),
            events: RefCell::default(),
            tasks: RefCell::new(Ok(Vec::new())),
            ticked: Rc::default(),
            military: Cell::new(true),
            mail_title,
            mail_list,
            mail_error,
            inbox: RefCell::default(),
        });

        let weak = Rc::downgrade(&v);
        let on_change: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(v) = weak.upgrade() {
                v.show_account();
            }
        });
        v.cal_signin.connect(&v.shared, on_change.clone());
        v.mail_signin.connect(&v.shared, on_change);
        for b in [&refresh, &mail_refresh] {
            let cmd = v.shared.cmd.clone();
            b.connect_clicked(move |_| {
                let _ = cmd.send(Command::Refresh);
            });
        }
        // Sign out takes two clicks.
        let weak = Rc::downgrade(&v);
        v.sign_out.connect_clicked(move |b| {
            let Some(v) = weak.upgrade() else { return };
            if v.sign_out_armed.replace(true) {
                v.sign_out_armed.set(false);
                let _ = v.shared.cmd.send(Command::SignOut);
                return;
            }
            b.add_css_class("armed");
            b.set_tooltip_text(Some("Click again to sign out"));
            let (b, armed) = (b.clone(), v.sign_out_armed.clone());
            glib::timeout_add_local_once(Duration::from_secs(3), move || {
                armed.set(false);
                b.remove_css_class("armed");
                b.set_tooltip_text(Some("Sign out of Google"));
            });
        });
        v.set_today(&today);
        let weak = Rc::downgrade(&v);
        glib::timeout_add_seconds_local(60, move || {
            let Some(v) = weak.upgrade() else { return glib::ControlFlow::Break };
            v.set_today(&today);
            glib::ControlFlow::Continue
        });
        v.show_account();
        v
    }

    fn set_today(&self, label: &gtk::Label) {
        let s = glib::DateTime::now_local().ok().and_then(|d| d.format("%A %-d %B").ok()).map(|s| s.to_string());
        label.set_label(&s.unwrap_or_default());
    }

    pub fn signed_in(&self) -> bool {
        *self.shared.shown.borrow() == Shown::Account(Status::SignedIn)
    }

    pub fn set_account(&self, status: Status) {
        self.shared.shown.replace(Shown::Account(status));
        self.show_account();
    }

    /// A failed sign-in or API call.
    pub fn set_error(&self, msg: &str) {
        if *self.shared.shown.borrow() == Shown::Waiting {
            // The sign-in didn't finish: back to where it was.
            self.shared.shown.replace(Shown::Account(Status::SignedOut(String::new())));
            self.show_account();
            self.cal_signin.set_note(Some(msg));
            self.mail_signin.set_note(Some(msg));
        } else {
            for l in [&self.cal_error, &self.mail_error] {
                l.set_label(msg);
                l.set_visible(true);
            }
        }
        (self.shared.on_resize)();
    }

    fn show_account(&self) {
        let shown = self.shared.shown.borrow().clone();
        let page = if shown == Shown::Account(Status::SignedIn) { "content" } else { "signin" };
        self.calendar.set_visible_child_name(page);
        self.mail.set_visible_child_name(page);
        self.cal_signin.show(&shown, "calendar");
        self.mail_signin.show(&shown, "mail");
        (self.shared.on_resize)();
    }

    pub fn set_military_time(&self, mil: bool) {
        if self.military.replace(mil) != mil {
            self.render_calendar();
        }
    }

    pub fn set_events(&self, events: Vec<Event>) {
        self.cal_error.set_visible(false);
        self.events.replace(events);
        self.render_calendar();
    }

    pub fn set_tasks(&self, tasks: Result<Vec<Task>, String>) {
        if tasks.is_ok() {
            self.ticked.borrow_mut().clear();
        }
        *self.tasks.borrow_mut() = tasks;
        self.render_calendar();
    }

    /// Open tasks (not ticked off here), if they loaded.
    pub fn open_tasks(&self) -> Option<Vec<Task>> {
        let ticked = self.ticked.borrow();
        self.tasks.borrow().as_ref().ok().map(|t| t.iter().filter(|x| !ticked.contains(&x.id)).cloned().collect())
    }

    pub fn inbox(&self) -> Option<Inbox> {
        self.inbox.borrow().clone()
    }

    pub fn events(&self) -> std::cell::Ref<'_, Vec<Event>> {
        self.events.borrow()
    }

    /// Rebuilds the agenda ("in 5 min", Join buttons follow the clock).
    pub fn render_calendar(&self) {
        clear(&self.cal_list);
        let now = glib::DateTime::now_local().map_or(0, |d| d.to_unix());
        let tomorrow = crate::google::calendar::midnight(1);
        let end = crate::google::calendar::midnight(2);
        let today = crate::google::calendar::midnight(0);
        let events = self.events.borrow();
        let mut any = false;
        let mut tasks_done = false;
        for (title, from, to) in [("Today", today, tomorrow), ("Tomorrow", tomorrow, end)] {
            // Today: all of it, finished events greyed out. Tomorrow: what starts then.
            let day: Vec<&Event> = if from == today {
                events.iter().filter(|e| e.start < to && e.end > from).collect()
            } else {
                events.iter().filter(|e| e.start >= from && e.start < to).collect()
            };
            if from == tomorrow {
                any |= self.render_tasks(today, tomorrow); // today's tasks before tomorrow
                tasks_done = true;
            }
            if day.is_empty() {
                continue;
            }
            any = true;
            self.cal_list.append(&day_label(title));
            for e in day {
                self.cal_list.append(&self.event_row(e, now));
            }
        }
        drop(events);
        if !tasks_done {
            any |= self.render_tasks(today, tomorrow);
        }
        if !any {
            let l = gtk::Label::new(Some("Nothing on today or tomorrow."));
            l.add_css_class("notch-placeholder");
            l.set_margin_top(18);
            l.set_margin_bottom(18);
            self.cal_list.append(&l);
        }
        (self.shared.on_resize)();
    }

    /// Open tasks: overdue, today, tomorrow, then undated. True if shown.
    fn render_tasks(&self, today: i64, tomorrow: i64) -> bool {
        let tasks = self.tasks.borrow();
        let list: Vec<&Task> = match &*tasks {
            Err(e) => {
                self.cal_list.append(&day_label("Tasks"));
                let l = gtk::Label::new(Some(e));
                l.add_css_class("gc-sub");
                l.set_xalign(0.0);
                l.set_wrap(true);
                l.set_margin_start(10);
                self.cal_list.append(&l);
                return true;
            }
            Ok(t) => {
                let ticked = self.ticked.borrow();
                t.iter().filter(|t| t.due.is_none_or(|d| d <= tomorrow) && !ticked.contains(&t.id)).collect()
            }
        };
        if list.is_empty() {
            return false;
        }
        self.cal_list.append(&day_label("Tasks"));
        let several_lists = list.iter().any(|t| t.list_id != list[0].list_id);
        for t in list.iter().take(MAX_TASKS) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.add_css_class("gc-row");
            let check = gtk::Button::new();
            check.add_css_class("gc-check");
            check.set_valign(gtk::Align::Center);
            check.set_tooltip_text(Some("Mark as done"));
            check.set_focus_on_click(false);
            let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
            text.set_hexpand(true);
            text.set_valign(gtk::Align::Center);
            let title = gtk::Label::new(Some(&t.title));
            title.add_css_class("gc-title");
            title.set_xalign(0.0);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&title);
            let mut sub = Vec::new();
            let overdue = t.due.is_some_and(|d| d < today);
            match t.due {
                Some(d) if d < today => sub.push(format!("Overdue · {}", date(d))),
                Some(d) if d < tomorrow => sub.push("Today".into()),
                Some(_) => sub.push("Tomorrow".into()),
                None => {}
            }
            if several_lists || sub.is_empty() {
                sub.push(t.list.clone());
            }
            let l = gtk::Label::new(Some(&sub.join(" · ")));
            l.add_css_class("gc-sub");
            if overdue {
                l.add_css_class("gc-overdue");
            }
            l.set_xalign(0.0);
            text.append(&l);
            row.append(&check);
            row.append(&text);
            let (cmd, ticked, row2, list_id, id) = (self.shared.cmd.clone(), self.ticked.clone(), row.clone(), t.list_id.clone(), t.id.clone());
            check.connect_clicked(move |b| {
                b.add_css_class("done");
                ticked.borrow_mut().insert(id.clone());
                let _ = cmd.send(Command::CompleteTask(list_id.clone(), id.clone()));
                // A moment to see the tick, then the row goes.
                let row = row2.clone();
                glib::timeout_add_local_once(Duration::from_millis(450), move || row.set_visible(false));
            });
            clickable(&row, t.link.clone().unwrap_or_else(|| TASKS_WEB.to_owned()));
            self.cal_list.append(&row);
        }
        if list.len() > MAX_TASKS {
            let more = gtk::Button::with_label(&format!("{} more in Google Tasks", list.len() - MAX_TASKS));
            more.add_css_class("notch-link");
            more.set_halign(gtk::Align::Start);
            more.set_margin_start(10);
            more.connect_clicked(|_| crate::ui::launch(&["xdg-open", TASKS_WEB]));
            self.cal_list.append(&more);
        }
        true
    }

    fn event_row(&self, e: &Event, now: i64) -> gtk::Widget {
        let mil = self.military.get();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("gc-row");
        let bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        bar.add_css_class("gc-bar");
        let live = e.is_now(now);
        if live {
            row.add_css_class("now");
        } else if e.end <= now {
            row.add_css_class("past");
        }
        let times = gtk::Box::new(gtk::Orientation::Vertical, 0);
        times.set_valign(gtk::Align::Center);
        times.set_size_request(64, -1);
        let past = !e.all_day && e.end <= now;
        let (a, b) = match () {
            _ if e.all_day => ("All day".to_owned(), String::new()),
            _ if past => (clock(e.start, mil), String::new()), // one line: it's over
            _ => (clock(e.start, mil), clock(e.end, mil)),
        };
        let start = gtk::Label::new(Some(&a));
        start.add_css_class("gc-time");
        start.set_xalign(0.0);
        times.append(&start);
        if !b.is_empty() {
            let end = gtk::Label::new(Some(&b));
            end.add_css_class("gc-time-end");
            end.set_xalign(0.0);
            times.append(&end);
        }
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(Some(&e.title));
        title.add_css_class("gc-title");
        title.set_xalign(0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&title);
        let mut sub = Vec::new();
        if !e.all_day {
            if live {
                sub.push(format!("Now · ends {}", relative(e.end - now)));
            } else if e.start > now && e.start - now < 3 * 3600 {
                sub.push(format!("Starts {}", relative(e.start - now)));
            }
        }
        if !e.location.is_empty() {
            sub.push(e.location.clone());
        } else if e.meet.is_some() {
            sub.push("Video call".into());
        }
        if !sub.is_empty() && !past {
            let l = gtk::Label::new(Some(&sub.join(" · ")));
            l.add_css_class("gc-sub");
            l.set_xalign(0.0);
            l.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&l);
        }
        row.append(&bar);
        row.append(&times);
        row.append(&text);
        if let Some(url) = e.meet.clone().filter(|_| !e.all_day && e.start - now <= JOIN_EARLY && now < e.end) {
            let join = gtk::Button::with_label("Join");
            join.add_css_class("gc-join");
            join.set_valign(gtk::Align::Center);
            join.connect_clicked(move |_| crate::ui::launch(&["xdg-open", &url]));
            row.append(&join);
        }
        if let Some(url) = e.link.clone() {
            clickable(&row, url);
        }
        row.upcast()
    }

    pub fn set_inbox(&self, inbox: Inbox) {
        self.mail_error.set_visible(false);
        self.mail_title.set_label(&match inbox.unread {
            0 => "Inbox".to_owned(),
            n => format!("Inbox · {n} unread"),
        });
        clear(&self.mail_list);
        if inbox.latest.is_empty() {
            let l = gtk::Label::new(Some("Nothing unread. Inbox zero."));
            l.add_css_class("notch-placeholder");
            l.set_margin_top(18);
            l.set_margin_bottom(18);
            self.mail_list.append(&l);
        }
        let mil = self.military.get();
        for m in &inbox.latest {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 1);
            row.add_css_class("gc-row");
            row.add_css_class("gc-mail");
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let from = gtk::Label::new(Some(&m.from));
            from.add_css_class("gc-title");
            from.set_xalign(0.0);
            from.set_hexpand(true);
            from.set_ellipsize(gtk::pango::EllipsizeMode::End);
            from.set_tooltip_text(Some(&m.from_addr));
            let when = gtk::Label::new(Some(&mail_time(m.time, mil)));
            when.add_css_class("gc-time-end");
            top.append(&from);
            top.append(&when);
            let subject = gtk::Label::new(Some(&m.subject));
            subject.add_css_class("gc-subject");
            subject.set_xalign(0.0);
            subject.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let snippet = gtk::Label::new(Some(&m.snippet));
            snippet.add_css_class("gc-sub");
            snippet.set_xalign(0.0);
            snippet.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.append(&top);
            row.append(&subject);
            if !m.snippet.is_empty() {
                row.append(&snippet);
            }
            clickable(&row, m.url());
            self.mail_list.append(&row);
        }
        self.inbox.replace(Some(inbox));
        (self.shared.on_resize)();
    }
}

impl GoogleViews {
    /// Made-up events and mail for screenshots (`COSMIC_NOTCH_DEBUG_GOOGLE`).
    pub fn show_sample(&self) {
        use crate::google::gmail::Mail;
        let now = glib::DateTime::now_local().map_or(0, |d| d.to_unix());
        let ev = |id: &str, title: &str, start: i64, mins: i64, loc: &str, meet: bool| Event {
            id: id.into(),
            title: title.into(),
            start,
            end: start + mins * 60,
            all_day: false,
            location: loc.into(),
            meet: meet.then(|| "https://meet.google.com/".to_owned()),
            link: None,
        };
        let tomorrow = crate::google::calendar::midnight(1);
        self.set_account(Status::SignedIn);
        self.set_events(vec![
            ev("0", "Gym", now - 4 * 3600, 60, "", false),
            ev("1", "Team standup", now - 10 * 60, 25, "", true),
            ev("2", "Design review", now + 40 * 60, 60, "Room 4", false),
            ev("3", "Dentist", tomorrow + 9 * 3600, 45, "", false),
            Event { all_day: true, end: tomorrow + 2 * 86_400, ..ev("4", "Conference", tomorrow, 0, "", false) },
        ]);
        let task = |id: &str, title: &str, due: Option<i64>| Task {
            id: id.into(),
            list_id: "L".into(),
            list: "My Tasks".into(),
            title: title.into(),
            due,
            link: None,
        };
        let today = crate::google::calendar::midnight(0);
        self.set_tasks(Ok(vec![
            task("t1", "Renew library books", Some(today - 2 * 86_400)),
            task("t2", "Send the report", Some(today)),
            task("t3", "Buy a birthday card", None),
        ]));
        let mail = |id: &str, from: &str, subject: &str, snippet: &str, ago: i64| Mail {
            id: id.into(),
            thread_id: id.into(),
            from: from.into(),
            from_addr: "someone@example.com".into(),
            subject: subject.into(),
            snippet: snippet.into(),
            time: now - ago,
        };
        self.set_inbox(Inbox {
            unread: 3,
            latest: vec![
                mail("a", "Example Bank", "Your December statement", "Your statement is ready to view online.", 600),
                mail("b", "Sam Rivera", "Slides for Friday", "Here are the slides; let me know what you think before…", 7200),
                mail("c", "Package Tracker", "Out for delivery", "Your parcel arrives today between 2 and 5 pm.", 3 * 86_400),
            ],
        });
    }
}

fn day_label(title: &str) -> gtk::Label {
    let h = gtk::Label::new(Some(title));
    h.add_css_class("gc-day");
    h.set_xalign(0.0);
    h
}

fn date(unix: i64) -> String {
    glib::DateTime::from_unix_local(unix).and_then(|d| d.format("%-d %b")).map(|s| s.to_string()).unwrap_or_default()
}

fn stack(signin: &gtk::Box, content: &gtk::Box) -> gtk::Stack {
    let s = gtk::Stack::new();
    s.set_vhomogeneous(false);
    s.set_hhomogeneous(false);
    s.set_transition_type(gtk::StackTransitionType::Crossfade);
    s.add_named(signin, Some("signin"));
    s.add_named(content, Some("content"));
    s
}

fn scroller(child: &gtk::Box) -> gtk::ScrolledWindow {
    let s = gtk::ScrolledWindow::new();
    s.set_hscrollbar_policy(gtk::PolicyType::Never);
    s.set_propagate_natural_height(true);
    s.set_max_content_height(MAX_LIST_H);
    s.set_child(Some(child));
    s
}

fn error_label() -> gtk::Label {
    let l = gtk::Label::new(None);
    l.add_css_class("notch-error");
    l.set_xalign(0.0);
    l.set_wrap(true);
    l.set_visible(false);
    l
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("notch-icon-button");
    b.set_tooltip_text(Some(tip));
    b.set_focus_on_click(false);
    b.set_valign(gtk::Align::Center);
    b
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

/// Opens `url` when the row is clicked.
fn clickable(row: &gtk::Box, url: String) {
    row.set_cursor_from_name(Some("pointer"));
    let click = gtk::GestureClick::new();
    click.connect_released(move |g, _, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
        crate::ui::launch(&["xdg-open", &url]);
    });
    row.add_controller(click);
}

fn clock(unix: i64, mil: bool) -> String {
    glib::DateTime::from_unix_local(unix)
        .and_then(|d| d.format(if mil { "%H:%M" } else { "%-I:%M %p" }))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// "in 5 min", "in 1 h 20 min".
pub fn relative(secs: i64) -> String {
    let m = (secs.max(0) + 59) / 60;
    match m {
        0 | 1 => "in a minute".into(),
        2..=59 => format!("in {m} min"),
        _ if m % 60 == 0 => format!("in {} h", m / 60),
        _ => format!("in {} h {} min", m / 60, m % 60),
    }
}

/// Today: the time; this week: the day; else the date.
fn mail_time(unix: i64, mil: bool) -> String {
    let today = crate::google::calendar::midnight(0);
    let fmt = if unix >= today {
        return clock(unix, mil);
    } else if unix >= today - 6 * 86_400 {
        "%a"
    } else {
        "%-d %b"
    };
    glib::DateTime::from_unix_local(unix).and_then(|d| d.format(fmt)).map(|s| s.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times() {
        assert_eq!(relative(30), "in a minute");
        assert_eq!(relative(5 * 60), "in 5 min");
        assert_eq!(relative(4 * 60 + 1), "in 5 min");
        assert_eq!(relative(3600), "in 1 h");
        assert_eq!(relative(80 * 60), "in 1 h 20 min");
    }
}
