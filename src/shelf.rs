//! The file shelf (plan.md 11.3): files dropped on the notch, kept for
//! later. Only their paths are stored, in the data dir's `shelf.json`;
//! files that have gone missing are dropped when it loads.

use std::path::{Path, PathBuf};

/// Most files kept; the oldest go first.
pub const MAX: usize = 40;

fn path() -> PathBuf {
    gtk::glib::user_data_dir().join("cosmic-notch").join("shelf.json")
}

/// The saved shelf, newest first, without files that no longer exist.
pub fn load() -> Vec<PathBuf> {
    let list: Vec<PathBuf> = std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    list.into_iter().filter(|p| p.exists()).collect()
}

pub fn save(list: &[PathBuf]) {
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_vec_pretty(list) {
        Ok(b) => {
            if let Err(e) = std::fs::write(&p, b) {
                eprintln!("[cosmic-notch] {}: {e}", p.display());
            }
        }
        Err(e) => eprintln!("[cosmic-notch] shelf: {e}"),
    }
}

/// Puts `new` at the top of `list` (moving ones already there), keeping at most `MAX`.
pub fn add(list: &mut Vec<PathBuf>, new: impl IntoIterator<Item = PathBuf>) {
    for p in new {
        list.retain(|x| *x != p);
        list.insert(0, p);
    }
    list.truncate(MAX);
}

/// "2.4 MB", "830 KB", "12 bytes"; a folder gives "Folder".
pub fn size_text(p: &Path) -> String {
    let Ok(m) = std::fs::metadata(p) else { return "Missing".into() };
    if m.is_dir() {
        return "Folder".into();
    }
    let b = m.len() as f64;
    if b < 1024.0 {
        format!("{} bytes", m.len())
    } else if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else {
        format!("{:.1} GB", b / 1024.0 / 1024.0 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_moves_repeats_to_top_and_caps() {
        let mut l = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        add(&mut l, [PathBuf::from("/b"), PathBuf::from("/c")]);
        assert_eq!(l, vec![PathBuf::from("/c"), PathBuf::from("/b"), PathBuf::from("/a")]);
        add(&mut l, (0..100).map(|i| PathBuf::from(format!("/x{i}"))));
        assert_eq!(l.len(), MAX);
        assert_eq!(l[0], PathBuf::from("/x99"));
    }

    #[test]
    fn sizes() {
        let dir = std::env::temp_dir();
        assert_eq!(size_text(&dir), "Folder");
        assert_eq!(size_text(Path::new("/no/such/file")), "Missing");
    }
}
