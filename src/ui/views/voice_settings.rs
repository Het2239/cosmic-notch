//! The AI tab's voice settings (plan.md 4.5): pick the voice and English
//! accent for voice chats, and hear a sample. A page inside the tab rather
//! than a popover, so the notch can't close under the pointer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;

use crate::gemini::voices::{self, Kind, ACCENTS, VOICES};

type Pick = Box<dyn Fn(&'static str)>;

pub struct VoiceSettings {
    pub root: gtk::Box,
    pub back: gtk::Button,
    voice_buttons: Vec<(&'static str, Kind, gtk::ToggleButton)>,
    accent_buttons: Vec<(&'static str, gtk::ToggleButton)>,
    flow: gtk::FlowBox,
    sample: gtk::Button,
    note: gtk::Label,
    filter: Rc<Cell<Option<Kind>>>,
    /// Set while buttons are updated from the config, not clicked.
    syncing: Cell<bool>,
    on_voice: RefCell<Option<Pick>>,
    on_accent: RefCell<Option<Pick>>,
    on_sample: RefCell<Option<Box<dyn Fn()>>>,
}

impl VoiceSettings {
    pub fn new() -> Rc<Self> {
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.add_css_class("notch-icon-button");
        back.set_tooltip_text(Some("Back to the chat"));
        back.set_focus_on_click(false);
        let title = gtk::Label::new(Some("Voice"));
        title.add_css_class("cc-tile-title");
        let sub = gtk::Label::new(Some("for voice chats · used the next time you talk"));
        sub.add_css_class("cc-tile-sub");
        sub.set_hexpand(true);
        sub.set_xalign(0.0);
        let sample = gtk::Button::new();
        let sample_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        sample_row.append(&gtk::Image::from_icon_name("media-playback-start-symbolic"));
        sample_row.append(&gtk::Label::new(Some("Play sample")));
        sample.set_child(Some(&sample_row));
        sample.add_css_class("notch-pill-button");
        sample.set_tooltip_text(Some("Hear the chosen voice and accent (uses a little Gemini quota)"));
        sample.set_focus_on_click(false);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&back);
        head.append(&title);
        head.append(&sub);
        head.append(&sample);

        // Accent: one segmented row.
        let accent_label = section("Accent");
        let accents = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        accents.add_css_class("voice-segments");
        let mut accent_buttons = Vec::new();
        let mut group: Option<gtk::ToggleButton> = None;
        for a in ACCENTS {
            let b = gtk::ToggleButton::with_label(a.label);
            b.set_focus_on_click(false);
            b.set_tooltip_text(Some(a.language));
            if let Some(g) = &group {
                b.set_group(Some(g));
            } else {
                group = Some(b.clone());
            }
            accents.append(&b);
            accent_buttons.push((a.id, b));
        }
        let accent_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        accent_row.append(&accent_label);
        accent_row.append(&accents);

        // Voice: a filter, then every voice as a two-line chip.
        let voice_label = section("Voice");
        voice_label.set_hexpand(true);
        let filters = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        filters.add_css_class("voice-segments");
        filters.add_css_class("small");
        let mut filter_buttons = Vec::new();
        let mut fgroup: Option<gtk::ToggleButton> = None;
        for (label, kind) in [("All", None), ("Female", Some(Kind::Female)), ("Male", Some(Kind::Male))] {
            let b = gtk::ToggleButton::with_label(label);
            b.set_focus_on_click(false);
            if let Some(g) = &fgroup {
                b.set_group(Some(g));
            } else {
                b.set_active(true);
                fgroup = Some(b.clone());
            }
            filters.append(&b);
            filter_buttons.push((kind, b));
        }
        let voice_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        voice_head.append(&voice_label);
        voice_head.append(&filters);

        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_homogeneous(true);
        flow.set_min_children_per_line(4);
        flow.set_max_children_per_line(6);
        flow.set_row_spacing(6);
        flow.set_column_spacing(6);
        let mut voice_buttons = Vec::new();
        let mut vgroup: Option<gtk::ToggleButton> = None;
        for v in VOICES {
            let name = gtk::Label::new(Some(v.name));
            name.add_css_class("voice-name");
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let style = gtk::Label::new(Some(v.style));
            style.add_css_class("voice-style");
            let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
            col.append(&name);
            col.append(&style);
            let b = gtk::ToggleButton::new();
            b.set_child(Some(&col));
            b.add_css_class("voice-chip");
            b.set_widget_name(if v.kind == Kind::Female { "female" } else { "male" });
            b.set_focus_on_click(false);
            b.set_tooltip_text(Some(&format!("{} · {}", v.name, if v.kind == Kind::Female { "female" } else { "male" })));
            if let Some(g) = &vgroup {
                b.set_group(Some(g));
            } else {
                vgroup = Some(b.clone());
            }
            flow.append(&b);
            voice_buttons.push((v.name, v.kind, b));
        }
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_min_content_height(150);
        scroller.set_max_content_height(150);
        scroller.set_propagate_natural_height(true);
        scroller.set_child(Some(&flow));

        let note = gtk::Label::new(None);
        note.add_css_class("cc-tile-sub");
        note.set_xalign(0.0);
        note.set_wrap(true);
        note.set_visible(false);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.append(&head);
        root.append(&accent_row);
        root.append(&voice_head);
        root.append(&scroller);
        root.append(&note);

        let page = Rc::new(VoiceSettings {
            root,
            back,
            voice_buttons,
            accent_buttons,
            flow,
            sample,
            note,
            filter: Rc::new(Cell::new(None)),
            syncing: Cell::new(false),
            on_voice: RefCell::new(None),
            on_accent: RefCell::new(None),
            on_sample: RefCell::new(None),
        });

        let filter = page.filter.clone();
        page.flow.set_filter_func(move |child| {
            let Some(b) = child.child().and_downcast::<gtk::ToggleButton>() else { return true };
            let Some(f) = filter.get() else { return true };
            b.widget_name() == if f == Kind::Female { "female" } else { "male" }
        });
        for (kind, b) in filter_buttons {
            let weak = Rc::downgrade(&page);
            b.connect_toggled(move |b| {
                if b.is_active()
                    && let Some(p) = weak.upgrade()
                {
                    p.filter.set(kind);
                    p.flow.invalidate_filter();
                }
            });
        }
        for (name, _, b) in &page.voice_buttons {
            let (weak, name) = (Rc::downgrade(&page), *name);
            b.connect_toggled(move |b| {
                if let Some(p) = weak.upgrade()
                    && b.is_active()
                    && !p.syncing.get()
                    && let Some(f) = p.on_voice.borrow().as_ref()
                {
                    f(name);
                }
            });
        }
        for (id, b) in &page.accent_buttons {
            let (weak, id) = (Rc::downgrade(&page), *id);
            b.connect_toggled(move |b| {
                if let Some(p) = weak.upgrade()
                    && b.is_active()
                    && !p.syncing.get()
                    && let Some(f) = p.on_accent.borrow().as_ref()
                {
                    f(id);
                }
            });
        }
        let weak = Rc::downgrade(&page);
        page.sample.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade()
                && let Some(f) = p.on_sample.borrow().as_ref()
            {
                f();
            }
        });
        page
    }

    pub fn connect_voice(&self, f: impl Fn(&'static str) + 'static) {
        self.on_voice.replace(Some(Box::new(f)));
    }

    pub fn connect_accent(&self, f: impl Fn(&'static str) + 'static) {
        self.on_accent.replace(Some(Box::new(f)));
    }

    pub fn connect_sample(&self, f: impl Fn() + 'static) {
        self.on_sample.replace(Some(Box::new(f)));
    }

    /// Shows the configured voice and accent as chosen.
    pub fn set_selection(&self, voice: &str, accent: &str) {
        self.syncing.set(true);
        let accent = voices::accent(accent).id;
        for (id, b) in &self.accent_buttons {
            b.set_active(*id == accent);
        }
        for (name, _, b) in &self.voice_buttons {
            b.set_active(name.eq_ignore_ascii_case(voice));
        }
        self.syncing.set(false);
    }

    /// A sample is playing (the button turns into a wait), or done.
    pub fn set_sampling(&self, on: bool) {
        self.sample.set_sensitive(!on);
        if let Some(l) = self.sample.child().and_then(|c| c.last_child()).and_downcast::<gtk::Label>() {
            l.set_label(if on { "Playing…" } else { "Play sample" });
        }
    }

    /// A short note under the voices (an error, or None to hide it).
    pub fn set_note(&self, text: Option<&str>) {
        self.note.set_visible(text.is_some());
        self.note.set_label(text.unwrap_or_default());
    }
}

fn section(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("voice-section");
    l.set_xalign(0.0);
    l
}
