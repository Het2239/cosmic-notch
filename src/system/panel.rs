//! Hides and restores COSMIC's top panel (plan.md 2.6, phase 5d).
//!
//! COSMIC lists its panels in `com.system76.CosmicPanel/v1/entries`
//! (`["Panel", "Dock"]` by default) and adds or removes them live when the
//! list changes. Hiding takes "Panel" out of the list after saving the old
//! file in `~/.local/state/cosmic-notch/`; restoring writes it back.

use std::path::PathBuf;

use gtk::glib;

const PANEL: &str = "Panel";
const DEFAULTS: &str = "/usr/share/cosmic/com.system76.CosmicPanel/v1/entries";

fn entries_path() -> PathBuf {
    glib::user_config_dir().join("cosmic/com.system76.CosmicPanel/v1/entries")
}

fn backup_path() -> PathBuf {
    glib::user_state_dir().join("cosmic-notch/cosmic-panel-entries")
}

/// The current list, from the user's file or COSMIC's defaults.
fn read_entries() -> Result<String, String> {
    std::fs::read_to_string(entries_path())
        .or_else(|_| std::fs::read_to_string(DEFAULTS))
        .map_err(|e| format!("COSMIC panel list: {e}"))
}

/// The quoted names in a RON list of strings.
fn names(ron: &str) -> Vec<String> {
    ron.split('"').skip(1).step_by(2).map(str::to_owned).collect()
}

fn format(names: &[String]) -> String {
    if names.is_empty() {
        return "[]".into();
    }
    let mut out = String::from("[\n");
    for n in names {
        out.push_str(&format!("    \"{n}\",\n"));
    }
    out.push(']');
    out
}

/// COSMIC's top panel is on.
pub fn is_on() -> bool {
    read_entries().is_ok_and(|s| names(&s).iter().any(|n| n == PANEL))
}

/// Writes through a temporary file, so COSMIC never reads half a list.
fn write_entries(text: &str) -> Result<(), String> {
    let path = entries_path();
    let fail = |e: std::io::Error| format!("COSMIC panel list: {e}");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let tmp = path.with_extension("cosmic-notch.tmp");
    std::fs::write(&tmp, text).map_err(fail)?;
    std::fs::rename(&tmp, &path).map_err(fail)
}

/// Takes COSMIC's top panel away (the dock and other panels stay).
/// Returns false if it was already off.
pub fn hide() -> Result<bool, String> {
    let current = read_entries()?;
    let list = names(&current);
    if !list.iter().any(|n| n == PANEL) {
        return Ok(false);
    }
    // Keep the first backup: it holds the user's own setting.
    let backup = backup_path();
    if !backup.exists() {
        if let Some(dir) = backup.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("backup: {e}"))?;
        }
        std::fs::write(&backup, &current).map_err(|e| format!("backup: {e}"))?;
    }
    let rest: Vec<String> = list.into_iter().filter(|n| n != PANEL).collect();
    write_entries(&format(&rest))?;
    Ok(true)
}

/// Brings COSMIC's top panel back: the saved list if there is one,
/// otherwise the current list plus the panel. Returns false if it was
/// already on and nothing was saved.
pub fn restore() -> Result<bool, String> {
    let backup = backup_path();
    let saved = std::fs::read_to_string(&backup).ok();
    match saved {
        // The saved list, unless it never had the panel (then just add it).
        Some(text) if names(&text).iter().any(|n| n == PANEL) => write_entries(&text)?,
        _ if is_on() => {
            let _ = std::fs::remove_file(&backup);
            return Ok(false);
        }
        _ => {
            let mut list = names(&read_entries().unwrap_or_default());
            list.insert(0, PANEL.to_owned());
            write_entries(&format(&list))?;
        }
    }
    let _ = std::fs::remove_file(&backup);
    Ok(true)
}

/// A backup exists: the notch hid the panel and hasn't put it back.
pub fn hidden_by_us() -> bool {
    backup_path().exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_lists() {
        assert_eq!(names("[\n    \"Panel\",\n    \"Dock\",\n]"), ["Panel", "Dock"]);
        assert_eq!(names("[\"Panel\",\"Dock\"]"), ["Panel", "Dock"]);
        assert!(names("[]").is_empty());
        assert_eq!(format(&[]), "[]");
        assert_eq!(format(&["Dock".to_owned()]), "[\n    \"Dock\",\n]");
        assert_eq!(names(&format(&["Panel".into(), "Dock".into()])), ["Panel", "Dock"]);
    }
}
