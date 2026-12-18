//! Do Not Disturb: COSMIC keeps it in its notifications config, one file
//! holding `true` or `false`. COSMIC's notification daemon watches the file.

use std::path::PathBuf;

use gtk::glib;

pub fn path() -> PathBuf {
    glib::user_config_dir().join("cosmic/com.system76.CosmicNotifications/v1/do_not_disturb")
}

pub fn read() -> bool {
    std::fs::read_to_string(path()).map(|s| s.trim() == "true").unwrap_or(false)
}

pub fn write(on: bool) -> std::io::Result<()> {
    let path = path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, if on { "true" } else { "false" })
}
