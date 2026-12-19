//! The "mac" look (plan.md 11.9): an icon theme of the notch's own, an
//! SF-like font, macOS's system blue and extra CSS. All of it applies to
//! the notch's process only; nothing is installed for the rest of the
//! desktop. `[notch] look = "cosmic"` keeps COSMIC's icons and accent.
//!
//! Icons: Phosphor (MIT), saved under the freedesktop names the code uses,
//! in a theme that inherits from the desktop's, so app icons still come
//! from there. Font: Inter (SIL OFL), added to fontconfig for this process.

use std::ffi::CString;
use std::path::PathBuf;

use gtk::{gdk, glib};

use super::icon_set::ICONS;

/// macOS's system blue (dark mode).
pub const MAC_BLUE: gdk::RGBA = gdk::RGBA::new(0.039, 0.518, 1.0, 1.0);
const THEME: &str = "CosmicNotch";
const FONT: &[u8] = include_bytes!("../../assets/fonts/InterVariable.ttf");

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcConfigAppFontAddFile(config: *mut std::ffi::c_void, file: *const std::ffi::c_char) -> std::ffi::c_int;
}

fn cache() -> PathBuf {
    glib::user_cache_dir().join("cosmic-notch")
}

/// Makes Inter available to this process. Call before the first text is drawn.
pub fn load_font() {
    let dir = cache().join("fonts");
    let path = dir.join("InterVariable.ttf");
    let fresh = std::fs::metadata(&path).is_ok_and(|m| m.len() == FONT.len() as u64);
    if !fresh && (std::fs::create_dir_all(&dir).is_err() || std::fs::write(&path, FONT).is_err()) {
        eprintln!("[cosmic-notch] can't write the font to {}", dir.display());
        return;
    }
    let Ok(c) = CString::new(path.to_string_lossy().as_bytes()) else { return };
    // SAFETY: a valid C path; a null config means "the current one".
    if unsafe { FcConfigAppFontAddFile(std::ptr::null_mut(), c.as_ptr()) } == 0 {
        eprintln!("[cosmic-notch] fontconfig didn't take {}", path.display());
    }
}

/// Switches the notch's icons: ours (`mac`) or the desktop's.
pub fn set_icons(display: &gdk::Display, mac: bool) {
    // The display's icon theme follows this (per-process) setting.
    let settings = gtk::Settings::for_display(display);
    let current = settings.gtk_icon_theme_name().map(|s| s.to_string()).unwrap_or_default();
    if !mac {
        if current == THEME {
            let desktop = DESKTOP_THEME.with(|d| d.borrow().clone()).unwrap_or_else(|| "Cosmic".into());
            settings.set_gtk_icon_theme_name(Some(&desktop));
        }
        return;
    }
    if current == THEME {
        return;
    }
    DESKTOP_THEME.with(|d| d.replace(Some(current.clone())));
    let theme = gtk::IconTheme::for_display(display);
    let root = cache().join("icons");
    let dir = root.join(THEME);
    let actions = dir.join("scalable").join("actions");
    if let Err(e) = std::fs::create_dir_all(&actions) {
        eprintln!("[cosmic-notch] icons: {e}");
        return;
    }
    let index = format!(
        "[Icon Theme]\nName={THEME}\nComment=cosmic-notch's own icons (Phosphor, MIT)\nInherits={current},Adwaita,hicolor\nDirectories=scalable/actions\n\n\
         [scalable/actions]\nSize=16\nMinSize=8\nMaxSize=512\nType=Scalable\nContext=Actions\n"
    );
    let _ = std::fs::write(dir.join("index.theme"), index);
    for (name, svg) in ICONS {
        let p = actions.join(format!("{name}.svg"));
        if std::fs::read_to_string(&p).ok().as_deref() != Some(*svg) {
            let _ = std::fs::write(&p, svg);
        }
    }
    let root = root.to_string_lossy().into_owned();
    if !theme.search_path().iter().any(|p| p.to_string_lossy() == root) {
        theme.add_search_path(&root);
    }
    settings.set_gtk_icon_theme_name(Some(THEME));
}

thread_local! {
    /// The desktop's icon theme, put back for the cosmic look.
    static DESKTOP_THEME: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// CSS laid over the base styles for the mac look: Inter at macOS's
/// weights, a segmented tab bar, Control-Center tiles, softer controls.
pub fn css(accent: &str) -> String {
    format!(
        r#"
.notch-surface, .notch-surface label, .notch-surface entry, .notch-surface button {{
  font-family: "Inter Variable", "Inter", "Cantarell", sans-serif;
  font-feature-settings: "cv11", "ss03";
}}
.notch-idle label {{ font-weight: 600; letter-spacing: -0.1px; }}
.notch-expanded {{ letter-spacing: -0.15px; }}

/* Tabs: one segmented control. */
.notch-tabs {{ background: rgba(255,255,255,0.07); border-radius: 10px; padding: 2px; }}
.notch-tabs button {{ border-radius: 8px; padding: 3px 11px; font-weight: 550; font-size: 12.5px; color: rgba(255,255,255,0.62); }}
.notch-tabs button:hover {{ background: rgba(255,255,255,0.06); color: #fff; }}
.notch-tabs button:checked {{
  color: #fff; background: rgba(255,255,255,0.20);
  box-shadow: 0 1px 2px rgba(0,0,0,0.25), inset 0 0.5px 0 rgba(255,255,255,0.18);
}}

/* Headings and text at macOS weights. */
.cc-title, .home-day, .notch-title, .gc-title {{ font-weight: 650; letter-spacing: -0.3px; }}
.cc-time {{ font-weight: 600; letter-spacing: -0.4px; }}
.notch-greeting {{ font-weight: 650; letter-spacing: -0.6px; }}
.ly-line {{ font-weight: 700; letter-spacing: -0.3px; }}
.gc-day {{ font-weight: 600; letter-spacing: 0.2px; }}
.focus-time {{ font-weight: 300; letter-spacing: -2px; }}

/* Control Center: frosted tiles, blue when on. */
.cc-tile, .cc-square, .cc-power {{
  background: rgba(255,255,255,0.09); border-radius: 18px;
  box-shadow: inset 0 0.5px 0 rgba(255,255,255,0.14);
}}
.cc-tile.on {{ background: rgba(255,255,255,0.14); }}
.cc-circle {{ background: rgba(255,255,255,0.16); }}
.cc-tile.on .cc-circle {{ background: {accent}; color: #fff; }}
.cc-tile-title {{ font-weight: 600; font-size: 13px; }}
.cc-tile-sub {{ font-size: 11.5px; color: rgba(255,255,255,0.55); }}
vslider {{ border-radius: 18px; }}

/* Fields, buttons, rows. */
.notch-entry {{ border-radius: 9px; background: rgba(255,255,255,0.08); box-shadow: inset 0 0.5px 0 rgba(255,255,255,0.10); }}
.notch-entry:focus-within {{
  background-image: none; background-color: rgba(255,255,255,0.10);
  border: 1px solid alpha({accent}, 0.9); box-shadow: 0 0 0 3px alpha({accent}, 0.30);
}}
.notch-pill-button, .notch-chip {{ border-radius: 8px; font-weight: 550; }}
.gc-row, .notch-row {{ border-radius: 9px; }}
.gc-row.now {{ background: rgba(255,255,255,0.08); }}
.notch-list {{ border-radius: 12px; background: rgba(255,255,255,0.05); }}
.notch-icon-button {{ color: rgba(255,255,255,0.7); border-radius: 7px; }}
.notch-icon-button:hover {{ background: rgba(255,255,255,0.10); }}

/* Music: white controls, like Apple's. */
.notch-play {{ background: transparent; color: #fff; min-width: 46px; min-height: 46px; }}
.notch-play image {{ -gtk-icon-size: 26px; }}
.notch-play:hover {{ background: rgba(255,255,255,0.10); }}
.notch-control image {{ -gtk-icon-size: 19px; }}

/* Peeks: an accent icon, crisp text. */
.notch-peek-icon {{ color: #fff; }}
"#
    )
}
