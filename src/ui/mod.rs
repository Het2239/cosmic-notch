pub mod anim;
pub mod icons;
pub mod markdown;
pub mod notch;
pub mod shape;
pub mod theme;
pub mod views;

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
