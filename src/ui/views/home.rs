//! The Home tab (plan.md 11.1, 11.5): the day and the weather, reminders,
//! water and the latest notifications. Phase 12 adds the day-at-a-glance cards.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::notify::{Image, Notification};
use crate::weather::Weather;
use crate::schedule::{self, Store};

/// Notifications kept in the list.
const HISTORY: usize = 30;
const MAX_LIST_H: i32 = 250;

pub struct HomeView {
    pub root: gtk::Box,
    store: Store,
    on_resize: Box<dyn Fn()>,
    military: Cell<bool>,

    entry: gtk::Entry,
    hint: gtk::Label,
    reminders: gtk::Box,

    water_label: gtk::Label,
    water_bar: gtk::LevelBar,
    goal: Cell<u32>,

    day: gtk::Label,
    weather_icon: gtk::Image,
    weather_temp: gtk::Label,
    weather_text: gtk::Label,
    weather_box: gtk::Box,
    city_entry: gtk::Entry,

    notes: gtk::Box,
    notes_empty: gtk::Label,
    history: RefCell<Vec<gtk::Widget>>,
}

impl HomeView {
    pub fn new(store: Store, on_resize: impl Fn() + 'static) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);

        // ---- header: the day, and the weather
        let day = gtk::Label::new(None);
        day.add_css_class("home-day");
        day.set_xalign(0.0);
        day.set_hexpand(true);
        let weather_icon = gtk::Image::new();
        weather_icon.set_pixel_size(26);
        weather_icon.add_css_class("home-weather-icon");
        let weather_temp = gtk::Label::new(None);
        weather_temp.add_css_class("home-temp");
        let weather_text = gtk::Label::new(None);
        weather_text.add_css_class("gc-sub");
        weather_text.set_xalign(0.0);
        let weather_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        weather_box.append(&weather_icon);
        weather_box.append(&weather_temp);
        weather_box.append(&weather_text);
        weather_box.set_visible(false);
        let city_entry = gtk::Entry::new();
        city_entry.add_css_class("notch-entry");
        city_entry.set_placeholder_text(Some("Your city, for the weather"));
        city_entry.set_width_chars(18);
        city_entry.set_visible(false);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        header.append(&day);
        header.append(&weather_box);
        header.append(&city_entry);
        root.append(&header);

        let columns = gtk::Box::new(gtk::Orientation::Horizontal, 18);

        // ---- left: reminders, water ----
        let left = gtk::Box::new(gtk::Orientation::Vertical, 8);
        left.set_hexpand(true);
        left.set_size_request(290, -1);
        left.append(&heading("Reminders"));
        let entry = gtk::Entry::new();
        entry.add_css_class("notch-entry");
        entry.set_placeholder_text(Some("Stretch in 20 min · Call mom at 6pm"));
        entry.set_width_chars(12); // don't let the placeholder set the width
        left.append(&entry);
        let hint = gtk::Label::new(Some("Add a time: “in 20 min”, “at 6pm” or “tomorrow 9:00”."));
        hint.add_css_class("notch-error");
        hint.set_xalign(0.0);
        hint.set_wrap(true);
        hint.set_visible(false);
        left.append(&hint);
        let reminders = gtk::Box::new(gtk::Orientation::Vertical, 0);
        left.append(&reminders);

        left.append(&heading("Water"));
        let water_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let water_label = gtk::Label::new(None);
        water_label.add_css_class("gc-title");
        water_label.set_width_chars(6);
        water_label.set_xalign(0.0);
        let water_bar = gtk::LevelBar::new();
        water_bar.add_css_class("home-water");
        water_bar.set_hexpand(true);
        water_bar.set_valign(gtk::Align::Center);
        water_bar.set_mode(gtk::LevelBarMode::Discrete);
        let minus = small_button("list-remove-symbolic", "One less");
        let plus = small_button("list-add-symbolic", "A glass of water");
        plus.add_css_class("home-plus");
        water_row.append(&water_label);
        water_row.append(&water_bar);
        water_row.append(&minus);
        water_row.append(&plus);
        left.append(&water_row);


        // ---- right: notifications ----
        let right = gtk::Box::new(gtk::Orientation::Vertical, 6);
        right.set_size_request(250, -1);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let h = heading("Notifications");
        h.set_hexpand(true);
        let clear = gtk::Button::with_label("Clear");
        clear.add_css_class("notch-link");
        head.append(&h);
        head.append(&clear);
        right.append(&head);
        let notes = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let notes_empty = gtk::Label::new(Some("Nothing yet. WhatsApp, Discord and other apps' notifications collect here."));
        notes_empty.add_css_class("notch-placeholder");
        notes_empty.set_wrap(true);
        notes_empty.set_max_width_chars(30);
        notes_empty.set_margin_top(18);
        notes.append(&notes_empty);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(MAX_LIST_H);
        scroll.set_child(Some(&notes));
        right.append(&scroll);

        columns.append(&left);
        columns.append(&right);
        root.append(&columns);

        let v = Rc::new(Self {
            root,
            store,
            on_resize: Box::new(on_resize),
            military: Cell::new(true),
            entry,
            hint,
            reminders,
            water_label,
            water_bar,
            goal: Cell::new(8),
            day,
            weather_icon,
            weather_temp,
            weather_text,
            weather_box,
            city_entry,
            notes,
            notes_empty,
            history: RefCell::default(),
        });

        let weak = Rc::downgrade(&v);
        v.entry.connect_activate(move |e| {
            let Some(v) = weak.upgrade() else { return };
            let Ok(now) = glib::DateTime::now_local() else { return };
            match schedule::parse_when(&e.text(), &now) {
                Some((text, due)) if !text.is_empty() => {
                    v.store.add(&text, due, None);
                    e.set_text("");
                    v.hint.set_visible(false);
                }
                _ => v.hint.set_visible(true),
            }
            (v.on_resize)();
        });
        // The city goes into the config, which the notch reloads.
        v.city_entry.connect_activate(|e| {
            let city = e.text().trim().to_owned();
            if city.is_empty() {
                return;
            }
            if let Err(err) = crate::config::set("weather", "city", &toml::Value::String(city).to_string()) {
                eprintln!("[cosmic-notch] {err}");
            }
        });
        let store = v.store.clone();
        plus.connect_clicked(move |_| {
            store.add_water(1);
        });
        let store = v.store.clone();
        minus.connect_clicked(move |_| {
            store.add_water(-1);
        });
        let weak = Rc::downgrade(&v);
        clear.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                for w in v.history.borrow_mut().drain(..) {
                    v.notes.remove(&w);
                }
                v.notes_empty.set_visible(true);
                (v.on_resize)();
            }
        });
        v.refresh();
        v
    }

    /// The Home tab is open and may want the keyboard.
    pub fn is_typing(&self) -> bool {
        (self.entry.has_focus() && !self.entry.text().is_empty()) || self.city_entry.has_focus()
    }

    pub fn set_military_time(&self, mil: bool) {
        if self.military.replace(mil) != mil {
            self.refresh();
        }
    }

    pub fn set_goal(&self, goal: u32) {
        self.goal.set(goal.max(1));
        self.refresh_water();
    }

    /// Reminders and water after a change (or as the clock moves).
    pub fn refresh(&self) {
        let day = glib::DateTime::now_local().ok().and_then(|d| d.format("%A %-d %B").ok());
        self.day.set_label(&day.map(|s| s.to_string()).unwrap_or_default());
        while let Some(c) = self.reminders.first_child() {
            self.reminders.remove(&c);
        }
        let now = schedule::now();
        let list = self.store.list();
        if list.is_empty() {
            let l = gtk::Label::new(Some("No reminders."));
            l.add_css_class("gc-sub");
            l.set_xalign(0.0);
            l.set_margin_start(4);
            self.reminders.append(&l);
        }
        for r in list.iter().take(5) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("gc-row");
            let text = gtk::Label::new(Some(&r.text));
            text.add_css_class("gc-subject");
            text.set_xalign(0.0);
            text.set_hexpand(true);
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let mut when = due_text(r.due, now, self.military.get());
            if r.repeat_min.is_some() {
                when.push_str(" ↻");
            }
            let w = gtk::Label::new(Some(&when));
            w.add_css_class("gc-time-end");
            let x = small_button("window-close-symbolic", "Cancel");
            let (store, id) = (self.store.clone(), r.id);
            x.connect_clicked(move |_| {
                store.cancel(id);
            });
            row.append(&text);
            row.append(&w);
            row.append(&x);
            self.reminders.append(&row);
        }
        if list.len() > 5 {
            let more = gtk::Label::new(Some(&format!("{} more", list.len() - 5)));
            more.add_css_class("gc-sub");
            more.set_xalign(0.0);
            more.set_margin_start(10);
            self.reminders.append(&more);
        }
        self.refresh_water();
        (self.on_resize)();
    }

    fn refresh_water(&self) {
        let (n, goal) = (self.store.water(), self.goal.get());
        self.water_label.set_label(&format!("{n} / {goal}"));
        self.water_bar.set_max_value(goal as f64);
        self.water_bar.set_value((n.min(goal)) as f64);
        self.water_label.set_tooltip_text(Some(if n >= goal { "Goal reached today" } else { "Glasses today" }));
    }

    /// The weather, or `Err(note)` when it needs the city.
    pub fn set_weather(&self, w: Result<&Weather, &str>) {
        match w {
            Ok(w) => {
                self.city_entry.set_visible(false);
                self.weather_box.set_visible(true);
                self.weather_icon.set_icon_name(Some(&w.icon()));
                self.weather_temp.set_label(&w.temp_text());
                let mut t = format!("{} · {:.0}° / {:.0}°", w.describe(), w.high, w.low);
                if let Some(r) = w.rain_chance.filter(|r| *r >= 30) {
                    t.push_str(&format!(" · rain {r}%"));
                }
                t.push_str(&format!("\n{}", w.place));
                self.weather_text.set_label(&t);
            }
            Err(note) => {
                self.weather_box.set_visible(false);
                self.city_entry.set_visible(true);
                self.city_entry.set_tooltip_text((!note.is_empty()).then_some(note));
                if !note.is_empty() {
                    self.city_entry.set_text("");
                    self.city_entry.set_placeholder_text(Some(note));
                }
            }
        }
        (self.on_resize)();
    }

    /// Adds a notification to the top of the list.
    pub fn push_notification(&self, n: &Notification, texture: Option<&gdk::Texture>) {
        self.notes_empty.set_visible(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("gc-row");
        let img = gtk::Image::new();
        img.set_pixel_size(28);
        img.set_valign(gtk::Align::Start);
        img.set_margin_top(2);
        img.set_overflow(gtk::Overflow::Hidden);
        match texture {
            Some(t) => {
                img.set_paintable(Some(t));
                img.add_css_class("round");
            }
            None => img.set_icon_name(Some(&icon_name(n.image.as_ref()))),
        }
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_hexpand(true);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let app = gtk::Label::new(Some(&n.app));
        app.add_css_class("gc-time-end");
        app.set_xalign(0.0);
        app.set_hexpand(true);
        app.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let when = gtk::Label::new(Some(&clock(n.time, self.military.get())));
        when.add_css_class("gc-time-end");
        top.append(&app);
        top.append(&when);
        text.append(&top);
        if !n.summary.is_empty() {
            let s = gtk::Label::new(Some(&n.summary));
            s.add_css_class("gc-title");
            s.set_xalign(0.0);
            s.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&s);
        }
        if !n.body.is_empty() {
            let b = gtk::Label::new(Some(&n.body.replace('\n', " ")));
            b.add_css_class("gc-sub");
            b.set_xalign(0.0);
            b.set_wrap(true);
            b.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            b.set_lines(2);
            b.set_ellipsize(gtk::pango::EllipsizeMode::End);
            b.set_max_width_chars(1);
            b.set_hexpand(true);
            text.append(&b);
        }
        row.append(&img);
        row.append(&text);
        self.notes.prepend(&row);
        let mut h = self.history.borrow_mut();
        h.insert(0, row.upcast());
        while h.len() > HISTORY {
            if let Some(old) = h.pop() {
                self.notes.remove(&old);
            }
        }
        drop(h);
        (self.on_resize)();
    }
}

/// A theme icon for a notification without a picture.
pub fn icon_name(image: Option<&Image>) -> String {
    let fallback = "preferences-system-notifications-symbolic";
    match image {
        Some(Image::Name(n)) => {
            let known = gdk::Display::default().is_some_and(|d| gtk::IconTheme::for_display(&d).has_icon(n));
            if known { n.clone() } else { fallback.to_owned() }
        }
        _ => fallback.to_owned(),
    }
}

/// A picture from a notification (contact photo, image file), if any.
pub fn texture(image: Option<&Image>) -> Option<gdk::Texture> {
    match image? {
        Image::Pixels { width, height, rgba } => {
            let bytes = glib::Bytes::from(rgba.as_slice());
            Some(gdk::MemoryTexture::new(*width, *height, gdk::MemoryFormat::R8g8b8a8, &bytes, *width as usize * 4).upcast())
        }
        Image::File(p) => gdk::Texture::from_filename(p).ok(),
        Image::Name(_) => None,
    }
}

fn heading(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("gc-day");
    l.set_xalign(0.0);
    l
}

fn small_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("notch-icon-button");
    b.set_tooltip_text(Some(tip));
    b.set_focus_on_click(false);
    b.set_valign(gtk::Align::Center);
    b
}

fn clock(unix: i64, mil: bool) -> String {
    glib::DateTime::from_unix_local(unix)
        .and_then(|d| d.format(if mil { "%H:%M" } else { "%-I:%M %p" }))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// "in 15 min", "18:00", "Tomorrow 9:15", "Mon 9:00".
pub fn due_text(due: i64, now: i64, mil: bool) -> String {
    if due - now < 3600 {
        return super::google::relative(due - now);
    }
    let tomorrow = crate::google::calendar::midnight(1);
    let t = clock(due, mil);
    if due < tomorrow {
        t
    } else if due < tomorrow + 86_400 {
        format!("Tomorrow {t}")
    } else {
        let day = glib::DateTime::from_unix_local(due).and_then(|d| d.format("%a %-d %b")).map(|s| s.to_string()).unwrap_or_default();
        format!("{day} {t}")
    }
}
