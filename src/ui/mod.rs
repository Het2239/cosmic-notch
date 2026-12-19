pub mod anim;
pub mod blur;
pub mod icon_set;
pub mod look;
pub mod icons;
pub mod markdown;
pub mod notch;
pub mod shape;
pub mod theme;
pub mod views;

/// For `pre_exec` on helpers the notch owns (`pactl subscribe`, GStreamer):
/// the kernel sends them SIGTERM when the notch exits, even if it crashes,
/// so none is left running on its own (holding the camera, say).
pub fn die_with_notch() -> std::io::Result<()> {
    // SAFETY: prctl is async-signal-safe; it only sets a flag on this process.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Starts a program without waiting for it; a thread reaps it when it exits.
pub fn launch(argv: &[&str]) {
    let Some((prog, args)) = argv.split_first() else { return };
    match std::process::Command::new(prog).args(args).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => eprintln!("[cosmic-notch] {prog}: {e}"),
    }
}
