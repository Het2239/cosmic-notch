//! Restarting the notch: the Control tab's "Restart notch" button and
//! `cosmic-notch restart`.
//!
//! Under the session launcher (scripts/cosmic-notch-session) the notch
//! quits with [`LAUNCHER_RESTART`] and the launcher starts it again at once.
//! Started any other way (by hand, from a terminal) it leaves a small
//! helper behind that waits for this process to end, then starts the
//! binary again, so a rebuilt binary is picked up too.

use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicBool, Ordering};

/// The exit code the launcher reads as "start me again now".
pub const LAUNCHER_RESTART: u8 = 75;

static REQUESTED: AtomicBool = AtomicBool::new(false);

/// The launcher exports its PID as COSMIC_NOTCH_LAUNCHER. Checking it is our
/// parent means a notch started from an app the notch launched (which
/// inherits the variable) doesn't think a launcher is watching it.
fn under_launcher() -> bool {
    let Some(pid) = std::env::var("COSMIC_NOTCH_LAUNCHER").ok().and_then(|v| v.parse::<i32>().ok()) else {
        return false;
    };
    // SAFETY: getppid has no preconditions.
    pid == unsafe { libc::getppid() }
}

/// The running binary's path; after a rebuild /proc says "… (deleted)".
fn exe() -> Option<std::path::PathBuf> {
    let p = std::env::current_exe().ok()?;
    let s = p.to_string_lossy();
    Some(match s.strip_suffix(" (deleted)") {
        Some(t) => t.into(),
        None => p,
    })
}

/// Quits the notch so that it starts again.
pub fn request(app: &gtk::Application) {
    use gtk::prelude::*;
    if REQUESTED.swap(true, Ordering::SeqCst) {
        return;
    }
    if !under_launcher()
        && let Err(e) = spawn_relauncher()
    {
        eprintln!("cosmic-notch: can't restart: {e}");
        REQUESTED.store(false, Ordering::SeqCst);
        return;
    }
    app.quit();
}

/// Starts `sh` in its own session (so it outlives us and isn't killed with
/// our helpers): it waits up to 10 s for this PID to go, then runs the notch.
fn spawn_relauncher() -> std::io::Result<()> {
    let exe = exe().ok_or_else(|| std::io::Error::other("no path to the running binary"))?;
    let pid = std::process::id().to_string();
    let mut cmd = std::process::Command::new("sh");
    cmd.args([
        "-c",
        r#"i=0; while kill -0 "$1" 2>/dev/null && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done; exec "$2""#,
        "sh",
    ])
    .arg(&pid)
    .arg(&exe)
    .stdin(std::process::Stdio::null());
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    // Not waited for: once we exit, init reaps it.
    cmd.spawn().map(|_| ())
}

/// What main returns once the app has stopped.
pub fn exit_code(code: gtk::glib::ExitCode) -> gtk::glib::ExitCode {
    if REQUESTED.load(Ordering::SeqCst) && under_launcher() {
        gtk::glib::ExitCode::new(LAUNCHER_RESTART)
    } else {
        code
    }
}
