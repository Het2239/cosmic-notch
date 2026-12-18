//! The Control tab's tray pages: a tile per background app (Discord,
//! Steam, WARP …) and that app's menu, shown in the notch itself rather
//! than as a popup (a popup would count as leaving the notch and close it).
//!
//! On a tile, the icon activates the app and the name opens its menu.
//! Apps that only have a menu (Ayatana indicators) open it either way.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use tokio::sync::mpsc::UnboundedSender;

use crate::system::tray::{Command, Icon, Item, MenuItem, Status, Update};

/// Two rows of tiles, like the other pages; more scroll.
const PAGE_H: i32 = 154;

type Navigate = Box<dyn Fn(bool)>;

pub struct TrayPages {
    /// The tiles page.
    pub apps: gtk::Box,
    /// One app's menu.
    pub menu: gtk::Box,
    grid: gtk::FlowBox,
    empty: gtk::Label,
    menu_title: gtk::Label,
    menu_list: gtk::ListBox,
    cmd: UnboundedSender<Command>,
    items: RefCell<Vec<Item>>,
    /// The app whose menu is open, its menu, and the submenus walked into.
    open: RefCell<Option<String>>,
    menu_items: RefCell<Vec<MenuItem>>,
    path: RefCell<Vec<i32>>,
    /// Shows the menu page (true) or goes back to the tiles (false).
    navigate: RefCell<Option<Navigate>>,
    me: RefCell<std::rc::Weak<TrayPages>>,
}

impl TrayPages {
    pub fn new(cmd: UnboundedSender<Command>) -> Rc<Self> {
        let grid = gtk::FlowBox::new();
        grid.set_selection_mode(gtk::SelectionMode::None);
        grid.set_homogeneous(true);
        grid.set_min_children_per_line(3);
        grid.set_max_children_per_line(3);
        grid.set_row_spacing(10);
        grid.set_column_spacing(10);
        grid.set_valign(gtk::Align::Start);
        let empty = gtk::Label::new(Some("No apps in the tray"));
        empty.add_css_class("notch-placeholder");
        empty.set_vexpand(true);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_min_content_height(PAGE_H);
        scroll.set_max_content_height(PAGE_H);
        scroll.set_child(Some(&grid));
        let apps = gtk::Box::new(gtk::Orientation::Vertical, 0);
        apps.append(&empty);
        apps.append(&scroll);

        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.add_css_class("notch-icon-button");
        back.set_tooltip_text(Some("Back"));
        back.set_focus_on_click(false);
        let menu_title = gtk::Label::new(None);
        menu_title.add_css_class("cc-tile-title");
        menu_title.set_xalign(0.0);
        menu_title.set_hexpand(true);
        menu_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&back);
        head.append(&menu_title);
        let menu_list = gtk::ListBox::new();
        menu_list.add_css_class("notch-list");
        menu_list.set_selection_mode(gtk::SelectionMode::None);
        let menu_scroll = gtk::ScrolledWindow::new();
        menu_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        menu_scroll.set_vexpand(true); // as tall as the other pages
        menu_scroll.set_child(Some(&menu_list));
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 8);
        menu.append(&head);
        menu.append(&menu_scroll);

        let pages = Rc::new(Self {
            apps,
            menu,
            grid,
            empty,
            menu_title,
            menu_list,
            cmd,
            items: RefCell::new(Vec::new()),
            open: RefCell::new(None),
            menu_items: RefCell::new(Vec::new()),
            path: RefCell::new(Vec::new()),
            navigate: RefCell::new(None),
            me: RefCell::new(std::rc::Weak::new()),
        });
        pages.me.replace(Rc::downgrade(&pages));
        let weak = Rc::downgrade(&pages);
        back.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.back();
            }
        });
        pages.fill_tiles();
        pages
    }

    pub fn connect_navigate(&self, f: impl Fn(bool) + 'static) {
        self.navigate.replace(Some(Box::new(f)));
    }

    fn go(&self, to_menu: bool) {
        if let Some(f) = &*self.navigate.borrow() {
            f(to_menu);
        }
    }

    pub fn apply(&self, u: Update) {
        match u {
            Update::Items(items) => {
                // The open app went away: leave its menu.
                if let Some(key) = self.open.borrow().clone()
                    && !items.iter().any(|i| i.key == key)
                {
                    self.close();
                    self.go(false);
                }
                if *self.items.borrow() != items {
                    self.items.replace(items);
                    self.fill_tiles();
                    if self.open.borrow().is_some() {
                        self.fill_menu();
                    }
                }
                // Debug aid for screenshots: open the first app's menu.
                if std::env::var_os("COSMIC_NOTCH_DEBUG_TRAY_MENU").is_some() && self.open.borrow().is_none() {
                    let first = self.items.borrow().first().map(|i| i.key.clone());
                    let weak = self.me.borrow().clone();
                    if let Some(key) = first {
                        glib::timeout_add_local_once(std::time::Duration::from_millis(1800), move || {
                            if let Some(p) = weak.upgrade() {
                                p.open_menu(&key);
                            }
                        });
                    }
                }
            }
            Update::Menu { key, items } => {
                if self.open.borrow().as_deref() == Some(&key) {
                    self.menu_items.replace(items);
                    self.fill_menu();
                }
            }
            Update::Error(e) => eprintln!("[cosmic-notch] {e}"),
        }
    }

    /// Leaves the menu, e.g. when the notch closes.
    pub fn close(&self) {
        if self.open.replace(None).is_some() {
            let _ = self.cmd.send(Command::CloseMenu);
        }
        self.path.borrow_mut().clear();
        self.menu_items.borrow_mut().clear();
    }

    fn back(&self) {
        if self.path.borrow_mut().pop().is_some() {
            self.fill_menu();
        } else {
            self.close();
            self.go(false);
        }
    }

    fn open_menu(&self, key: &str) {
        self.open.replace(Some(key.to_owned()));
        self.path.borrow_mut().clear();
        self.menu_items.borrow_mut().clear();
        let _ = self.cmd.send(Command::OpenMenu(key.to_owned()));
        self.fill_menu();
        self.go(true);
    }

    fn fill_tiles(&self) {
        while let Some(c) = self.grid.first_child() {
            self.grid.remove(&c);
        }
        let items = self.items.borrow();
        self.empty.set_visible(items.is_empty());
        self.grid.parent().inspect(|p| p.set_visible(!items.is_empty()));
        for item in items.iter() {
            self.grid.insert(&self.tile(item), -1);
        }
    }

    fn tile(&self, item: &Item) -> gtk::Widget {
        let icon = icon_image(&item.icon, 20);
        let circle = gtk::Button::new();
        circle.set_child(Some(&icon));
        circle.add_css_class("cc-circle");
        circle.add_css_class("cc-app-icon");
        circle.set_valign(gtk::Align::Center);
        circle.set_focus_on_click(false);
        let title = gtk::Label::new(Some(&pretty_title(&item.title)));
        title.add_css_class("cc-tile-title");
        title.set_xalign(0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let sub = gtk::Label::new(Some(match (item.status, item.has_menu) {
            (Status::NeedsAttention, _) => "Needs attention",
            (_, true) => "Menu",
            _ => "Open",
        }));
        sub.add_css_class("cc-tile-sub");
        sub.set_xalign(0.0);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_valign(gtk::Align::Center);
        text.append(&title);
        text.append(&sub);
        let body = gtk::Button::new();
        body.set_child(Some(&text));
        body.add_css_class("cc-tile-body");
        body.set_hexpand(true);
        body.set_focus_on_click(false);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.add_css_class("cc-tile");
        if item.status == Status::NeedsAttention {
            root.add_css_class("on");
        }
        if !item.tooltip.is_empty() {
            root.set_tooltip_text(Some(&item.tooltip));
        }
        root.append(&circle);
        root.append(&body);

        let menu_only = item.item_is_menu && item.has_menu;
        let (key, has_menu) = (item.key.clone(), item.has_menu);
        let weak = self.me.borrow().clone();
        circle.connect_clicked(move |_| {
            let Some(p) = weak.upgrade() else { return };
            if menu_only {
                p.open_menu(&key);
            } else {
                let _ = p.cmd.send(Command::Activate(key.clone()));
            }
        });
        let key = item.key.clone();
        let weak = self.me.borrow().clone();
        body.connect_clicked(move |_| {
            let Some(p) = weak.upgrade() else { return };
            if has_menu {
                p.open_menu(&key);
            } else {
                let _ = p.cmd.send(Command::Activate(key.clone()));
            }
        });
        // Middle click: the app's secondary action, as in other trays.
        let middle = gtk::GestureClick::new();
        middle.set_button(gdk::BUTTON_MIDDLE);
        let key = item.key.clone();
        let cmd = self.cmd.clone();
        middle.connect_released(move |_, _, _, _| {
            let _ = cmd.send(Command::SecondaryActivate(key.clone()));
        });
        root.add_controller(middle);
        root.upcast()
    }

    /// The menu level the user walked into.
    fn current_level(&self) -> (String, Vec<MenuItem>) {
        let root = self.menu_items.borrow();
        let mut title = self
            .open
            .borrow()
            .as_ref()
            .and_then(|k| self.items.borrow().iter().find(|i| &i.key == k).map(|i| pretty_title(&i.title)))
            .unwrap_or_default();
        let mut level: &[MenuItem] = &root;
        for id in self.path.borrow().iter() {
            match level.iter().find(|m| m.id == *id) {
                Some(m) => {
                    title = m.label.clone();
                    level = &m.children;
                }
                None => break, // the menu changed under us; show what's left
            }
        }
        (title, level.to_vec())
    }

    fn fill_menu(&self) {
        while let Some(c) = self.menu_list.first_child() {
            self.menu_list.remove(&c);
        }
        let (title, level) = self.current_level();
        self.menu_title.set_label(&title);
        if level.is_empty() {
            let l = gtk::Label::new(Some(if self.menu_items.borrow().is_empty() { "Loading…" } else { "Empty" }));
            l.add_css_class("notch-placeholder");
            l.set_margin_top(10);
            l.set_margin_bottom(10);
            self.menu_list.append(&l);
            return;
        }
        // No separators at the ends or twice in a row.
        let mut last_sep = true;
        let n = level.len();
        for (i, m) in level.iter().enumerate() {
            if m.separator {
                let rest_has_items = level[i + 1..].iter().any(|x| !x.separator);
                if !last_sep && rest_has_items && i + 1 < n {
                    let s = gtk::Separator::new(gtk::Orientation::Horizontal);
                    s.set_margin_top(3);
                    s.set_margin_bottom(3);
                    self.menu_list.append(&s);
                    last_sep = true;
                }
                continue;
            }
            last_sep = false;
            self.menu_list.append(&self.menu_row(m));
        }
    }

    fn menu_row(&self, m: &MenuItem) -> gtk::Button {
        let label = gtk::Label::new(Some(&m.label));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        // A check column only where it means something.
        if let Some(checked) = m.toggle {
            let check = gtk::Image::from_icon_name(if checked { "object-select-symbolic" } else { "" });
            check.set_pixel_size(14);
            check.set_size_request(16, -1);
            b.append(&check);
        } else if let Some(icon) = &m.icon {
            let i = gtk::Image::from_icon_name(icon);
            i.set_pixel_size(16);
            b.append(&i);
        }
        b.append(&label);
        let submenu = !m.children.is_empty();
        if submenu {
            let more = gtk::Image::from_icon_name("go-next-symbolic");
            more.set_pixel_size(14);
            b.append(&more);
        }
        let row = gtk::Button::new();
        row.set_child(Some(&b));
        row.add_css_class("notch-row");
        row.set_focus_on_click(false);
        row.set_sensitive(m.enabled);
        let (id, toggle) = (m.id, m.toggle.is_some());
        let weak = self.me.borrow().clone();
        row.connect_clicked(move |_| {
            let Some(p) = weak.upgrade() else { return };
            if submenu {
                p.path.borrow_mut().push(id);
                p.fill_menu();
                return;
            }
            let Some(key) = p.open.borrow().clone() else { return };
            let _ = p.cmd.send(Command::MenuClicked { key, id });
            // Check items stay open to show their new state; actions are done.
            if !toggle {
                p.close();
                p.go(false);
            }
        });
        row
    }
}

/// `warp-taskbar` → `Warp taskbar`; real titles stay as they are.
fn pretty_title(t: &str) -> String {
    let id_like = !t.contains(' ') && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !id_like {
        return t.to_owned();
    }
    let spaced = t.replace(['-', '_'], " ");
    let mut c = spaced.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The item's icon at `size` px, wherever it comes from.
fn icon_image(icon: &Icon, size: i32) -> gtk::Image {
    let img = match icon {
        Icon::Name { name, theme_path } => {
            let theme = gdk::Display::default().map(|d| gtk::IconTheme::for_display(&d));
            if theme.as_ref().is_some_and(|t| t.has_icon(name)) {
                gtk::Image::from_icon_name(name)
            } else if let Some(file) = theme_path.as_deref().and_then(|dir| find_icon_file(Path::new(dir), name)) {
                gtk::Image::from_file(file)
            } else {
                gtk::Image::from_icon_name("application-x-executable-symbolic")
            }
        }
        Icon::File(path) => gtk::Image::from_file(path),
        Icon::Pixels { width, height, rgba } => {
            let bytes = glib::Bytes::from(rgba);
            let tex = gdk::MemoryTexture::new(*width, *height, gdk::MemoryFormat::R8g8b8a8, &bytes, (*width * 4) as usize);
            gtk::Image::from_paintable(Some(&tex))
        }
        Icon::None => gtk::Image::from_icon_name("application-x-executable-symbolic"),
    };
    img.set_pixel_size(size);
    img
}

/// `name.png` / `.svg` in an app's own icon folder (searched a few levels deep).
fn find_icon_file(dir: &Path, name: &str) -> Option<PathBuf> {
    fn walk(dir: &Path, name: &str, depth: u8) -> Option<PathBuf> {
        let mut subdirs = Vec::new();
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                subdirs.push(p);
            } else if p.file_stem().is_some_and(|s| s == name)
                && p.extension().is_some_and(|x| x == "png" || x == "svg")
            {
                return Some(p);
            }
        }
        if depth == 0 {
            return None;
        }
        subdirs.sort(); // deterministic; bigger sizes usually sort later
        subdirs.iter().rev().find_map(|d| walk(d, name, depth - 1))
    }
    walk(dir, name, 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(pretty_title("warp-taskbar"), "Warp taskbar");
        assert_eq!(pretty_title("Discord"), "Discord");
        assert_eq!(pretty_title("steam"), "Steam");
        assert_eq!(pretty_title("Nextcloud Talk"), "Nextcloud Talk");
    }
}
