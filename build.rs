// Dev setup only: gtk4-layer-shell lives in ~/.local, so embed its library
// path (rpath) in the binary so it runs without LD_LIBRARY_PATH.
// The .deb in phase 7 will ship the library properly instead.
fn main() {
    println!("cargo:rerun-if-env-changed=HOME");
    if let Ok(home) = std::env::var("HOME") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{home}/.local/lib/x86_64-linux-gnu");
    }
}
