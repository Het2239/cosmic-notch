//! Quick log (plan.md 11.2): one-line notes with the time, in a Markdown
//! file per day (`~/Documents/Notch log/2026-12-19.md` by default).

use std::io::Write;
use std::path::PathBuf;

use gtk::glib;

/// The log folder: `[log] folder`, else Documents/Notch log.
pub fn folder(configured: &str) -> PathBuf {
    let c = configured.trim();
    if !c.is_empty() {
        return match c.strip_prefix("~/") {
            Some(rest) => glib::home_dir().join(rest),
            None => PathBuf::from(c),
        };
    }
    glib::user_special_dir(glib::UserDirectory::Documents).unwrap_or_else(|| glib::home_dir().join("Documents")).join("Notch log")
}

fn today_file(dir: &std::path::Path) -> Option<PathBuf> {
    let day = glib::DateTime::now_local().ok()?.format("%F").ok()?;
    Some(dir.join(format!("{day}.md")))
}

/// Adds "- 14:05 text" to today's file; returns the time written.
pub fn add(dir: &std::path::Path, text: &str) -> Result<String, String> {
    let text = text.trim().replace('\n', " ");
    if text.is_empty() {
        return Err("nothing to log".into());
    }
    let now = glib::DateTime::now_local().map_err(|e| e.to_string())?;
    let time = now.format("%H:%M").map_err(|e| e.to_string())?.to_string();
    let path = today_file(dir).ok_or("no date")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let new = !path.exists();
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if new {
        let title = now.format("%A %-d %B %Y").map(|s| s.to_string()).unwrap_or_default();
        writeln!(f, "# {title}\n").map_err(|e| e.to_string())?;
    }
    writeln!(f, "- {time} {text}").map_err(|e| e.to_string())?;
    Ok(time)
}

/// Today's entries, oldest first: (time, text).
pub fn today(dir: &std::path::Path) -> Vec<(String, String)> {
    let Some(path) = today_file(dir) else { return Vec::new() };
    std::fs::read_to_string(path).map(|s| parse(&s)).unwrap_or_default()
}

fn parse(s: &str) -> Vec<(String, String)> {
    s.lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("- ")?;
            let (time, text) = rest.split_once(' ')?;
            let ok = time.len() == 5 && time.as_bytes()[2] == b':';
            ok.then(|| (time.to_owned(), text.trim().to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_reads() {
        let dir = std::env::temp_dir().join(format!("notch-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        add(&dir, "ate lunch").unwrap();
        add(&dir, "idea:\nsecond line").unwrap();
        let t = today(&dir);
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].1, "idea: second line");
        assert!(add(&dir, "  ").is_err());
        assert_eq!(parse("# Title\n\n- 09:05 x y\n- not a time\n"), vec![("09:05".to_owned(), "x y".to_owned())]);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(folder("~/notes").ends_with("notes"));
    }
}
