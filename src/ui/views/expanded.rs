//! The open notch: a tab bar over a page stack (Music, Calendar, Mail,
//! Control, AI). With a single tab there is no tab bar at all.

use gtk::prelude::*;

pub const WIDTH: i32 = 600;
/// Control (sliders plus a 3-column grid), Home and Shelf (two columns) are wider.
pub const CONTROL_WIDTH: i32 = 700;
/// The surface is 760 px wide; leave room for the shoulders.
const MAX_WIDTH: i32 = 740;

pub struct ExpandedView {
    pub root: gtk::Box,
    stack: gtk::Stack,
    bar: gtk::Box,
    buttons: Vec<gtk::ToggleButton>,
    names: Vec<&'static str>,
    /// Shown tabs, in order (indexes into `names`).
    order: std::cell::RefCell<Vec<usize>>,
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
        let names: Vec<&'static str> = pages.iter().map(|p| p.0).collect();
        let order = std::cell::RefCell::new((0..names.len()).collect());
        Self { root, stack, bar, buttons, names, order }
    }

    /// Which tabs show, in order (`[notch] tabs`; "ai" is the AI tab).
    /// Unknown names are skipped; an empty list shows them all.
    pub fn set_tabs(&self, tabs: &[String]) {
        let mut order: Vec<usize> = Vec::new();
        for t in tabs {
            let t = if t == "ai" { "gemini" } else { t.as_str() };
            if let Some(i) = self.names.iter().position(|n| *n == t)
                && !order.contains(&i)
            {
                order.push(i);
            }
        }
        if order.is_empty() {
            order = (0..self.names.len()).collect();
        }
        for (i, b) in self.buttons.iter().enumerate() {
            b.set_visible(order.contains(&i));
        }
        let mut prev: Option<&gtk::ToggleButton> = None;
        for &i in &order {
            self.bar.reorder_child_after(&self.buttons[i], prev);
            prev = Some(&self.buttons[i]);
        }
        self.bar.set_visible(order.len() > 1);
        let current = self.current_index();
        self.order.replace(order);
        if current.is_none_or(|c| !self.order.borrow().contains(&c)) {
            self.show_first_tab();
        }
    }

    fn current_index(&self) -> Option<usize> {
        let cur = self.current_tab()?;
        self.names.iter().position(|n| *n == cur)
    }

    /// Height the open notch needs for what it shows now.
    pub fn natural_height(&self) -> i32 {
        self.root.measure(gtk::Orientation::Vertical, self.width()).1
    }

    /// Width of the open notch for the current tab.
    pub fn width(&self) -> i32 {
        let base = if matches!(self.current_tab().as_deref(), Some("control" | "home" | "shelf")) { CONTROL_WIDTH } else { WIDTH };
        // Never narrower than the content can go (the tab bar with many
        // tabs), or the sides get clipped.
        let min = self.root.measure(gtk::Orientation::Horizontal, -1).0;
        base.max(min).min(MAX_WIDTH)
    }

    pub fn current_tab(&self) -> Option<String> {
        self.stack.visible_child_name().map(|s| s.to_string())
    }

    pub fn connect_tab_changed(&self, f: impl Fn() + 'static) {
        self.stack.connect_visible_child_name_notify(move |_| f());
    }

    pub fn show_first_tab(&self) {
        let first = self.order.borrow().first().copied().unwrap_or(0);
        self.buttons[first].set_active(true);
    }

    pub fn show_tab(&self, name: &str) {
        let names: Vec<String> = {
            let pages = self.stack.pages();
            (0..pages.n_items())
                .filter_map(|i| pages.item(i).and_downcast::<gtk::StackPage>())
                .map(|p| p.name().map(|n| n.to_string()).unwrap_or_default())
                .collect()
        };
        // A hidden tab isn't opened (a peek about it just opens the notch).
        if let Some(i) = names.iter().position(|n| n == name)
            && self.order.borrow().contains(&i)
        {
            self.buttons[i].set_active(true);
        }
    }
}
