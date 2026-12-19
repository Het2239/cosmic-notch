//! Phone transfer in the Shelf tab (plan.md 11.4): nearby LocalSend
//! devices to send to, the progress of a transfer, and the "wants to send
//! you…" card for incoming ones.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use tokio::sync::mpsc::UnboundedSender;

use crate::localsend::{Command, Device, Item, Request};

pub struct PhonePanel {
    /// Devices, sending progress (goes under the shelf).
    pub root: gtk::Box,
    /// An incoming request (goes on top of the tab).
    pub card: gtk::Box,
    cmd: RefCell<Option<UnboundedSender<Command>>>,
    on_resize: Rc<dyn Fn()>,

    devices: RefCell<Vec<Device>>,
    chips: gtk::Box,
    empty: gtk::Label,
    alias: RefCell<String>,

    status_row: gtk::Box,
    status: gtk::Label,
    bar: gtk::ProgressBar,
    cancel: gtk::Button,
    status_timer: RefCell<Option<glib::SourceId>>,

    /// The request shown, if any.
    asking: Cell<Option<u64>>,
    card_title: gtk::Label,
    card_detail: gtk::Label,
    trust: gtk::CheckButton,
    accept: gtk::Button,
    /// Files are being dragged over a device.
    drop_hover: Cell<bool>,
    me: RefCell<std::rc::Weak<PhonePanel>>,
}

impl PhonePanel {
    pub fn new(on_resize: Rc<dyn Fn()>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.set_margin_top(4);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let h = gtk::Label::new(Some("Send to"));
        h.add_css_class("gc-day");
        h.set_xalign(0.0);
        h.set_hexpand(true);
        let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh.add_css_class("notch-icon-button");
        refresh.set_tooltip_text(Some("Look for devices again"));
        refresh.set_focus_on_click(false);
        head.append(&h);
        head.append(&refresh);
        root.append(&head);

        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let empty = gtk::Label::new(None);
        empty.add_css_class("gc-sub");
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.set_max_width_chars(36);
        root.append(&chips);
        root.append(&empty);

        let status_row = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let status = gtk::Label::new(None);
        status.add_css_class("gc-sub");
        status.set_xalign(0.0);
        status.set_hexpand(true);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("notch-link");
        top.append(&status);
        top.append(&cancel);
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("phone-bar");
        status_row.append(&top);
        status_row.append(&bar);
        status_row.set_visible(false);
        root.append(&status_row);

        // ---- the incoming card ----
        let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        card.add_css_class("phone-card");
        card.set_visible(false);
        let icon = gtk::Image::from_icon_name("phone-symbolic");
        icon.set_pixel_size(28);
        icon.set_valign(gtk::Align::Center);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        let card_title = gtk::Label::new(None);
        card_title.add_css_class("gc-title");
        card_title.set_xalign(0.0);
        card_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let card_detail = gtk::Label::new(None);
        card_detail.add_css_class("gc-sub");
        card_detail.set_xalign(0.0);
        card_detail.set_wrap(true);
        card_detail.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        card_detail.set_lines(3);
        card_detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        card_detail.set_max_width_chars(1);
        card_detail.set_hexpand(true);
        let trust = gtk::CheckButton::with_label("Always accept from this device");
        trust.add_css_class("phone-trust");
        text.append(&card_title);
        text.append(&card_detail);
        text.append(&trust);
        let decline = gtk::Button::with_label("Decline");
        decline.add_css_class("phone-decline");
        decline.set_valign(gtk::Align::Center);
        let accept = gtk::Button::with_label("Accept");
        accept.add_css_class("gc-join");
        accept.set_valign(gtk::Align::Center);
        card.append(&icon);
        card.append(&text);
        card.append(&decline);
        card.append(&accept);

        let p = Rc::new(Self {
            root,
            card,
            cmd: RefCell::new(None),
            on_resize,
            devices: RefCell::default(),
            chips,
            empty,
            alias: RefCell::default(),
            status_row,
            status,
            bar,
            cancel,
            status_timer: RefCell::new(None),
            asking: Cell::new(None),
            card_title,
            card_detail,
            trust,
            accept,
            drop_hover: Cell::new(false),
            me: RefCell::default(),
        });
        p.me.replace(Rc::downgrade(&p));

        let weak = Rc::downgrade(&p);
        refresh.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.command(Command::Scan);
            }
        });
        let weak = Rc::downgrade(&p);
        p.cancel.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.command(Command::CancelSend);
            }
        });
        for (button, yes) in [(&decline, false), (&p.accept, true)] {
            let weak = Rc::downgrade(&p);
            button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade()
                    && let Some(id) = p.asking.take()
                {
                    p.command(Command::Answer { id, accept: yes, trust: yes && p.trust.is_active() });
                    p.card.set_visible(false);
                    (p.on_resize)();
                }
            });
        }
        p.render();
        p
    }

    /// The service is running (`cmd`) or off (`None`).
    pub fn set_cmd(&self, cmd: Option<UnboundedSender<Command>>) {
        self.root.set_visible(cmd.is_some());
        self.cmd.replace(cmd);
    }

    pub fn set_alias(&self, alias: &str) {
        self.alias.replace(alias.to_owned());
        self.render();
    }

    /// The service couldn't start.
    pub fn set_error(&self, e: &str) {
        self.alias.replace(String::new());
        self.empty.set_label(&format!("Phone transfer is off: {e}"));
        self.empty.set_visible(true);
        (self.on_resize)();
    }

    pub fn is_dragging(&self) -> bool {
        self.drop_hover.get()
    }

    fn command(&self, c: Command) {
        if let Some(tx) = self.cmd.borrow().as_ref() {
            let _ = tx.send(c);
        }
    }

    fn weak(&self) -> std::rc::Weak<PhonePanel> {
        self.me.borrow().clone()
    }

    pub fn set_devices(&self, list: Vec<Device>) {
        self.devices.replace(list);
        self.render();
    }

    fn render(&self) {
        while let Some(c) = self.chips.first_child() {
            self.chips.remove(&c);
        }
        let list = self.devices.borrow().clone();
        for d in list.iter().take(4) {
            self.chips.append(&self.chip(d));
        }
        self.chips.set_visible(!list.is_empty());
        let alias = self.alias.borrow();
        if list.is_empty() && !alias.is_empty() {
            self.empty.set_label(&format!("Open LocalSend on your phone, on the same network. This computer shows up as “{alias}”."));
        }
        self.empty.set_visible(list.is_empty() && !self.empty.label().is_empty());
        (self.on_resize)();
    }

    fn chip(&self, d: &Device) -> gtk::Button {
        let b = gtk::Button::new();
        b.add_css_class("phone-chip");
        b.set_focus_on_click(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&gtk::Image::from_icon_name(d.icon()));
        let l = gtk::Label::new(Some(&d.alias));
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_max_width_chars(14);
        row.append(&l);
        b.set_child(Some(&row));
        let model = d.model.clone().map(|m| format!(" ({m})")).unwrap_or_default();
        b.set_tooltip_text(Some(&format!("{}{model}\nDrop files here to send them, or use the phone button on a file", d.alias)));

        // Click: send what's on the clipboard? No: too surprising. It just explains.
        let weak = self.weak();
        b.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.flash("Drop files on a device, or use ⇪ on a shelf file or clipboard item.", false);
            }
        });

        // Files dropped on a device go straight to it.
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let weak = self.weak();
        let chip = b.clone();
        drop.connect_enter(move |_, _, _| {
            if let Some(p) = weak.upgrade() {
                p.drop_hover.set(true);
            }
            chip.add_css_class("hover");
            gdk::DragAction::COPY
        });
        let weak = self.weak();
        let chip = b.clone();
        drop.connect_leave(move |_| {
            if let Some(p) = weak.upgrade() {
                p.drop_hover.set(false);
            }
            chip.remove_css_class("hover");
        });
        let weak = self.weak();
        let (to, chip) = (d.fingerprint.clone(), b.clone());
        drop.connect_drop(move |_, value, _, _| {
            chip.remove_css_class("hover");
            let Some(p) = weak.upgrade() else { return false };
            p.drop_hover.set(false);
            let Ok(list) = value.get::<gdk::FileList>() else { return false };
            let items: Vec<Item> = list.files().iter().filter_map(|f| f.path()).map(Item::File).collect();
            if items.is_empty() {
                return false;
            }
            p.send_to(&to, items);
            true
        });
        b.add_controller(drop);
        b
    }

    /// Sends `items`: to the only device, or to one picked from a menu by `anchor`.
    pub fn send(&self, items: Vec<Item>, anchor: &impl IsA<gtk::Widget>) {
        let list = self.devices.borrow().clone();
        match list.len() {
            0 => self.flash("No devices nearby: open LocalSend on your phone.", true),
            1 => self.send_to(&list[0].fingerprint, items),
            _ => {
                let pop = gtk::Popover::new();
                pop.add_css_class("notch-popover");
                let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
                let items = Rc::new(items);
                for d in list {
                    let b = gtk::Button::new();
                    b.add_css_class("flat");
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    row.append(&gtk::Image::from_icon_name(d.icon()));
                    row.append(&gtk::Label::new(Some(&d.alias)));
                    b.set_child(Some(&row));
                    let (weak, items, pop2) = (self.weak(), items.clone(), pop.clone());
                    b.connect_clicked(move |_| {
                        pop2.popdown();
                        if let Some(p) = weak.upgrade() {
                            p.send_to(&d.fingerprint, (*items).clone());
                        }
                    });
                    col.append(&b);
                }
                pop.set_child(Some(&col));
                pop.set_parent(anchor);
                pop.connect_closed(|p| {
                    let p = p.clone();
                    glib::idle_add_local_once(move || p.unparent());
                });
                pop.popup();
            }
        }
    }

    fn send_to(&self, to: &str, items: Vec<Item>) {
        let alias = self.devices.borrow().iter().find(|d| d.fingerprint == to).map(|d| d.alias.clone()).unwrap_or_default();
        self.command(Command::Send { to: to.to_owned(), items });
        self.show_status(&format!("Waiting for {alias} to accept…"), None, true);
    }

    /// Progress of a transfer.
    pub fn progress(&self, peer: &str, sending: bool, done: u64, total: u64) {
        let pct = if total == 0 { 1.0 } else { done as f64 / total as f64 };
        let text = if sending { format!("Sending to {peer} · {:.0}%", pct * 100.0) } else { format!("Receiving from {peer} · {:.0}%", pct * 100.0) };
        self.show_status(&text, Some(pct), sending);
    }

    fn show_status(&self, text: &str, frac: Option<f64>, cancellable: bool) {
        if let Some(id) = self.status_timer.take() {
            id.remove();
        }
        self.status.set_label(text);
        self.status.remove_css_class("notch-error");
        match frac {
            Some(f) => self.bar.set_fraction(f.clamp(0.0, 1.0)),
            None => self.bar.pulse(),
        }
        self.bar.set_visible(true);
        self.cancel.set_visible(cancellable);
        if !self.status_row.is_visible() {
            self.status_row.set_visible(true);
            (self.on_resize)();
        }
    }

    /// A message under the devices for a few seconds.
    pub fn flash(&self, text: &str, error: bool) {
        if let Some(id) = self.status_timer.take() {
            id.remove();
        }
        self.status.set_label(text);
        if error {
            self.status.add_css_class("notch-error");
        } else {
            self.status.remove_css_class("notch-error");
        }
        self.bar.set_visible(false);
        self.cancel.set_visible(false);
        self.status_row.set_visible(true);
        (self.on_resize)();
        let weak = self.weak();
        let id = glib::timeout_add_seconds_local_once(6, move || {
            if let Some(p) = weak.upgrade() {
                p.status_timer.replace(None);
                p.status_row.set_visible(false);
                (p.on_resize)();
            }
        });
        self.status_timer.replace(Some(id));
    }

    /// Someone wants to send something: show the card.
    pub fn ask(&self, r: &Request) {
        self.asking.set(Some(r.id));
        self.trust.set_active(false);
        self.trust.set_label(Some(&format!("Always accept from {}", r.from.alias)));
        match &r.text {
            Some(t) => {
                self.card_title.set_label(&format!("{} sent you a message", r.from.alias));
                self.card_detail.set_label(t);
                self.accept.set_label("Copy");
            }
            None => {
                let n = r.files.len();
                let what = if n == 1 { "a file".to_string() } else { format!("{n} files") };
                self.card_title.set_label(&format!("{} wants to send you {what} · {}", r.from.alias, size_text(r.total())));
                let mut names: Vec<String> = r.files.iter().take(3).map(|f| f.0.clone()).collect();
                if n > 3 {
                    names.push(format!("and {} more", n - 3));
                }
                self.card_detail.set_label(&names.join(", "));
                self.accept.set_label("Accept");
            }
        }
        self.card.set_visible(true);
        (self.on_resize)();
    }

    pub fn ask_gone(&self, id: u64) {
        if self.asking.get() == Some(id) {
            self.asking.set(None);
            self.card.set_visible(false);
            (self.on_resize)();
        }
    }

    /// A transfer finished or stopped.
    pub fn done(&self, text: &str, error: bool) {
        self.flash(text, error);
    }
}

pub fn size_text(b: u64) -> String {
    let f = b as f64;
    if f < 1024.0 * 1024.0 {
        format!("{:.0} KB", (f / 1024.0).max(1.0))
    } else if f < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", f / 1024.0 / 1024.0)
    } else {
        format!("{:.1} GB", f / 1024.0 / 1024.0 / 1024.0)
    }
}
