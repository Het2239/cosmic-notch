// Where the binary finds gtk4-layer-shell (not in Pop!_OS 24.04's repos).
// The .deb bundles it and sets COSMIC_NOTCH_RPATH to a path next to the
// binary; a dev build uses the copy built into ~/.local (plan.md 7.1).
fn main() {
    println!("cargo:rerun-if-env-changed=HOME");
    println!("cargo:rerun-if-env-changed=COSMIC_NOTCH_RPATH");
    let rpath = match std::env::var("COSMIC_NOTCH_RPATH") {
        Ok(p) => p,
        Err(_) => match std::env::var("HOME") {
            Ok(home) => format!("{home}/.local/lib/x86_64-linux-gnu"),
            Err(_) => return,
        },
    };
    println!("cargo:rustc-link-arg=-Wl,-rpath,{rpath}");
}
