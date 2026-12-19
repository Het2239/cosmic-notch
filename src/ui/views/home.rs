//! The Home tab (plan.md 11.1, 11.5): the day and the weather, cards for
//! what's next (event, tasks, mail, music or focus) that open their tabs,
//! the finance watchlist, reminders, water and the latest notifications.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::notify::{Image, Notification};
use crate::weather::Weather;
use crate::schedule::{self, Store};

/// Notifications kept in the list.
const HISTORY: usize = 30;
const MAX_LIST_H: i32 = 200;
/// Watchlist entries shown on the Home tab (all of them turn in the closed notch).
const MAX_QUOTES: usize = 4;

/// A day-at-a-glance card.
pub struct Card {
    pub root: gtk::Button,
    icon: gtk::Image,
    title: gtk::Label,
    value: gtk::Label,
    sub: gtk::Label,
    /// The tab it opens.
    tab: Cell<&'static str>,
}

impl Card {
    fn new(icon: &str, title: &str, tab: &'static str) -> Self {
        let root = gtk::Button::new();
        root.add_css_class("home-card");
        root.set_focus_on_click(false);
        root.set_hexpand(true);
        let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let icon = gtk::Image::from_icon_name(icon);
        icon.set_pixel_size(14);
        icon.add_css_class("home-card-icon");
        let t = gtk::Label::new(Some(title));
        t.add_css_class("home-card-title");
        t.set_xalign(0.0);
        top.append(&icon);
        top.append(&t);
        let value = gtk::Label::new(None);
        value.add_css_class("home-card-value");
        value.set_xalign(0.0);
        value.set_ellipsize(gtk::pango::EllipsizeMode::End);
        value.set_max_width_chars(1);
        value.set_hexpand(true);
        let sub = gtk::Label::new(None);
        sub.add_css_class("gc-sub");
        sub.set_xalign(0.0);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
        sub.set_max_width_chars(1);
        col.append(&top);
        col.append(&value);
        col.append(&sub);
        root.set_child(Some(&col));
        Card { root, icon, title: t, value, sub, tab: Cell::new(tab) }
    }

    pub fn set(&self, value: &str, sub: &str) {
        self.value.set_label(value);
        self.sub.set_label(sub);
        self.root.set_tooltip_text(Some(&format!("{value}\n{sub}")));
    }
}

/// What the cards show; the notch fills it in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Glance {
    /// (title, when) of the event happening or coming next.
    pub next: Option<(String, String)>,
    /// (open tasks, the first one).
    pub tasks: Option<(usize, String)>,
    /// (unread, newest sender).
    pub mail: Option<(u32, String)>,
    pub signed_in: bool,
    /// Focus timer running: ("Focus", "12:30 left").
    pub focus: Option<(String, String)>,
    /// (title, artist, playing).
    pub playing: Option<(String, String, bool)>,
}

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

    cards: [Card; 4],
    glance: RefCell<Glance>,
    markets: gtk::Box,
    quotes_box: gtk::Box,
    market_note: gtk::Label,
    key_entry: gtk::Entry,
    /// What the watchlist area shows. (Kept here: a hidden parent's
    /// children can't be shown, so visibility is set parent first.)
    has_quotes: Cell<bool>,
    note_on: Cell<bool>,
    key_on: Cell<bool>,
    /// A notification was clicked: (app name, desktop entry).
    on_note: Rc<RefCell<Option<NoteClick>>>,
}

type NoteClick = Box<dyn Fn(&str, Option<&str>)>;

impl HomeView {
    /// `on_open`: a card wants its tab. `on_key`: a Finnhub key was typed.
    pub fn new(store: Store, on_resize: impl Fn() + 'static, on_open: impl Fn(&'static str) + 'static, on_key: impl Fn(String) + 'static) -> Rc<Self> {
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

        // ---- the day at a glance ----
        let cards = [
            Card::new("x-office-calendar-symbolic", "Next", "calendar"),
            Card::new("object-select-symbolic", "Tasks", "calendar"),
            Card::new("mail-inbox-symbolic", "Mail", "mail"),
            Card::new("audio-x-generic-symbolic", "Music", "music"),
        ];
        let card_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        card_row.set_homogeneous(true);
        for c in &cards {
            card_row.append(&c.root);
        }
        root.append(&card_row);

        // ---- the watchlist ----
        let markets = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let quotes_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        quotes_box.set_homogeneous(true);
        let market_note = gtk::Label::new(None);
        market_note.add_css_class("gc-sub");
        market_note.set_xalign(0.0);
        market_note.set_visible(false);
        let key_entry = gtk::Entry::new();
        key_entry.add_css_class("notch-entry");
        key_entry.set_placeholder_text(Some("Stocks need a free key from finnhub.io: paste it here"));
        key_entry.set_visibility(false);
        WidgetExt::set_visible(&key_entry, false);
        markets.append(&quotes_box);
        markets.append(&market_note);
        markets.append(&key_entry);
        markets.set_visible(false);
        root.append(&markets);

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
            cards,
            glance: RefCell::default(),
            markets,
            quotes_box,
            market_note,
            key_entry,
            has_quotes: Cell::new(false),
            note_on: Cell::new(false),
            key_on: Cell::new(false),
            on_note: Rc::default(),
        });
        let on_open: Rc<dyn Fn(&'static str)> = Rc::new(on_open);
        for i in 0..4 {
            let (weak, on_open) = (Rc::downgrade(&v), on_open.clone());
            v.cards[i].root.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    on_open(v.cards[i].tab.get());
                }
            });
        }
        v.key_entry.connect_activate(move |e| {
            let key = e.text().trim().to_owned();
            if !key.is_empty() {
                e.set_text("");
                e.set_placeholder_text(Some("Saving the key…"));
                on_key(key);
            }
        });
        v.render_glance();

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
        (self.entry.has_focus() && !self.entry.text().is_empty()) || self.city_entry.has_focus() || self.key_entry.has_focus()
    }

    pub fn set_glance(&self, g: Glance) {
        if *self.glance.borrow() != g {
            self.glance.replace(g);
            self.render_glance();
        }
    }

    fn render_glance(&self) {
        let g = self.glance.borrow();
        let [next, tasks, mail, last] = &self.cards;
        if !g.signed_in {
            next.set("Calendar", "Sign in to see events");
            tasks.set("Tasks", "Sign in to see tasks");
            mail.set("Mail", "Sign in to see mail");
        } else {
            match &g.next {
                Some((title, when)) => next.set(title, when),
                None => next.set("Nothing next", "Your calendar is clear"),
            }
            match &g.tasks {
                None => tasks.set("Tasks", "Loading…"),
                Some((0, _)) => tasks.set("All done", "No open tasks"),
                Some((n, first)) => tasks.set(&format!("{n} open"), first),
            }
            match &g.mail {
                None => mail.set("Mail", "Loading…"),
                Some((0, _)) => mail.set("Inbox zero", "No unread mail"),
                Some((n, from)) => mail.set(&format!("{n} unread"), from),
            }
        }
        // The last card: the focus timer while it runs, else the music.
        if let Some((phase, left)) = &g.focus {
            last.tab.set("focus");
            last.title.set_label("Focus");
            last.icon.set_icon_name(Some("alarm-symbolic"));
            last.set(phase, left);
        } else {
            last.tab.set("music");
            last.title.set_label("Music");
            last.icon.set_icon_name(Some("audio-x-generic-symbolic"));
            match &g.playing {
                Some((title, artist, playing)) => {
                    let sub = match (artist.is_empty(), playing) {
                        (true, true) => "Playing".to_string(),
                        (true, false) => "Paused".to_string(),
                        (false, true) => artist.clone(),
                        (false, false) => format!("{artist} · paused"),
                    };
                    last.set(title, &sub);
                }
                None => last.set("Nothing playing", "Music, videos, podcasts"),
            }
        }
    }

    /// The watchlist (empty hides it).
    pub fn set_quotes(&self, quotes: &[crate::finance::Quote]) {
        while let Some(c) = self.quotes_box.first_child() {
            self.quotes_box.remove(&c);
        }
        for q in quotes.iter().take(MAX_QUOTES) {
            self.quotes_box.append(&quote_chip(q));
        }
        self.has_quotes.set(!quotes.is_empty());
        if !quotes.is_empty() {
            self.note_on.set(false);
        }
        self.update_markets_visible();
    }

    /// Stocks are listed but there's no key (`false` once one works).
    pub fn set_needs_key(&self, needs: bool) {
        self.key_on.set(needs);
        if !needs {
            self.key_entry.set_placeholder_text(Some("Stocks need a free key from finnhub.io: paste it here"));
        }
        self.update_markets_visible();
    }

    /// Why prices didn't load (shown only when there are none).
    pub fn set_market_error(&self, e: &str) {
        self.market_note.set_label(&format!("Couldn't load prices: {e}"));
        self.note_on.set(!self.has_quotes.get());
        self.update_markets_visible();
    }

    fn update_markets_visible(&self) {
        let any = self.has_quotes.get() || self.note_on.get() || self.key_on.get();
        self.markets.set_visible(any);
        self.quotes_box.set_visible(self.has_quotes.get());
        self.market_note.set_visible(self.note_on.get());
        WidgetExt::set_visible(&self.key_entry, self.key_on.get());
        (self.on_resize)();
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

    /// Clicking a notification calls `f(app, desktop entry)`.
    pub fn set_on_note(&self, f: impl Fn(&str, Option<&str>) + 'static) {
        self.on_note.replace(Some(Box::new(f)));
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
        row.set_tooltip_text(Some("Click to open"));
        let click = gtk::GestureClick::new();
        let (on_note, app, desktop) = (self.on_note.clone(), n.app.clone(), n.desktop_entry.clone());
        click.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let Some(f) = on_note.borrow().as_ref() {
                f(&app, desktop.as_deref());
            }
        });
        row.add_controller(click);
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

/// One watchlist entry: name, price, change and a sparkline; a click opens its page.
fn quote_chip(q: &crate::finance::Quote) -> gtk::Button {
    let b = gtk::Button::new();
    b.add_css_class("home-quote");
    b.set_focus_on_click(false);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.set_hexpand(true);
    let name = gtk::Label::new(Some(&q.symbol.label));
    name.add_css_class("home-card-title");
    name.set_xalign(0.0);
    let price = gtk::Label::new(Some(&q.price_text()));
    price.add_css_class("home-quote-price");
    price.set_xalign(0.0);
    price.set_ellipsize(gtk::pango::EllipsizeMode::End);
    price.set_max_width_chars(1);
    let up = q.change >= 0.0;
    let change = gtk::Label::new(Some(&q.change_text()));
    change.add_css_class(if up { "home-up" } else { "home-down" });
    change.set_xalign(0.0);
    col.append(&name);
    col.append(&price);
    col.append(&change);
    row.append(&col);
    row.append(&sparkline(&q.spark, up));
    b.set_child(Some(&row));
    b.set_tooltip_text(Some(&format!("{} {} ({} today)\nClick for more", q.symbol.label, q.price_text(), q.change_text())));
    let url = q.url();
    b.connect_clicked(move |_| crate::ui::launch(&["xdg-open", &url]));
    b
}

/// A small line chart of `points`, green going up and red going down.
fn sparkline(points: &[f64], up: bool) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(54);
    area.set_content_height(30);
    area.set_valign(gtk::Align::Center);
    area.add_css_class(if up { "home-up" } else { "home-down" });
    let pts = points.to_vec();
    area.set_draw_func(move |w, cr, width, height| {
        if pts.len() < 2 {
            return;
        }
        let (lo, hi) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), &p| (a.min(p), b.max(p)));
        let span = if hi - lo > 0.0 { hi - lo } else { 1.0 };
        let (w_, h_) = (width as f64, height as f64 - 4.0);
        let x = |i: usize| i as f64 / (pts.len() - 1) as f64 * w_;
        let y = |p: f64| 2.0 + h_ - (p - lo) / span * h_;
        let c = w.color();
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 1.0);
        cr.set_line_width(1.6);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.move_to(x(0), y(pts[0]));
        for (i, p) in pts.iter().enumerate().skip(1) {
            cr.line_to(x(i), y(*p));
        }
        let _ = cr.stroke_preserve();
        // A soft fill under the line.
        cr.line_to(w_, h_ + 4.0);
        cr.line_to(0.0, h_ + 4.0);
        cr.close_path();
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 0.12);
        let _ = cr.fill();
    });
    area
}

