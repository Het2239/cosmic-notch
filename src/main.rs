//! cosmic-notch: a Dynamic Island-style notch for Pop!_OS COSMIC.
//! See plan.md for the full design; this is phase 1, the notch shell.

mod config;
mod lyrics;
mod media;
mod runtime;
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
    // COSMIC_NOTCH_APP_ID lets a dev build run beside an installed one.
    let app_id = std::env::var("COSMIC_NOTCH_APP_ID").unwrap_or_else(|_| "org.cosmicnotch.Notch".into());
    let app = gtk::Application::builder().application_id(app_id).build();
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
