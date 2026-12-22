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
    let mode = if is_dark { DARK } else { LIGHT };
    let accent = read(mode, "accent").and_then(|s| parse_first_rgb(&s)).unwrap_or(FALLBACK_ACCENT);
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
    // Icon colour on an accent-filled circle: dark on light accents.
    let a = &theme.accent;
    let luminance = 0.2126 * a.red() + 0.7152 * a.green() + 0.0722 * a.blue();
    let on_accent = if luminance > 0.55 { "#111" } else { "#fff" };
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
  padding: 4px 11px;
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
.notch-cover.big {{ border-radius: 16px; }}
.notch-toggle {{ color: rgba(255,255,255,0.45); }}
.notch-toggle.on {{ color: #fff; }}
.ly-line {{ font-size: 15px; font-weight: 800; color: rgba(255,255,255,0.32); transition: color 350ms ease; }}
.ly-line.ly-near {{ color: rgba(255,255,255,0.5); }}
.ly-line.ly-far {{ color: rgba(255,255,255,0.16); }}
.ly-line.ly-current {{ color: #fff; }}
.ly-line.ly-plain {{ font-size: 13px; font-weight: 600; color: rgba(255,255,255,0.7); }}
.ly-message {{ font-size: 14px; font-weight: 700; color: rgba(255,255,255,0.35); }}
.notch-lyrics {{ padding: 2px 8px; }}
.notch-lyric {{ font-size: 17px; font-weight: 700; color: #fff; }}
.notch-lyric-next {{ font-size: 13px; color: rgba(255,255,255,0.4); }}

/* AI (Gemini colours: blue #4285F4, purple #9B72CB, pink #D96570) */
.notch-entry {{
  background: rgba(255,255,255,0.08); color: #fff; border: 1px solid transparent; box-shadow: none;
  border-radius: 999px; min-height: 34px; padding: 0 14px; caret-color: #9B72CB; outline: none;
}}
/* Focused: a gradient outline (inner fill over a gradient border layer). */
.notch-entry:focus-within {{
  background-color: transparent;
  background-image: linear-gradient(#1f1f1f, #1f1f1f), linear-gradient(90deg, #4285F4, #9B72CB, #D96570);
  background-origin: border-box;
  background-clip: padding-box, border-box;
}}
.notch-entry text {{ color: #fff; }}
.notch-entry text placeholder {{ color: rgba(255,255,255,0.4); }}
.notch-icon-button {{
  background: transparent; border: none; box-shadow: none; color: rgba(255,255,255,0.6);
  min-width: 28px; min-height: 28px; padding: 0; border-radius: 999px;
}}
.notch-icon-button:hover {{ background: rgba(255,255,255,0.08); color: #fff; }}
.notch-send {{
  min-width: 34px; min-height: 34px; color: #fff;
  background-image: linear-gradient(135deg, #4285F4, #9B72CB 55%, #D96570);
}}
.notch-send:hover {{ background-image: linear-gradient(135deg, #5a95f6, #ab86d6 55%, #e07a84); color: #fff; }}
.notch-greeting {{ font-size: 24px; font-weight: 700; letter-spacing: -0.3px; }}
.notch-greeting-small {{ font-size: 18px; font-weight: 700; }}
.notch-ai-badge {{ font-size: 12px; font-weight: 700; }}
.notch-model {{ font-size: 11px; color: rgba(255,255,255,0.4); margin-left: 6px; }}
.notch-sparkle {{ font-size: 15px; margin-top: -1px; }}
.notch-mic {{ min-width: 34px; min-height: 34px; background: rgba(255,255,255,0.08); color: #fff; }}
.notch-mic:hover {{ background: alpha(#9B72CB, 0.35); color: #fff; }}
.notch-voice-status {{ font-size: 14px; font-weight: 600; color: rgba(255,255,255,0.85); }}
.notch-voice-stop {{ min-width: 34px; min-height: 34px; background: rgba(255,255,255,0.10); color: #fff; }}
.notch-voice-stop:hover {{ background: rgba(255,90,90,0.35); color: #fff; }}
@keyframes notch-pulse {{ 0% {{ opacity: 0.35; }} 50% {{ opacity: 1; }} 100% {{ opacity: 0.35; }} }}
.notch-thinking {{ color: #c3b2e6; font-style: italic; animation: notch-pulse 1.4s ease-in-out infinite; }}
.notch-pill-button {{
  background: rgba(255,255,255,0.10); color: #fff; border: none; box-shadow: none;
  border-radius: 999px; min-height: 34px; padding: 0 16px; font-weight: 600;
}}
.notch-pill-button:hover {{ background: rgba(255,255,255,0.16); }}
.notch-chip {{
  background: rgba(255,255,255,0.08); color: rgba(255,255,255,0.85); border: none; box-shadow: none;
  border-radius: 999px; min-height: 0; padding: 4px 12px; font-size: 12px;
}}
.notch-chip:hover {{ background: alpha(#9B72CB, 0.30); color: #fff; }}
.notch-link {{ background: transparent; border: none; box-shadow: none; padding: 0; min-height: 0; font-size: 12px; color: {accent}; }}
.notch-link label {{ color: {accent}; }}
.notch-error {{ font-size: 12px; color: #ff9b8f; }}
.notch-msg-user {{
  background: rgba(255,255,255,0.10); color: #fff; border-radius: 16px 16px 4px 16px; padding: 6px 12px; font-size: 13px;
}}
.notch-msg-model {{ color: rgba(255,255,255,0.92); font-size: 13px; padding: 0 2px; }}
.notch-msg-model link {{ color: #8ab4f8; }}
/* Workspace dots and status icons (closed notch, Control header) */
.notch-idle {{ color: rgba(255,255,255,0.92); }}
.notch-status image {{ -gtk-icon-size: 14px; }}
.notch-status-label {{ font-size: 12px; font-weight: 600; font-feature-settings: "tnum"; }}
.ws-dot {{ background: rgba(255,255,255,0.35); min-width: 7px; min-height: 7px; border-radius: 999px; }}
.ws-dot.active {{ background: {accent}; min-width: 18px; }}
.ws-dot.urgent {{ background: #ff6b5e; }}
.ws-dots.interactive {{ padding: 6px 8px; border-radius: 999px; }}
.ws-dots.interactive:hover {{ background: rgba(255,255,255,0.08); }}
.ws-dots.interactive .ws-dot {{ min-width: 9px; min-height: 9px; }}
.ws-dots.interactive .ws-dot.active {{ min-width: 24px; }}

/* Control center */
flowboxchild {{ padding: 0; }}
.cc-title {{ font-size: 17px; font-weight: 700; color: #fff; }}
.cc-date {{ font-size: 15px; font-weight: 600; color: #fff; }}
.cc-time {{ font-size: 19px; font-weight: 800; color: #fff; font-feature-settings: "tnum"; }}
.cc-battery {{ color: rgba(255,255,255,0.8); }}
.cc-battery.charging {{ color: #3ddc84; }}
vslider {{ min-width: 64px; }}
.vslider-icon {{ color: #fff; }}
.vslider-icon.covered {{ color: #3a3a3a; }}
.cc-tile {{ background: rgba(255,255,255,0.10); border-radius: 22px; min-height: 72px; }}
.cc-tile.on {{ background: alpha({accent}, 0.30); }}
.cc-circle {{
  min-width: 38px; min-height: 38px; padding: 0; margin: 0 0 0 12px; border-radius: 999px;
  background: rgba(255,255,255,0.14); color: #fff; border: none; box-shadow: none;
}}
.cc-circle:hover {{ background: rgba(255,255,255,0.22); }}
.cc-tile.on .cc-circle {{ background: {accent}; color: {on_accent}; }}
.cc-tile-body {{
  background: transparent; border: none; box-shadow: none; padding: 0 12px 0 10px;
  border-radius: 0 22px 22px 0; min-height: 72px;
}}
.cc-tile-body:hover {{ background: rgba(255,255,255,0.05); }}
.cc-tile-title {{ font-size: 14px; font-weight: 700; color: #fff; }}
.cc-tile-sub {{ font-size: 12px; color: rgba(255,255,255,0.6); }}
.cc-media {{ padding: 0 6px 0 12px; }}
.cc-art {{ border-radius: 10px; }}
.cc-play {{ background: transparent; border: none; box-shadow: none; color: #fff; min-width: 36px; min-height: 36px; padding: 0; border-radius: 999px; }}
.cc-play:hover {{ background: rgba(255,255,255,0.10); }}
.cc-play image {{ -gtk-icon-size: 22px; }}
.cc-square {{
  background: rgba(255,255,255,0.10); border: none; box-shadow: none; color: #fff;
  border-radius: 20px; min-height: 72px; min-width: 0; padding: 0;
}}
.cc-square:hover {{ background: rgba(255,255,255,0.16); }}
.cc-square image {{ -gtk-icon-size: 18px; }}
.cc-power {{
  background: rgba(255,255,255,0.10); border: none; box-shadow: none; color: #fff;
  border-radius: 20px; padding: 10px;
}}
.cc-power:hover {{ background: rgba(255,255,255,0.16); }}
.cc-power.armed {{ background: rgba(255,90,90,0.45); }}
.cc-arrow {{
  min-width: 18px; min-height: 18px; padding: 0; border-radius: 999px; border: none; box-shadow: none;
  background: rgba(40,40,40,0.95); color: rgba(255,255,255,0.8);
}}
.cc-arrow image {{ -gtk-icon-size: 12px; }}
.cc-arrow:hover {{ background: rgba(70,70,70,0.95); color: #fff; }}
.cc-dot {{
  min-width: 7px; min-height: 7px; padding: 0; border-radius: 999px; border: none; box-shadow: none;
  background: rgba(255,255,255,0.3);
}}
.cc-dot.active {{ min-width: 30px; background: #fff; }}
.notch-list {{ background: rgba(255,255,255,0.05); border-radius: 14px; padding: 4px; }}
.notch-list row {{ background: transparent; padding: 0; }}
.notch-row {{
  background: transparent; border: none; box-shadow: none; color: #fff;
  border-radius: 10px; padding: 6px 10px; min-height: 0; font-size: 13px;
}}
.notch-row:hover {{ background: rgba(255,255,255,0.08); }}
.notch-row-note {{ font-size: 11px; color: rgba(255,255,255,0.5); }}
.cc-circle.cc-app-icon {{ background: rgba(255,255,255,0.85); }}
/* Peeks in the closed notch */
.notch-idle label.notch-peek {{ font-size: 13px; font-weight: 600; color: #fff; }}
.notch-peek-icon {{ color: {accent}; }}

/* Calendar and Mail */
.gc-signin-icon {{ color: {accent}; margin-bottom: 2px; }}
.gc-day {{ font-size: 11px; font-weight: 700; color: rgba(255,255,255,0.45); margin: 6px 4px 2px; }}
.gc-row {{ border-radius: 12px; padding: 7px 10px; }}
.gc-row:hover {{ background: rgba(255,255,255,0.07); }}
.gc-row.now {{ background: alpha({accent}, 0.14); }}
.gc-bar {{ min-width: 3px; border-radius: 2px; background: alpha({accent}, 0.55); }}
.gc-row.now .gc-bar {{ background: {accent}; }}
.gc-row.past {{ opacity: 0.45; }}
.gc-check {{
  min-width: 18px; min-height: 18px; padding: 0; margin: 0 2px 0 4px; border-radius: 999px;
  background: transparent; border: 2px solid rgba(255,255,255,0.45); box-shadow: none;
}}
.gc-check:hover {{ border-color: {accent}; background: alpha({accent}, 0.2); }}
.gc-check.done {{ border-color: {accent}; background: {accent}; }}
.gc-sub.gc-overdue {{ color: #ff9b8f; }}
.gc-time {{ font-size: 13px; font-weight: 700; color: #fff; font-feature-settings: "tnum"; }}
.gc-time-end {{ font-size: 11px; color: rgba(255,255,255,0.45); font-feature-settings: "tnum"; }}
.gc-title {{ font-size: 14px; font-weight: 700; color: #fff; }}
.gc-subject {{ font-size: 13px; color: rgba(255,255,255,0.85); }}
.gc-sub {{ font-size: 12px; color: rgba(255,255,255,0.55); }}
.gc-join {{
  background: {accent}; color: {on_accent}; border: none; box-shadow: none;
  border-radius: 999px; min-height: 0; padding: 5px 16px; font-weight: 700;
}}
.gc-join:hover {{ background: shade({accent}, 1.1); }}
.gc-primary {{ background: alpha({accent}, 0.85); color: {on_accent}; }}
.gc-primary:hover {{ background: {accent}; }}
.gc-primary:disabled {{ background: rgba(255,255,255,0.08); color: rgba(255,255,255,0.5); }}
.gc-summarise {{ margin-right: 4px; }}
.notch-icon-button.armed {{ background: rgba(255,90,90,0.45); color: #fff; }}
.gc-confirm {{ background: rgba(255,255,255,0.07); border-radius: 16px; padding: 10px 14px; margin: 2px 0 2px 24px; }}
image.round {{ border-radius: 999px; }}
/* Focus */
.focus-time {{ font-size: 46px; font-weight: 800; color: #fff; font-feature-settings: "tnum"; letter-spacing: -1px; }}
.focus-time.break {{ color: #6fe0a0; }}
.focus-bar block {{ min-height: 6px; border-radius: 3px; border: none; box-shadow: none; }}
.focus-bar block.empty {{ background: rgba(255,255,255,0.12); }}
.focus-bar block.filled {{ background: {accent}; }}
.focus-bar.break block.filled {{ background: #6fe0a0; }}
.focus-bar trough {{ background: transparent; border: none; box-shadow: none; padding: 0; }}
.focus-ring {{ color: {accent}; }}
.focus-ring.break {{ color: #6fe0a0; }}
.notch-idle label.focus-mini {{ font-size: 13px; font-weight: 700; font-feature-settings: "tnum"; }}
/* Home */
.home-day {{ font-size: 19px; font-weight: 800; color: #fff; }}
.home-temp {{ font-size: 22px; font-weight: 800; color: #fff; font-feature-settings: "tnum"; }}
.home-weather-icon {{ color: #ffd36b; }}
.cc-weather {{ color: #ffd36b; margin-left: 6px; }}
.home-water block {{ min-height: 8px; margin: 0 1px; border-radius: 4px; border: none; box-shadow: none; background: rgba(255,255,255,0.12); }}
.home-water block.filled {{ background: #5bb8ff; }}
.home-water trough {{ background: transparent; border: none; box-shadow: none; padding: 0; }}
.notch-icon-button.home-plus {{ background: alpha(#5bb8ff, 0.25); color: #fff; }}
.notch-icon-button.home-plus:hover {{ background: alpha(#5bb8ff, 0.45); }}
.home-card, .home-quote {{ background: rgba(255,255,255,0.06); border: none; box-shadow: none; border-radius: 14px; padding: 8px 12px; min-height: 0; }}
.home-card:hover, .home-quote:hover {{ background: rgba(255,255,255,0.11); }}
.home-card-title {{ font-size: 11px; font-weight: 700; color: rgba(255,255,255,0.5); letter-spacing: 0.4px; }}
.home-card-icon {{ color: {accent}; }}
.home-card-value {{ font-size: 15px; font-weight: 800; color: #fff; }}
.home-quote-price {{ font-size: 14px; font-weight: 800; color: #fff; font-feature-settings: "tnum"; }}
.home-up {{ color: #6fe0a0; font-size: 12px; font-weight: 700; }}
.home-down {{ color: #ff7a7a; font-size: 12px; font-weight: 700; }}
.cc-tab-chip {{ background: rgba(255,255,255,0.06); color: rgba(255,255,255,0.55); border: none; box-shadow: none; border-radius: 999px; min-height: 0; padding: 3px 10px; font-size: 12px; }}
.cc-tab-chip:checked {{ background: alpha({accent}, 0.30); color: #fff; }}
.cc-restart {{ margin-left: 6px; padding: 3px 8px; color: rgba(255,255,255,0.8); }}
.cc-restart:hover {{ background: rgba(255,255,255,0.14); }}
.drive-star {{ color: #ffd36b; }}
.drive-icon {{ color: {accent}; }}
/* Shelf */
.shelf-drop {{ border-radius: 14px; border: 1.5px dashed rgba(255,255,255,0.14); padding: 4px; }}
.shelf-drop.hover {{ border-color: {accent}; background: alpha({accent}, 0.10); }}
.shelf-row .shelf-actions {{ opacity: 0; }}
.shelf-row:hover .shelf-actions {{ opacity: 1; }}
image.shelf-thumb {{ border-radius: 6px; }}
.clip-row .clip-pin {{ opacity: 0; }}
.clip-row:hover .clip-pin, .clip-row.pinned .clip-pin {{ opacity: 1; }}
.clip-row.pinned .clip-pin {{ color: #ffd36b; }}
.clip-row .clip-send {{ opacity: 0; }}
.clip-row:hover .clip-send {{ opacity: 1; }}
/* Phone transfer */
.phone-chip {{ background: rgba(255,255,255,0.08); border: 1px solid transparent; box-shadow: none; border-radius: 999px; padding: 4px 12px; min-height: 0; color: #fff; }}
.phone-chip:hover {{ background: rgba(255,255,255,0.14); }}
.phone-chip.hover {{ background: alpha({accent}, 0.25); border-color: {accent}; }}
.phone-card {{ background: alpha({accent}, 0.14); border-radius: 16px; padding: 10px 14px; }}
.phone-decline {{ background: rgba(255,255,255,0.10); color: #fff; border: none; box-shadow: none; border-radius: 999px; min-height: 0; padding: 5px 16px; font-weight: 700; }}
.phone-decline:hover {{ background: rgba(255,255,255,0.18); }}
.phone-trust label {{ font-size: 12px; color: rgba(255,255,255,0.7); }}
.phone-bar trough {{ min-height: 4px; border-radius: 2px; background: rgba(255,255,255,0.12); border: none; }}
.phone-bar progress {{ min-height: 4px; border-radius: 2px; background: {accent}; border: none; }}
/* Apps */
.app-tile {{ background: transparent; border: none; box-shadow: none; border-radius: 12px; padding: 6px 2px 2px; }}
.app-tile:hover {{ background: rgba(255,255,255,0.08); }}
.app-name {{ font-size: 11px; color: rgba(255,255,255,0.8); }}
.app-running {{ min-width: 4px; min-height: 4px; border-radius: 2px; background: {accent}; }}
.rec-dot {{ min-width: 9px; min-height: 9px; border-radius: 5px; background: #ff4d4d; animation: rec-pulse 1.1s ease-in-out infinite alternate; }}
.cc-mirror {{ border-radius: 16px; background: rgba(255,255,255,0.06); }}
.cc-shutter {{
  min-width: 46px; min-height: 46px; padding: 0; border-radius: 999px;
  background: transparent; border: 3px solid rgba(255,255,255,0.9); box-shadow: none;
}}
.cc-shutter > box {{ min-width: 34px; min-height: 34px; margin: 3px; border-radius: 999px; background: #fff; }}
.cc-shutter:hover > box {{ background: rgba(255,255,255,0.85); }}
.cc-shutter:active > box {{ min-width: 30px; min-height: 30px; margin: 5px; }}
.cc-shutter:disabled {{ border-color: rgba(255,255,255,0.3); }}
.cc-shutter:disabled > box {{ background: rgba(255,255,255,0.3); }}
.flash .cc-mirror {{ background: #fff; }}
.voice-section {{ font-size: 12px; font-weight: 600; color: rgba(255,255,255,0.55); min-width: 52px; }}
.voice-segments {{ background: rgba(255,255,255,0.07); border-radius: 9px; padding: 2px; }}
.voice-segments button {{
  background: transparent; border: none; box-shadow: none; min-height: 0;
  padding: 3px 12px; border-radius: 7px; font-size: 12.5px; color: rgba(255,255,255,0.7);
}}
.voice-segments.small button {{ padding: 2px 9px; font-size: 11.5px; }}
.voice-segments button:hover {{ color: #fff; background: rgba(255,255,255,0.06); }}
.voice-segments button:checked {{ color: #fff; background: rgba(255,255,255,0.20); box-shadow: 0 1px 2px rgba(0,0,0,0.25); }}
.voice-chip {{
  background: rgba(255,255,255,0.07); border: 1px solid transparent; box-shadow: none;
  border-radius: 11px; padding: 6px 8px; min-height: 0;
}}
.voice-chip:hover {{ background: rgba(255,255,255,0.12); }}
.voice-chip:checked {{ background: alpha({accent}, 0.28); border-color: alpha({accent}, 0.9); }}
.voice-name {{ font-size: 13px; font-weight: 600; color: #fff; }}
.voice-style {{ font-size: 11px; color: rgba(255,255,255,0.55); }}
.privacy-dot {{ min-width: 8px; min-height: 8px; border-radius: 4px; }}
.privacy-dot.camera {{ background: #ff3b30; box-shadow: 0 0 6px alpha(#ff3b30, 0.75); }}
.privacy-dot.mic {{ background: #ff9f0a; box-shadow: 0 0 6px alpha(#ff9f0a, 0.6); }}
@keyframes rec-pulse {{ from {{ opacity: 1; }} to {{ opacity: 0.3; }} }}
/* System monitor */
.mon-name {{ font-size: 12px; font-weight: 700; color: rgba(255,255,255,0.55); }}
.mon-value {{ font-size: 12px; color: #fff; font-feature-settings: "tnum"; }}
.mon-top {{ font-size: 11px; color: rgba(255,255,255,0.5); }}
.mon-bar {{ min-width: 30px; }}
.mon-bar trough {{ min-width: 30px; min-height: 6px; border-radius: 3px; background: rgba(255,255,255,0.10); border: none; }}
.mon-bar progress {{ min-height: 6px; min-width: 0; margin: 0; border-radius: 3px; background: {accent}; border: none; }}
.mon-bar.warm progress {{ background: #ffb648; }}
.mon-bar.hot progress {{ background: #ff5f5f; }}
scrollbar {{ background: transparent; }}
scrollbar slider {{ background: rgba(255,255,255,0.2); min-width: 4px; border-radius: 4px; }}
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
