//! Installed apps for the launcher (plan.md 11.7): what's installed (GIO
//! reads the `.desktop` files, Flatpak's included), searching it, and how
//! often each app was opened from the notch, kept in the data dir's
//! `apps.json` so the ones you use come first.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use gtk::gio;
use gtk::gio::prelude::*;
use gio_unix::DesktopAppInfo;
use serde::{Deserialize, Serialize};

/// Searchable text of one app.
#[derive(Debug, Clone, PartialEq)]
pub struct Meta {
    /// The `.desktop` id, e.g. `firefox.desktop`.
    pub id: String,
    pub name: String,
    pub generic: String,
    pub keywords: Vec<String>,
    /// The program's file name, e.g. `code` for VS Code.
    pub exec: String,
}

impl Meta {
    fn of(info: &gio::AppInfo) -> Option<Meta> {
        let id = info.id()?.to_string();
        let desktop = info.downcast_ref::<DesktopAppInfo>();
        Some(Meta {
            id,
            name: info.display_name().to_string(),
            generic: desktop.and_then(|d| d.generic_name()).map(|g| g.to_string()).unwrap_or_default(),
            keywords: desktop.map(|d| d.keywords().iter().map(|k| k.to_string()).collect()).unwrap_or_default(),
            exec: info
                .executable()
                .and_then(|e| e.file_name().map(|f| f.to_owned()))
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
    }

    /// How well it matches `q` (lowercase, non-empty): 0 is best, `None` is no match.
    pub fn rank(&self, q: &str) -> Option<u8> {
        let name = self.name.to_lowercase();
        let words = |s: &str| s.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q));
        if name == q {
            Some(0)
        } else if name.starts_with(q) {
            Some(1)
        } else if words(&name) {
            Some(2)
        } else if self.exec.to_lowercase().starts_with(q) || self.id.to_lowercase().starts_with(q) {
            Some(3)
        } else if name.contains(q) || words(&self.generic.to_lowercase()) {
            Some(4)
        } else if self.keywords.iter().any(|k| k.to_lowercase().starts_with(q)) {
            Some(5)
        } else {
            None
        }
    }
}

/// Apps that belong in a launcher (not hidden, not `NoDisplay`).
pub fn installed() -> Vec<gio::AppInfo> {
    let mut list: Vec<gio::AppInfo> = gio::AppInfo::all().into_iter().filter(|a| a.should_show()).collect();
    list.sort_by_cached_key(|a| a.display_name().to_lowercase());
    list.dedup_by(|a, b| a.id() == b.id());
    list
}

/// `apps` in launcher order: matches for `query`, best first, or with no
/// query the most used first and then the rest A–Z.
pub fn order(apps: &[gio::AppInfo], query: &str, usage: &Usage) -> Vec<gio::AppInfo> {
    let q = query.trim().to_lowercase();
    let mut scored: Vec<(u8, f64, &gio::AppInfo)> = apps
        .iter()
        .filter_map(|a| {
            let meta = Meta::of(a)?;
            let rank = if q.is_empty() { 0 } else { meta.rank(&q)? };
            Some((rank, usage.score(&meta.id), a))
        })
        .collect();
    // Within a rank, used more and lately first; then the list's A–Z order.
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    scored.into_iter().map(|(_, _, a)| a.clone()).collect()
}

/// Search for the AI tools (any thread): (id, name), best first.
pub fn search(query: &str, max: usize) -> Vec<(String, String)> {
    let usage = Usage::load();
    order(&installed(), query, &usage)
        .into_iter()
        .take(max)
        .filter_map(|a| Some((a.id()?.to_string(), a.display_name().to_string())))
        .collect()
}

/// Opens the app `id`; `context` (from the display) lets it take focus.
pub fn launch(id: &str, context: Option<&gio::AppLaunchContext>) -> Result<String, String> {
    let info = DesktopAppInfo::new(id).ok_or_else(|| format!("no app {id}"))?;
    info.launch(&[], context).map_err(|e| e.to_string())?;
    let mut usage = Usage::load();
    usage.bump(id);
    usage.save();
    Ok(info.display_name().to_string())
}

thread_local! {
    static BY_WINDOW: RefCell<HashMap<String, Option<DesktopAppInfo>>> = RefCell::default();
}

/// The app a window belongs to, from its Wayland app id (cached).
pub fn for_app_id(app_id: &str) -> Option<DesktopAppInfo> {
    if app_id.is_empty() {
        return None;
    }
    BY_WINDOW.with(|cache| {
        cache
            .borrow_mut()
            .entry(app_id.to_owned())
            .or_insert_with(|| {
                let lower = app_id.to_lowercase();
                DesktopAppInfo::new(&format!("{app_id}.desktop"))
                    .or_else(|| DesktopAppInfo::new(&format!("{lower}.desktop")))
                    .or_else(|| {
                        gio::AppInfo::all().into_iter().filter_map(|a| a.downcast::<DesktopAppInfo>().ok()).find(|d| {
                            d.startup_wm_class().is_some_and(|c| c.to_lowercase() == lower)
                                || d.id().is_some_and(|id| id.to_lowercase().trim_end_matches(".desktop").ends_with(&lower))
                        })
                    })
            })
            .clone()
    })
}

/// Whether a window with `app_id` belongs to the app `id` (`x.desktop`).
pub fn window_is_app(app_id: &str, id: &str) -> bool {
    let bare = id.trim_end_matches(".desktop");
    app_id.eq_ignore_ascii_case(bare) || for_app_id(app_id).and_then(|d| d.id()).is_some_and(|d| d == id)
}

// ---- usage -------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
struct Use {
    count: u32,
    /// Unix seconds.
    last: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage(HashMap<String, Use>);

fn usage_path() -> PathBuf {
    gtk::glib::user_data_dir().join("cosmic-notch").join("apps.json")
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Usage {
    pub fn load() -> Usage {
        std::fs::read(usage_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let p = usage_path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(b) = serde_json::to_vec(self)
            && let Err(e) = std::fs::write(&p, b)
        {
            eprintln!("[cosmic-notch] {}: {e}", p.display());
        }
    }

    pub fn bump(&mut self, id: &str) {
        let u = self.0.entry(id.to_owned()).or_default();
        u.count = u.count.saturating_add(1);
        u.last = now();
    }

    /// Opens, worth less the longer ago the last one was (halves every two weeks).
    pub fn score(&self, id: &str) -> f64 {
        self.score_at(id, now())
    }

    fn score_at(&self, id: &str, now: i64) -> f64 {
        self.0.get(id).map_or(0.0, |u| {
            let days = (now - u.last).max(0) as f64 / 86_400.0;
            f64::from(u.count) * 0.5f64.powf(days / 14.0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(name: &str, exec: &str, generic: &str, keywords: &[&str]) -> Meta {
        Meta {
            id: format!("{exec}.desktop"),
            name: name.into(),
            generic: generic.into(),
            keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
            exec: exec.into(),
        }
    }

    #[test]
    fn ranks_matches() {
        let code = meta("Visual Studio Code", "code", "Text Editor", &["vscode", "ide"]);
        assert_eq!(code.rank("visual studio code"), Some(0));
        assert_eq!(code.rank("vis"), Some(1));
        assert_eq!(code.rank("studio"), Some(2));
        assert_eq!(code.rank("code"), Some(2));
        assert_eq!(code.rank("edit"), Some(4));
        assert_eq!(code.rank("ide"), Some(5));
        assert_eq!(code.rank("gimp"), None);
        let term = meta("COSMIC Terminal", "cosmic-term", "Terminal", &["shell"]);
        assert_eq!(term.rank("cosmic-t"), Some(3));
        assert_eq!(term.rank("shell"), Some(5));
    }

    #[test]
    fn usage_fades() {
        let mut u = Usage::default();
        u.0.insert("a.desktop".into(), Use { count: 8, last: 0 });
        u.0.insert("b.desktop".into(), Use { count: 2, last: 28 * 86_400 });
        let now = 28 * 86_400;
        // 8 opens four weeks ago (= 2) tie with 2 opens today.
        assert!((u.score_at("a.desktop", now) - 2.0).abs() < 1e-9);
        assert!((u.score_at("b.desktop", now) - 2.0).abs() < 1e-9);
        assert_eq!(u.score_at("c.desktop", now), 0.0);
        u.bump("c.desktop");
        assert_eq!(u.0["c.desktop"].count, 1);
    }

    #[test]
    fn real_apps_load() {
        // Every Pop!_OS install has a few; this only reads `.desktop` files.
        let apps = installed();
        assert!(!apps.is_empty());
        let firsts = order(&apps, "", &Usage::default());
        assert_eq!(firsts.len(), apps.len());
    }
}
