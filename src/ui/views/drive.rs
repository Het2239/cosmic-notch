//! The Drive tab (plan.md 11.6): recent and starred files and search;
//! a click opens a file in the browser, and files dropped here (or sent
//! from the shelf) are uploaded to My Drive.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};
use tokio::sync::mpsc::UnboundedSender;

use crate::google::drive::{self, Command, File, Query, Update};

const MAX_LIST_H: i32 = 300;
/// Opening the tab fetches again at most this often.
const REFRESH_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Notice {
    /// Google isn't connected at all.
    SignedOut,
    /// Signed in before Drive was added.
    NeedsAccess,
    /// Waiting for the browser.
    Waiting,
    /// The Drive API is off in the user's Cloud project.
    ApiOff,
}

pub struct DriveView {
    pub root: gtk::Stack,
    cmd: UnboundedSender<Command>,
    on_resize: Rc<dyn Fn()>,
    on_sign_in: Box<dyn Fn()>,
    on_open_tab: Box<dyn Fn(&'static str)>,
    on_copy: Box<dyn Fn(&str)>,
    military: Cell<bool>,

    notice: Cell<Option<Notice>>,
    notice_title: gtk::Label,
    notice_body: gtk::Label,
    notice_button: gtk::Button,
    notice_second: gtk::Button,

    recent: gtk::ToggleButton,
    starred: gtk::ToggleButton,
    search: gtk::Entry,
    list: gtk::Box,
    error: gtk::Label,
    status: gtk::Label,
    bar: gtk::ProgressBar,
    status_box: gtk::Box,
    drop_hint: gtk::Box,
    status_timer: RefCell<Option<glib::SourceId>>,

    query: RefCell<Query>,
    last_list: Cell<Option<Instant>>,
    signed_in: Cell<bool>,
    me: RefCell<std::rc::Weak<DriveView>>,
}

impl DriveView {
    pub fn new(
        cmd: UnboundedSender<Command>,
        on_resize: impl Fn() + 'static,
        on_sign_in: impl Fn() + 'static,
        on_open_tab: impl Fn(&'static str) + 'static,
        on_copy: impl Fn(&str) + 'static,
    ) -> Rc<Self> {
        // ---- the notice page (not connected, needs access, API off) ----
        let notice_page = gtk::Box::new(gtk::Orientation::Vertical, 8);
        notice_page.set_margin_top(6);
        notice_page.set_margin_start(16);
        notice_page.set_margin_end(16);
        let icon = gtk::Image::from_icon_name("folder-remote-symbolic");
        icon.set_pixel_size(30);
        icon.add_css_class("gc-signin-icon");
        let notice_title = gtk::Label::new(None);
        notice_title.add_css_class("cc-title");
        let notice_body = gtk::Label::new(None);
        notice_body.add_css_class("gc-sub");
        notice_body.set_wrap(true);
        notice_body.set_justify(gtk::Justification::Center);
        notice_body.set_max_width_chars(60);
        let notice_button = gtk::Button::new();
        notice_button.add_css_class("notch-pill-button");
        notice_button.add_css_class("gc-primary");
        let notice_second = gtk::Button::new();
        notice_second.add_css_class("notch-pill-button");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Center);
        buttons.set_margin_top(4);
        buttons.append(&notice_button);
        buttons.append(&notice_second);
        notice_page.append(&icon);
        notice_page.append(&notice_title);
        notice_page.append(&notice_body);
        notice_page.append(&buttons);

        // ---- the files ----
        let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let title = gtk::Label::new(Some("Drive"));
        title.add_css_class("cc-title");
        title.set_xalign(0.0);
        let recent = gtk::ToggleButton::with_label("Recent");
        let starred = gtk::ToggleButton::with_label("Starred");
        starred.set_group(Some(&recent));
        recent.set_active(true);
        for b in [&recent, &starred] {
            b.add_css_class("cc-tab-chip");
            b.set_focus_on_click(false);
            b.set_valign(gtk::Align::Center);
        }
        let search = gtk::Entry::new();
        search.add_css_class("notch-entry");
        search.set_placeholder_text(Some("Search Drive"));
        search.set_primary_icon_name(Some("system-search-symbolic"));
        search.set_hexpand(true);
        search.set_width_chars(10);
        let refresh = icon_button("view-refresh-symbolic", "Check now");
        let web = icon_button("web-browser-symbolic", "Open Google Drive");
        web.connect_clicked(|_| crate::ui::launch(&["xdg-open", drive::WEB]));
        head.append(&title);
        head.append(&recent);
        head.append(&starred);
        head.append(&search);
        head.append(&refresh);
        head.append(&web);
        page.append(&head);

        let error = gtk::Label::new(None);
        error.add_css_class("notch-error");
        error.set_xalign(0.0);
        error.set_wrap(true);
        error.set_visible(false);
        page.append(&error);

        let status_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let status = gtk::Label::new(None);
        status.add_css_class("gc-sub");
        status.set_xalign(0.0);
        status.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("phone-bar");
        status_box.append(&status);
        status_box.append(&bar);
        status_box.set_visible(false);
        page.append(&status_box);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(MAX_LIST_H);
        scroll.set_child(Some(&list));
        page.append(&scroll);

        // Shown while files are dragged over the tab.
        let drop_hint = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        drop_hint.add_css_class("shelf-drop");
        drop_hint.add_css_class("hover");
        drop_hint.set_halign(gtk::Align::Fill);
        let dh_icon = gtk::Image::from_icon_name("folder-remote-symbolic");
        let dh = gtk::Label::new(Some("Drop to upload to My Drive"));
        dh.add_css_class("gc-title");
        drop_hint.append(&dh_icon);
        drop_hint.append(&dh);
        drop_hint.set_margin_top(4);
        drop_hint.set_visible(false);
        page.append(&drop_hint);

        let root = gtk::Stack::new();
        root.set_vhomogeneous(false);
        root.set_hhomogeneous(false);
        root.set_transition_type(gtk::StackTransitionType::Crossfade);
        root.add_named(&notice_page, Some("notice"));
        root.add_named(&page, Some("content"));

        let v = Rc::new(Self {
            root,
            cmd,
            on_resize: Rc::new(on_resize),
            on_sign_in: Box::new(on_sign_in),
            on_open_tab: Box::new(on_open_tab),
            on_copy: Box::new(on_copy),
            military: Cell::new(true),
            notice: Cell::new(None),
            notice_title,
            notice_body,
            notice_button,
            notice_second,
            recent,
            starred,
            search,
            list,
            error,
            status,
            bar,
            status_box,
            drop_hint,
            status_timer: RefCell::new(None),
            query: RefCell::new(Query::Recent),
            last_list: Cell::new(None),
            signed_in: Cell::new(false),
            me: RefCell::default(),
        });
        v.me.replace(Rc::downgrade(&v));

        for (b, q) in [(&v.recent, Query::Recent), (&v.starred, Query::Starred)] {
            let weak = Rc::downgrade(&v);
            b.connect_toggled(move |b| {
                if b.is_active()
                    && let Some(v) = weak.upgrade()
                {
                    v.search.set_text("");
                    v.list_now(q.clone());
                }
            });
        }
        let weak = Rc::downgrade(&v);
        v.search.connect_activate(move |e| {
            let Some(v) = weak.upgrade() else { return };
            let t = e.text().trim().to_owned();
            if t.is_empty() {
                v.list_now(if v.starred.is_active() { Query::Starred } else { Query::Recent });
            } else {
                v.list_now(Query::Search(t));
            }
        });
        let weak = Rc::downgrade(&v);
        refresh.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                let q = v.query.borrow().clone();
                v.list_now(q);
            }
        });
        let weak = Rc::downgrade(&v);
        v.notice_button.connect_clicked(move |_| {
            let Some(v) = weak.upgrade() else { return };
            match v.notice.get() {
                Some(Notice::SignedOut) => (v.on_open_tab)("calendar"),
                Some(Notice::NeedsAccess) => {
                    (v.on_sign_in)();
                    v.show_notice(Some(Notice::Waiting));
                }
                Some(Notice::ApiOff) => crate::ui::launch(&["xdg-open", drive::API_PAGE]),
                _ => {}
            }
        });
        let weak = Rc::downgrade(&v);
        v.notice_second.connect_clicked(move |_| {
            let Some(v) = weak.upgrade() else { return };
            if v.notice.get() == Some(Notice::ApiOff) {
                v.show_notice(None);
                let q = v.query.borrow().clone();
                v.list_now(q);
            }
        });

        // Files dropped on the tab are uploaded.
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let weak = Rc::downgrade(&v);
        drop.connect_enter(move |_, _, _| {
            if let Some(v) = weak.upgrade() {
                v.drop_hint.set_visible(true);
                (v.on_resize)();
            }
            gdk::DragAction::COPY
        });
        let weak = Rc::downgrade(&v);
        drop.connect_leave(move |_| {
            if let Some(v) = weak.upgrade() {
                v.drop_hint.set_visible(false);
                (v.on_resize)();
            }
        });
        let weak = Rc::downgrade(&v);
        drop.connect_drop(move |_, value, _, _| {
            let Some(v) = weak.upgrade() else { return false };
            v.drop_hint.set_visible(false);
            let Ok(list) = value.get::<gdk::FileList>() else { return false };
            let paths: Vec<PathBuf> = list.files().iter().filter_map(|f| f.path()).collect();
            if paths.is_empty() {
                return false;
            }
            v.upload(paths);
            true
        });
        v.root.add_controller(drop);

        v.show_notice(Some(Notice::SignedOut));
        v
    }

    pub fn set_military_time(&self, mil: bool) {
        self.military.set(mil);
    }

    pub fn is_typing(&self) -> bool {
        self.search.has_focus()
    }

    /// Google's sign-in state (from the Calendar and Mail poller).
    pub fn set_signed_in(&self, on: bool) {
        let was = self.signed_in.replace(on);
        if !on {
            self.show_notice(Some(Notice::SignedOut));
        } else if !was || self.notice.get() == Some(Notice::Waiting) {
            // Just signed in (perhaps again, for Drive): try now.
            self.show_notice(None);
            let q = self.query.borrow().clone();
            self.list_now(q);
        }
    }

    /// Made-up files for screenshots (`COSMIC_NOTCH_DEBUG_GOOGLE`).
    pub fn show_sample(&self) {
        let now = crate::schedule::now();
        let f = |id: &str, name: &str, mime: &str, ago: i64, owner: &str, starred: bool, size: Option<u64>| File {
            id: id.into(),
            name: name.into(),
            mime: mime.into(),
            link: Some("https://drive.google.com/".into()),
            modified: now - ago,
            owner: owner.into(),
            starred,
            size,
        };
        self.signed_in.set(true);
        self.show_notice(None);
        self.render(&Query::Recent, &[
            f("1", "Trip budget", "application/vnd.google-apps.spreadsheet", 1800, "", true, None),
            f("2", "Resume 2026.pdf", "application/pdf", 86_400 + 3600, "", false, Some(184_000)),
            f("3", "Q4 planning", "application/vnd.google-apps.presentation", 5 * 86_400, "Sam Rivera", false, None),
            f("4", "IMG_2041.jpg", "image/jpeg", 9 * 86_400, "", false, Some(2_400_000)),
        ]);
        self.flash("Uploaded notes.txt · link copied", false);
    }

    /// Google's sign-in failed or was cancelled.
    pub fn sign_in_failed(&self) {
        if self.notice.get() == Some(Notice::Waiting) {
            self.show_notice(Some(Notice::NeedsAccess));
        }
    }

    /// The tab was opened: fetch if it's been a while.
    pub fn refresh(&self) {
        if !self.signed_in.get() || self.notice.get().is_some() {
            return;
        }
        if self.last_list.get().is_none_or(|t| t.elapsed() > REFRESH_EVERY) {
            let q = self.query.borrow().clone();
            self.list_now(q);
        }
    }

    fn list_now(&self, q: Query) {
        self.query.replace(q.clone());
        self.last_list.set(Some(Instant::now()));
        let _ = self.cmd.send(Command::List(q));
    }

    /// Uploads files (dropped here, or sent from the shelf).
    pub fn upload(&self, paths: Vec<PathBuf>) {
        let n = paths.len();
        let _ = self.cmd.send(Command::Upload(paths));
        self.show_status(&format!("Uploading {}…", if n == 1 { "1 file".into() } else { format!("{n} files") }), Some(0.0));
    }

    fn show_notice(&self, n: Option<Notice>) {
        self.notice.set(n);
        let Some(n) = n else {
            self.root.set_visible_child_name("content");
            (self.on_resize)();
            return;
        };
        self.root.set_visible_child_name("notice");
        self.notice_button.set_sensitive(true);
        self.notice_second.set_visible(false);
        let (title, body, button) = match n {
            Notice::SignedOut => (
                "Connect Google first",
                "Sign in to your Google account in the Calendar tab; Drive uses the same sign-in.",
                "Open Calendar",
            ),
            Notice::NeedsAccess => (
                "Drive needs one more permission",
                "You signed in before Drive was added. Sign in again and allow Drive: the notch reads your files to list and search them, and only creates the ones you upload.",
                "Sign in again",
            ),
            Notice::Waiting => ("Finish in your browser", "Choose your account and allow access, then come back here.", "Waiting for Google…"),
            Notice::ApiOff => (
                "Turn on the Google Drive API",
                "Your Google Cloud project has the Drive API switched off. Turn it on (APIs & Services → Library → Google Drive API), then try again.",
                "Open Google Cloud",
            ),
        };
        self.notice_title.set_label(title);
        self.notice_body.set_label(body);
        self.notice_button.set_label(button);
        if n == Notice::Waiting {
            self.notice_button.set_sensitive(false);
        }
        if n == Notice::ApiOff {
            self.notice_second.set_label("Try again");
            self.notice_second.set_visible(true);
        }
        (self.on_resize)();
    }

    /// What the Drive service says. Returns a line for a peek, when
    /// something finished that's worth saying with the notch closed.
    pub fn apply(&self, u: Update) -> Option<String> {
        match u {
            Update::Files(q, files) => {
                if q == *self.query.borrow() {
                    self.error.set_visible(false);
                    self.render(&q, &files);
                }
                None
            }
            Update::NeedsAccess => {
                self.show_notice(Some(Notice::NeedsAccess));
                None
            }
            Update::ApiOff => {
                self.show_notice(Some(Notice::ApiOff));
                None
            }
            Update::Error(e) => {
                self.error.set_label(&e);
                self.error.set_visible(true);
                (self.on_resize)();
                None
            }
            Update::Progress(name, done, total) => {
                let pct = if total == 0 { 1.0 } else { done as f64 / total as f64 };
                self.show_status(&format!("Uploading {name} · {:.0}%", pct * 100.0), Some(pct));
                None
            }
            Update::Uploaded(f) => {
                let copied = f.link.as_deref().map(|l| (self.on_copy)(l)).is_some();
                let text = if copied { format!("Uploaded {} · link copied", f.name) } else { format!("Uploaded {}", f.name) };
                self.flash(&text, false);
                if *self.query.borrow() == Query::Recent {
                    self.list_now(Query::Recent);
                }
                Some(text)
            }
            Update::UploadFailed(name, why) => {
                let text = format!("Couldn't upload {name}: {why}");
                self.flash(&text, true);
                Some(text)
            }
        }
    }

    fn render(&self, q: &Query, files: &[File]) {
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        if files.is_empty() {
            let text = match q {
                Query::Recent => "Nothing here yet. Drop files on this tab to upload them.".to_string(),
                Query::Starred => "No starred files.".to_string(),
                Query::Search(t) => format!("Nothing matches “{t}”."),
            };
            let l = gtk::Label::new(Some(&text));
            l.add_css_class("notch-placeholder");
            l.set_margin_top(18);
            l.set_margin_bottom(18);
            self.list.append(&l);
        }
        let now = crate::schedule::now();
        for f in files {
            self.list.append(&self.row(f, now));
        }
        (self.on_resize)();
    }

    fn row(&self, f: &File, now: i64) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("gc-row");
        row.add_css_class("shelf-row");
        let icon = gtk::Image::from_icon_name(f.icon());
        icon.set_pixel_size(22);
        icon.add_css_class("drive-icon");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_hexpand(true);
        let name_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name = gtk::Label::new(Some(&f.name));
        name.add_css_class("gc-subject");
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_max_width_chars(1);
        name.set_hexpand(true);
        name_row.append(&name);
        if f.starred {
            let star = gtk::Image::from_icon_name("starred-symbolic");
            star.set_pixel_size(12);
            star.add_css_class("drive-star");
            name_row.append(&star);
        }
        let mut sub = vec![modified_text(f.modified, now, self.military.get())];
        if let Some(s) = f.size {
            sub.push(size_text(s));
        }
        if !f.owner.is_empty() {
            sub.push(format!("from {}", f.owner));
        }
        let sub = gtk::Label::new(Some(&sub.join(" · ")));
        sub.add_css_class("gc-sub");
        sub.set_xalign(0.0);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&name_row);
        text.append(&sub);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        actions.add_css_class("shelf-actions");
        let copy = icon_button("edit-copy-symbolic", "Copy link");
        actions.append(&copy);
        row.append(&icon);
        row.append(&text);
        row.append(&actions);

        if let Some(link) = f.link.clone() {
            row.set_tooltip_text(Some("Click to open in the browser"));
            let l = link.clone();
            let click = gtk::GestureClick::new();
            click.connect_released(move |g, _, _, _| {
                g.set_state(gtk::EventSequenceState::Claimed);
                crate::ui::launch(&["xdg-open", &l]);
            });
            row.add_controller(click);
            let weak = self.me.borrow().clone();
            copy.connect_clicked(move |b| {
                if let Some(v) = weak.upgrade() {
                    (v.on_copy)(&link);
                    b.set_icon_name("object-select-symbolic");
                }
            });
        } else {
            copy.set_visible(false);
        }
        row
    }

    fn show_status(&self, text: &str, frac: Option<f64>) {
        if let Some(id) = self.status_timer.take() {
            id.remove();
        }
        self.status.set_label(text);
        self.status.remove_css_class("notch-error");
        self.status_box.set_visible(true);
        self.bar.set_visible(frac.is_some());
        if let Some(f) = frac {
            self.bar.set_fraction(f.clamp(0.0, 1.0));
        }
        (self.on_resize)();
    }

    fn flash(&self, text: &str, error: bool) {
        self.show_status(text, None);
        if error {
            self.status.add_css_class("notch-error");
        }
        let weak = self.me.borrow().clone();
        let id = glib::timeout_add_seconds_local_once(8, move || {
            if let Some(v) = weak.upgrade() {
                v.status_timer.replace(None);
                v.status_box.set_visible(false);
                (v.on_resize)();
            }
        });
        self.status_timer.replace(Some(id));
    }
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("notch-icon-button");
    b.set_tooltip_text(Some(tip));
    b.set_focus_on_click(false);
    b.set_valign(gtk::Align::Center);
    b
}

/// "Edited 14:05", "Edited yesterday", "Edited 3 Dec".
fn modified_text(t: i64, now: i64, mil: bool) -> String {
    if t == 0 {
        return String::new();
    }
    let today = crate::google::calendar::midnight(0);
    let Ok(d) = glib::DateTime::from_unix_local(t) else { return String::new() };
    let fmt = |f: &str| d.format(f).map(|s| s.to_string()).unwrap_or_default();
    if t >= today {
        format!("Edited {}", fmt(if mil { "%H:%M" } else { "%-I:%M %p" }))
    } else if t >= today - 86_400 {
        "Edited yesterday".into()
    } else if now - t < 300 * 86_400 {
        format!("Edited {}", fmt("%-d %b"))
    } else {
        format!("Edited {}", fmt("%-d %b %Y"))
    }
}

fn size_text(b: u64) -> String {
    super::phone::size_text(b)
}
