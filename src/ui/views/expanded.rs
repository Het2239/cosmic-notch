//! The open notch: a tab bar (Music · Calendar · Mail · Gemini) over a page
//! stack. In phase 1 every page is a placeholder.

use gtk::prelude::*;

pub const TABS: [(&str, &str, &str); 4] = [
    ("music", "Music", "Media controls and lyrics arrive in phase 2"),
    ("calendar", "Calendar", "Your agenda arrives in phase 6"),
    ("mail", "Mail", "Unread mail arrives in phase 6"),
    ("gemini", "Gemini", "The assistant arrives in phase 3"),
];

pub const WIDTH: i32 = 640;
pub const HEIGHT: i32 = 220;

pub struct ExpandedView {
    pub root: gtk::Box,
    stack: gtk::Stack,
    buttons: Vec<gtk::ToggleButton>,
}

impl ExpandedView {
    pub fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.add_css_class("notch-expanded");
        root.set_margin_top(10);
        root.set_margin_bottom(14);
        root.set_margin_start(18);
        root.set_margin_end(18);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.add_css_class("notch-tabs");
        bar.set_halign(gtk::Align::Center);

        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(160);
        stack.set_vexpand(true);

        let mut buttons: Vec<gtk::ToggleButton> = Vec::new();
        for (name, title, note) in TABS {
            let page = gtk::Label::new(Some(note));
            page.add_css_class("notch-placeholder");
            stack.add_named(&page, Some(name));

            let b = gtk::ToggleButton::with_label(title);
            b.set_focus_on_click(false);
            if let Some(first) = buttons.first() {
                b.set_group(Some(first));
            }
            let s = stack.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    s.set_visible_child_name(name);
                }
            });
            bar.append(&b);
            buttons.push(b);
        }
        buttons[0].set_active(true);

        root.append(&bar);
        root.append(&stack);
        Self { root, stack, buttons }
    }

    pub fn show_first_tab(&self) {
        self.buttons[0].set_active(true);
        self.stack.set_visible_child_name(TABS[0].0);
    }
}
