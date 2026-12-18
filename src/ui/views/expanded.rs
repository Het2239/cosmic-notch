//! The open notch: a tab bar over a page stack. Only tabs that are built
//! are shown, and with a single tab there is no tab bar at all. Calendar
//! and Mail join in phase 6 (plan.md section 5).

use gtk::prelude::*;

pub const WIDTH: i32 = 600;
/// The Control tab is wider: sliders plus a 3-column grid.
pub const CONTROL_WIDTH: i32 = 700;

pub struct ExpandedView {
    pub root: gtk::Box,
    stack: gtk::Stack,
    buttons: Vec<gtk::ToggleButton>,
}

impl ExpandedView {
    /// `pages`: (name, title, page) in tab order.
    pub fn new(pages: &[(&'static str, &'static str, gtk::Widget)]) -> Self {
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
        stack.set_hhomogeneous(false); // so does width (Control is wider)

        let mut buttons: Vec<gtk::ToggleButton> = Vec::new();
        for (name, title, page) in pages {
            let name: &'static str = name;
            stack.add_named(page, Some(name));

            // A title with markup (the AI tab's sparkle) gets a markup label.
            let b = if title.contains('<') {
                let l = gtk::Label::new(None);
                l.set_markup(title);
                let b = gtk::ToggleButton::new();
                b.set_child(Some(&l));
                b
            } else {
                gtk::ToggleButton::with_label(title)
            };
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
        bar.set_visible(pages.len() > 1);

        root.append(&bar);
        root.append(&stack);
        Self { root, stack, buttons }
    }

    /// Height the open notch needs for what it shows now.
    pub fn natural_height(&self) -> i32 {
        self.root.measure(gtk::Orientation::Vertical, self.width()).1
    }

    /// Width of the open notch for the current tab.
    pub fn width(&self) -> i32 {
        if self.current_tab().as_deref() == Some("control") { CONTROL_WIDTH } else { WIDTH }
    }

    pub fn current_tab(&self) -> Option<String> {
        self.stack.visible_child_name().map(|s| s.to_string())
    }

    pub fn connect_tab_changed(&self, f: impl Fn() + 'static) {
        self.stack.connect_visible_child_name_notify(move |_| f());
    }

    pub fn show_first_tab(&self) {
        self.buttons[0].set_active(true);
    }

    pub fn show_tab(&self, name: &str) {
        let names: Vec<String> = {
            let pages = self.stack.pages();
            (0..pages.n_items())
                .filter_map(|i| pages.item(i).and_downcast::<gtk::StackPage>())
                .map(|p| p.name().map(|n| n.to_string()).unwrap_or_default())
                .collect()
        };
        if let Some(i) = names.iter().position(|n| n == name) {
            self.buttons[i].set_active(true);
        }
    }
}
