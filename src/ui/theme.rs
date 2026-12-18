//! Reads COSMIC's theme (dark/light mode, accent colour) and turns it into CSS.
//!
//! COSMIC stores each setting as a RON file. User overrides live in
//! `~/.config/cosmic/<component>/v1/<key>`, defaults in
//! `/usr/share/cosmic/<component>/v1/<key>`.

use std::path::PathBuf;

use gtk::{gdk, glib};

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub is_dark: bool,
    pub accent: gdk::RGBA,
    /// From COSMIC's clock applet: 24-hour time.
    pub military_time: bool,
}

const MODE: &str = "com.system76.CosmicTheme.Mode";
const DARK: &str = "com.system76.CosmicTheme.Dark";
const LIGHT: &str = "com.system76.CosmicTheme.Light";
const CLOCK: &str = "com.system76.CosmicAppletTime";

/// COSMIC's default accent, used if nothing can be read.
const FALLBACK_ACCENT: gdk::RGBA = gdk::RGBA::new(0.388, 0.816, 0.875, 1.0);

pub fn load() -> Theme {
    let is_dark = read(MODE, "is_dark").is_none_or(|s| s.trim() == "true");
    let accent = read(if is_dark { DARK } else { LIGHT }, "accent")
        .and_then(|s| parse_first_rgb(&s))
        .unwrap_or(FALLBACK_ACCENT);
    let military_time = read(CLOCK, "military_time").is_some_and(|s| s.trim() == "true");
    Theme { is_dark, accent, military_time }
}

/// Folders to watch for theme changes (user overrides only; the system
/// defaults don't change while running).
pub fn watch_dirs() -> Vec<PathBuf> {
    [MODE, DARK, LIGHT, CLOCK]
        .iter()
        .map(|c| user_dir(c))
        .collect()
}

fn user_dir(component: &str) -> PathBuf {
    glib::user_config_dir().join("cosmic").join(component).join("v1")
}

fn read(component: &str, key: &str) -> Option<String> {
    std::fs::read_to_string(user_dir(component).join(key))
        .or_else(|_| {
            std::fs::read_to_string(
                PathBuf::from("/usr/share/cosmic").join(component).join("v1").join(key),
            )
        })
        .ok()
}

/// Takes the first `red: …, green: …, blue: …` triple in a RON value.
/// For `accent` that is `base`, the accent colour itself.
fn parse_first_rgb(ron: &str) -> Option<gdk::RGBA> {
    let num = |name: &str| -> Option<f32> {
        let start = ron.find(&format!("{name}:"))? + name.len() + 1;
        let rest = ron[start..].trim_start();
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))?;
        rest[..end].parse().ok()
    };
    Some(gdk::RGBA::new(num("red")?, num("green")?, num("blue")?, 1.0))
}

pub fn hex(c: &gdk::RGBA) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c.red()), b(c.green()), b(c.blue()))
}

/// The notch is always dark (black or an accent gradient), so text is light
/// whatever COSMIC's mode; the accent marks the active tab.
pub fn css(theme: &Theme) -> String {
    let accent = hex(&theme.accent);
    format!(
        r#"
window.notch-surface {{ background: transparent; }}

.notch-idle label {{
  color: rgba(255,255,255,0.92);
  font-size: 13px;
  font-weight: 600;
  font-feature-settings: "tnum";
}}

.notch-expanded {{ color: rgba(255,255,255,0.92); }}
.notch-tabs {{ padding: 2px; }}
.notch-tabs button {{
  background: transparent;
  border: none;
  box-shadow: none;
  color: rgba(255,255,255,0.6);
  border-radius: 999px;
  padding: 4px 14px;
  font-weight: 600;
  min-height: 0;
}}
.notch-tabs button:hover {{ color: rgba(255,255,255,0.9); background: rgba(255,255,255,0.06); }}
.notch-tabs button:checked {{ color: {accent}; background: alpha({accent}, 0.14); }}
.notch-placeholder {{ color: rgba(255,255,255,0.45); }}

/* Media */
.notch-thumb {{ border-radius: 6px; }}
.notch-cover {{ border-radius: 12px; }}
.notch-title {{ font-size: 16px; font-weight: 700; color: #fff; }}
.notch-artist {{ font-size: 13px; color: rgba(255,255,255,0.6); }}
.notch-time {{ font-size: 11px; color: rgba(255,255,255,0.5); font-feature-settings: "tnum"; }}
.notch-player {{
  background: rgba(255,255,255,0.08); border: none; box-shadow: none; min-height: 0;
  padding: 2px 10px; border-radius: 999px; font-size: 11px; color: rgba(255,255,255,0.6);
}}
.notch-player:hover {{ background: rgba(255,255,255,0.14); color: #fff; }}
.notch-player:disabled {{ background: transparent; padding: 2px 0; color: rgba(255,255,255,0.4); }}
.notch-control {{
  background: transparent; border: none; box-shadow: none;
  color: rgba(255,255,255,0.9); border-radius: 999px; min-width: 40px; min-height: 40px; padding: 0;
}}
.notch-control image {{ -gtk-icon-size: 20px; }}
.notch-control:hover {{ background: rgba(255,255,255,0.08); }}
.notch-control:disabled {{ color: rgba(255,255,255,0.25); }}
.notch-play {{ min-width: 48px; min-height: 48px; background: rgba(255,255,255,0.10); }}
.notch-play:hover {{ background: rgba(255,255,255,0.16); }}
.notch-play image {{ -gtk-icon-size: 24px; }}
.notch-seek {{ padding: 6px 0; margin: 0; }}
.notch-seek trough {{ min-height: 4px; border-radius: 2px; background: rgba(255,255,255,0.15); }}
.notch-seek highlight {{ min-height: 4px; border-radius: 2px; background: {accent}; }}
.notch-seek slider {{ min-width: 10px; min-height: 10px; margin: -4px; background: #fff; border-radius: 999px; box-shadow: none; border: none; opacity: 0; }}
.notch-seek:hover slider {{ opacity: 1; }}
.notch-lyrics {{ padding: 2px 8px; }}
.notch-lyric {{ font-size: 17px; font-weight: 700; color: #fff; }}
.notch-lyric-next {{ font-size: 13px; color: rgba(255,255,255,0.4); }}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cosmic_accent_ron() {
        let ron = "(\n    base: (\n        red: 0.3882353,\n        green: 0.8156863,\n        blue: 0.8745098,\n        alpha: 1.0,\n    ),\n    hover: (\n        red: 0.1,\n";
        let c = parse_first_rgb(ron).unwrap();
        assert_eq!(hex(&c), "#63d0df");
    }

    #[test]
    fn bad_ron_gives_none() {
        assert!(parse_first_rgb("()").is_none());
    }
}
