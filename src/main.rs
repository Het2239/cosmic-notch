//! cosmic-notch: a Dynamic Island-style notch for Pop!_OS COSMIC.
//! See plan.md for the full design; this is phase 1, the notch shell.

mod config;
mod ui;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

thread_local! {
    /// Keeps the notch alive for the life of the app.
    static NOTCH: RefCell<Option<Rc<ui::notch::Notch>>> = const { RefCell::new(None) };
}

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.cosmicnotch.Notch")
        .build();
    app.connect_activate(|app| {
        // A second launch just activates the running instance.
        NOTCH.with(|n| {
            if n.borrow().is_none() {
                n.replace(Some(ui::notch::Notch::new(app)));
            }
        });
    });
    app.run_with_args::<&str>(&[])
}
