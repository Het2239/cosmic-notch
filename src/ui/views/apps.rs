//! The Apps tab (plan.md 11.7): a launcher and a window switcher in one.
//! Type to search installed apps and open windows; Enter opens the best
//! match (switching to it when it's already open). Open windows can be
//! focused, minimised, maximised, moved to another workspace or closed.
//! The screenshot and record buttons sit next to the search.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gio_unix::DesktopAppInfo;
use gtk::gio;
use gtk::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use crate::apps::{self, Usage};
use crate::capture;
use crate::system::windows::{self, Command, Window};

const MAX_WINDOWS_H: i32 = 156;
const MAX_APPS_H: i32 = 152;
/// The app list is read again when the tab opens, at most this often
/// (and whenever GIO says something was installed or removed).
const RELOAD_EVERY: Duration = Duration::from_secs(120);

pub struct AppsView {
    pub root: gtk::Box,
    search: gtk::Entry,
    record: gtk::Button,
    win_head: gtk::Label,
    win_list: gtk::Box,
    win_scroll: gtk::ScrolledWindow,
    apps_head: gtk::Label,
    grid: gtk::FlowBox,
    empty: gtk::Label,
    win_cmd: UnboundedSender<Command>,
    on_done: Box<dyn Fn()>,
    on_resize: Box<dyn Fn()>,
    on_capture: Box<dyn Fn(capture::Command)>,

    installed: RefCell<Vec<gio::AppInfo>>,
    tiles: RefCell<HashMap<String, (gtk::FlowBoxChild, gtk::Box)>>,
    /// Launcher order for the current search: id → position.
    rank: Rc<RefCell<HashMap<String, usize>>>,
    first: RefCell<Option<gio::AppInfo>>,
    loaded: Cell<Option<Instant>>,
    stale: Cell<bool>,
    windows: RefCell<windows::State>,
    recording: Cell<bool>,
    me: RefCell<Weak<AppsView>>,
    _monitor: gio::AppInfoMonitor,
}

impl AppsView {
    /// `on_done`: something was opened, close the notch.
    pub fn new(
        win_cmd: UnboundedSender<Command>,
        on_done: impl Fn() + 'static,
        on_resize: impl Fn() + 'static,
        on_capture: impl Fn(capture::Command) + 'static,
    ) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);

        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let search = gtk::Entry::new();
        search.add_css_class("notch-entry");
        search.set_placeholder_text(Some("Search apps and windows · Enter opens"));
        search.set_primary_icon_name(Some("system-search-symbolic"));
        search.set_hexpand(true);
        let shot = icon_button("camera-photo-symbolic", "Screenshot: an area, a window or the screen");
        let record = icon_button("media-record-symbolic", "Record the screen");
        head.append(&search);
        head.append(&shot);
        head.append(&record);
        root.append(&head);

        let win_head = section("Windows");
        let win_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let win_scroll = gtk::ScrolledWindow::new();
        win_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        win_scroll.set_propagate_natural_height(true);
        win_scroll.set_max_content_height(MAX_WINDOWS_H);
        win_scroll.set_child(Some(&win_list));
        root.append(&win_head);
        root.append(&win_scroll);

        let apps_head = section("Apps");
        let grid = gtk::FlowBox::new();
        grid.set_selection_mode(gtk::SelectionMode::None);
        grid.set_homogeneous(true);
        grid.set_min_children_per_line(6);
        grid.set_max_children_per_line(8);
        grid.set_row_spacing(2);
        grid.set_column_spacing(2);
        grid.set_valign(gtk::Align::Start);
        let empty = gtk::Label::new(Some("No app or window matches"));
        empty.add_css_class("notch-placeholder");
        empty.set_visible(false);
        let apps_scroll = gtk::ScrolledWindow::new();
        apps_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        apps_scroll.set_propagate_natural_height(true);
        apps_scroll.set_max_content_height(MAX_APPS_H);
        apps_scroll.set_child(Some(&grid));
        root.append(&apps_head);
        root.append(&apps_scroll);
        root.append(&empty);

        let monitor = gio::AppInfoMonitor::get();
        let v = Rc::new(AppsView {
            root,
            search,
            record,
            win_head,
            win_list,
            win_scroll,
            apps_head,
            grid,
            empty,
            win_cmd,
            on_done: Box::new(on_done),
            on_resize: Box::new(on_resize),
            on_capture: Box::new(on_capture),
            installed: RefCell::default(),
            tiles: RefCell::default(),
            rank: Rc::default(),
            first: RefCell::default(),
            loaded: Cell::new(None),
            stale: Cell::new(true),
            windows: RefCell::default(),
            recording: Cell::new(false),
            me: RefCell::default(),
            _monitor: monitor.clone(),
        });
        v.me.replace(Rc::downgrade(&v));

        let rank = v.rank.clone();
        v.grid.set_filter_func(move |child| rank.borrow().contains_key(child.widget_name().as_str()));
        let rank = v.rank.clone();
        v.grid.set_sort_func(move |a, b| {
            let r = rank.borrow();
            let pos = |c: &gtk::FlowBoxChild| r.get(c.widget_name().as_str()).copied().unwrap_or(usize::MAX);
            pos(a).cmp(&pos(b)).into()
        });

        let weak = Rc::downgrade(&v);
        monitor.connect_changed(move |_| {
            if let Some(v) = weak.upgrade() {
                v.stale.set(true);
            }
        });
        let weak = Rc::downgrade(&v);
        v.search.connect_changed(move |_| {
            if let Some(v) = weak.upgrade() {
                v.filter();
            }
        });
        let weak = Rc::downgrade(&v);
        v.search.connect_activate(move |_| {
            if let Some(v) = weak.upgrade() {
                v.open_first();
            }
        });
        let weak = Rc::downgrade(&v);
        shot.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                (v.on_capture)(capture::Command::Screenshot { interactive: true });
            }
        });
        let weak = Rc::downgrade(&v);
        v.record.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                (v.on_capture)(capture::Command::ToggleRecording);
            }
        });
        v
    }

    fn weak(&self) -> Weak<AppsView> {
        self.me.borrow().clone()
    }

    /// The tab opened: read the app list if it's old, and start fresh.
    pub fn refresh(&self) {
        let old = self.loaded.get().is_none_or(|t| t.elapsed() > RELOAD_EVERY);
        if self.stale.get() || old {
            self.load();
        }
    }

    pub fn focus_search(&self) {
        self.search.grab_focus();
        self.search.select_region(0, -1);
    }

    pub fn clear_search(&self) {
        self.search.set_text("");
    }

    pub fn is_typing(&self) -> bool {
        self.search.has_focus() || !self.search.text().is_empty()
    }

    pub fn set_recording(&self, on: bool) {
        self.recording.set(on);
        if on {
            self.record.set_icon_name("media-playback-stop-symbolic");
            self.record.set_tooltip_text(Some("Stop recording"));
            self.record.add_css_class("armed");
        } else {
            self.record.set_icon_name("media-record-symbolic");
            self.record.set_tooltip_text(Some("Record the screen"));
            self.record.remove_css_class("armed");
        }
    }

    fn load(&self) {
        let list = apps::installed();
        let mut tiles = self.tiles.borrow_mut();
        let ids: Vec<String> = list.iter().filter_map(|a| a.id().map(|s| s.to_string())).collect();
        // Gone apps go; new ones get a tile.
        tiles.retain(|id, (child, _)| {
            let keep = ids.contains(id);
            if !keep {
                self.grid.remove(child);
            }
            keep
        });
        for a in &list {
            let Some(id) = a.id().map(|s| s.to_string()) else { continue };
            if let std::collections::hash_map::Entry::Vacant(slot) = tiles.entry(id) {
                let (child, dot) = self.tile(a, slot.key());
                self.grid.insert(&child, -1);
                slot.insert((child, dot));
            }
        }
        drop(tiles);
        self.installed.replace(list);
        self.loaded.set(Some(Instant::now()));
        self.stale.set(false);
        self.mark_running();
        self.filter();
    }

    fn tile(&self, a: &gio::AppInfo, id: &str) -> (gtk::FlowBoxChild, gtk::Box) {
        let icon = gtk::Image::new();
        icon.set_pixel_size(36);
        match a.icon() {
            Some(g) => icon.set_from_gicon(&g),
            None => icon.set_icon_name(Some("application-x-executable")),
        }
        let name = gtk::Label::new(Some(&a.display_name()));
        name.add_css_class("app-name");
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_max_width_chars(9);
        name.set_width_chars(9);
        name.set_justify(gtk::Justification::Center);
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.add_css_class("app-running");
        dot.set_halign(gtk::Align::Center);
        dot.set_size_request(4, 4);
        dot.set_opacity(0.0);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
        body.append(&icon);
        body.append(&name);
        body.append(&dot);
        let button = gtk::Button::new();
        button.set_child(Some(&body));
        button.add_css_class("app-tile");
        button.set_focus_on_click(false);
        let desc = a.description().map(|d| d.to_string()).unwrap_or_default();
        button.set_tooltip_text(Some(&if desc.is_empty() { a.display_name().to_string() } else { format!("{}\n{desc}", a.display_name()) }));

        let (weak, id1) = (self.weak(), id.to_owned());
        button.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.open(&id1, false);
            }
        });
        // Right-click: a new window even when it's open.
        let right = gtk::GestureClick::new();
        right.set_button(3);
        let (weak, id2) = (self.weak(), id.to_owned());
        right.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let Some(v) = weak.upgrade() {
                v.open(&id2, true);
            }
        });
        button.add_controller(right);

        let child = gtk::FlowBoxChild::new();
        child.set_widget_name(id);
        child.set_child(Some(&button));
        child.set_focusable(false);
        (child, dot)
    }

    /// Switches to the app's newest window, or starts it.
    fn open(&self, id: &str, new_window: bool) {
        if !new_window {
            let win = self.windows.borrow().windows.iter().find(|w| apps::window_is_app(&w.app_id, id)).map(|w| w.key);
            if let Some(k) = win {
                let _ = self.win_cmd.send(Command::Activate(k));
                self.done();
                return;
            }
        }
        let ctx = gtk::gdk::Display::default().map(|d| d.app_launch_context());
        match apps::launch(id, ctx.as_ref().map(|c| c.upcast_ref())) {
            Ok(_) => self.done(),
            Err(e) => eprintln!("[cosmic-notch] launch {id}: {e}"),
        }
    }

    fn done(&self) {
        self.search.set_text("");
        (self.on_done)();
    }

    fn open_first(&self) {
        let q = self.search.text().to_string();
        if q.trim().is_empty() {
            return;
        }
        // An app beats a window, unless only windows match.
        if let Some(a) = self.first.borrow().clone()
            && let Some(id) = a.id()
        {
            self.open(&id, false);
            return;
        }
        let key = self.windows.borrow().find(&q).first().map(|w| w.key);
        if let Some(k) = key {
            let _ = self.win_cmd.send(Command::Activate(k));
            self.done();
        }
    }

    fn filter(&self) {
        let q = self.search.text().to_string();
        let usage = Usage::load();
        let order = apps::order(&self.installed.borrow(), &q, &usage);
        self.first.replace(order.first().cloned());
        {
            let mut rank = self.rank.borrow_mut();
            rank.clear();
            for (i, a) in order.iter().enumerate() {
                if let Some(id) = a.id() {
                    rank.insert(id.to_string(), i);
                }
            }
        }
        self.grid.invalidate_filter();
        self.grid.invalidate_sort();
        self.apps_head.set_label(if q.trim().is_empty() { "Apps" } else { "Matching apps" });
        self.apps_head.set_visible(!order.is_empty());
        self.render_windows();
        let none = order.is_empty() && self.windows.borrow().find(&q).is_empty();
        self.empty.set_visible(none);
        (self.on_resize)();
    }

    pub fn set_windows(&self, st: &windows::State) {
        self.windows.replace(st.clone());
        self.mark_running();
        self.render_windows();
        (self.on_resize)();
    }

    fn mark_running(&self) {
        let wins = self.windows.borrow();
        for (id, (_, dot)) in self.tiles.borrow().iter() {
            let running = wins.windows.iter().any(|w| apps::window_is_app(&w.app_id, id));
            dot.set_opacity(if running { 1.0 } else { 0.0 });
        }
    }

    fn render_windows(&self) {
        while let Some(c) = self.win_list.first_child() {
            self.win_list.remove(&c);
        }
        let q = self.search.text().to_string();
        let st = self.windows.borrow();
        let list = st.find(&q);
        let n = list.len();
        self.win_head.set_label(&match n {
            1 => "1 window".to_owned(),
            n => format!("{n} windows"),
        });
        self.win_head.set_visible(n > 0);
        self.win_scroll.set_visible(n > 0);
        for w in list {
            self.win_list.append(&self.window_row(w, &st));
        }
    }

    fn window_row(&self, w: &Window, st: &windows::State) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("gc-row");
        row.add_css_class("shelf-row");
        if w.active {
            row.add_css_class("now");
        }
        let app = apps::for_app_id(&w.app_id);
        let icon = gtk::Image::new();
        icon.set_pixel_size(22);
        match app.as_ref().and_then(|a| a.icon()) {
            Some(g) => icon.set_from_gicon(&g),
            None => icon.set_icon_name(Some("application-x-executable")),
        }
        if w.minimized {
            icon.set_opacity(0.5);
        }
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_hexpand(true);
        let title = gtk::Label::new(Some(if w.title.is_empty() { &w.app_id } else { &w.title }));
        title.add_css_class("gc-subject");
        title.set_xalign(0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_max_width_chars(1);
        title.set_hexpand(true);
        let mut sub = vec![app.as_ref().map(|a| a.display_name().to_string()).unwrap_or_else(|| w.app_id.clone())];
        if let Some(ws) = &w.workspace
            && st.workspaces.len() > 1
        {
            sub.push(format!("Workspace {ws}"));
        }
        if w.minimized {
            sub.push("minimised".into());
        }
        let sub = gtk::Label::new(Some(&sub.join(" · ")));
        sub.add_css_class("gc-sub");
        sub.set_xalign(0.0);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&title);
        text.append(&sub);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        actions.add_css_class("shelf-actions");
        let k = w.key;
        if st.can_manage {
            let min = icon_button(
                if w.minimized { "window-restore-symbolic" } else { "window-minimize-symbolic" },
                if w.minimized { "Restore" } else { "Minimise" },
            );
            let max = icon_button(
                if w.maximized { "window-restore-symbolic" } else { "window-maximize-symbolic" },
                if w.maximized { "Unmaximise" } else { "Maximise" },
            );
            let close = icon_button("window-close-symbolic", "Close");
            let (cmd, minimized) = (self.win_cmd.clone(), w.minimized);
            min.connect_clicked(move |_| {
                let _ = cmd.send(Command::SetMinimized(k, !minimized));
            });
            let (cmd, maximized) = (self.win_cmd.clone(), w.maximized);
            max.connect_clicked(move |_| {
                let _ = cmd.send(Command::SetMaximized(k, !maximized));
            });
            let cmd = self.win_cmd.clone();
            close.connect_clicked(move |_| {
                let _ = cmd.send(Command::Close(k));
            });
            actions.append(&min);
            actions.append(&max);
            let others: Vec<_> = st.workspaces.iter().filter(|x| Some(x.key) != w.workspace_key).cloned().collect();
            if !others.is_empty() {
                actions.append(&self.move_menu(k, &others));
            }
            actions.append(&close);
        }
        row.append(&icon);
        row.append(&text);
        row.append(&actions);

        let click = gtk::GestureClick::new();
        let weak = self.weak();
        click.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let Some(v) = weak.upgrade() {
                let _ = v.win_cmd.send(Command::Activate(k));
                v.done();
            }
        });
        // Clicks on the buttons stay theirs.
        text.add_controller(click);
        let click = gtk::GestureClick::new();
        let weak = self.weak();
        click.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let Some(v) = weak.upgrade() {
                let _ = v.win_cmd.send(Command::Activate(k));
                v.done();
            }
        });
        icon.add_controller(click);
        row.set_tooltip_text(Some("Click to switch to it"));
        row
    }

    fn move_menu(&self, key: u32, targets: &[windows::WorkspaceRef]) -> gtk::MenuButton {
        let menu = gtk::MenuButton::new();
        menu.set_icon_name("go-next-symbolic");
        menu.add_css_class("notch-icon-button");
        menu.set_tooltip_text(Some("Move to workspace"));
        menu.set_valign(gtk::Align::Center);
        let pop = gtk::Popover::new();
        pop.add_css_class("notch-popover");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        for t in targets {
            let b = gtk::Button::with_label(&format!("Workspace {}", t.name));
            b.add_css_class("flat");
            let (cmd, ws, p) = (self.win_cmd.clone(), t.key, pop.clone());
            b.connect_clicked(move |_| {
                let _ = cmd.send(Command::MoveTo(key, ws));
                p.popdown();
            });
            list.append(&b);
        }
        pop.set_child(Some(&list));
        menu.set_popover(Some(&pop));
        menu
    }
}

/// The app a notification came from, for "click to open": its newest
/// window, preferring one whose title names the sender (a web app's tab).
pub fn window_for_note(st: &windows::State, app: &str, desktop_entry: Option<&str>) -> Option<u32> {
    let belongs = |w: &Window| {
        desktop_entry.is_some_and(|d| {
            let id = if d.ends_with(".desktop") { d.to_owned() } else { format!("{d}.desktop") };
            apps::window_is_app(&w.app_id, &id)
        })
    };
    st.for_notification(app, belongs).map(|w| w.key)
}

/// Starts the app a notification came from (no window was open).
pub fn launch_for_note(desktop_entry: Option<&str>) -> bool {
    let Some(d) = desktop_entry else { return false };
    let id = if d.ends_with(".desktop") { d.to_owned() } else { format!("{d}.desktop") };
    if DesktopAppInfo::new(&id).is_none() {
        return false;
    }
    let ctx = gtk::gdk::Display::default().map(|d| d.app_launch_context());
    apps::launch(&id, ctx.as_ref().map(|c| c.upcast_ref())).is_ok()
}

fn section(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("gc-day");
    l.set_xalign(0.0);
    l
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("notch-icon-button");
    b.set_tooltip_text(Some(tip));
    b.set_focus_on_click(false);
    b.set_valign(gtk::Align::Center);
    b
}
