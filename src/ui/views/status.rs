//! Small pieces of what COSMIC's top bar showed, now inside the notch:
//! workspace dots and status icons (network, Bluetooth, Do Not Disturb,
//! battery). The closed notch shows them to glance at; the Control tab's
//! dots can be clicked and scrolled.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::glib;
use tokio::sync::mpsc::UnboundedSender;

use crate::system::{Update, bluetooth, network, power, workspaces};
use crate::ui::icons::{battery_icon, network_look};
use crate::ui::launch;

pub struct WorkspaceDots {
    pub root: gtk::Box,
    /// Clicking and scrolling switch workspaces when set.
    cmd: Option<UnboundedSender<workspaces::Command>>,
    group: RefCell<Option<workspaces::Group>>,
}

impl WorkspaceDots {
    pub fn new(cmd: Option<UnboundedSender<workspaces::Command>>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        root.add_css_class("ws-dots");
        root.set_valign(gtk::Align::Center);
        let dots = Rc::new(Self { root, cmd, group: RefCell::new(None) });
        if dots.cmd.is_some() {
            dots.root.add_css_class("interactive");
            dots.root.set_tooltip_text(Some("Workspaces · click to switch, scroll to cycle"));
            let scroll = gtk::EventControllerScroll::new(
                gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
            );
            let weak = Rc::downgrade(&dots);
            scroll.connect_scroll(move |_, _, dy| {
                if let Some(d) = weak.upgrade()
                    && dy != 0.0
                {
                    d.step(if dy > 0.0 { 1 } else { -1 });
                }
                glib::Propagation::Stop
            });
            dots.root.add_controller(scroll);
        }
        dots
    }

    pub fn count(&self) -> usize {
        self.group.borrow().as_ref().map_or(0, |g| g.workspaces.len())
    }

    pub fn set(&self, group: Option<&workspaces::Group>) {
        if self.group.borrow().as_ref() == group {
            return;
        }
        self.group.replace(group.cloned());
        while let Some(c) = self.root.first_child() {
            self.root.remove(&c);
        }
        let Some(group) = group else { return };
        for w in &group.workspaces {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("ws-dot");
            dot.set_valign(gtk::Align::Center);
            if w.active {
                dot.add_css_class("active");
            }
            if w.urgent {
                dot.add_css_class("urgent");
            }
            if let Some(cmd) = &self.cmd {
                dot.set_tooltip_text(Some(&if w.active {
                    format!("Workspace {} · click for the overview", w.name)
                } else {
                    format!("Workspace {}", w.name)
                }));
                let click = gtk::GestureClick::new();
                let (key, active, cmd) = (w.key, w.active, cmd.clone());
                click.connect_released(move |g, _, _, _| {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    if active {
                        launch(&["cosmic-workspaces"]);
                    } else {
                        let _ = cmd.send(workspaces::Command::Activate(key));
                    }
                });
                dot.add_controller(click);
            }
            self.root.append(&dot);
        }
    }

    /// Moves to the next (`step` 1) or previous (-1) workspace.
    fn step(&self, step: i32) {
        let (Some(cmd), Some(group)) = (&self.cmd, &*self.group.borrow()) else { return };
        let list = &group.workspaces;
        let Some(i) = list.iter().position(|w| w.active) else { return };
        if let Some(w) = usize::try_from(i as i32 + step).ok().and_then(|j| list.get(j)) {
            let _ = cmd.send(workspaces::Command::Activate(w.key));
        }
    }
}

/// Network, Bluetooth (when on), Do Not Disturb (when on) and battery.
pub struct StatusIcons {
    pub root: gtk::Box,
    dnd: gtk::Image,
    net: gtk::Image,
    bt: gtk::Image,
    battery: gtk::Image,
    percent: gtk::Label,
    net_state: RefCell<network::State>,
    bt_state: RefCell<bluetooth::State>,
    power_state: RefCell<power::State>,
}

impl StatusIcons {
    pub fn new() -> Self {
        let dnd = gtk::Image::from_icon_name("notification-disabled-symbolic");
        let net = gtk::Image::new();
        let bt = gtk::Image::from_icon_name("bluetooth-active-symbolic");
        let battery = gtk::Image::new();
        let percent = gtk::Label::new(None);
        percent.add_css_class("notch-status-label");
        let pack = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        pack.append(&battery);
        pack.append(&percent);
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.add_css_class("notch-status");
        root.set_valign(gtk::Align::Center);
        root.append(&dnd);
        root.append(&net);
        root.append(&bt);
        root.append(&pack);
        let s = Self {
            root,
            dnd,
            net,
            bt,
            battery,
            percent,
            net_state: RefCell::default(),
            bt_state: RefCell::default(),
            power_state: RefCell::default(),
        };
        s.refresh();
        s
    }

    pub fn apply(&self, u: &Update) {
        match u {
            Update::Network(n) => {
                self.net_state.replace(n.clone());
            }
            Update::Bluetooth(b) => {
                self.bt_state.replace(b.clone());
            }
            Update::Power(p) => {
                self.power_state.replace(p.clone());
            }
            _ => return,
        }
        self.refresh();
    }

    pub fn set_dnd(&self, on: bool) {
        self.dnd.set_visible(on);
    }

    fn refresh(&self) {
        let (_, icon, _) = network_look(&self.net_state.borrow());
        self.net.set_icon_name(Some(&icon));
        self.bt.set_visible(self.bt_state.borrow().powered);
        match &self.power_state.borrow().battery {
            Some(b) => {
                self.battery.set_visible(true);
                self.percent.set_visible(true);
                self.battery.set_icon_name(Some(&battery_icon(b)));
                self.percent.set_label(&format!("{}%", b.percent.round()));
            }
            None => {
                self.battery.set_visible(false);
                self.percent.set_visible(false);
            }
        }
    }
}
