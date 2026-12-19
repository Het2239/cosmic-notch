//! The Focus tab (plan.md 11.2): the focus timer on the left, the quick
//! log on the right.

use std::rc::Rc;

use gtk::prelude::*;

use crate::focus::{self, Display, Phase};

/// What the user did; the notch carries it out.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Start a focus round (minutes, or the configured length).
    Start(Option<u32>),
    PauseResume,
    Skip,
    Stop,
    Log(String),
    OpenLog,
}

pub struct FocusView {
    pub root: gtk::Box,
    phase: gtk::Label,
    time: gtk::Label,
    bar: gtk::LevelBar,
    primary: gtk::Button,
    skip: gtk::Button,
    stop: gtk::Button,
    presets: gtk::Box,
    stats: gtk::Label,
    entry: gtk::Entry,
    entries: gtk::Box,
    work_min: std::cell::Cell<u32>,
}

impl FocusView {
    pub fn new(on_action: impl Fn(Action) + 'static) -> Rc<Self> {
        let on_action: Rc<dyn Fn(Action)> = Rc::new(on_action);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 22);

        // ---- timer
        let left = gtk::Box::new(gtk::Orientation::Vertical, 6);
        left.set_size_request(250, -1);
        left.set_valign(gtk::Align::Start);
        let phase = gtk::Label::new(None);
        phase.add_css_class("gc-day");
        phase.set_xalign(0.0);
        let time = gtk::Label::new(None);
        time.add_css_class("focus-time");
        time.set_xalign(0.0);
        let bar = gtk::LevelBar::new();
        bar.add_css_class("focus-bar");
        bar.set_max_value(1.0);
        let primary = gtk::Button::with_label("Start");
        primary.add_css_class("notch-pill-button");
        primary.add_css_class("gc-primary");
        let skip = icon_button("media-skip-forward-symbolic", "Skip to the next part");
        let stop = icon_button("media-playback-stop-symbolic", "Stop");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_margin_top(4);
        buttons.append(&primary);
        buttons.append(&skip);
        buttons.append(&stop);
        let presets = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for m in [15u32, 25, 50] {
            let b = gtk::Button::with_label(&format!("{m} min"));
            b.add_css_class("notch-chip");
            let a = on_action.clone();
            b.connect_clicked(move |_| a(Action::Start(Some(m))));
            presets.append(&b);
        }
        let stats = gtk::Label::new(None);
        stats.add_css_class("gc-sub");
        stats.set_xalign(0.0);
        stats.set_margin_top(4);
        for w in [phase.upcast_ref::<gtk::Widget>(), time.upcast_ref(), bar.upcast_ref(), buttons.upcast_ref(), presets.upcast_ref(), stats.upcast_ref()] {
            left.append(w);
        }

        // ---- quick log
        let right = gtk::Box::new(gtk::Orientation::Vertical, 6);
        right.set_hexpand(true);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let h = gtk::Label::new(Some("Quick log"));
        h.add_css_class("gc-day");
        h.set_xalign(0.0);
        h.set_hexpand(true);
        let open = gtk::Button::with_label("Open folder");
        open.add_css_class("notch-link");
        head.append(&h);
        head.append(&open);
        let entry = gtk::Entry::new();
        entry.add_css_class("notch-entry");
        entry.set_placeholder_text(Some("Log something, then Enter"));
        entry.set_width_chars(12);
        let entries = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(190);
        scroll.set_child(Some(&entries));
        right.append(&head);
        right.append(&entry);
        right.append(&scroll);

        root.append(&left);
        root.append(&right);

        let a = on_action.clone();
        primary.connect_clicked(move |_| a(Action::PauseResume));
        let a = on_action.clone();
        skip.connect_clicked(move |_| a(Action::Skip));
        let a = on_action.clone();
        stop.connect_clicked(move |_| a(Action::Stop));
        let a = on_action.clone();
        open.connect_clicked(move |_| a(Action::OpenLog));
        let a = on_action;
        entry.connect_activate(move |e| {
            let t = e.text().trim().to_owned();
            if !t.is_empty() {
                a(Action::Log(t));
                e.set_text("");
            }
        });

        let v = Rc::new(Self { root, phase, time, bar, primary, skip, stop, presets, stats, entry, entries, work_min: std::cell::Cell::new(25) });
        v.set_display(None, (0, 0));
        v.set_log(&[]);
        v
    }

    pub fn is_typing(&self) -> bool {
        self.entry.has_focus() && !self.entry.text().is_empty()
    }

    pub fn set_work_min(&self, m: u32) {
        self.work_min.set(m);
    }

    /// The timer (`None`: stopped) and today's totals (rounds, seconds).
    pub fn set_display(&self, d: Option<Display>, today: (u32, i64)) {
        let running = d.is_some();
        match d {
            Some(d) => {
                self.phase.set_label(&if d.paused && d.phase == Phase::Work && d.progress == 0.0 {
                    "Ready for the next round".to_owned()
                } else if d.paused {
                    format!("{} · paused", d.phase.label())
                } else {
                    d.phase.label().to_owned()
                });
                self.time.set_label(&focus::mmss(d.left));
                self.bar.set_value(d.progress);
                self.primary.set_label(if d.paused { if d.progress == 0.0 { "Start" } else { "Resume" } } else { "Pause" });
                let on_break = d.phase != Phase::Work;
                if on_break {
                    self.time.add_css_class("break");
                    self.bar.add_css_class("break");
                } else {
                    self.time.remove_css_class("break");
                    self.bar.remove_css_class("break");
                }
            }
            None => {
                self.phase.set_label("Focus");
                self.time.set_label(&focus::mmss(i64::from(self.work_min.get()) * 60));
                self.bar.set_value(0.0);
                self.primary.set_label("Start");
                self.time.remove_css_class("break");
                self.bar.remove_css_class("break");
            }
        }
        self.skip.set_visible(running);
        self.stop.set_visible(running);
        self.presets.set_visible(!running);
        let (rounds, secs) = today;
        let mins = secs / 60;
        let time = if mins >= 60 { format!("{} h {} min", mins / 60, mins % 60) } else { format!("{mins} min") };
        self.stats.set_label(&match rounds {
            0 if mins == 0 => "Nothing focused yet today".to_owned(),
            1 => format!("Today: 1 round · {time}"),
            n => format!("Today: {n} rounds · {time}"),
        });
    }

    /// Today's notes, newest first.
    pub fn set_log(&self, entries: &[(String, String)]) {
        while let Some(c) = self.entries.first_child() {
            self.entries.remove(&c);
        }
        if entries.is_empty() {
            let l = gtk::Label::new(Some("Notes land in a file per day, with the time."));
            l.add_css_class("gc-sub");
            l.set_xalign(0.0);
            l.set_wrap(true);
            l.set_margin_start(4);
            l.set_margin_top(4);
            self.entries.append(&l);
        }
        for (time, text) in entries.iter().rev() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.add_css_class("gc-row");
            let t = gtk::Label::new(Some(time));
            t.add_css_class("gc-time-end");
            t.set_valign(gtk::Align::Start);
            let l = gtk::Label::new(Some(text));
            l.add_css_class("gc-subject");
            l.set_xalign(0.0);
            l.set_wrap(true);
            l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            l.set_max_width_chars(1);
            l.set_hexpand(true);
            row.append(&t);
            row.append(&l);
            self.entries.append(&row);
        }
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
