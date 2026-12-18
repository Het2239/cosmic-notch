//! The open notch: a tab bar over a page stack. Only tabs that are built
//! are shown, and with a single tab there is no tab bar at all. Calendar,
//! Mail and Gemini join in their phases (plan.md section 5).

use gtk::prelude::*;

/// (name, title). Music is the only one built so far.
pub const TABS: [(&str, &str); 1] = [("music", "Music")];

pub const WIDTH: i32 = 600;

pub struct ExpandedView {
    pub root: gtk::Box,
    stack: gtk::Stack,
    buttons: Vec<gtk::ToggleButton>,
}

impl ExpandedView {
    /// `music` is the Music tab's page.
    pub fn new(music: &impl IsA<gtk::Widget>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.add_css_class("notch-expanded");
        root.set_margin_top(14);
        root.set_margin_bottom(16);
        root.set_margin_start(20);
        root.set_margin_end(20);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.add_css_class("notch-tabs");
        bar.set_halign(gtk::Align::Center);

        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(160);
        stack.set_vexpand(true);
        stack.set_vhomogeneous(false); // height follows the visible page

        let mut buttons: Vec<gtk::ToggleButton> = Vec::new();
        for (name, title) in TABS {
            if name == "music" {
                stack.add_named(music, Some(name));
            }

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
        bar.set_visible(TABS.len() > 1);

        root.append(&bar);
        root.append(&stack);
        Self { root, stack, buttons }
    }

    /// Height the open notch needs for what it shows now.
    pub fn natural_height(&self) -> i32 {
        self.root.measure(gtk::Orientation::Vertical, WIDTH).1
    }

    pub fn current_tab(&self) -> Option<String> {
        self.stack.visible_child_name().map(|s| s.to_string())
    }

    pub fn connect_tab_changed(&self, f: impl Fn() + 'static) {
        self.stack.connect_visible_child_name_notify(move |_| f());
    }

    pub fn show_first_tab(&self) {
        self.buttons[0].set_active(true);
        self.stack.set_visible_child_name(TABS[0].0);
    }
}
