//! cosmic-notch: a Dynamic Island-style notch for Pop!_OS COSMIC.
//! See plan.md for the full design; this is phase 1, the notch shell.

mod apps;
mod audio;
mod camera;
mod capture;
mod config;
mod dbus;
mod finance;
mod focus;
mod gemini;
mod google;
mod localsend;
mod lyrics;
mod media;
mod notify;
mod quicklog;
mod restart;
mod runtime;
mod schedule;
mod secrets;
mod shelf;
mod sysmon;
mod system;
mod tools;
mod ui;
mod weather;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

thread_local! {
    /// Keeps the notch alive for the life of the app.
    static NOTCH: RefCell<Option<Rc<ui::notch::Notch>>> = const { RefCell::new(None) };
}

const USAGE: &str = "usage: cosmic-notch [toggle | quit | restart | ai | voice | clipboard | apps | screenshot | record | restore-panel | google-login | google-logout]
  (no command)  start the notch
  toggle        open or close the notch
  quit          close the running notch (scripts/autostart.sh restart uses it)
  restart       restart the running notch (also in Control, on the notch settings page)
  ai            open the AI tab, ready to type (`gemini` works too)
  voice         start talking to the AI; run again to stop
  clipboard     open the clipboard history, ready to search (try Super+V)
  apps          open the app launcher and window switcher, ready to type (try Super+Space)
  screenshot    take a screenshot: an area, a window or the screen
  record        start recording the screen; run again to stop
  restore-panel bring COSMIC's top panel back (also set hide_cosmic_panel = false)
  google-login [--client client_secret.json]
                sign in to Google for the Calendar and Mail tabs (see plan.md 7.3)
  google-logout forget the Google sign-in
Bind `ai`, `voice`, `clipboard`, `apps`, `screenshot` and `record` to keyboard shortcuts in COSMIC Settings.";

fn main() -> glib::ExitCode {
    // Works without a running notch: the way back if anything goes wrong.
    if std::env::args().nth(1).as_deref() == Some("restore-panel") {
        return match system::panel::restore() {
            Ok(true) => {
                println!("COSMIC's top panel is back. Set hide_cosmic_panel = false in ~/.config/cosmic-notch/config.toml to keep it.");
                glib::ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("COSMIC's top panel is already on.");
                glib::ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                glib::ExitCode::FAILURE
            }
        };
    }
    // Sign-in runs in the terminal too, without a notch.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(String::as_str) {
        Some("google-login") => {
            if let Ok(c) = crate::config::load() {
                google::set_drive_enabled(c.google.drive);
            }
            let client = argv.iter().position(|a| a == "--client").and_then(|i| argv.get(i + 1));
            return match google::login_cli(client.map(String::as_str)) {
                Ok(()) => glib::ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    glib::ExitCode::FAILURE
                }
            };
        }
        Some("google-logout") => {
            return match google::logout_cli() {
                Ok(()) => {
                    println!("Signed out of Google.");
                    glib::ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    glib::ExitCode::FAILURE
                }
            };
        }
        _ => {}
    }
    ui::look::load_font(); // before GTK first lays out text
    // COSMIC_NOTCH_APP_ID lets a dev build run beside an installed one.
    let app_id = std::env::var("COSMIC_NOTCH_APP_ID").unwrap_or_else(|_| "org.cosmicnotch.Notch".into());
    // A second `cosmic-notch …` hands its command to the running notch
    // over D-Bus (GApplication does this), then exits.
    let app = gtk::Application::builder()
        .application_id(app_id)
        .flags(gtk::gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_command_line(|app, cmdline| {
        let args: Vec<String> = cmdline.arguments().iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        if args.first().map(String::as_str) == Some("quit") {
            // Ends the running notch; with none running, this process just exits.
            app.quit();
            return glib::ExitCode::SUCCESS;
        }
        if args.first().map(String::as_str) == Some("restart") {
            // Restarts the running notch; with none running, this one starts.
            if NOTCH.with(|n| n.borrow().is_some()) {
                restart::request(app);
                return glib::ExitCode::SUCCESS;
            }
        }
        let notch = NOTCH.with(|n| {
            if n.borrow().is_none() {
                n.replace(Some(ui::notch::Notch::new(app)));
            }
            n.borrow().clone().expect("notch")
        });
        match args.first().map(String::as_str) {
            None | Some("restart") => {}
            Some("toggle") => notch.toggle(),
            Some("ai" | "gemini") => notch.open_gemini(),
            Some("voice") => notch.voice(),
            Some("clipboard") => notch.open_clipboard(),
            Some("apps") => notch.open_apps(),
            Some("screenshot") => notch.capture(crate::capture::Command::Screenshot { interactive: true }),
            Some("record") => notch.capture(crate::capture::Command::ToggleRecording),
            Some("-h" | "--help" | "help") => {
                cmdline.print_literal(&format!("{USAGE}\n"));
            }
            Some(other) => {
                cmdline.printerr_literal(&format!("unknown command {other:?}\n{USAGE}\n"));
                return glib::ExitCode::FAILURE;
            }
        }
        glib::ExitCode::SUCCESS
    });
    // Ctrl+C or a kill quits normally, so shutdown below still runs.
    let (quit_tx, quit_rx) = async_channel::bounded::<()>(1);
    runtime::handle().spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut int), Ok(mut term)) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate())) else { return };
        tokio::select! {
            _ = int.recv() => {}
            _ = term.recv() => {}
        }
        let _ = quit_tx.send(()).await;
    });
    let quitting = app.clone();
    glib::spawn_future_local(async move {
        if quit_rx.recv().await.is_ok() {
            quitting.quit();
        }
    });
    app.connect_shutdown(|_| {
        NOTCH.with(|n| {
            if let Some(n) = n.borrow().as_ref() {
                n.shutdown();
            }
        });
    });
    restart::exit_code(app.run())
}
